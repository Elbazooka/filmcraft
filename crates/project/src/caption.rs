//! Caption tracks.
//!
//! Premiere keeps captions in their own track area above the video tracks. A [`CaptionTrack`] has a
//! format (Subtitle, CEA-608, CEA-708, Teletext), a track style (font, size, colour, background box,
//! position) and a list of [`Caption`] blocks with exact in/out times in sequence ticks. Captions on
//! one track never overlap (like track items); [`CaptionTrack::check`] verifies it.
//!
//! Caption text is kept as written (lines separated by `\n`, inline `<i>`/`<b>`/`<u>` tags and
//! WebVTT cue settings preserved) so files round-trip; renderers strip markup for display.

use filmcraft_time::{Tick, TimeRange};
use serde::{Deserialize, Serialize};

use crate::{ClipId, TrackId};

/// Caption stream format of a track (Premiere's "Caption Format" choices).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptionFormat {
    /// Open/sidecar subtitles (SRT, WebVTT).
    #[default]
    Subtitle,
    /// CEA-608 (line 21) closed captions.
    Cea608,
    /// CEA-708 (DTVCC) closed captions.
    Cea708,
    /// EBU Teletext subtitles.
    Teletext,
}

impl CaptionFormat {
    pub const ALL: [CaptionFormat; 4] = [CaptionFormat::Subtitle, CaptionFormat::Cea608, CaptionFormat::Cea708, CaptionFormat::Teletext];
    pub fn label(self) -> &'static str {
        match self {
            CaptionFormat::Subtitle => "Subtitle",
            CaptionFormat::Cea608 => "CEA-608",
            CaptionFormat::Cea708 => "CEA-708",
            CaptionFormat::Teletext => "Teletext",
        }
    }
    pub fn from_name(s: &str) -> Option<CaptionFormat> {
        let n = s.to_ascii_lowercase().replace(['-', ' ', '_'], "");
        Self::ALL.iter().copied().find(|f| f.label().to_ascii_lowercase().replace(['-', ' '], "") == n)
    }
    /// Characters per line limit used when wrapping (608 is fixed at 32 columns).
    pub fn max_columns(self) -> Option<usize> {
        match self {
            CaptionFormat::Cea608 => Some(32),
            CaptionFormat::Teletext => Some(40),
            CaptionFormat::Cea708 => Some(42),
            CaptionFormat::Subtitle => None,
        }
    }
}

/// Horizontal text alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptionAlign {
    Left,
    #[default]
    Center,
    Right,
}

/// Vertical placement of the caption block in the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptionAnchor {
    Top,
    Middle,
    #[default]
    Bottom,
}

/// Below this recogniser confidence a caption word is uncertain: flagged for review, never
/// auto-corrected (spec §6). Mirrors `filmcraft_edit::UNCERTAIN_CONFIDENCE`; a starting value
/// to calibrate against hand-checked narration, not a measured accuracy.
pub const UNCERTAIN_WORD_CONFIDENCE: f32 = 0.60;

/// Word-by-word animated caption treatment (spec §13 kinetic type, §6 word highlighting).
/// The whole line is shaped once; the active word is restyled over its shaped glyphs, so
/// Arabic joining is never broken by splitting a word into per-letter layers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KineticMode {
    #[default]
    Off,
    /// The word being spoken takes the accent colour (and optional background pill);
    /// the rest of the line is dimmed.
    Highlight,
    /// Words appear as they are spoken; unspoken words are not drawn yet.
    Reveal,
    /// Like Highlight, and the active word also scales up around its own centre.
    Pop,
}

impl KineticMode {
    pub const ALL: [KineticMode; 4] = [KineticMode::Off, KineticMode::Highlight, KineticMode::Reveal, KineticMode::Pop];
    pub fn name(self) -> &'static str {
        match self {
            KineticMode::Off => "off",
            KineticMode::Highlight => "highlight",
            KineticMode::Reveal => "reveal",
            KineticMode::Pop => "pop",
        }
    }
    pub fn from_name(s: &str) -> Option<KineticMode> {
        Self::ALL.iter().copied().find(|m| m.name() == s.trim().to_ascii_lowercase())
    }
}

