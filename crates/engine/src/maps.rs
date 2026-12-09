//! Map graphics (AI Video Editing Studio spec §13, motion-graphics Slice E).
//!
//! `graphics.map` builds an ordinary, fully editable graphic clip from
//! **Natural Earth** Admin 0 country polygons. The bundled data file is a
//! simplified derivative of the public-domain Natural Earth 1:50m countries
//! set (see `crates/engine/data/*.attribution`): 242 features, 46,302 points,
//! 828,998 bytes, embedded with `include_str!` so maps work offline with no
//! download, account, API key or cost. OpenStreetMap tiles are deliberately
//! not used (tile usage policy), and no geography is invented: country
//! polygons, Arabic country names and label points come from Natural Earth,
//! and gazetteer place coordinates come from Natural Earth populated places.
//!
//! Projection is Web Mercator, documented here and in `docs/graphics.md`.
//! The map itself is never mirrored for RTL: Arabic labels are anchored for
//! right-to-left reading, but east stays east.
//!
//! Boundaries are modern Natural Earth boundaries. They must never be
//! presented as historical borders; the generated graphic carries that note
//! by default and the dialog/docs repeat it.

use filmcraft_geom::Vec2;
use filmcraft_project::graphic::{new_shape_layer, new_text_layer};
use filmcraft_project::graphic_design::{GraphicMeta, LayerExtra};
use filmcraft_project::gtemplate::ARABIC_FONT;
use filmcraft_project::keyframe::{Interpolation, Keyframe, Param};
use filmcraft_project::{EffectInstance, ParamValue};
use filmcraft_time::{Tick, TICKS_PER_SECOND};
use serde_json::{json, Value};
use std::sync::OnceLock;

use crate::commands::{bad, bool_p, f64_p, has_seq, str_p, CommandSpec};
use crate::graphic_templates::fold_undo;
use crate::graphics::{graphic_source, place_video_clip};
use crate::{Result, Session};

const GOLD: u32 = 0xd4af37;
const CREAM: u32 = 0xf5ecd7;
const COUNTRIES_GEOJSON: &str = include_str!("../data/ne_50m_admin_0_countries_simplified.geojson");
pub(crate) const MODERN_BORDERS_NOTE_AR: &str = "الحدود المعروضة حدود حديثة (Natural Earth) — ليست خريطة تاريخية";
pub(crate) const MODERN_BORDERS_NOTE_EN: &str = "Modern boundaries (Natural Earth) — not a historical map";

type LonLat = (f64, f64);
type Pt = (f64, f64);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Country {
    pub code: String,
    pub name: String,
    pub name_ar: String,
    pub label: LonLat,
    pub continent: String,
    pub subregion: String,
    /// Polygons; each polygon is rings (outer first, then holes).
    pub polygons: Vec<Vec<Vec<LonLat>>>,
}

