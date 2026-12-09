use super::*;
use serde_json::json;

#[test]
fn mercator_round_trip_and_clamp() {
    let cairo = (31.248022, 30.051906);
    let back = mercator_inverse(mercator(cairo));
    assert!((back.0 - cairo.0).abs() < 1e-9 && (back.1 - cairo.1).abs() < 1e-9);
    // Latitude clamps at the Web Mercator limit instead of diverging.
    assert_eq!(mercator((0.0, 90.0)), mercator((0.0, MERCATOR_MAX_LAT)));
    // North is up, east is right.
    assert!(mercator((10.0, 0.0)).0 > mercator((0.0, 0.0)).0);
    assert!(mercator((0.0, 10.0)).1 > mercator((0.0, 0.0)).1);
}

#[test]
fn viewport_fit_preserves_aspect_and_inverts() {
    let bbox = region_bbox("egypt").unwrap();
    let vp = Viewport::fit((100.0, 50.0, 1600.0, 900.0), bbox);
    let cairo = (31.248022, 30.051906);
    let p = vp.project(cairo);
    assert!(p.0 > 100.0 && p.0 < 1700.0 && p.1 > 50.0 && p.1 < 950.0);
    let back = vp.unproject(p);
    assert!((back.0 - cairo.0).abs() < 1e-9 && (back.1 - cairo.1).abs() < 1e-9);
    // Bbox corners land inside the rect, centred on the spare axis.
    let nw = vp.project((bbox.west, bbox.north));
    let se = vp.project((bbox.east, bbox.south));
    assert!(nw.0 >= 99.9 && se.0 <= 1700.1 && nw.1 >= 49.9 && se.1 <= 950.1, "{nw:?} {se:?}");
    assert!(((nw.0 + se.0) / 2.0 - 900.0).abs() < 1.0);
}

const FIXTURE: &str = r#"{"type":"FeatureCollection","features":[
 {"type":"Feature","properties":{"ADM0_A3":"AAA","NAME":"Alphaland","NAME_AR":"ألفا","LABEL_X":5,"LABEL_Y":5,"CONTINENT":"Test","SUBREGION":"Test"},
  "geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]],[[3,3],[7,3],[7,7],[3,7],[3,3]]]}},
 {"type":"Feature","properties":{"ADM0_A3":"BBB","NAME":"Betaland","NAME_AR":"بيتا","LABEL_X":25,"LABEL_Y":5,"CONTINENT":"Test","SUBREGION":"Test"},
  "geometry":{"type":"MultiPolygon","coordinates":[[[[20,0],[30,0],[30,10],[20,10],[20,0]]],[[[40,0],[42,0],[42,2],[40,2],[40,0]]]]}}
]}"#;

#[test]
fn fixture_polygons_paths_and_holes() {
    let list = parse_countries(FIXTURE).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(find_country(&list, "aaa").unwrap().name, "Alphaland");
    assert_eq!(find_country(&list, "بيتا").unwrap().code, "BBB");
    let vp = Viewport::fit((0.0, 0.0, 1000.0, 500.0), BBox { west: -5.0, south: -5.0, east: 45.0, north: 15.0 });
    let (points, breaks) = country_subpaths(&list[0], &vp, vp.centre());
    // Outer ring + hole = two subpaths, opposite winding for the fill rule.
    assert_eq!(breaks.len(), 1);
    let outer = &points[..breaks[0]];
    let hole = &points[breaks[0]..];
    assert!(signed_area(outer) > 0.0, "outer ring positive in screen space");
    assert!(signed_area(hole) < 0.0, "hole opposite winding");
    let (points, breaks) = country_subpaths(&list[1], &vp, vp.centre());
    assert_eq!(breaks.len(), 1, "multi-polygon keeps both islands");
    assert!(points.len() >= 8);
}

