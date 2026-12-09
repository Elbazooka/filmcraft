//! Per-project AI Studio settings (spec §25 project memory, §26 modes, §29 confidence,
//! §32 production rules).
//!
//! These settings are stored in the project file, never in a hidden profile. They are
//! explicit, viewable, editable and resettable from the AI Studio panel and the
//! `ai.preferences.*` engine commands. "Learning" is deliberately narrow: when the user
//! applies a dialog with explicit values, those last-used values become the defaults for
//! that dialog in this project. Nothing here silently rewrites older projects.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Director proposal kinds the user can switch on/off (§2/§13). Unknown future kinds
/// default to enabled unless explicitly disabled in the stored map.
pub const DIRECTOR_TYPES: &[&str] =
    &["infographicCounter", "infographicRing", "infographicBars", "map", "punchIn", "lowerThird", "chapterTitle", "quoteCard", "cameraDrift", "brollMarker"];

/// Operation kinds understood by the proposal backbone. The string ids are stable
/// command/API identifiers; do not rename them casually.
pub const OPERATION_KINDS: &[&str] = &["silenceCut", "director", "shorts", "pacingFix", "sfx", "duplicateSpeech", "fillerReview", "speechDeletion"];

/// Operations that remove spoken words. §32's hard floor: these can never be applied
/// automatically, whatever mode or threshold the project stores.
pub fn operation_is_speech_deletion(operation: &str) -> bool {
    matches!(operation, "duplicateSpeech" | "fillerReview" | "speechDeletion")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiMode {
    /// Every proposal waits for an explicit accept (§26 default).
    #[default]
    Assisted,
    /// Proposals at/above the user's per-operation threshold may be auto-accepted,
    /// except speech deletions, which always require a human decision.
    Auto,
}

impl AiMode {
    pub fn name(self) -> &'static str {
        match self {
            AiMode::Assisted => "assisted",
            AiMode::Auto => "auto",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "assisted" => Some(AiMode::Assisted),
            "auto" => Some(AiMode::Auto),
            _ => None,
        }
    }
}

/// Per-operation auto-accept thresholds. `None` means "never auto-accept this operation".
/// Thresholds are confidence fractions in `0.0..=0.97`; proposal confidence itself is
/// capped at 0.97 (§29), so a threshold above that could never fire and is clamped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutoThresholds {
    pub silence_cut: Option<f64>,
    pub director: Option<f64>,
    pub shorts: Option<f64>,
    pub pacing_fix: Option<f64>,
    pub sfx: Option<f64>,
    /// Stored only so the UI can show the user's value next to the hard-floor refusal;
    /// the backbone never honours it.
    pub duplicate_speech: Option<f64>,
    /// Stored only so the UI can show the user's value next to the hard-floor refusal;
    /// the backbone never honours it.
    pub filler_review: Option<f64>,
    /// Stored only so the UI can show the user's value next to the hard-floor refusal;
    /// the backbone never honours it.
    pub speech_deletion: Option<f64>,
}

impl Default for AutoThresholds {
    fn default() -> Self {
        Self {
            silence_cut: Some(0.90),
            director: Some(0.90),
            shorts: None,
            pacing_fix: Some(0.90),
            sfx: Some(0.90),
            duplicate_speech: None,
            filler_review: None,
            speech_deletion: None,
        }
    }
}

impl AutoThresholds {
    pub fn get(&self, operation: &str) -> Option<f64> {
        match operation {
            "silenceCut" => self.silence_cut,
            "director" => self.director,
            "shorts" => self.shorts,
            "pacingFix" => self.pacing_fix,
            "sfx" => self.sfx,
            "duplicateSpeech" => self.duplicate_speech,
            "fillerReview" => self.filler_review,
            "speechDeletion" => self.speech_deletion,
            _ => None,
        }
    }