impl Country {
    fn bbox(&self) -> BBox {
        let mut b = BBox { west: f64::INFINITY, south: f64::INFINITY, east: f64::NEG_INFINITY, north: f64::NEG_INFINITY };
        for ring in self.polygons.iter().flatten() {
            for &(lon, lat) in ring {
                b.west = b.west.min(lon);
                b.east = b.east.max(lon);
                b.south = b.south.min(lat);
                b.north = b.north.max(lat);
            }
        }
        b
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BBox {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl BBox {
    fn validate(self) -> std::result::Result<Self, String> {
        if ![self.west, self.south, self.east, self.north].iter().all(|v| v.is_finite()) {
            return Err("bbox values must be finite numbers [west, south, east, north]".into());
        }
        if self.west < -180.0 || self.east > 180.0 || self.west >= self.east {
            return Err("bbox needs -180 <= west < east <= 180 (antimeridian-crossing boxes are not supported)".into());
        }
        if self.south < -85.0 || self.north > 85.0 || self.south >= self.north {
            return Err("bbox needs -85 <= south < north <= 85".into());
        }
        if self.east - self.west < 0.5 || self.north - self.south < 0.5 {
            return Err("bbox is too small: at least 0.5 degrees in each direction".into());
        }
        Ok(self)
    }
    fn contains(&self, (lon, lat): LonLat) -> bool {
        lon >= self.west && lon <= self.east && lat >= self.south && lat <= self.north
    }
    fn intersects(&self, other: &BBox) -> bool {
        self.west <= other.east && self.east >= other.west && self.south <= other.north && self.north >= other.south
    }
    fn union(self, other: BBox) -> BBox {
        BBox { west: self.west.min(other.west), south: self.south.min(other.south), east: self.east.max(other.east), north: self.north.max(other.north) }
    }
    fn padded(self, frac: f64) -> BBox {
        let dx = (self.east - self.west) * frac;
        let dy = (self.north - self.south) * frac;
        BBox { west: (self.west - dx).max(-180.0), south: (self.south - dy).max(-85.0), east: (self.east + dx).min(180.0), north: (self.north + dy).min(85.0) }
    }
}

/// Editorial view extents (framing choices, not geographic claims).
fn region_bbox(region: &str) -> Option<BBox> {
    Some(match region {
        "egypt" => BBox { west: 18.0, south: 18.0, east: 42.0, north: 35.0 },
        "arab" => BBox { west: -18.0, south: -14.0, east: 60.0, north: 38.5 },
        "middleEast" => BBox { west: 25.0, south: 12.0, east: 63.5, north: 42.5 },
        "world" => BBox { west: -180.0, south: -58.0, east: 180.0, north: 84.0 },
        _ => return None,
    })
}

// ---------- projection (Web Mercator) ----------

const MERCATOR_MAX_LAT: f64 = 85.051_128_78;

pub(crate) fn mercator((lon, lat): LonLat) -> Pt {
    let lat = lat.clamp(-MERCATOR_MAX_LAT, MERCATOR_MAX_LAT).to_radians();
    (lon.to_radians(), (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln())
}

pub(crate) fn mercator_inverse((x, y): Pt) -> LonLat {
    (x.to_degrees(), (2.0 * y.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees())
}

/// Fits a lon/lat bbox into a screen rectangle with Web Mercator, preserving
/// aspect ratio and centring the unused space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Viewport {
    pub rect: (f64, f64, f64, f64), // x, y, w, h in canvas pixels
    scale: f64,                     // canvas pixels per Mercator radian
    origin: Pt,                     // Mercator point at the rect centre
}

impl Viewport {
    pub(crate) fn fit(rect: (f64, f64, f64, f64), bbox: BBox) -> Viewport {
        let (x0, y1) = mercator((bbox.west, bbox.north));
        let (x1, y0) = mercator((bbox.east, bbox.south));
        let scale = (rect.2 / (x1 - x0)).min(rect.3 / (y1 - y0));
        Viewport { rect, scale, origin: ((x0 + x1) / 2.0, (y0 + y1) / 2.0) }
    }
    pub(crate) fn project(&self, lonlat: LonLat) -> Pt {
        let (mx, my) = mercator(lonlat);
        (self.rect.0 + self.rect.2 / 2.0 + (mx - self.origin.0) * self.scale, self.rect.1 + self.rect.3 / 2.0 - (my - self.origin.1) * self.scale)
    }
    #[cfg(test)]
    pub(crate) fn unproject(&self, p: Pt) -> LonLat {
        mercator_inverse((
            self.origin.0 + (p.0 - self.rect.0 - self.rect.2 / 2.0) / self.scale,
            self.origin.1 - (p.1 - self.rect.1 - self.rect.3 / 2.0) / self.scale,
        ))
    }
    fn centre(&self) -> Pt {
        (self.rect.0 + self.rect.2 / 2.0, self.rect.1 + self.rect.3 / 2.0)
    }
}

/// Sutherland–Hodgman clip of a projected ring to the map rectangle.
fn clip_ring(ring: &[Pt], rect: (f64, f64, f64, f64)) -> Vec<Pt> {
    let (x, y, w, h) = rect;
    let edges: [(Box<dyn Fn(Pt) -> bool>, Box<dyn Fn(Pt, Pt) -> Pt>); 4] = [
        (Box::new(move |p: Pt| p.0 >= x), Box::new(move |a: Pt, b: Pt| lerp_at(a, b, (x - a.0) / (b.0 - a.0)))),
        (Box::new(move |p: Pt| p.0 <= x + w), Box::new(move |a: Pt, b: Pt| lerp_at(a, b, (x + w - a.0) / (b.0 - a.0)))),
        (Box::new(move |p: Pt| p.1 >= y), Box::new(move |a: Pt, b: Pt| lerp_at(a, b, (y - a.1) / (b.1 - a.1)))),
        (Box::new(move |p: Pt| p.1 <= y + h), Box::new(move |a: Pt, b: Pt| lerp_at(a, b, (y + h - a.1) / (b.1 - a.1)))),
    ];
    let mut poly: Vec<Pt> = ring.to_vec();
    for (inside, cross) in &edges {
        if poly.is_empty() {
            break;
        }
        let mut out = Vec::with_capacity(poly.len() + 4);
        let mut prev = *poly.last().unwrap();
        let mut prev_in = inside(prev);
        for &cur in &poly {
            let cur_in = inside(cur);
            if cur_in {
                if !prev_in {
                    out.push(cross(prev, cur));
                }
                out.push(cur);
            } else if prev_in {
                out.push(cross(prev, cur));
            }
            prev = cur;
            prev_in = cur_in;
        }
        poly = out;
    }
    poly
}

fn lerp_at(a: Pt, b: Pt, t: f64) -> Pt {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn signed_area(ring: &[Pt]) -> f64 {
    ring.iter().zip(ring.iter().cycle().skip(1)).take(ring.len()).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() / 2.0
}

/// Projected, clipped subpaths for one country, as `(points, breaks)` in
/// coordinates relative to `origin`. Outer rings are normalised to positive
/// signed area in screen space and holes to negative, so the renderer's
/// non-zero winding fill cuts holes out.
pub(crate) fn country_subpaths(country: &Country, vp: &Viewport, origin: Pt) -> (Vec<Pt>, Vec<usize>) {
    let mut points: Vec<Pt> = Vec::new();
    let mut breaks: Vec<usize> = Vec::new();
    for polygon in &country.polygons {
        for (ring_idx, ring) in polygon.iter().enumerate() {
            let projected: Vec<Pt> = ring.iter().map(|&ll| vp.project(ll)).collect();
            let mut clipped = clip_ring(&projected, vp.rect);
            // Drop consecutive duplicates and the closing duplicate: the
            // renderer closes each subpath itself.
            clipped.dedup_by(|a, b| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01);
            if clipped.len() > 1 {
                let (first, last) = (clipped[0], *clipped.last().unwrap());
                if (first.0 - last.0).abs() < 0.01 && (first.1 - last.1).abs() < 0.01 {
                    clipped.pop();
                }
            }
            if clipped.len() < 3 || signed_area(&clipped).abs() < 0.5 {
                continue;
            }
            let want_positive = ring_idx == 0;
            if (signed_area(&clipped) > 0.0) != want_positive {
                clipped.reverse();
            }
            if !points.is_empty() {
                breaks.push(points.len());
            }
            points.extend(clipped.iter().map(|p| (p.0 - origin.0, p.1 - origin.1)));
        }
    }
    (points, breaks)
}

// ---------- Natural Earth data ----------

fn parse_ring(value: &Value) -> std::result::Result<Vec<LonLat>, String> {
    let arr = value.as_array().ok_or("GeoJSON ring is not an array")?;
    if arr.len() < 4 {
        return Err("GeoJSON ring has fewer than 4 positions".into());
    }
    let mut ring = Vec::with_capacity(arr.len());
    for pos in arr {
        let pair = pos.as_array().ok_or("GeoJSON position is not an array")?;
        let lon = pair.first().and_then(Value::as_f64).ok_or("GeoJSON position has no longitude")?;
        let lat = pair.get(1).and_then(Value::as_f64).ok_or("GeoJSON position has no latitude")?;
        if !lon.is_finite() || !lat.is_finite() || !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
            return Err(format!("GeoJSON coordinate out of range: [{lon}, {lat}]"));
        }
        ring.push((lon, lat));
    }
    Ok(ring)
}

pub(crate) fn parse_countries(geojson: &str) -> std::result::Result<Vec<Country>, String> {
    let root: Value = serde_json::from_str(geojson).map_err(|e| format!("country data is not valid GeoJSON: {e}"))?;
    if root.get("type").and_then(Value::as_str) != Some("FeatureCollection") {
        return Err("country data is not a GeoJSON FeatureCollection".into());
    }
    let features = root.get("features").and_then(Value::as_array).ok_or("country data has no features")?;
    let mut countries = Vec::with_capacity(features.len());
    for feature in features {
        let props = feature.get("properties").ok_or("country feature has no properties")?;
        let text = |key: &str| props.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let code = text("ADM0_A3");
        let name = text("NAME");
        if code.is_empty() || name.is_empty() {
            return Err("country feature is missing ADM0_A3 or NAME".into());
        }
        let label = (
            props.get("LABEL_X").and_then(Value::as_f64).ok_or("country feature is missing LABEL_X")?,
            props.get("LABEL_Y").and_then(Value::as_f64).ok_or("country feature is missing LABEL_Y")?,
        );
        if !(-180.0..=180.0).contains(&label.0) || !(-90.0..=90.0).contains(&label.1) {
            return Err(format!("country {code} label point out of range"));
        }
        let geometry = feature.get("geometry").ok_or("country feature has no geometry")?;
        let coords = geometry.get("coordinates").ok_or("country geometry has no coordinates")?;
        let polygons = match geometry.get("type").and_then(Value::as_str) {
            Some("Polygon") => vec![parse_polygon(coords)?],
            Some("MultiPolygon") => {
                coords.as_array().ok_or("MultiPolygon coordinates are not an array")?.iter().map(parse_polygon).collect::<std::result::Result<Vec<_>, _>>()?
            }
            other => return Err(format!("unsupported country geometry type: {other:?}")),
        };
        if polygons.iter().all(|p| p.is_empty()) {
            return Err(format!("country {code} has no polygon rings"));
        }
        countries.push(Country { code, name, name_ar: text("NAME_AR"), label, continent: text("CONTINENT"), subregion: text("SUBREGION"), polygons });
    }
    if countries.is_empty() {
        return Err("country data contains no countries".into());
    }
    Ok(countries)
}

fn parse_polygon(value: &Value) -> std::result::Result<Vec<Vec<LonLat>>, String> {
    value.as_array().ok_or("polygon coordinates are not an array")?.iter().map(parse_ring).collect()
}

fn countries() -> std::result::Result<&'static [Country], String> {
    static COUNTRIES: OnceLock<std::result::Result<Vec<Country>, String>> = OnceLock::new();
    COUNTRIES.get_or_init(|| parse_countries(COUNTRIES_GEOJSON)).as_deref().map_err(Clone::clone)
}

fn normalize_key(s: &str) -> String {
    s.trim().to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn find_country<'a>(list: &'a [Country], query: &str) -> Option<&'a Country> {
    let q = normalize_key(query);
    if q.is_empty() {
        return None;
    }
    list.iter().find(|c| c.code.eq_ignore_ascii_case(query.trim()) || normalize_key(&c.name) == q || normalize_key(&c.name_ar) == q)
}

// ---------- gazetteer (Natural Earth populated places) ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub name: &'static str,
    pub name_ar: &'static str,
    pub country: &'static str,
    pub lonlat: LonLat,
    pub capital: bool,
}

/// Arab capitals and major cities. Coordinates are copied from Natural Earth
/// `ne_50m_populated_places_simple` (v5.1.2); Arabic names are the common
/// Arabic spellings used as labels. Nothing here is estimated.
pub(crate) const GAZETTEER: &[Place] = &[
    Place { name: "Algiers", name_ar: "الجزائر", country: "DZA", lonlat: (3.048607, 36.765011), capital: true },
    Place { name: "Oran", name_ar: "وهران", country: "DZA", lonlat: (-0.621919, 35.711948), capital: false },
    Place { name: "Manama", name_ar: "المنامة", country: "BHR", lonlat: (50.583052, 26.236136), capital: true },
    Place { name: "Moroni", name_ar: "موروني", country: "COM", lonlat: (43.240244, -11.704158), capital: true },
    Place { name: "Djibouti", name_ar: "جيبوتي", country: "DJI", lonlat: (43.148002, 11.595015), capital: true },
    Place { name: "Cairo", name_ar: "القاهرة", country: "EGY", lonlat: (31.248022, 30.051906), capital: true },
    Place { name: "Alexandria", name_ar: "الإسكندرية", country: "EGY", lonlat: (29.94805, 31.201965), capital: false },
    Place { name: "Luxor", name_ar: "الأقصر", country: "EGY", lonlat: (32.650038, 25.700019), capital: false },
    Place { name: "Aswan", name_ar: "أسوان", country: "EGY", lonlat: (32.898912, 24.087508), capital: false },
    Place { name: "Port Said", name_ar: "بورسعيد", country: "EGY", lonlat: (32.290008, 31.25999), capital: false },
    Place { name: "Suez", name_ar: "السويس", country: "EGY", lonlat: (32.549941, 30.004976), capital: false },
    Place { name: "Baghdad", name_ar: "بغداد", country: "IRQ", lonlat: (44.391923, 33.340594), capital: true },
    Place { name: "Mosul", name_ar: "الموصل", country: "IRQ", lonlat: (43.143059, 36.346948), capital: false },
    Place { name: "Basra", name_ar: "البصرة", country: "IRQ", lonlat: (47.811611, 30.51547), capital: false },
    Place { name: "Amman", name_ar: "عمّان", country: "JOR", lonlat: (35.931354, 31.951971), capital: true },
    Place { name: "Kuwait City", name_ar: "مدينة الكويت", country: "KWT", lonlat: (47.976355, 29.371664), capital: true },
    Place { name: "Beirut", name_ar: "بيروت", country: "LBN", lonlat: (35.507762, 33.873921), capital: true },
    Place { name: "Tripoli", name_ar: "طرابلس", country: "LBY", lonlat: (13.180012, 32.8925), capital: true },
    Place { name: "Benghazi", name_ar: "بنغازي", country: "LBY", lonlat: (20.064777, 32.118679), capital: false },
    Place { name: "Misrata", name_ar: "مصراتة", country: "LBY", lonlat: (15.099998, 32.379973), capital: false },
    Place { name: "Nouakchott", name_ar: "نواكشوط", country: "MRT", lonlat: (-15.97534, 18.086427), capital: true },
    Place { name: "Rabat", name_ar: "الرباط", country: "MAR", lonlat: (-6.836408, 34.025307), capital: true },
    Place { name: "Casablanca", name_ar: "الدار البيضاء", country: "MAR", lonlat: (-7.618313, 33.601922), capital: false },
    Place { name: "Marrakesh", name_ar: "مراكش", country: "MAR", lonlat: (-8.001933, 31.631939), capital: false },
    Place { name: "Muscat", name_ar: "مسقط", country: "OMN", lonlat: (58.593312, 23.613325), capital: true },
    Place { name: "Ramallah", name_ar: "رام الله", country: "PSX", lonlat: (35.206209, 31.902945), capital: false },
    Place { name: "Gaza City", name_ar: "غزة", country: "PSX", lonlat: (34.445019, 31.529999), capital: false },
    Place { name: "Doha", name_ar: "الدوحة", country: "QAT", lonlat: (51.532968, 25.286556), capital: true },
    Place { name: "Riyadh", name_ar: "الرياض", country: "SAU", lonlat: (46.770796, 24.642779), capital: true },
    Place { name: "Jeddah", name_ar: "جدة", country: "SAU", lonlat: (39.217252, 21.518835), capital: false },
    Place { name: "Makkah", name_ar: "مكة المكرمة", country: "SAU", lonlat: (39.818094, 21.431967), capital: false },
    Place { name: "Medina", name_ar: "المدينة المنورة", country: "SAU", lonlat: (39.578057, 24.501935), capital: false },
    Place { name: "Mogadishu", name_ar: "مقديشو", country: "SOM", lonlat: (45.364732, 2.068627), capital: true },
    Place { name: "Khartoum", name_ar: "الخرطوم", country: "SDN", lonlat: (32.532233, 15.590024), capital: true },
    Place { name: "Omdurman", name_ar: "أم درمان", country: "SDN", lonlat: (32.480022, 15.616681), capital: false },
    Place { name: "Port Sudan", name_ar: "بورتسودان", country: "SDN", lonlat: (37.216426, 19.615791), capital: false },
    Place { name: "Damascus", name_ar: "دمشق", country: "SYR", lonlat: (36.29805, 33.50198), capital: true },
    Place { name: "Aleppo", name_ar: "حلب", country: "SYR", lonlat: (37.168074, 36.231917), capital: false },
    Place { name: "Tunis", name_ar: "تونس", country: "TUN", lonlat: (10.179678, 36.802778), capital: true },
    Place { name: "Abu Dhabi", name_ar: "أبو ظبي", country: "ARE", lonlat: (54.366593, 24.466684), capital: true },
    Place { name: "Dubai", name_ar: "دبي", country: "ARE", lonlat: (55.278029, 25.231942), capital: false },
    Place { name: "Sanaa", name_ar: "صنعاء", country: "YEM", lonlat: (44.204648, 15.356679), capital: true },
    Place { name: "Aden", name_ar: "عدن", country: "YEM", lonlat: (45.00949, 12.779723), capital: false },
];

pub(crate) fn find_place(query: &str) -> Option<&'static Place> {
    let q = normalize_key(query);
    if q.is_empty() {
        return None;
    }
    GAZETTEER.iter().find(|p| normalize_key(p.name) == q || normalize_key(p.name_ar) == q)
}