#[test]
fn bad_geojson_is_refused() {
    assert!(parse_countries("not json").is_err());
    assert!(parse_countries(r#"{"type":"FeatureCollection","features":[]}"#).is_err());
    // Out-of-range coordinate.
    let bad = FIXTURE.replace("[10,10]", "[190,10]");
    assert!(parse_countries(&bad).is_err());
    // Unsupported geometry.
    let bad = FIXTURE.replace("\"Polygon\"", "\"Point\"");
    assert!(parse_countries(&bad).is_err());
}

#[test]
fn embedded_natural_earth_data() {
    let list = countries().unwrap();
    assert_eq!(list.len(), 242);
    let egypt = find_country(list, "EGY").unwrap();
    assert_eq!(egypt.name, "Egypt");
    assert_eq!(egypt.name_ar, "مصر");
    assert_eq!(find_country(list, "مصر").unwrap().code, "EGY");
    assert_eq!(find_country(list, "Saudi Arabia").unwrap().code, "SAU");
    assert!(find_country(list, "Atlantis").is_none());
}

#[test]
fn gazetteer_lookup_and_refusal() {
    let cairo = find_place("Cairo").unwrap();
    assert_eq!(cairo.lonlat, (31.248022, 30.051906));
    assert_eq!(find_place("القاهرة").unwrap().name, "Cairo");
    assert_eq!(find_place("riyadh").unwrap().name_ar, "الرياض");
    assert!(find_place("Atlantis").is_none());
    // Every gazetteer coordinate is a valid lon/lat.
    for place in GAZETTEER {
        assert!(validate_lonlat(place.lonlat.0, place.lonlat.1, place.name).is_ok());
    }
}

#[test]
fn spec_refuses_bad_input() {
    for p in [
        json!({"region": "moon"}),
        json!({"region": "custom"}),
        json!({"bbox": [40, 20, 30, 30]}),   // west > east
        json!({"bbox": [170, 0, -170, 20]}), // antimeridian
        json!({"highlight": "Atlantis"}),
        json!({"pins": ["Atlantis"]}),
        json!({"pins": [{"name": "x", "lon": 200, "lat": 0}]}),
        json!({"pins": [{"name": "x", "lon": 0, "lat": -95}]}),
        json!({"route": {"from": "Cairo", "to": "Cairo"}}),
        json!({"style": "neon"}),
        json!({"accent": "gold"}),
        json!({"zoomScale": 9}),
        json!({"region": "egypt", "highlight": "JPN"}),
        json!({"region": "egypt", "pins": ["Rabat"]}),
    ] {
        assert!(parse_spec(&p).is_err(), "should refuse {p}");
    }
}

#[test]
fn build_egypt_map_highlight_pins_route() {
    let spec = parse_spec(&json!({
        "region": "egypt", "highlight": "EGY", "title": "مصر",
        "pins": ["Cairo", "Alexandria"],
        "route": {"from": "Cairo", "to": "Alexandria"},
    }))
    .unwrap();
    let built = build(&spec, (1920, 1080)).unwrap();
    assert!(built.countries_drawn >= 5, "neighbours drawn dim: {}", built.countries_drawn);
    assert!(built.labels.iter().any(|l| l == "مصر"), "Arabic Egypt label: {:?}", built.labels);
    let names: Vec<String> = built
        .layers
        .iter()
        .filter_map(|e| match e.params.get("name").map(|p| &p.value) {
            Some(ParamValue::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert!(names.iter().any(|n| n == "Countries"));
    assert!(names.iter().any(|n| n == "Highlight: EGY"));
    assert!(names.iter().any(|n| n == "Pin: القاهرة"));
    assert!(names.iter().any(|n| n == "Route"));
    assert!(names.iter().any(|n| n == "Modern Borders Note"));
    // Cairo–Alexandria great-circle distance is about 180 km.
    let km = built.route_km.unwrap();
    assert!((160.0..200.0).contains(&km), "{km}");
    assert!(built.zoom_scale > 1.0, "camera zooms to Egypt");
    // Route draw-on: point counts grow monotonically and end complete.
    let route = built
        .layers
        .iter()
        .find(|e| {
            matches!(
        e.params.get("name").map(|p| &p.value), Some(ParamValue::Text(t)) if t == "Route")
        })
        .unwrap();
    let keys = &route.params["points"].keyframes;
    assert!(keys.len() > 10);
    let counts: Vec<usize> = keys
        .iter()
        .map(|k| match &k.value {
            ParamValue::Curve(pts) => pts.len(),
            _ => 0,
        })
        .collect();
    assert!(counts.windows(2).all(|w| w[1] >= w[0]), "{counts:?}");
    assert!(counts.last() > counts.first());
    // Open path, fill off, dashed centre stroke.
    assert_eq!(route.params["path_closed"].value, ParamValue::Bool(false));
    assert_eq!(route.params["fill"].value, ParamValue::Bool(false));
    // Highlight layer is gold; dim countries are not.
    let highlight = built
        .layers
        .iter()
        .find(|e| {
            matches!(
        e.params.get("name").map(|p| &p.value), Some(ParamValue::Text(t)) if t.starts_with("Highlight"))
        })
        .unwrap();
    assert_eq!(highlight.params["fill_color"].value, rgb(GOLD));
    let countries_layer = built
        .layers
        .iter()
        .find(|e| {
            matches!(
        e.params.get("name").map(|p| &p.value), Some(ParamValue::Text(t)) if t == "Countries")
        })
        .unwrap();
    assert_ne!(countries_layer.params["fill_color"].value, rgb(GOLD));
    // Modern-boundaries note is in the final texts.
    assert!(final_texts(&built.layers).iter().any(|t| t.contains("ليست خريطة تاريخية")));
}

#[test]
fn build_world_and_portrait() {
    let spec = parse_spec(&json!({"region": "world", "highlight": ["EGY", "SAU"], "zoom": false})).unwrap();
    let built = build(&spec, (1080, 1920)).unwrap();
    assert!(built.countries_drawn > 150, "{}", built.countries_drawn);
    assert_eq!(built.zoom_scale, 1.0);
    assert!(built.labels.len() <= 18);
}

#[test]
fn user_pin_coordinates_are_kept_verbatim() {
    let spec = parse_spec(&json!({"pins": [{"name": "موقع التصوير", "lon": 31.5, "lat": 30.25}]})).unwrap();
    assert_eq!(spec.pins[0].lonlat, (31.5, 30.25));
    assert_eq!(spec.pins[0].source, "user");
}

#[test]
fn dry_run_places_nothing_and_apply_is_one_undo() {
    use crate::media_test_util::tmp_dir;
    use crate::Session;
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.prefs_path = Some(tmp_dir("maps-undo").join("prefs.json"));
    s.execute("playhead.set", json!({"seconds": 600})).unwrap();
    let undo_before = s.history.undo.len();
    let preview = s
        .execute(
            "graphics.map",
            json!({
                "region": "arab", "highlight": "EGY",
                "route": {"from": "Cairo", "to": "Riyadh"}, "dryRun": true,
            }),
        )
        .unwrap();
    assert_eq!(preview["dryRun"], true);
    assert_eq!(preview["highlight"][0], "EGY");
    assert!(preview["modernBordersWarning"].as_str().unwrap().contains("ليست خريطة تاريخية"));
    assert_eq!(s.history.undo.len(), undo_before, "dryRun changes nothing");
    let applied = s
        .execute(
            "graphics.map",
            json!({
                "region": "arab", "highlight": "مصر", "pins": ["القاهرة"],
            }),
        )
        .unwrap();
    let clip = filmcraft_project::ClipId(applied["clip"].as_u64().unwrap());
    assert_eq!(s.history.undo.len(), undo_before + 1, "apply is one undo step");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(clip).is_none(), "one undo removes the whole map");
}