    pub fn set(&mut self, operation: &str, value: Option<f64>) -> bool {
        let slot = match operation {
            "silenceCut" => &mut self.silence_cut,
            "director" => &mut self.director,
            "shorts" => &mut self.shorts,
            "pacingFix" => &mut self.pacing_fix,
            "sfx" => &mut self.sfx,
            "duplicateSpeech" => &mut self.duplicate_speech,
            "fillerReview" => &mut self.filler_review,
            "speechDeletion" => &mut self.speech_deletion,
            _ => return false,
        };
        *slot = value.map(clamp_threshold);
        true
    }

    fn normalized(mut self) -> Self {
        for operation in OPERATION_KINDS {
            let value = self.get(operation);
            self.set(operation, value);
        }
        self
    }
}

fn clamp_threshold(value: f64) -> f64 {
    if value.is_finite() { value.clamp(0.0, 0.97) } else { 0.97 }
}

/// Last-used dialog defaults learned from explicit user choices in this project (§25).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AiPreferences {
    /// Interface language this project prefers (spec §30): `system` (the app setting
    /// decides), `en` or `ar`. Stored with the project; choosing it in the AI Studio
    /// panel also switches the app language, which persists in app settings.
    pub interface_language: String,
    /// Caption style/preset name offered first by caption dialogs. Empty = project default.
    pub caption_style: String,
    /// SFX intensity: `subtle`, `standard` or `intense`.
    pub sfx_intensity: String,
    /// Silence-cut defaults.
    pub silence_threshold_db: f64,
    pub silence_min_seconds: f64,
    pub silence_keep_seconds: f64,
    /// Kinetic caption preset name (`arabic-highlight`, `arabic-reveal`, `arabic-pop`,
    /// `shorts-highlight`, or `custom`).
    pub kinetic_preset: String,
    /// Director proposal kind -> enabled. Missing kinds are enabled.
    pub director_toggles: BTreeMap<String, bool>,
}

impl Default for AiPreferences {
    fn default() -> Self {
        Self {
            interface_language: "system".into(),
            caption_style: String::new(),
            sfx_intensity: "standard".into(),
            silence_threshold_db: -45.0,
            silence_min_seconds: 0.7,
            silence_keep_seconds: 0.15,
            kinetic_preset: "arabic-highlight".into(),
            director_toggles: BTreeMap::new(),
        }
    }
}

impl AiPreferences {
    pub fn director_enabled(&self, kind: &str) -> bool {
        self.director_toggles.get(kind).copied().unwrap_or(true)
    }

    pub fn enabled_director_types(&self) -> Vec<String> {
        DIRECTOR_TYPES.iter().filter(|kind| self.director_enabled(kind)).map(|kind| (*kind).to_string()).collect()
    }

    fn normalized(mut self) -> Self {
        self.interface_language = match self.interface_language.trim().to_ascii_lowercase().as_str() {
            "en" => "en".into(),
            "ar" => "ar".into(),
            _ => "system".into(),
        };
        self.caption_style = self.caption_style.trim().chars().take(120).collect();
        self.sfx_intensity = match self.sfx_intensity.trim().to_ascii_lowercase().as_str() {
            "subtle" => "subtle".into(),
            "intense" => "intense".into(),
            _ => "standard".into(),
        };
        self.silence_threshold_db = finite_clamp(self.silence_threshold_db, -90.0, -5.0, -45.0);
        self.silence_min_seconds = finite_clamp(self.silence_min_seconds, 0.05, 60.0, 0.7);
        self.silence_keep_seconds = finite_clamp(self.silence_keep_seconds, 0.0, 10.0, 0.15);
        self.kinetic_preset = match self.kinetic_preset.trim().to_ascii_lowercase().as_str() {
            "arabic-highlight" | "arabic-reveal" | "arabic-pop" | "shorts-highlight" | "custom" => self.kinetic_preset.trim().to_ascii_lowercase(),
            _ => "arabic-highlight".into(),
        };
        self.director_toggles.retain(|kind, _| DIRECTOR_TYPES.contains(&kind.as_str()));
        self
    }
}

fn finite_clamp(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

/// Everything the AI Studio backbone persists with a project.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AiStudioSettings {
    pub mode: AiMode,
    pub thresholds: AutoThresholds,
    pub preferences: AiPreferences,
}