/// A resolved pin/route endpoint: display label plus validated coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pin {
    pub label: String,
    pub lonlat: LonLat,
    pub source: String, // "gazetteer" or "user"
}

fn validate_lonlat(lon: f64, lat: f64, what: &str) -> std::result::Result<LonLat, String> {
    if !lon.is_finite() || !lat.is_finite() || !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
        return Err(format!("{what}: longitude must be -180..180 and latitude -90..90, got [{lon}, {lat}]"));
    }
    Ok((lon, lat))
}

/// Accepts `"Cairo"`, `"القاهرة"`, `{"place": "Cairo"}` or
/// `{"name": "…", "lon": …, "lat": …}` (user-entered coordinates, validated,
/// never invented).
fn resolve_pin(value: &Value, rtl: bool, what: &str) -> std::result::Result<Pin, String> {
    if let Some(name) = value.as_str() {
        return gazetteer_pin(name, rtl, what);
    }
    let obj = value.as_object().ok_or_else(|| format!("{what} must be a place name or an object"))?;
    if let Some(place) = obj.get("place").and_then(Value::as_str) {
        return gazetteer_pin(place, rtl, what);
    }
    let name = obj.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let lon = obj.get("lon").and_then(Value::as_f64);
    let lat = obj.get("lat").and_then(Value::as_f64);
    match (name, lon, lat) {
        (Some(name), Some(lon), Some(lat)) => Ok(Pin { label: name.to_string(), lonlat: validate_lonlat(lon, lat, what)?, source: "user".into() }),
        _ => Err(format!("{what} needs either a gazetteer place name or name + lon + lat")),
    }
}

fn gazetteer_pin(name: &str, rtl: bool, what: &str) -> std::result::Result<Pin, String> {
    let place = find_place(name)
        .ok_or_else(|| format!("{what}: \"{name}\" is not in the built-in gazetteer; use a listed Arab capital/major city or pass name + lon + lat"))?;
    Ok(Pin { label: if rtl { place.name_ar.to_string() } else { place.name.to_string() }, lonlat: place.lonlat, source: "gazetteer".into() })
}

/// Great-circle distance in kilometres (mean Earth radius), for reporting the
/// schematic route length. It is a computed straight-line distance, never a
/// road or flight path.
pub(crate) fn haversine_km(a: LonLat, b: LonLat) -> f64 {
    let (lat1, lat2) = (a.1.to_radians(), b.1.to_radians());
    let dlat = lat2 - lat1;
    let dlon = (b.0 - a.0).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6371.0088 * h.sqrt().asin()
}

/// Samples the great circle between two points (slerp), so the drawn route
/// follows the shortest path on the sphere before Mercator projection.
fn great_circle(a: LonLat, b: LonLat, steps: usize) -> Vec<LonLat> {
    let to_vec = |(lon, lat): LonLat| {
        let (lon, lat) = (lon.to_radians(), lat.to_radians());
        (lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin())
    };
    let (va, vb) = (to_vec(a), to_vec(b));
    let dot = (va.0 * vb.0 + va.1 * vb.1 + va.2 * vb.2).clamp(-1.0, 1.0);
    let angle = dot.acos();
    if angle < 1e-9 {
        return vec![a, b];
    }
    (0..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64;
            let (sa, sb) = (((1.0 - t) * angle).sin() / angle.sin(), (t * angle).sin() / angle.sin());
            let v = (va.0 * sa + vb.0 * sb, va.1 * sa + vb.1 * sb, va.2 * sa + vb.2 * sb);
            (v.1.atan2(v.0).to_degrees(), v.2.asin().to_degrees())
        })
        .collect()
}

// ---------- spec ----------

#[derive(Clone, Copy, Debug)]
struct Palette {
    bg: u32,
    ocean: u32,
    land: u32,
    border: u32,
    highlight: u32,
    label: u32,
    title: u32,
    note: u32,
    graticule: u32,
}