/// Platform UI areas kinetic captions must stay clear of (spec §6 safe zones).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptionSafeZone {
    #[default]
    None,
    /// Vertical 9:16 short-form players (Shorts / Reels / TikTok): the bottom description
    /// block and the right action rail are occluded, so the caption band sits above them.
    Shorts,
}

impl CaptionSafeZone {
    pub fn name(self) -> &'static str {
        match self {
            CaptionSafeZone::None => "none",
            CaptionSafeZone::Shorts => "shorts",
        }
    }
    pub fn from_name(s: &str) -> Option<CaptionSafeZone> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(CaptionSafeZone::None),
            "shorts" | "reels" | "tiktok" | "vertical" => Some(CaptionSafeZone::Shorts),
            _ => None,
        }
    }
}

/// Kinetic (word-timed) caption settings, part of the track style so style presets carry it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KineticStyle {
    pub mode: KineticMode,
    /// Colour of the word being spoken, sRGB + alpha.
    pub accent: [u8; 4],
    /// Draw a rounded background pill behind the active word.
    pub pill: bool,
    pub pill_color: [u8; 4],
    /// Opacity multiplier for words not being spoken (Highlight / Pop), 0..=1.
    pub inactive_opacity: f32,
    /// Active-word scale in Pop mode (1.0 = no scale).
    pub pop_scale: f32,
    pub safe_zone: CaptionSafeZone,
    /// Draw uncertain words (confidence below [`UNCERTAIN_WORD_CONFIDENCE`]) with an
    /// underline so they stand out for review. Turn off for a clean final render; the
    /// words themselves are never changed either way.
    pub flag_uncertain: bool,
}

impl Default for KineticStyle {
    fn default() -> Self {
        Self {
            mode: KineticMode::Off,
            accent: [255, 209, 102, 255],
            pill: true,
            pill_color: [0, 0, 0, 170],
            inactive_opacity: 0.55,
            pop_scale: 1.18,
            safe_zone: CaptionSafeZone::None,
            flag_uncertain: true,
        }
    }
}

impl KineticStyle {
    pub fn is_on(&self) -> bool {
        self.mode != KineticMode::Off
    }
    /// Clamp user/automation supplied values into the ranges the renderer accepts.
    pub fn normalized(mut self) -> Self {
        if !self.inactive_opacity.is_finite() {
            self.inactive_opacity = 0.55;
        }
        if !self.pop_scale.is_finite() {
            self.pop_scale = 1.18;
        }
        self.inactive_opacity = self.inactive_opacity.clamp(0.0, 1.0);
        self.pop_scale = self.pop_scale.clamp(1.0, 1.6);
        self
    }
}

/// A named kinetic caption preset (data, not hardcoded UI): Arabic RTL first, since the
/// studio's narration is Egyptian Arabic as spoken (never rewritten to fusha, spec §6).
#[derive(Clone, Debug, PartialEq)]
pub struct KineticPreset {
    pub name: &'static str,
    pub label: &'static str,
    pub kinetic: KineticStyle,
    /// Font family the preset asks for; resolution falls back per character, so Arabic
    /// still shapes from craft-fonts' Noto Sans Arabic when this family is absent.
    pub font: Option<&'static str>,
    /// Font size at 1080 lines, when the preset sets one.
    pub size: Option<f32>,
}