impl AiStudioSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Clamp/validate values from a project file or command parameters. This never
    /// weakens the hard floor: speech-deletion thresholds may be stored for display,
    /// but [`Self::auto_decision`] refuses them unconditionally.
    pub fn normalized(mut self) -> Self {
        self.thresholds = self.thresholds.normalized();
        self.preferences = self.preferences.normalized();
        self
    }

    /// The §26/§32 auto-accept decision for one proposal.
    pub fn auto_decision(&self, operation: &str, confidence: f64, risk: &str) -> AutoDecision {
        let confidence = if confidence.is_finite() { confidence.clamp(0.0, 0.97) } else { 0.0 };
        if operation_is_speech_deletion(operation) {
            return AutoDecision {
                eligible: false,
                threshold: self.thresholds.get(operation),
                reason: "hard floor (§32): deleting spoken words always needs an explicit human accept".into(),
            };
        }
        if risk.eq_ignore_ascii_case("critical") {
            return AutoDecision {
                eligible: false,
                threshold: self.thresholds.get(operation),
                reason: "critical-risk proposals always need an explicit human accept".into(),
            };
        }
        if self.mode == AiMode::Assisted {
            return AutoDecision {
                eligible: false,
                threshold: self.thresholds.get(operation),
                reason: "assisted mode (§26): nothing applies without an explicit accept".into(),
            };
        }
        match self.thresholds.get(operation) {
            None => AutoDecision { eligible: false, threshold: None, reason: format!("auto mode has no threshold for {operation}; never auto-accepted") },
            Some(threshold) if confidence >= threshold => AutoDecision {
                eligible: true,
                threshold: Some(threshold),
                reason: format!("auto mode: confidence {confidence:.2} meets the {operation} threshold {threshold:.2}"),
            },
            Some(threshold) => AutoDecision {
                eligible: false,
                threshold: Some(threshold),
                reason: format!("auto mode: confidence {confidence:.2} is below the {operation} threshold {threshold:.2}"),
            },
        }
    }
}

/// Result of [`AiStudioSettings::auto_decision`].
#[derive(Clone, Debug, PartialEq)]
pub struct AutoDecision {
    pub eligible: bool,
    pub threshold: Option<f64>,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assisted_is_default_and_speech_deletion_has_a_hard_floor() {
        let mut settings = AiStudioSettings::default();
        assert_eq!(settings.mode, AiMode::Assisted);
        assert!(!settings.auto_decision("silenceCut", 0.97, "low").eligible);

        settings.mode = AiMode::Auto;
        assert!(settings.auto_decision("silenceCut", 0.91, "low").eligible);
        assert!(!settings.auto_decision("silenceCut", 0.89, "low").eligible);
        settings.thresholds.set("duplicateSpeech", Some(0.0));
        settings.thresholds.set("fillerReview", Some(0.0));
        settings.thresholds.set("speechDeletion", Some(0.0));
        for operation in ["duplicateSpeech", "fillerReview", "speechDeletion"] {
            let decision = settings.auto_decision(operation, 0.97, "low");
            assert!(!decision.eligible, "{operation} must never auto-apply");
            assert!(decision.reason.contains("hard floor"));
        }
    }

    #[test]
    fn settings_round_trip_and_normalize() {
        let mut settings = AiStudioSettings::default();
        settings.mode = AiMode::Auto;
        settings.thresholds.set("sfx", Some(2.0));
        settings.preferences.sfx_intensity = "INTENSE".into();
        settings.preferences.director_toggles.insert("map".into(), false);
        settings.preferences.director_toggles.insert("unknown".into(), false);
        let settings = settings.normalized();
        assert_eq!(settings.thresholds.sfx, Some(0.97));
        assert_eq!(settings.preferences.sfx_intensity, "intense");
        assert!(!settings.preferences.director_enabled("map"));
        assert!(settings.preferences.director_enabled("punchIn"));
        let json = serde_json::to_string(&settings).unwrap();
        let back: AiStudioSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, settings);
        // Older project files have no aiStudio object at all.
        let old: AiStudioSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old, AiStudioSettings::default());
    }
}