fn palette(style: &str) -> Option<Palette> {
    Some(match style {
        "dark" => Palette {
            bg: 0x07101f,
            ocean: 0x0d1b2e,
            land: 0x33415e,
            border: 0x8fa3c7,
            highlight: GOLD,
            label: CREAM,
            title: CREAM,
            note: 0xd8d2c0,
            graticule: 0x2a3d5c,
        },
        "parchment" => Palette {
            bg: 0xe8dcc0,
            ocean: 0xc8d8d2,
            land: 0xd9c49a,
            border: 0x8a6d3b,
            highlight: 0xb8860b,
            label: 0x3b2f1d,
            title: 0x3b2f1d,
            note: 0x5c4a2d,
            graticule: 0xa8b8ae,
        },
        "minimal" => Palette {
            bg: 0xf4f6f8,
            ocean: 0xdbeafe,
            land: 0xcbd5e1,
            border: 0x64748b,
            highlight: GOLD,
            label: 0x1e293b,
            title: 0x1e293b,
            note: 0x475569,
            graticule: 0xb6c6dd,
        },
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct Spec {
    pub region: String,
    pub bbox: BBox,
    pub title: String,
    pub rtl: bool,
    pub highlight: Vec<String>, // country codes
    pub labels: bool,
    pub label_countries: Vec<String>,
    pub pins: Vec<Pin>,
    pub route: Option<Vec<Pin>>, // from, via…, to
    pub style: String,
    pub palette: Palette,
    pub font: String,
    pub seconds: f64,
    pub animate: f64,
    pub zoom_to: String, // none | highlight | route | pins
    pub zoom_scale: Option<f64>,
    pub modern_note: bool,
}

fn bad_input(msg: impl Into<String>) -> crate::EngineError {
    bad("graphics.map", msg)
}

fn parse_hex(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        u32::from_str_radix(h, 16).ok()
    } else {
        None
    }
}

fn color_p(p: &Value, key: &str) -> Result<Option<u32>> {
    match str_p(p, key) {
        None => Ok(None),
        Some(s) => parse_hex(s).map(Some).ok_or_else(|| bad_input(format!("`{key}` must be a #rrggbb colour, got \"{s}\""))),
    }
}

fn country_codes(p: &Value, key: &str, list: &[Country]) -> Result<Vec<String>> {
    let mut queries: Vec<String> = Vec::new();
    match p.get(key) {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if !s.trim().is_empty() => queries.push(s.clone()),
        Some(Value::Array(arr)) => {
            for v in arr {
                let s = v.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| bad_input(format!("`{key}` entries must be country codes or names")))?;
                queries.push(s.to_string());
            }
        }
        _ => return Err(bad_input(format!("`{key}` must be a country code/name or an array of them"))),
    }
    let mut codes = Vec::new();
    for q in queries {
        let country = find_country(list, &q)
            .ok_or_else(|| bad_input(format!("unknown country \"{q}\" in `{key}` (use a Natural Earth code, English name or Arabic name)")))?;
        if !codes.contains(&country.code) {
            codes.push(country.code.clone());
        }
    }
    Ok(codes)
}

pub(crate) fn parse_spec(p: &Value) -> Result<Spec> {
    let list = countries().map_err(bad_input)?;
    let rtl = bool_p(p, "rtl").unwrap_or(true);
    let region = str_p(p, "region").unwrap_or("egypt").to_string();
    let bbox = match p.get("bbox") {
        Some(Value::Array(arr)) if arr.len() == 4 => {
            let nums: Vec<f64> = arr.iter().filter_map(Value::as_f64).collect();
            if nums.len() != 4 {
                return Err(bad_input("`bbox` must be [west, south, east, north] numbers"));
            }
            BBox { west: nums[0], south: nums[1], east: nums[2], north: nums[3] }.validate().map_err(bad_input)?
        }
        Some(_) => return Err(bad_input("`bbox` must be [west, south, east, north]")),
        None => region_bbox(&region)
            .ok_or_else(|| bad_input(format!("unknown `region` \"{region}\" (\"egypt\" | \"arab\" | \"middleEast\" | \"world\" | \"custom\" with `bbox`)")))?,
    };
    if region == "custom" && p.get("bbox").is_none() {
        return Err(bad_input("region \"custom\" needs `bbox`: [west, south, east, north]"));
    }
    if region_bbox(&region).is_none() && region != "custom" {
        return Err(bad_input(format!("unknown `region` \"{region}\" (\"egypt\" | \"arab\" | \"middleEast\" | \"world\" | \"custom\")")));
    }
    let highlight = country_codes(p, "highlight", list)?;
    let label_countries = country_codes(p, "labelCountries", list)?;
    let mut pins = Vec::new();
    if let Some(arr) = p.get("pins") {
        let arr = arr.as_array().ok_or_else(|| bad_input("`pins` must be an array"))?;
        if arr.len() > 12 {
            return Err(bad_input(format!("at most 12 pins, got {}", arr.len())));
        }
        for (i, v) in arr.iter().enumerate() {
            pins.push(resolve_pin(v, rtl, &format!("pins[{}]", i)).map_err(bad_input)?);
        }
    }
    let route = match p.get("route") {
        None | Some(Value::Null) => None,
        Some(obj) => {
            let from = obj.get("from").ok_or_else(|| bad_input("`route` needs `from` and `to`"))?;
            let to = obj.get("to").ok_or_else(|| bad_input("`route` needs `from` and `to`"))?;
            let mut points = vec![resolve_pin(from, rtl, "route.from").map_err(bad_input)?];
            if let Some(via) = obj.get("via") {
                let via = via.as_array().ok_or_else(|| bad_input("`route.via` must be an array"))?;
                if via.len() > 6 {
                    return Err(bad_input("at most 6 route via points"));
                }
                for (i, v) in via.iter().enumerate() {
                    points.push(resolve_pin(v, rtl, &format!("route.via[{i}]")).map_err(bad_input)?);
                }
            }
            points.push(resolve_pin(to, rtl, "route.to").map_err(bad_input)?);
            if points.windows(2).any(|w| haversine_km(w[0].lonlat, w[1].lonlat) < 1.0) {
                return Err(bad_input("route points must be at least 1 km apart"));
            }
            Some(points)
        }
    };
    for code in &highlight {
        let country = list.iter().find(|c| &c.code == code).unwrap();
        if !country.bbox().intersects(&bbox) {
            return Err(bad_input(format!("highlighted country {code} is outside the framed region; widen `bbox` or choose another region")));
        }
    }
    for pin in pins.iter().chain(route.iter().flatten()) {
        if !bbox.contains(pin.lonlat) {
            return Err(bad_input(format!(
                "place \"{}\" ({}, {}) is outside the framed region; widen `bbox` or choose another region",
                pin.label, pin.lonlat.0, pin.lonlat.1
            )));
        }
    }
    let style = str_p(p, "style").unwrap_or("dark").to_string();
    let mut palette = palette(&style).ok_or_else(|| bad_input(format!("unknown `style` \"{style}\" (\"dark\" | \"parchment\" | \"minimal\")")))?;
    if let Some(c) = color_p(p, "accent")? {
        palette.highlight = c;
    }
    if let Some(c) = color_p(p, "highlightColor")? {
        palette.highlight = c;
    }
    if let Some(c) = color_p(p, "landColor")? {
        palette.land = c;
    }
    if let Some(c) = color_p(p, "waterColor")? {
        palette.ocean = c;
    }
    let animate = f64_p(p, "animateSeconds").filter(|v| v.is_finite()).unwrap_or(2.2).clamp(0.4, 12.0);
    let seconds = f64_p(p, "seconds").filter(|v| v.is_finite()).unwrap_or(8.0).clamp(animate + 2.0, 60.0);
    let zoom_to = match (bool_p(p, "zoom"), str_p(p, "zoomTo")) {
        (Some(false), _) => "none".to_string(),
        (_, Some(z)) => {
            if !["none", "highlight", "route", "pins"].contains(&z) {
                return Err(bad_input("`zoomTo` must be \"none\" | \"highlight\" | \"route\" | \"pins\""));
            }
            z.to_string()
        }
        _ if !highlight.is_empty() => "highlight".to_string(),
        _ if route.is_some() => "route".to_string(),
        _ if !pins.is_empty() => "pins".to_string(),
        _ => "none".to_string(),
    };
    let zoom_scale = match f64_p(p, "zoomScale") {
        None => None,
        Some(v) if v.is_finite() && (1.0..=4.0).contains(&v) => Some(v),
        Some(_) => return Err(bad_input("`zoomScale` must be between 1 and 4")),
    };
    let title = str_p(p, "title").map(str::to_string).unwrap_or_else(|| {
        highlight
            .first()
            .and_then(|code| list.iter().find(|c| &c.code == code))
            .map(|c| if rtl && !c.name_ar.is_empty() { c.name_ar.clone() } else { c.name.clone() })
            .unwrap_or_else(|| if rtl { "خريطة".into() } else { "Map".into() })
    });
    Ok(Spec {
        region,
        bbox,
        title,
        rtl,
        highlight,
        labels: bool_p(p, "labels").unwrap_or(true),
        label_countries,
        pins,
        route,
        style,
        palette,
        font: str_p(p, "font").map(str::to_string).unwrap_or_else(|| if rtl { ARABIC_FONT.into() } else { "Inter".into() }),
        seconds,
        animate,
        zoom_to,
        zoom_scale,
        modern_note: bool_p(p, "modernBordersNote").unwrap_or(true),
    })
}

// ---------- layer building ----------

fn set(e: &mut EffectInstance, id: &str, v: ParamValue) {
    e.params.insert(id.to_string(), Param::new(v));
}

fn rgb(hex: u32) -> ParamValue {
    let c = |s: u32| ((hex >> s) & 0xff) as f32 / 255.0;
    ParamValue::Color([c(16), c(8), c(0), 1.0])
}

fn anim(e: &mut EffectInstance, param: &str, keys: &[(f64, ParamValue, Interpolation)]) {
    let settled = keys.last().map(|k| k.1.clone()).unwrap_or(ParamValue::Float(0.0));
    let mut p = Param::new(settled);
    for (sec, v, interp) in keys {
        let mut k = Keyframe::new(Tick((sec * TICKS_PER_SECOND as f64).round() as i64), v.clone());
        k.interp = *interp;
        p.keyframes.push(k);
    }
    e.params.insert(param.to_string(), p);
}

struct Builder {
    uid: u64,
    font: String,
}

impl Builder {
    fn next_uid(&mut self) -> u64 {
        self.uid += 1;
        self.uid
    }
    fn text(&mut self, name: &str, s: &str, pos: Pt, size: f64, style: &str, align: u32, color: u32) -> EffectInstance {
        let uid = self.next_uid();
        let mut e = new_text_layer(s, Vec2::new(pos.0, pos.1), size);
        set(&mut e, "name", ParamValue::Text(name.into()));
        set(&mut e, "font", ParamValue::Text(self.font.clone()));
        set(&mut e, "font_style", ParamValue::Text(style.into()));
        set(&mut e, "align", ParamValue::Choice(align));
        set(&mut e, "fill_color", rgb(color));
        e.layer = Some(Box::new(LayerExtra { uid, ..Default::default() }));
        e
    }
    fn shape(&mut self, name: &str, kind: u32, pos: Pt, size: Pt, color: u32) -> EffectInstance {
        let uid = self.next_uid();
        let mut e = new_shape_layer(kind, Vec2::new(pos.0, pos.1), Vec2::new(size.0, size.1), vec![]);
        set(&mut e, "name", ParamValue::Text(name.into()));
        set(&mut e, "fill_color", rgb(color));
        e.layer = Some(Box::new(LayerExtra { uid, ..Default::default() }));
        e
    }
    fn path(&mut self, name: &str, pos: Pt, points: &[Pt], breaks: &[usize], closed: bool, color: u32) -> EffectInstance {
        let uid = self.next_uid();
        let pts: Vec<[f32; 2]> = points.iter().map(|p| [p.0 as f32, p.1 as f32]).collect();
        let mut e = new_shape_layer(3, Vec2::new(pos.0, pos.1), Vec2::new(0.0, 0.0), pts);
        set(&mut e, "name", ParamValue::Text(name.into()));
        set(&mut e, "fill_color", rgb(color));
        set(&mut e, "path_closed", ParamValue::Bool(closed));
        set(&mut e, "path_breaks", ParamValue::Text(breaks.iter().map(usize::to_string).collect::<Vec<_>>().join(",")));
        e.layer = Some(Box::new(LayerExtra { uid, ..Default::default() }));
        e
    }
}

fn shadow(e: &mut EffectInstance) {
    set(e, "shadow", ParamValue::Bool(true));
    set(e, "shadow_distance", ParamValue::Float(3.0));
    set(e, "shadow_blur", ParamValue::Float(14.0));
    set(e, "shadow_opacity", ParamValue::Float(65.0));
}

fn pill(e: &mut EffectInstance, color: u32, size: f64) {
    set(e, "background", ParamValue::Bool(true));
    set(e, "background_color", rgb(color));
    set(e, "background_opacity", ParamValue::Float(58.0));
    set(e, "background_size", ParamValue::Float(size));
    set(e, "background_radius", ParamValue::Float(size * 1.6));
}

/// A layer that moves with the map camera. Position/scale/opacity keyframes
/// are baked from the camera transform at the end of the build, so the result
/// is ordinary editable keyframes (no group/parent transform exists).
struct MapLayer {
    layer: EffectInstance,
    pos: Pt,
    scale: f64, // percent
    fade_delay: f64,
    fade_peak: f64,
    pop: Option<f64>, // pop-in start time
}

pub(crate) struct Built {
    pub name: String,
    pub layers: Vec<EffectInstance>,
    pub intro: f64,
    pub outro: f64,
    pub countries_drawn: usize,
    pub labels: Vec<String>,
    pub route_km: Option<f64>,
    pub zoom_scale: f64,
}

fn route_screen_points(route: &[Pin], vp: &Viewport) -> Vec<Pt> {
    let mut out: Vec<Pt> = Vec::new();
    for pair in route.windows(2) {
        let km = haversine_km(pair[0].lonlat, pair[1].lonlat);
        let steps = ((km / 220.0).ceil() as usize).clamp(8, 72);
        for ll in great_circle(pair[0].lonlat, pair[1].lonlat, steps) {
            let p = vp.project(ll);
            if out.last().is_none_or(|last: &Pt| (last.0 - p.0).hypot(last.1 - p.1) > 0.5) {
                out.push(p);
            }
        }
    }
    out
}

/// Prefix of a polyline covering `frac` of its length (route draw-on steps).
fn polyline_prefix(points: &[Pt], frac: f64) -> Vec<Pt> {
    if points.len() < 2 || frac <= 0.0 {
        return points.iter().take(2).copied().collect();
    }
    let total: f64 = points.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
    let target = total * frac.clamp(0.0, 1.0);
    let mut out = vec![points[0]];
    let mut covered = 0.0;
    for w in points.windows(2) {
        let seg = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if covered + seg >= target {
            out.push(lerp_at(w[0], w[1], if seg > 0.0 { (target - covered) / seg } else { 0.0 }));
            return out;
        }
        covered += seg;
        out.push(w[1]);
    }
    out
}

pub(crate) fn build(spec: &Spec, canvas: (u32, u32)) -> std::result::Result<Built, String> {
    let list = countries()?;
    let (w, h) = (canvas.0 as f64, canvas.1 as f64);
    let portrait = h > w;
    let s = if portrait { w / 1080.0 } else { (w / 1920.0).min(h / 1080.0) };
    let margin = w * 0.06;
    let rect = if portrait { (w * 0.05, h * 0.15, w * 0.9, h * 0.56) } else { (w * 0.06, h * 0.17, w * 0.88, h * 0.66) };
    let vp = Viewport::fit(rect, spec.bbox);
    let centre = vp.centre();
    let pal = spec.palette;
    let dur = spec.seconds;
    let outro = 0.5;

    // Camera target.
    let target_bbox: Option<BBox> = match spec.zoom_to.as_str() {
        "highlight" => {
            spec.highlight.iter().filter_map(|code| list.iter().find(|c| &c.code == code)).map(|c| c.bbox().intersection(spec.bbox)).reduce(|a, b| a.union(b))
        }
        "route" => spec.route.as_ref().map(|r| points_bbox(r.iter().map(|p| p.lonlat))),
        "pins" => (!spec.pins.is_empty()).then(|| points_bbox(spec.pins.iter().map(|p| p.lonlat))),
        _ => None,
    };
    let (zoom_k, zoom_centre) = match target_bbox {
        Some(tb) => {
            let tb = tb.padded(0.12);
            let target_vp = Viewport::fit(rect, tb);
            let auto = (target_vp.scale / vp.scale).clamp(1.0, 3.5);
            let k = spec.zoom_scale.unwrap_or(auto).clamp(1.0, 4.0);
            let (mx, my) = ((mercator((tb.west, 0.0)).0 + mercator((tb.east, 0.0)).0) / 2.0, (mercator((0.0, tb.south)).1 + mercator((0.0, tb.north)).1) / 2.0);
            (if k < 1.05 { 1.0 } else { k }, vp.project(mercator_inverse((mx, my))))
        }
        None => (1.0, centre),
    };
    let cam_start = 0.65;
    let cam_end = cam_start + spec.animate * 0.55;
    let transform = |p: Pt| (centre.0 + zoom_k * (p.0 - zoom_centre.0), centre.1 + zoom_k * (p.1 - zoom_centre.1));
    let route_start = cam_end + 0.15;
    let route_end = route_start + spec.animate * 0.7;

    let mut b = Builder { uid: 0, font: spec.font.clone() };
    let mut fixed: Vec<EffectInstance> = Vec::new();
    let mut map_layers: Vec<MapLayer> = Vec::new();
    let fade_fixed = |e: &mut EffectInstance, delay: f64, peak: f64| {
        anim(
            e,
            "opacity",
            &[
                (delay, ParamValue::Float(0.0), Interpolation::EaseOut),
                (delay + 0.6, ParamValue::Float(peak), Interpolation::Linear),
                (dur - outro, ParamValue::Float(peak), Interpolation::EaseIn),
                (dur, ParamValue::Float(0.0), Interpolation::Linear),
            ],
        );
    };

    // Background + ocean card (fixed; the camera moves only map content).
    let mut bg = b.shape("Map Background", 0, (w / 2.0, h / 2.0), (w, h), pal.bg);
    fade_fixed(&mut bg, 0.0, 100.0);
    fixed.push(bg);
    let mut ocean = b.shape("Ocean", 0, centre, (rect.2, rect.3), pal.ocean);
    set(&mut ocean, "corner_radius", ParamValue::Float(24.0 * s));
    set(&mut ocean, "stroke", ParamValue::Bool(true));
    set(&mut ocean, "stroke_color", rgb(pal.border));
    set(&mut ocean, "stroke_width", ParamValue::Float(2.5 * s));
    fade_fixed(&mut ocean, 0.05, 100.0);
    fixed.push(ocean);

    // Graticule.
    {
        let span = (spec.bbox.east - spec.bbox.west).max(spec.bbox.north - spec.bbox.south);
        let step = if span <= 25.0 {
            5.0
        } else if span <= 90.0 {
            10.0
        } else {
            20.0
        };
        let mut points: Vec<Pt> = Vec::new();
        let mut breaks: Vec<usize> = Vec::new();
        let mut lon = (spec.bbox.west / step).ceil() * step;
        while lon < spec.bbox.east {
            if !points.is_empty() {
                breaks.push(points.len());
            }
            for i in 0..=16 {
                let lat = spec.bbox.south + (spec.bbox.north - spec.bbox.south) * i as f64 / 16.0;
                let p = vp.project((lon, lat));
                points.push((p.0 - centre.0, p.1 - centre.1));
            }
            lon += step;
        }
        let mut lat = (spec.bbox.south / step).ceil() * step;
        while lat < spec.bbox.north {
            if !points.is_empty() {
                breaks.push(points.len());
            }
            for i in 0..=16 {
                let lon = spec.bbox.west + (spec.bbox.east - spec.bbox.west) * i as f64 / 16.0;
                let p = vp.project((lon, lat));
                points.push((p.0 - centre.0, p.1 - centre.1));
            }
            lat += step;
        }
        let mut g = b.path("Graticule", centre, &points, &breaks, false, pal.graticule);
        set(&mut g, "fill", ParamValue::Bool(false));
        set(&mut g, "stroke", ParamValue::Bool(true));
        set(&mut g, "stroke_color", rgb(pal.graticule));
        set(&mut g, "stroke_width", ParamValue::Float(1.5 * s));
        set(&mut g, "stroke_type", ParamValue::Choice(1)); // centre
        set(&mut g, "stroke_dash", ParamValue::Float(7.0 * s));
        set(&mut g, "stroke_gap", ParamValue::Float(9.0 * s));
        map_layers.push(MapLayer { layer: g, pos: centre, scale: 100.0, fade_delay: 0.15, fade_peak: 70.0, pop: None });
    }

    // Countries: one combined dim layer + one gold highlight layer.
    let visible: Vec<&Country> = list.iter().filter(|c| c.bbox().intersects(&spec.bbox)).collect();
    let mut countries_drawn = 0usize;
    for highlighted in [false, true] {
        let mut points: Vec<Pt> = Vec::new();
        let mut breaks: Vec<usize> = Vec::new();
        for country in &visible {
            if spec.highlight.contains(&country.code) != highlighted {
                continue;
            }
            let (pts, br) = country_subpaths(country, &vp, centre);
            if pts.is_empty() {
                continue;
            }
            if !points.is_empty() {
                breaks.push(points.len());
            }
            breaks.extend(br.iter().map(|i| i + points.len()));
            points.extend(pts);
            if !highlighted {
                countries_drawn += 1;
            }
        }
        if points.is_empty() {
            continue;
        }
        let (name, fill) = if highlighted { (format!("Highlight: {}", spec.highlight.join(", ")), pal.highlight) } else { ("Countries".to_string(), pal.land) };
        let mut layer = b.path(&name, centre, &points, &breaks, true, fill);
        set(&mut layer, "stroke", ParamValue::Bool(true));
        set(&mut layer, "stroke_color", rgb(if highlighted { pal.label } else { pal.border }));
        set(&mut layer, "stroke_width", ParamValue::Float(if highlighted { 3.5 } else { 2.0 } * s));
        set(&mut layer, "stroke_type", ParamValue::Choice(1)); // centre
        map_layers.push(MapLayer {
            layer,
            pos: centre,
            scale: 100.0,
            fade_delay: if highlighted { 0.35 } else { 0.2 },
            fade_peak: if highlighted { 100.0 } else { 92.0 },
            pop: None,
        });
    }
    countries_drawn += spec.highlight.len();

    // Country labels at Natural Earth label points.
    let mut placed_labels: Vec<String> = Vec::new();
    if spec.labels {
        let mut candidates: Vec<(&Country, f64, bool)> = Vec::new(); // country, screen area, forced
        for country in &visible {
            if !spec.bbox.contains(country.label) {
                continue;
            }
            let forced = spec.highlight.contains(&country.code) || spec.label_countries.contains(&country.code);
            let bb = country.bbox();
            let p0 = vp.project((bb.west.max(spec.bbox.west), bb.north.min(spec.bbox.north)));
            let p1 = vp.project((bb.east.min(spec.bbox.east), bb.south.max(spec.bbox.south)));
            let (bw, bh) = ((p1.0 - p0.0).abs(), (p1.1 - p0.1).abs());
            if forced || (bw >= 120.0 * s && bh >= 55.0 * s) {
                candidates.push((country, bw * bh, forced));
            }
        }
        candidates.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.total_cmp(&a.1)));
        candidates.truncate(18);
        for (country, _area, forced) in candidates {
            let pos = vp.project(country.label);
            let final_pos = transform(pos);
            if final_pos.0 < rect.0 + 16.0 || final_pos.0 > rect.0 + rect.2 - 16.0 || final_pos.1 < rect.1 + 16.0 || final_pos.1 > rect.1 + rect.3 - 16.0 {
                continue;
            }
            let text = if spec.rtl && !country.name_ar.is_empty() { country.name_ar.clone() } else { country.name.clone() };
            let size = if spec.highlight.contains(&country.code) { 46.0 } else { 34.0 } * s;
            let mut t = b.text(&format!("Label: {}", country.code), &text, pos, size, if forced { "Bold" } else { "SemiBold" }, 1, pal.label);
            pill(&mut t, pal.ocean, 9.0 * s);
            placed_labels.push(text);
            map_layers.push(MapLayer { layer: t, pos, scale: 100.0 / zoom_k.sqrt(), fade_delay: cam_end - 0.2, fade_peak: 100.0, pop: None });
        }
    }

    // Route (schematic great-circle connector, draw-on).
    let mut route_km = None;
    if let Some(route) = &spec.route {
        route_km = Some(route.windows(2).map(|w| haversine_km(w[0].lonlat, w[1].lonlat)).sum());
        let screen = route_screen_points(route, &vp);
        let local: Vec<Pt> = screen.iter().map(|p| (p.0 - centre.0, p.1 - centre.1)).collect();
        for (name, color, width, dash, peak) in [("Route Halo", pal.label, 13.0 * s, 0.0, 80.0), ("Route", pal.highlight, 7.0 * s, 18.0 * s, 100.0)] {
            let mut layer = b.path(name, centre, &local, &[], false, color);
            set(&mut layer, "fill", ParamValue::Bool(false));
            set(&mut layer, "stroke", ParamValue::Bool(true));
            set(&mut layer, "stroke_color", rgb(color));
            set(&mut layer, "stroke_width", ParamValue::Float(width));
            set(&mut layer, "stroke_type", ParamValue::Choice(1)); // centre
            if dash > 0.0 {
                set(&mut layer, "stroke_dash", ParamValue::Float(dash));
                set(&mut layer, "stroke_gap", ParamValue::Float(12.0 * s));
                anim(
                    &mut layer,
                    "stroke_offset",
                    &[
                        (route_end, ParamValue::Float(0.0), Interpolation::Linear),
                        ((dur - outro).max(route_end + 0.1), ParamValue::Float(-180.0 * s), Interpolation::Linear),
                    ],
                );
            }
            let steps = 28;
            let keys: Vec<(f64, ParamValue, Interpolation)> = (0..=steps)
                .map(|i| {
                    let frac = i as f64 / steps as f64;
                    let pts = polyline_prefix(&local, frac);
                    (
                        route_start + (route_end - route_start) * frac,
                        ParamValue::Curve(pts.iter().map(|p| [p.0 as f32, p.1 as f32]).collect()),
                        Interpolation::Hold,
                    )
                })
                .collect();
            anim(&mut layer, "points", &keys);
            map_layers.push(MapLayer { layer, pos: centre, scale: 100.0, fade_delay: route_start, fade_peak: peak, pop: None });
        }
        // Travelling dot.
        let start = screen.first().copied().unwrap_or(centre);
        let mut dot = b.shape("Route Dot", 1, start, (22.0 * s, 22.0 * s), pal.highlight);
        set(&mut dot, "stroke", ParamValue::Bool(true));
        set(&mut dot, "stroke_color", rgb(pal.label));
        set(&mut dot, "stroke_width", ParamValue::Float(4.0 * s));
        shadow(&mut dot);
        let samples = 24;
        let mut keys: Vec<(f64, ParamValue, Interpolation)> =
            vec![(0.0, ParamValue::Vec2(Vec2::new(transform(start).0, transform(start).1)), Interpolation::Linear)];
        for i in 0..=samples {
            let frac = i as f64 / samples as f64;
            let p = *polyline_prefix(&screen, frac).last().unwrap_or(&start);
            let tp = transform(p);
            keys.push((route_start + (route_end - route_start) * frac, ParamValue::Vec2(Vec2::new(tp.0, tp.1)), Interpolation::Linear));
        }
        let end_pos = transform(*screen.last().unwrap_or(&start));
        keys.push((dur - outro, ParamValue::Vec2(Vec2::new(end_pos.0, end_pos.1)), Interpolation::Linear));
        anim(&mut dot, "position", &keys);
        anim(
            &mut dot,
            "opacity",
            &[
                (route_start, ParamValue::Float(0.0), Interpolation::EaseOut),
                (route_start + 0.25, ParamValue::Float(100.0), Interpolation::Linear),
                (route_end + 0.35, ParamValue::Float(100.0), Interpolation::EaseIn),
                (route_end + 0.7, ParamValue::Float(0.0), Interpolation::Linear),
            ],
        );
        // Dot position already carries the camera transform; only scale/fade
        // would double-apply, so it joins the fixed layers.
        fixed.push(dot);
    }

    // Pins (route endpoints included, deduplicated).
    let mut all_pins: Vec<(Pin, f64)> = spec.pins.iter().enumerate().map(|(i, p)| (p.clone(), cam_end + 0.2 + i as f64 * 0.18)).collect();
    if let Some(route) = &spec.route {
        for (pin, when) in [(route.first().unwrap(), route_start), (route.last().unwrap(), route_end)] {
            if !all_pins.iter().any(|(p, _)| p.label == pin.label && (p.lonlat.0 - pin.lonlat.0).abs() < 1e-9 && (p.lonlat.1 - pin.lonlat.1).abs() < 1e-9) {
                all_pins.push((pin.clone(), when));
            }
        }
    }
    for (pin, delay) in &all_pins {
        let pos = vp.project(pin.lonlat);
        // Teardrop glyph: tip at the place point, head above it.
        let r = 19.0 * s;
        let head = (0.0, -38.0 * s);
        let mut glyph: Vec<Pt> = Vec::new();
        for i in 0..=20 {
            let a = std::f64::consts::PI * (0.78 + 1.44 * i as f64 / 20.0);
            glyph.push((head.0 + r * a.cos(), head.1 + r * a.sin()));
        }
        glyph.push((0.0, 0.0));
        let mut pin_layer = b.path(&format!("Pin: {}", pin.label), pos, &glyph, &[], true, pal.highlight);
        set(&mut pin_layer, "stroke", ParamValue::Bool(true));
        set(&mut pin_layer, "stroke_color", rgb(pal.label));
        set(&mut pin_layer, "stroke_width", ParamValue::Float(3.0 * s));
        set(&mut pin_layer, "stroke_type", ParamValue::Choice(1));
        shadow(&mut pin_layer);
        map_layers.push(MapLayer { layer: pin_layer, pos, scale: 100.0 / zoom_k.sqrt(), fade_delay: *delay, fade_peak: 100.0, pop: Some(*delay) });
        let dot_pos = (pos.0, pos.1 - 38.0 * s);
        let dot = b.shape(&format!("Pin Dot: {}", pin.label), 1, dot_pos, (15.0 * s, 15.0 * s), pal.label);
        map_layers.push(MapLayer { layer: dot, pos: dot_pos, scale: 100.0 / zoom_k.sqrt(), fade_delay: *delay, fade_peak: 100.0, pop: Some(*delay) });
        // RTL: label right-anchored to the left of the pin; flip near edges.
        let (label_pos, align) = if spec.rtl {
            if pos.0 < rect.0 + 210.0 * s {
                ((pos.0 + 26.0 * s, dot_pos.1 + 12.0 * s), 0)
            } else {
                ((pos.0 - 26.0 * s, dot_pos.1 + 12.0 * s), 2)
            }
        } else if pos.0 > rect.0 + rect.2 - 210.0 * s {
            ((pos.0 - 26.0 * s, dot_pos.1 + 12.0 * s), 2)
        } else {
            ((pos.0 + 26.0 * s, dot_pos.1 + 12.0 * s), 0)
        };
        let mut t = b.text(&format!("Pin Label: {}", pin.label), &pin.label, label_pos, 36.0 * s, "Bold", align, pal.label);
        pill(&mut t, pal.ocean, 9.0 * s);
        map_layers.push(MapLayer { layer: t, pos: label_pos, scale: 100.0 / zoom_k.sqrt(), fade_delay: *delay + 0.1, fade_peak: 100.0, pop: None });
    }

    // Bake camera + fade + pop keyframes into every map layer.
    let camera_k = |t: f64| {
        if t <= cam_start {
            1.0
        } else if t >= cam_end {
            zoom_k
        } else {
            let x = (t - cam_start) / (cam_end - cam_start);
            1.0 + (zoom_k - 1.0) * (x * x * (3.0 - 2.0 * x))
        }
    };
    for ml in &mut map_layers {
        let settled = transform(ml.pos);
        anim(
            &mut ml.layer,
            "position",
            &[
                (0.0, ParamValue::Vec2(Vec2::new(ml.pos.0, ml.pos.1)), Interpolation::Linear),
                (cam_start, ParamValue::Vec2(Vec2::new(ml.pos.0, ml.pos.1)), Interpolation::AutoBezier),
                (cam_end, ParamValue::Vec2(Vec2::new(settled.0, settled.1)), Interpolation::Linear),
                (dur - outro, ParamValue::Vec2(Vec2::new(settled.0, settled.1)), Interpolation::Linear),
            ],
        );
        let mut scale_keys: Vec<(f64, ParamValue, Interpolation)> = vec![
            (0.0, ParamValue::Float(ml.scale), Interpolation::Linear),
            (cam_start, ParamValue::Float(ml.scale), Interpolation::AutoBezier),
            (cam_end, ParamValue::Float(ml.scale * zoom_k), Interpolation::Linear),
        ];
        if let Some(pop) = ml.pop {
            scale_keys.push((pop, ParamValue::Float(ml.scale * camera_k(pop) * 0.15), Interpolation::EaseOut));
            scale_keys.push((pop + 0.2, ParamValue::Float(ml.scale * camera_k(pop + 0.2) * 1.18), Interpolation::AutoBezier));
            scale_keys.push((pop + 0.38, ParamValue::Float(ml.scale * camera_k(pop + 0.38)), Interpolation::Linear));
        }
        scale_keys.push((dur - outro, ParamValue::Float(ml.scale * zoom_k), Interpolation::Linear));
        scale_keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        scale_keys.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);
        anim(&mut ml.layer, "scale", &scale_keys);
        anim(
            &mut ml.layer,
            "opacity",
            &[
                (ml.fade_delay, ParamValue::Float(0.0), Interpolation::EaseOut),
                (ml.fade_delay + 0.55, ParamValue::Float(ml.fade_peak), Interpolation::Linear),
                (dur - outro, ParamValue::Float(ml.fade_peak), Interpolation::EaseIn),
                (dur, ParamValue::Float(0.0), Interpolation::Linear),
            ],
        );
    }

    // Title + modern-boundaries note (fixed, never zoomed).
    let mut tail: Vec<EffectInstance> = Vec::new();
    if !spec.title.trim().is_empty() {
        let (x, align) = if spec.rtl { (w - margin, 2) } else { (margin, 0) };
        let y = if portrait { h * 0.085 } else { h * 0.105 };
        let mut t = b.text("Title", &spec.title, (x, y), 62.0 * s, "Bold", align, pal.title);
        shadow(&mut t);
        fade_fixed(&mut t, 0.0, 100.0);
        tail.push(t);
        let rule_w = 180.0 * s;
        let rx = if spec.rtl { w - margin - rule_w / 2.0 } else { margin + rule_w / 2.0 };
        let mut rule = b.shape("Title Rule", 0, (rx, y + 54.0 * s), (rule_w, 5.0 * s), pal.highlight);
        fade_fixed(&mut rule, 0.15, 100.0);
        tail.push(rule);
    }
    if spec.modern_note {
        let (x, align) = if spec.rtl { (w - margin, 2) } else { (margin, 0) };
        let y = rect.1 + rect.3 + 52.0 * s;
        let note = if spec.rtl { MODERN_BORDERS_NOTE_AR } else { MODERN_BORDERS_NOTE_EN };
        let mut t = b.text("Modern Borders Note", note, (x, y), 30.0 * s, "Medium", align, pal.note);
        set(&mut t, "box_width", ParamValue::Float(w - margin * 2.0));
        fade_fixed(&mut t, 0.5, 100.0);
        tail.push(t);
    }

    // Paint order: fixed background/ocean, map layers, route dot, title/note.
    // The route dot was pushed to `fixed` after the ocean; keep it above pins
    // by moving it after the map layers.
    let dot = if fixed.len() > 2 { Some(fixed.remove(2)) } else { None };
    let mut layers = fixed;
    layers.extend(map_layers.into_iter().map(|ml| ml.layer));
    if let Some(dot) = dot {
        layers.push(dot);
    }
    layers.extend(tail);

    let intro = (cam_end.max(route_end) + 0.6).min(dur - outro - 0.1).max(0.5);
    Ok(Built {
        name: if spec.title.trim().is_empty() {
            if spec.rtl {
                "خريطة".into()
            } else {
                "Map".into()
            }
        } else {
            spec.title.clone()
        },
        layers,
        intro,
        outro,
        countries_drawn,
        labels: placed_labels,
        route_km,
        zoom_scale: zoom_k,
    })
}