/// The built-in kinetic presets.
pub fn kinetic_presets() -> Vec<KineticPreset> {
    let base = KineticStyle::default();
    vec![
        KineticPreset {
            name: "arabic-highlight",
            label: "Arabic Highlight",
            kinetic: KineticStyle { mode: KineticMode::Highlight, ..base.clone() },
            font: Some("Noto Sans Arabic"),
            size: None,
        },
        KineticPreset {
            name: "arabic-reveal",
            label: "Arabic Reveal",
            kinetic: KineticStyle { mode: KineticMode::Reveal, pill: false, ..base.clone() },
            font: Some("Noto Sans Arabic"),
            size: None,
        },
        KineticPreset {
            name: "arabic-pop",
            label: "Arabic Pop",
            kinetic: KineticStyle { mode: KineticMode::Pop, ..base.clone() },
            font: Some("Noto Sans Arabic"),
            size: None,
        },
        KineticPreset {
            name: "shorts-highlight",
            label: "Shorts Highlight (9:16 safe zone)",
            kinetic: KineticStyle { mode: KineticMode::Highlight, safe_zone: CaptionSafeZone::Shorts, inactive_opacity: 0.65, ..base },
            font: Some("Noto Sans Arabic"),
            size: Some(72.0),
        },
    ]
}

pub fn kinetic_preset(name: &str) -> Option<KineticPreset> {
    kinetic_presets().into_iter().find(|p| p.name == name.trim().to_ascii_lowercase())
}

/// One timed word inside a caption block: when it is spoken and where it sits in the text.
///
/// Times are offsets from the caption's start, so moving / ripple-shifting the caption
/// keeps its words in sync with no extra bookkeeping. `byte_start..byte_end` is the word's
/// range in [`Caption::text`] (the whole word, punctuation included); rendering restyles
/// the shaped glyphs whose clusters fall in that range.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptionWord {
    /// Offset from the caption start.
    pub start: Tick,
    pub end: Tick,
    pub byte_start: usize,
    pub byte_end: usize,
    /// Recogniser confidence 0..=1 (an uncalibrated proxy; never presented as accuracy).
    #[serde(default = "one")]
    pub confidence: f32,
}

fn one() -> f32 {
    1.0
}

impl CaptionWord {
    pub fn is_uncertain(&self) -> bool {
        self.confidence < UNCERTAIN_WORD_CONFIDENCE
    }
    pub fn mid(&self) -> Tick {
        Tick(self.start.0 + (self.end.0 - self.start.0) / 2)
    }
}

/// Track-level caption style (Premiere's caption track style / Essential Graphics text settings).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptionStyle {
    /// Font family name (bundled, craft-fonts or system); unknown or empty names fall back to Inter.
    pub font: String,
    /// Font size in pixels for a 1080-line frame (scaled with the frame height).
    pub size: f32,
    /// Text colour, sRGB + alpha.
    pub color: [u8; 4],
    /// Draw a background box behind each line.
    pub background: bool,
    /// Background box colour, sRGB + alpha.
    pub background_color: [u8; 4],
    pub align: CaptionAlign,
    pub anchor: CaptionAnchor,
    /// Distance from the anchored frame edge, as a fraction of the frame height.
    pub margin: f32,
    /// Line height as a multiple of the font size.
    pub line_spacing: f32,
    /// Text outline width in pixels at 1080 lines (0 = none).
    pub outline: f32,
    pub outline_color: [u8; 4],
    /// Font style within the family (`Regular`, `Medium`, `SemiBold`, `Bold Italic`…), resolved
    /// like graphic text: the nearest weight when the family has no face of that name.
    pub font_style: String,
    /// Word-timed kinetic treatment (off unless word timings exist on the captions).
    #[serde(default)]
    pub kinetic: KineticStyle,
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            font: "Inter".into(),
            size: 54.0,
            color: [255, 255, 255, 255],
            background: true,
            background_color: [0, 0, 0, 191],
            align: CaptionAlign::Center,
            anchor: CaptionAnchor::Bottom,
            margin: 0.08,
            line_spacing: 1.25,
            outline: 0.0,
            outline_color: [0, 0, 0, 255],
            font_style: "SemiBold".into(),
            kinetic: KineticStyle::default(),
        }
    }
}

/// One caption block on a caption track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Caption {
    pub id: ClipId,
    /// Timeline start (sequence ticks).
    pub start: Tick,
    pub duration: Tick,
    /// Caption text; lines separated by `\n`.
    pub text: String,
    /// Speaker name (WebVTT `<v Name>` voice span).
    #[serde(default)]
    pub speaker: Option<String>,
    /// WebVTT cue identifier, kept for round trips.
    #[serde(default)]
    pub cue_id: Option<String>,
    /// WebVTT cue settings (`line:90% align:start`…), kept verbatim.
    #[serde(default)]
    pub settings: String,
    /// Per-word timings from the transcript (kinetic captions). Empty for imported or
    /// hand-written captions. Not written to caption files: SRT/WebVTT export is unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<CaptionWord>,
}

impl Caption {
    pub fn end(&self) -> Tick {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.start, self.duration)
    }
    /// The caption's text with markup removed and entities decoded (what is drawn).
    pub fn plain_lines(&self) -> Vec<String> {
        plain_text(&self.text).lines().map(str::to_string).collect()
    }
    /// Whether the word timings still match the text (byte ranges in bounds, on char
    /// boundaries, covering non-space text, in time order). Hand-editing the text drops
    /// the timings (see `filmcraft_edit::captions::set_caption`); this guards the rest.
    pub fn words_valid(&self) -> bool {
        let mut prev: Option<Tick> = None;
        self.words.iter().all(|w| {
            let ok = w.byte_start < w.byte_end
                && w.byte_end <= self.text.len()
                && self.text.is_char_boundary(w.byte_start)
                && self.text.is_char_boundary(w.byte_end)
                && !self.text[w.byte_start..w.byte_end].trim().is_empty()
                && w.end >= w.start
                && prev.is_none_or(|p| w.start >= p);
            prev = Some(w.start);
            ok
        })
    }
    /// Index of the word being spoken at offset `t` from the caption start: the last word
    /// that has started (karaoke style — it stays lit through the pause before the next).
    pub fn active_word(&self, t: Tick) -> Option<usize> {
        if t < Tick::ZERO || !self.words_valid() {
            return None;
        }
        self.words.iter().rposition(|w| w.start <= t)
    }
    /// Keep only the words whose midpoint lies in `[a, b)` (offsets from the caption
    /// start), shifting their offsets by `-a`. Used when the caption is trimmed, split
    /// or cut back; words cut in half go with the side their midpoint is on.
    pub fn retain_words(&mut self, a: Tick, b: Tick) {
        self.words.retain_mut(|w| {
            let mid = w.mid();
            if mid >= a && mid < b {
                w.start = (w.start - a).max(Tick::ZERO);
                w.end = (w.end - a).max(w.start);
                true
            } else {
                false
            }
        });
    }
}

/// A caption track (shown in the caption area above the video tracks).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptionTrack {
    pub id: TrackId,
    pub name: String,
    pub format: CaptionFormat,
    /// BCP-47 language tag (`en`, `fr-CA`…).
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub style: CaptionStyle,
    /// Track output (eye): shown in the Program monitor and burned in on export.
    pub enabled: bool,
    pub locked: bool,
    /// Follows inserts / extracts on other tracks.
    #[serde(default = "yes")]
    pub sync_lock: bool,
    /// Captions sorted by start, non-overlapping.
    pub captions: Vec<Caption>,
    /// WebVTT header blocks (STYLE / REGION / NOTE) kept for round trips.
    #[serde(default)]
    pub vtt_blocks: Vec<String>,
}

fn yes() -> bool {
    true
}