fn points_bbox(points: impl Iterator<Item = LonLat>) -> BBox {
    let mut b = BBox { west: f64::INFINITY, south: f64::INFINITY, east: f64::NEG_INFINITY, north: f64::NEG_INFINITY };
    for (lon, lat) in points {
        b.west = b.west.min(lon);
        b.east = b.east.max(lon);
        b.south = b.south.min(lat);
        b.north = b.north.max(lat);
    }
    // A single point still needs an extent to zoom towards.
    if b.east - b.west < 2.0 {
        b.west -= 1.0;
        b.east += 1.0;
    }
    if b.north - b.south < 2.0 {
        b.south -= 1.0;
        b.north += 1.0;
    }
    b
}

impl BBox {
    fn intersection(self, other: BBox) -> BBox {
        BBox { west: self.west.max(other.west), south: self.south.max(other.south), east: self.east.min(other.east), north: self.north.min(other.north) }
    }
}

// ---------- command ----------

fn final_texts(layers: &[EffectInstance]) -> Vec<String> {
    layers
        .iter()
        .filter(|e| e.effect == filmcraft_project::graphic::TEXT_LAYER)
        .filter_map(|e| match e.params.get("text").map(|p| &p.value) {
            Some(ParamValue::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn report(spec: &Spec, built: &Built) -> Value {
    json!({
        "name": built.name,
        "layers": built.layers.len(),
        "region": spec.region,
        "bbox": [spec.bbox.west, spec.bbox.south, spec.bbox.east, spec.bbox.north],
        "projection": "Web Mercator",
        "countriesDrawn": built.countries_drawn,
        "highlight": spec.highlight,
        "labels": built.labels,
        "pins": spec.pins.iter().map(|p| json!({
            "label": p.label, "lon": p.lonlat.0, "lat": p.lonlat.1, "source": p.source,
        })).collect::<Vec<_>>(),
        "route": spec.route.as_ref().map(|r| json!({
            "points": r.iter().map(|p| json!({
                "label": p.label, "lon": p.lonlat.0, "lat": p.lonlat.1, "source": p.source,
            })).collect::<Vec<_>>(),
            "distanceKm": built.route_km.map(|km| (km * 10.0).round() / 10.0),
            "note": "schematic great-circle connector, not a road or flight path",
        })),
        "zoomTo": spec.zoom_to,
        "zoomScale": (built.zoom_scale * 100.0).round() / 100.0,
        "seconds": spec.seconds,
        "dataSource": "Natural Earth Admin 0 countries 1:50m v5.1.2 (public domain), simplified and embedded for offline use",
        "modernBordersWarning": if spec.rtl { MODERN_BORDERS_NOTE_AR } else { MODERN_BORDERS_NOTE_EN },
        "finalTexts": final_texts(&built.layers),
    })
}

fn map(s: &mut Session, p: &Value) -> Result<Value> {
    let spec = parse_spec(p)?;
    let (w, h) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).ok_or(crate::EngineError::NoSequence)?;
    let built = build(&spec, (w, h)).map_err(bad_input)?;
    if bool_p(p, "dryRun").unwrap_or(false) {
        let mut out = report(&spec, &built);
        out["dryRun"] = json!(true);
        return Ok(out);
    }
    let before = s.history.undo.len();
    let dur = Tick::from_seconds_f64(spec.seconds);
    let name = built.name.clone();
    let mut out = report(&spec, &built);
    let clip = place_video_clip(s, "graphics.map", &name, p, "Add Map", built.layers, move |pr, (w, h, rate)| {
        let src = graphic_source(pr, w, h, rate);
        (src, rate.snap_nearest(dur))
    })?;
    let meta = GraphicMeta {
        intro: Tick::from_seconds_f64(built.intro.min(spec.seconds - 0.6)),
        outro: Tick::from_seconds_f64(built.outro),
        design_duration: dur,
        ..Default::default()
    };
    s.edit_sequence("Add Map", move |q, _, _| {
        let (_, it) = q.find_item_mut(clip).ok_or(filmcraft_edit::EditError::NoItem(clip))?;
        it.graphic = Some(Box::new(meta));
        Ok(())
    })?;
    fold_undo(s, before, "Add Map");
    s.state.graphic_layers.clear();
    out["clip"] = json!(clip.0);
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "graphics.map",
        label: "Map…",
        menu: &["Graphics"],
        shortcut: None,
        params: r##"{"region":"egypt|arab|middleEast|world|custom"="egypt","bbox":[west,south,east,north]? (custom view; no antimeridian crossing),"title":str?,"rtl":bool=true (Arabic labels; map never mirrored),"highlight":str|[str]? (Natural Earth code or English or Arabic country name; drawn gold),"labels":bool=true,"labelCountries":[str]?,"pins":[str|{"place":str}|{"name":str,"lon":f64,"lat":f64}]? (gazetteer of Arab capitals/major cities with Natural Earth coordinates; or validated user coordinates),"route":{"from":pin,"to":pin,"via":[pin]?}? (schematic great-circle draw-on; not a road/flight path),"style":"dark|parchment|minimal"="dark","accent":"#rrggbb"?,"landColor":"#rrggbb"?,"waterColor":"#rrggbb"?,"font":str?,"seconds":f64=8,"animateSeconds":f64=2.2,"zoom":bool=true,"zoomTo":"none|highlight|route|pins"?,"zoomScale":1..4?,"modernBordersNote":bool=true (modern Natural Earth boundaries; never present as a historical map),"dryRun":bool? (build and report and place nothing),"time":ticks?,"track":index?}"##,
        enabled: has_seq,
        run: map,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

#[cfg(test)]
mod tests;