impl CaptionTrack {
    pub fn new(id: TrackId, name: String, format: CaptionFormat) -> Self {
        Self {
            id,
            name,
            format,
            language: "en".into(),
            style: CaptionStyle::default(),
            enabled: true,
            locked: false,
            sync_lock: true,
            captions: Vec::new(),
            vtt_blocks: Vec::new(),
        }
    }
    pub fn end(&self) -> Tick {
        self.captions.iter().map(Caption::end).max().unwrap_or(Tick::ZERO)
    }
    /// Caption covering `t`.
    pub fn caption_at(&self, t: Tick) -> Option<&Caption> {
        let idx = self.captions.partition_point(|c| c.start <= t);
        idx.checked_sub(1).map(|i| &self.captions[i]).filter(|c| t < c.end())
    }
    pub fn caption(&self, id: ClipId) -> Option<&Caption> {
        self.captions.iter().find(|c| c.id == id)
    }
    pub fn caption_mut(&mut self, id: ClipId) -> Option<&mut Caption> {
        self.captions.iter_mut().find(|c| c.id == id)
    }
    pub fn sort(&mut self) {
        self.captions.sort_by_key(|c| c.start);
    }
    /// Invariant check: captions sorted, positive duration, no overlaps.
    pub fn check(&self) -> Result<(), String> {
        self.check_bounds()?;
        for c in &self.captions {
            if c.duration.0 <= 0 {
                return Err(format!("{}: caption {:?} has non-positive duration", self.name, c.id));
            }
        }
        for w in self.captions.windows(2) {
            if w[0].end() > w[1].start {
                return Err(format!("{}: captions {:?} and {:?} overlap", self.name, w[0].id, w[1].id));
            }
        }
        Ok(())
    }
    /// Only the time bounds that keep caption arithmetic from overflowing (see `Track::check_bounds`).
    pub fn check_bounds(&self) -> Result<(), String> {
        for c in &self.captions {
            if !crate::bounded_time_range(c.start, c.duration) {
                return Err(format!("{}: caption {:?} is outside supported time bounds", self.name, c.id));
            }
        }
        Ok(())
    }
}

/// Strip `<…>` tags and decode the common HTML/WebVTT entities.
pub fn plain_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                // A tag runs to the next '>'.  Scan forward once; preserving an unterminated
                // tag as literal text must not rescan every later opening bracket.
                let mut literal = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '>' {
                        closed = true;
                        break;
                    }
                    literal.push(next);
                }
                if !closed {
                    out.push('<');
                    out.push_str(&literal);
                }
            }
            '{' if chars.peek() == Some(&'\\') => {
                // SSA-style override blocks some SRT files carry: {\an8}
                let mut literal = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    literal.push(next);
                }
                if !closed {
                    out.push('{');
                    out.push_str(&literal);
                }
            }
            '&' => {
                let rest: String = chars.clone().take(8).collect();
                let ents = [
                    ("amp;", '&'),
                    ("lt;", '<'),
                    ("gt;", '>'),
                    ("nbsp;", '\u{a0}'),
                    ("quot;", '"'),
                    ("apos;", '\''),
                    ("lrm;", '\u{200e}'),
                    ("rlm;", '\u{200f}'),
                ];
                if let Some((name, ch)) = ents.iter().find(|(n, _)| rest.starts_with(n)) {
                    for _ in 0..name.len() {
                        chars.next();
                    }
                    out.push(*ch);
                } else {
                    out.push('&');
                }
            }
            '\r' => {}
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_saved_without_a_font_style_load_semibold() {
        let old = r#"{"font":"Inter","size":54.0,"color":[255,255,255,255],"background":true,"background_color":[0,0,0,191],
            "align":"Center","anchor":"Bottom","margin":0.08,"line_spacing":1.25,"outline":0.0,"outline_color":[0,0,0,255]}"#;
        let st: CaptionStyle = serde_json::from_str(old).unwrap();
        assert_eq!(st, CaptionStyle::default());
        assert_eq!(st.font_style, "SemiBold");
    }

    #[test]
    fn plain() {
        assert_eq!(plain_text("<i>Hello</i> &amp; <b>bye</b>"), "Hello & bye");
        assert_eq!(plain_text("{\\an8}Top"), "Top");
        assert_eq!(plain_text("a < b"), "a < b");
        assert_eq!(plain_text("<v Bob>Hi</v>"), "Hi");
    }

    #[test]
    fn malformed_caption_markup_is_preserved_without_repeated_suffix_scans() {
        let angle = "<".repeat(10_000);
        let ssa = format!("{{\\{}", "{".repeat(10_000));
        assert_eq!(plain_text(&angle), angle);
        assert_eq!(plain_text(&ssa), ssa);
    }

    #[test]
    fn caption_at() {
        let mut t = CaptionTrack::new(TrackId(1), "Subtitle".into(), CaptionFormat::Subtitle);
        for (i, s) in [0i64, 100, 300].iter().enumerate() {
            t.captions.push(Caption {
                id: ClipId(i as u64),
                start: Tick(*s),
                duration: Tick(50),
                text: format!("c{i}"),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                words: Vec::new(),
            });
        }
        assert_eq!(t.caption_at(Tick(120)).unwrap().text, "c1");
        assert!(t.caption_at(Tick(160)).is_none());
        assert!(t.check().is_ok());
        assert_eq!(CaptionFormat::from_name("cea608"), Some(CaptionFormat::Cea608));
        assert_eq!(CaptionFormat::from_name("CEA-708"), Some(CaptionFormat::Cea708));
    }

    #[test]
    fn corrupt_caption_times_do_not_overflow_the_overlap_check() {
        let mut track = CaptionTrack::new(TrackId(1), "Subtitles".into(), CaptionFormat::Subtitle);
        for (id, start) in [(1, i64::MAX), (2, 10)] {
            track.captions.push(Caption {
                id: ClipId(id),
                start: Tick(start),
                duration: Tick(50),
                text: String::new(),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                words: Vec::new(),
            });
        }
        let result = std::panic::catch_unwind(|| track.check());
        assert!(result.is_ok());
        assert!(result.unwrap().is_err());
    }
    #[test]
    fn kinetic_word_timings_validate_and_track_the_spoken_word() {
        let text = "أهلا بيكم عاملين إيه؟";
        let mut byte = 0;
        let words: Vec<CaptionWord> = text
            .split(' ')
            .enumerate()
            .map(|(i, w)| {
                let cw = CaptionWord {
                    start: Tick(i as i64 * 100),
                    end: Tick(i as i64 * 100 + 80),
                    byte_start: byte,
                    byte_end: byte + w.len(),
                    confidence: if i == 2 { 0.4 } else { 0.9 },
                };
                byte += w.len() + 1;
                cw
            })
            .collect();
        let c = Caption {
            id: ClipId(1),
            start: Tick(500),
            duration: Tick(400),
            text: text.into(),
            speaker: None,
            cue_id: None,
            settings: String::new(),
            words,
        };
        assert!(c.words_valid());
        assert_eq!(c.active_word(Tick(0)), Some(0));
        assert_eq!(c.active_word(Tick(150)), Some(1), "stays lit through the pause");
        assert_eq!(c.active_word(Tick(399)), Some(3));
        assert!(c.words[2].is_uncertain());
        // stale timings (text changed under them) are detected, never trusted
        let mut stale = c.clone();
        stale.text = "x".into();
        assert!(!stale.words_valid());
        assert_eq!(stale.active_word(Tick(0)), None);
        // old projects: no kinetic block, no words — both default off/empty
        let old_style: CaptionStyle = serde_json::from_str("{}").unwrap();
        assert_eq!(old_style.kinetic.mode, KineticMode::Off);
        let old_cap: Caption =
            serde_json::from_str(r#"{"id":1,"start":0,"duration":10,"text":"hi"}"#).unwrap();
        assert!(old_cap.words.is_empty());
        // presets are data with Arabic first
        let presets = kinetic_presets();
        assert_eq!(presets[0].name, "arabic-highlight");
        assert!(presets.iter().any(|p| p.kinetic.safe_zone == CaptionSafeZone::Shorts));
        assert_eq!(kinetic_preset("arabic-pop").unwrap().kinetic.mode, KineticMode::Pop);
    }
}
