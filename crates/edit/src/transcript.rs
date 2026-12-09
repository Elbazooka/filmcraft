//! Text-based editing: the sequence transcript and the edits made through it.
//!
//! Clip transcripts (`filmcraft_project::Transcript`) hold words in **media time**. The sequence
//! transcript ([`sequence_words`]) maps them through the audio track items that play them:
//!
//! - audio tracks are read top first (A1, A2…); a word is taken from the first track whose
//!   transcribed clip covers the word's midpoint, so a dialogue clip duplicated on two tracks (or a
//!   stereo pair split over two mono tracks) reads once;
//! - a word belongs to a clip when its midpoint, mapped through the clip's speed, falls inside the
//!   clip; its timeline bounds are clamped to the clip, so a word cut by an edit is shown cut;
//! - disabled clips, reversed clips and frame holds contribute no words (they don't play speech);
//! - a clip of a subclip reads the transcript of the media item the subclip comes from: track
//!   items, subclip ranges and transcripts all count in that media's time, so the clip's own
//!   source range picks the words and no offset applies.
//!
//! Text edits turn word ranges into timeline ranges ([`word_range`]) snapped outward to frames, then
//! reuse the ordinary [`crate::extract`] / [`crate::lift`] edits. Pause and filler-word removal
//! ([`find_pauses`], [`find_fillers`]) produce many ranges that [`ripple_delete_ranges`] removes in
//! one pass, right to left. Captions come from [`caption_blocks`].

use std::collections::BTreeMap;
use std::sync::Arc;

use filmcraft_project::{Caption, CaptionWord, ClipId, ItemId, Sequence, TrackId, Transcript};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

use crate::EditCtx;

/// A word of the sequence transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct SeqWord {
    pub text: String,
    /// Sequence time.
    pub start: Tick,
    pub end: Tick,
    /// The track item it is heard through, and the media item whose transcript holds the word
    /// (for a clip of a subclip, the subclip's media item).
    pub clip: ClipId,
    pub item: ItemId,
    /// Index of the word in that media item's transcript.
    pub index: usize,
    /// Audio track index (0 = A1).
    pub track: usize,
    pub speaker: Option<String>,
    pub confidence: f32,
}

/// Below this recogniser confidence a word is uncertain: flagged for human review, never
/// auto-corrected and never auto-deleted as a filler (spec §6). Starting value, to be
/// calibrated against hand-checked narration; confidence is an uncalibrated proxy.
pub const UNCERTAIN_CONFIDENCE: f32 = 0.60;

impl SeqWord {
    pub fn is_uncertain(&self) -> bool {
        self.confidence < UNCERTAIN_CONFIDENCE
    }
    pub fn normalized(&self) -> String {
        filmcraft_project::transcript::normalize_word(&self.text)
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::from_bounds(self.start, self.end.max(self.start))
    }
}

/// Transcripts by media item (as in `Project::transcripts`).
pub type Transcripts = BTreeMap<ItemId, Arc<Transcript>>;

fn ticks(t: f64) -> Tick {
    Tick(t.round() as i64)
}

/// The sequence transcript: words of every transcribed clip on the audio tracks, in sequence
/// time order (see the module docs for the rules). `media_of` names the media item that holds the
/// transcript of a track item's item (`Project::resolve_media`: a subclip's media item); an item it
/// can't resolve keeps its own id.
pub fn sequence_words(seq: &Sequence, transcripts: &Transcripts, media_of: impl Fn(ItemId) -> Option<ItemId>) -> Vec<SeqWord> {
    let mut out: Vec<SeqWord> = Vec::new();
    // timeline ranges already served by a higher track's transcribed clips
    let mut claimed = Coverage::default();
    for (ti, track) in seq.audio_tracks.iter().enumerate() {
        let mut mine = Vec::new();
        for it in &track.items {
            if !it.enabled || it.reverse || it.frame_hold.is_some() || it.speed <= 0.0 {
                continue;
            }
            let media = media_of(it.item).unwrap_or(it.item);
            let Some(tr) = transcripts.get(&media) else { continue };
            mine.push(it.range());
            let speed = it.speed;
            let media_end = it.source_in + ticks(it.duration.0 as f64 * speed);
            let to_tl = |m: Tick| it.start + ticks((m - it.source_in).0 as f64 / speed);
            for wi in tr.words_in(TimeRange::from_bounds(it.source_in, media_end.max(it.source_in))) {
                let w = &tr.words[wi];
                let (a, b) = (to_tl(w.start), to_tl(w.end.max(w.start)));
                let mid = Tick(a.0 + (b.0 - a.0) / 2);
                if mid < it.start || mid >= it.end() || claimed.contains(mid) {
                    continue;
                }
                out.push(SeqWord {
                    text: w.text.clone(),
                    start: a.max(it.start),
                    end: b.min(it.end()).max(a.max(it.start)),
                    clip: it.id,
                    item: media,
                    index: wi,
                    track: ti,
                    speaker: tr.speaker_name(w),
                    confidence: w.confidence,
                });
            }
        }
        claimed.add(mine);
    }
    out.sort_by_key(|w| (w.start, w.track));
    out
}

/// Sorted, disjoint, non-empty `[start, end)` ranges: a point lookup is a binary search, so a
/// project with many clips and words is not checked range by range for every word.
#[derive(Debug, Default)]
struct Coverage(Vec<(Tick, Tick)>);

impl Coverage {
    /// Merge `ranges` in (empty and negative ones cover nothing).
    fn add(&mut self, ranges: Vec<TimeRange>) {
        let mut all: Vec<(Tick, Tick)> = std::mem::take(&mut self.0);
        all.extend(ranges.into_iter().filter(|r| r.end() > r.start).map(|r| (r.start, r.end())));
        all.sort_unstable();
        for (a, b) in all {
            match self.0.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => self.0.push((a, b)),
            }
        }
    }

    fn contains(&self, t: Tick) -> bool {
        let i = self.0.partition_point(|r| r.0 <= t);
        i.checked_sub(1).and_then(|i| self.0.get(i)).is_some_and(|r| t < r.1)
    }
}

/// Index of the word being spoken at `t` (the last word starting at or before `t` whose end is
/// after `t`).
pub fn word_at(words: &[SeqWord], t: Tick) -> Option<usize> {
    let i = words.partition_point(|w| w.start <= t).checked_sub(1)?;
    (t < words[i].end).then_some(i)
}

/// Paragraphs (Text panel segments): runs of words split where the speaker changes or at a pause
/// of at least `gap`.
pub fn paragraphs(words: &[SeqWord], gap: Tick) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut a = 0;
    for i in 1..=words.len() {
        if i == words.len() || words[i].speaker != words[i - 1].speaker || words[i].start - words[i - 1].end >= gap {
            if a < i {
                out.push(a..i);
            }
            a = i;
        }
    }
    out
}

/// Matches of `query` (one or more words, case and punctuation ignored; the last query word may be
/// a prefix) as word index ranges.
pub fn search(words: &[SeqWord], query: &str) -> Vec<std::ops::Range<usize>> {
    let q: Vec<String> = query.split_whitespace().map(filmcraft_project::transcript::normalize_word).filter(|s| !s.is_empty()).collect();
    if q.is_empty() {
        return Vec::new();
    }
    let norm: Vec<String> = words.iter().map(SeqWord::normalized).collect();
    let m = q.len();
    // The leading query words must match whole words; the last may be a prefix. Find every
    // occurrence of the leading words in one pass (KMP: a mismatch never restarts the query).
    let (lead, last) = (&q[..m - 1], &q[m - 1]);
    let mut fail = vec![0usize; lead.len()];
    for i in 1..lead.len() {
        let mut k = fail[i - 1];
        while k > 0 && lead[i] != lead[k] {
            k = fail[k - 1];
        }
        fail[i] = k + usize::from(lead[i] == lead[k]);
    }
    let mut starts = Vec::new();
    if lead.is_empty() {
        starts.extend(0..norm.len());
    } else {
        let mut k = 0;
        for (j, w) in norm.iter().enumerate() {
            while k > 0 && *w != lead[k] {
                k = fail[k - 1];
            }
            k += usize::from(*w == lead[k]);
            if k == lead.len() {
                starts.push(j + 1 - k);
                k = fail[k - 1];
            }
        }
    }
    starts.into_iter().filter(|&i| norm.get(i + m - 1).is_some_and(|w| w.starts_with(last.as_str()))).map(|i| i..i + m).collect()
}

/// Timeline range of words `a..=b`, snapped outward to frames.
pub fn word_range(words: &[SeqWord], a: usize, b: usize, rate: FrameRate) -> Option<TimeRange> {
    let (a, b) = (a.min(b), a.max(b));
    let (s, e) = (words.get(a)?.start, words.get(b)?.end);
    let s = rate.snap(s);
    let mut e2 = rate.snap(e);
    if e2 < e || e2 <= s {
        e2 += rate.frame_duration();
    }
    Some(TimeRange::from_bounds(s, e2))
}

/// Media range of words `a..=b` of a clip transcript, snapped outward to the media's frames (for
/// Source-monitor In/Out from a text selection).
pub fn media_word_range(t: &Transcript, a: usize, b: usize, rate: FrameRate) -> Option<TimeRange> {
    let (a, b) = (a.min(b), a.max(b));
    let (s, e) = (t.words.get(a)?.start, t.words.get(b)?.end);
    let s = rate.snap(s);
    let mut e2 = rate.snap(e);
    if e2 < e || e2 <= s {
        e2 += rate.frame_duration();
    }
    Some(TimeRange::from_bounds(s, e2))
}

/// Pauses between consecutive words of at least `min`, as the ranges to remove: each keeps `keep`
/// of silence next to both words and is snapped inward to frames (pauses shorter than one frame
/// after that are skipped).
pub fn find_pauses(words: &[SeqWord], min: Tick, keep: Tick, rate: FrameRate) -> Vec<TimeRange> {
    let mut out = Vec::new();
    for p in words.windows(2) {
        let (a, b) = (p[0].end, p[1].start);
        if b - a < min || b <= a {
            continue;
        }
        let s = a + keep;
        let e = b - keep;
        let mut s2 = rate.snap(s);
        if s2 < s {
            s2 += rate.frame_duration();
        }
        let e2 = rate.snap(e);
        if e2 > s2 {
            out.push(TimeRange::from_bounds(s2, e2));
        }
    }
    out
}

/// The default English filler words and phrases (per-command override: `fillers`).
pub const DEFAULT_FILLERS: &[&str] = &["um", "uh", "umm", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];

/// Egyptian Arabic Tier A fillers: non-lexical hesitation sounds that carry no meaning.
/// Auto-eligible (still preview-first at the command level, spec §5/§32).
pub const ARABIC_FILLERS_AUTO: &[&str] = &["إمم", "اممم", "ممم", "همم", "أمم", "آآ", "ااا", "امممم", "مممم"];

/// Egyptian Arabic Tier B fillers: discourse markers that frequently carry meaning, emphasis or
/// narrative rhythm (يعني explanatory, بص attention, كده deictic, آه commonly means "yes").
/// REVIEW-ONLY: never auto-deleted; applying one needs explicit confirmation (spec §5).
pub const ARABIC_FILLERS_REVIEW: &[&str] = &[
    "يعني", "بص", "طب", "طيب", "كده", "أصل", "آه", "عارف", "انت عارف", "فاهم", "شوف", "اسمع", "خلاص", "تمام", "ماشي", "عمومًا", "بصراحة",
    "حرفيًا", "فعلًا", "طبعًا", "أكيد", "المهم", "على فكرة", "من الآخر", "زي ما تقول", "خلينا نقول", "بص يا سيدي", "شوف بقى",
];

/// Whether a filler hit may be removed automatically or only after human review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillerTier {
    Auto,
    Review,
}

/// One filler hit: word index range + tier. A hit containing an uncertain word
/// ([`SeqWord::is_uncertain`]) is always demoted to [`FillerTier::Review`] — a mis-recognised
/// word must not be deleted as a filler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillerHit {
    pub range: std::ops::Range<usize>,
    pub tier: FillerTier,
}

/// Match key for filler matching ONLY (never rewrites transcript/caption text): lower-case,
/// edge punctuation trimmed, Arabic diacritics (U+064B–U+0652, U+0670) and tatweel stripped,
/// آ/أ/إ folded to ا, ى to ي, ة to ه — so يعني/يعنى, كده/كدة, آه/اه match one entry. This
/// folding merges distinct words (على/علي), so it must not leak into search; duplicate
/// detection ([`find_duplicates`]) uses it only to propose candidates that still need
/// acoustic verification and human acceptance.
pub fn filler_match_key(s: &str) -> String {
    filmcraft_project::transcript::normalize_word(s)
        .chars()
        .filter_map(|c| match c {
            '\u{0640}' | '\u{064b}'..='\u{0652}' | '\u{0670}' => None,
            'آ' | 'أ' | 'إ' => Some('ا'),
            'ى' => Some('ي'),
            'ة' => Some('ه'),
            c => Some(c),
        })
        .collect()
}

/// Filler hits for the `auto` and `review` phrase lists (each entry a word or a phrase such as
/// "you know" / "على فكرة"; case, punctuation and Arabic orthographic variants ignored via
/// [`filler_match_key`]). Longest phrases win; a phrase listed in both tiers is review-only.
/// Hits containing an uncertain word are demoted to review.
pub fn find_filler_hits(words: &[SeqWord], auto: &[String], review: &[String]) -> Vec<FillerHit> {
    let norm: Vec<String> = words.iter().map(|w| filler_match_key(&w.text)).collect();
    let phrases = |list: &[String], tier: FillerTier| {
        list.iter()
            .map(|f| (f.split_whitespace().map(filler_match_key).filter(|s| !s.is_empty()).collect::<Vec<_>>(), tier))
            .filter(|(p, _)| !p.is_empty())
            .collect::<Vec<_>>()
    };
    let mut all = phrases(review, FillerTier::Review);
    all.extend(phrases(auto, FillerTier::Auto));
    // longest phrases first, so "you know" wins over a lone "you"; review before auto on ties
    all.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then((a.1 == FillerTier::Auto).cmp(&(b.1 == FillerTier::Auto))));
    all.dedup();
    let mut out = Vec::new();
    let mut i = 0;
    while i < norm.len() {
        let hit = all.iter().find(|(p, _)| i + p.len() <= norm.len() && p.iter().enumerate().all(|(k, w)| norm[i + k] == *w));
        match hit {
            Some((p, tier)) => {
                let range = i..i + p.len();
                let tier = if words[range.clone()].iter().any(SeqWord::is_uncertain) { FillerTier::Review } else { *tier };
                out.push(FillerHit { range: range.clone(), tier });
                i = range.end;
            }
            None => i += 1,
        }
    }
    out
}

/// Filler words: word index ranges matching one of `fillers` (each a word or a phrase such as
/// "you know"; case and punctuation ignored).
pub fn find_fillers(words: &[SeqWord], fillers: &[String]) -> Vec<std::ops::Range<usize>> {
    find_filler_hits(words, fillers, &[]).into_iter().map(|h| h.range).collect()
}

/// Timeline ranges removing the filler words `hits`: each word range snapped to the nearest frames
/// (never into the neighbouring words' frames).
pub fn filler_ranges(words: &[SeqWord], hits: &[std::ops::Range<usize>], rate: FrameRate) -> Vec<TimeRange> {
    let mut out = Vec::new();
    for h in hits {
        let (a, b) = (h.start, h.end - 1);
        let mut s = rate.snap_nearest(words[a].start);
        let mut e = rate.snap_nearest(words[b].end);
        if a > 0 && s < words[a - 1].end {
            s = rate.snap(words[a - 1].end) + rate.frame_duration();
        }
        if let Some(n) = words.get(b + 1)
            && e > n.start
        {
            e = rate.snap(n.start);
        }
        if e > s {
            out.push(TimeRange::from_bounds(s, e));
        }
    }
    out
}

/// Options for [`find_duplicates`] (spec §4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DuplicateOptions {
    /// Second occurrence must start within this long after the first starts.
    pub window: Tick,
    /// Shortest repeated phrase, in words. A single word only counts when immediately repeated
    /// (stutter), whatever this is set to.
    pub min_words: usize,
}

impl Default for DuplicateOptions {
    fn default() -> Self {
        Self { window: Tick(30 * TICKS_PER_SECOND), min_words: 2 }
    }
}

/// What shape a repeated-speech candidate has (spec §4 types 1–3, 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicateKind {
    /// One word said twice in a row (stutter).
    RepeatedWord,
    /// A phrase started, abandoned and restarted: the repeat follows immediately and the
    /// second occurrence continues past where the first stopped.
    FalseStart,
    /// A whole phrase/sentence repeated immediately.
    RepeatedPhrase,
    /// The same phrase again later, with other speech between.
    NonConsecutive,
}

impl DuplicateKind {
    pub fn name(self) -> &'static str {
        match self {
            DuplicateKind::RepeatedWord => "repeatedWord",
            DuplicateKind::FalseStart => "falseStart",
            DuplicateKind::RepeatedPhrase => "repeatedPhrase",
            DuplicateKind::NonConsecutive => "nonConsecutive",
        }
    }
}

/// One repeated-speech candidate from the text + context layers (spec §4). This alone NEVER
/// authorises a cut: the engine must still verify acoustically that both occurrences are real
/// speech, and a person must accept the candidate. Scores are review aids in `0.0..=1.0`,
/// never 1.0.
#[derive(Clone, Debug, PartialEq)]
pub struct DuplicateCandidate {
    pub first: std::ops::Range<usize>,
    pub second: std::ops::Range<usize>,
    pub kind: DuplicateKind,
    pub text_score: f32,
    pub context_score: f32,
    /// Context suggests the repeat may be deliberate (emphasis, question–answer, list,
    /// parallel structure, another speaker echoing): flagged, scored down, never auto-eligible.
    pub possibly_intentional: bool,
    pub reasons: Vec<String>,
}

fn sentence_end(text: &str) -> bool {
    text.trim_end().ends_with(['.', '?', '!', '؟', '…'])
}

/// Repeated-speech candidates in the sequence transcript: maximal repeated word sequences
/// (Arabic-aware match keys, see [`filler_match_key`]) whose second occurrence starts within
/// `opts.window` of the first. Overlapping candidates keep only the longest. This is the
/// text + context verification of spec §4; acoustic verification and the accept/reject
/// decision happen in the engine command, so nothing here deletes anything.
pub fn find_duplicates(words: &[SeqWord], opts: DuplicateOptions) -> Vec<DuplicateCandidate> {
    let keys: Vec<String> = words.iter().map(|w| filler_match_key(&w.text)).collect();
    let n = words.len();
    let min_words = opts.min_words.max(1);
    let mut found: Vec<DuplicateCandidate> = Vec::new();
    for i in 0..n {
        if keys[i].is_empty() {
            continue;
        }
        for j in (i + 1)..n {
            if words[j].start - words[i].start > opts.window {
                break;
            }
            if keys[j] != keys[i] {
                continue;
            }
            // Maximal match, never overlapping the second occurrence.
            let cap = (j - i).min(n - j);
            let mut len = 0;
            while len < cap && !keys[i + len].is_empty() && keys[i + len] == keys[j + len] {
                len += 1;
            }
            if len < min_words && !(len == 1 && j == i + 1) {
                continue;
            }
            // Not maximal on the left: part of a longer repeat starting earlier.
            if i > 0 && j > 0 && keys[i - 1] == keys[j - 1] && !keys[i - 1].is_empty() {
                continue;
            }
            let first = i..i + len;
            let second = j..j + len;
            let adjacent = j == i + len;
            let gap = words[j].start - words[i + len - 1].end;
            let continues = j + len < n && (i + len >= n || keys[i + len] != keys[j + len]);
            let kind = if len == 1 {
                DuplicateKind::RepeatedWord
            } else if !adjacent {
                DuplicateKind::NonConsecutive
            } else if continues && !sentence_end(&words[i + len - 1].text) {
                DuplicateKind::FalseStart
            } else {
                DuplicateKind::RepeatedPhrase
            };
            // Context layer: rule-based and explainable (no LLM). Deliberate repeats must
            // survive: flag and score down rather than proposing a confident cut.
            let mut reasons: Vec<String> = Vec::new();
            let mut context: f32 = if adjacent { 0.88 } else { 0.55 };
            let mut intentional = false;
            if adjacent {
                reasons.push("the repeat follows immediately, like a restart".into());
                if gap > Tick(TICKS_PER_SECOND * 3 / 2) {
                    context -= 0.25;
                    intentional = true;
                    reasons.push("a long pause separates the occurrences, as in deliberate emphasis".into());
                }
            } else {
                reasons.push("the phrase recurs later with other speech between".into());
            }
            let between = &words[i + len..j];
            if between.iter().any(|w| w.text.contains(['؟', '?'])) || words[i + len - 1].text.contains(['؟', '?']) {
                context -= 0.35;
                intentional = true;
                reasons.push("a question is involved; the repeat may be a question–answer echo".into());
            }
            if words[i + len - 1].text.contains('!') || words[j + len - 1].text.contains('!') {
                context -= 0.3;
                intentional = true;
                reasons.push("exclamation suggests emphasis, not a mistake".into());
            }
            if !adjacent && between.iter().any(|w| sentence_end(&w.text)) {
                context -= 0.2;
                intentional = true;
                reasons.push("a sentence boundary separates the occurrences; parallel structure is possible".into());
            }
            if between.iter().any(|w| w.text.contains(['،', ','])) {
                context -= 0.15;
                intentional = true;
                reasons.push("list punctuation between the occurrences; the repeat may be a list item".into());
            }
            let speakers: Vec<&Option<String>> = words[first.clone()].iter().chain(&words[second.clone()]).map(|w| &w.speaker).collect();
            if speakers.iter().any(|s| *s != speakers[0]) {
                context -= 0.4;
                intentional = true;
                reasons.push("the occurrences are not all the same speaker".into());
            }
            let uncertain = words[first.clone()].iter().chain(&words[second.clone()]).any(SeqWord::is_uncertain);
            let mut text_score = (0.55 + 0.1 * len as f32).min(0.95);
            if uncertain {
                text_score -= 0.25;
                context -= 0.15;
                reasons.push("an uncertain transcript word is involved; the match may be a recognition error".into());
            }
            reasons.push(format!("{len} word(s) match after Arabic-aware normalisation"));
            found.push(DuplicateCandidate {
                first,
                second,
                kind,
                text_score: text_score.clamp(0.05, 0.97),
                context_score: context.clamp(0.05, 0.97),
                possibly_intentional: intentional,
                reasons,
            });
        }
    }
    // Longest, most confident first; drop candidates overlapping a kept one's ranges so a
    // sentence repeat is not also reported as every phrase inside it.
    found.sort_by(|a, b| {
        b.first.len().cmp(&a.first.len()).then_with(|| (b.text_score + b.context_score).partial_cmp(&(a.text_score + a.context_score)).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut kept: Vec<DuplicateCandidate> = Vec::new();
    for c in found {
        let overlaps = |r: &std::ops::Range<usize>, k: &DuplicateCandidate| {
            (r.start < k.first.end && k.first.start < r.end) || (r.start < k.second.end && k.second.start < r.end)
        };
        if kept.iter().any(|k| overlaps(&c.first, k) || overlaps(&c.second, k)) {
            continue;
        }
        kept.push(c);
    }
    kept.sort_by_key(|c| c.first.start);
    kept
}

/// Sort and merge ranges (overlapping or touching).
pub fn merge_ranges(mut r: Vec<TimeRange>) -> Vec<TimeRange> {
    r.sort_by_key(|x| x.start);
    let mut out: Vec<TimeRange> = Vec::new();
    for x in r {
        match out.last_mut() {
            Some(l) if x.start <= l.end() => *l = TimeRange::from_bounds(l.start, l.end().max(x.end())),
            _ => out.push(x),
        }
    }
    out
}

/// Extract every range (remove it and close the gap) on the named `tracks` plus every unlocked
/// sync-locked track and sync-locked caption track, right to left so earlier ranges keep their
/// positions. Tracks that are neither named nor sync-locked are not cut — a music or B-roll
/// track does not lose material merely because it is unlocked (it falls out of sync instead,
/// which the caller is responsible for warning about). Locked tracks are never modified.
/// Returns the total time removed.
pub fn extract_ranges(seq: &mut Sequence, tracks: &[TrackId], ranges: Vec<TimeRange>, ctx: &mut EditCtx) -> Tick {
    let mut total = Tick::ZERO;
    for r in merge_ranges(ranges).into_iter().rev() {
        if r.duration <= Tick::ZERO {
            continue;
        }
        crate::extract(seq, tracks, r, ctx);
        total += r.duration;
    }
    total
}

/// Lift every range on the named `tracks` only, leaving gaps; later material does not move and
/// sync-locked tracks are not lifted. Locked tracks are never modified. Returns the total time
/// lifted.
pub fn lift_ranges(seq: &mut Sequence, tracks: &[TrackId], ranges: Vec<TimeRange>, ctx: &mut EditCtx) -> Tick {
    let mut total = Tick::ZERO;
    for r in merge_ranges(ranges).into_iter().rev() {
        if r.duration <= Tick::ZERO {
            continue;
        }
        crate::lift(seq, tracks, r, ctx);
        total += r.duration;
    }
    total
}

/// Ripple-delete every range on every unlocked track (and sync-locked caption tracks), right to
/// left so earlier ranges keep their positions. Returns the total time removed.
pub fn ripple_delete_ranges(seq: &mut Sequence, ranges: Vec<TimeRange>, ctx: &mut EditCtx) -> Tick {
    let tracks: Vec<TrackId> = seq.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
    extract_ranges(seq, &tracks, ranges, ctx)
}

/// Rules for Create Captions from a transcript (Premiere's dialog defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionRules {
    /// Maximum characters per line.
    pub max_chars: usize,
    /// Lines per caption (1 = single, 2 = double).
    pub lines: usize,
    /// Minimum caption duration; a short caption is extended into the silence after it, never
    /// over the next one.
    pub min_duration: Tick,
    /// Longest caption.
    pub max_duration: Tick,
    /// Frames left empty between consecutive captions.
    pub gap_frames: i64,
    /// A pause at least this long starts a new caption.
    pub break_pause: Tick,
}

impl Default for CaptionRules {
    fn default() -> Self {
        Self {
            max_chars: 42,
            lines: 2,
            min_duration: Tick(TICKS_PER_SECOND),
            max_duration: Tick(7 * TICKS_PER_SECOND),
            gap_frames: 0,
            break_pause: Tick(TICKS_PER_SECOND),
        }
    }
}

/// A caption block made from words.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionBlock {
    pub start: Tick,
    pub end: Tick,
    /// Lines joined by `\n`.
    pub text: String,
    pub speaker: Option<String>,
    /// The word index range it shows.
    pub words: std::ops::Range<usize>,
    /// Per-word timings (offsets from the block start) and byte ranges in `text`, for
    /// kinetic captions. The text is the words as spoken, joined — never rewritten.
    pub word_spans: Vec<CaptionWord>,
}

/// Lay words out as caption blocks: words fill lines of at most `max_chars` (a longer single word
/// gets a line of its own) and blocks of `lines` lines; a new block starts at a speaker change,
/// at a pause of `break_pause`, after `max_duration`, or after sentence-ending punctuation once the
/// block is past half full. Times are snapped to frames, blocks never overlap and keep
/// `gap_frames` between them.
pub fn caption_blocks(words: &[SeqWord], rules: &CaptionRules, rate: FrameRate) -> Vec<CaptionBlock> {
    let max_chars = rules.max_chars.max(1);
    let max_lines = rules.lines.max(1);
    let cap_chars = max_chars * max_lines;
    let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
    let mut a = 0;
    let mut lines: Vec<usize> = vec![0];
    for i in 0..words.len() {
        let w = &words[i];
        let len = w.text.chars().count();
        if i > a {
            let prev = &words[i - 1];
            let cur = *lines.last().unwrap_or(&0);
            let fits_line = cur + 1 + len <= max_chars;
            let fits = fits_line || lines.len() < max_lines;
            let used: usize = lines.iter().sum::<usize>() + lines.len() - 1;
            let sentence_end = prev.text.ends_with(['.', '?', '!', '؟', '…']) && used * 2 >= cap_chars;
            let brk =
                !fits || w.speaker != prev.speaker || w.start - prev.end >= rules.break_pause || w.end - words[a].start > rules.max_duration || sentence_end;
            if brk {
                groups.push(a..i);
                a = i;
                lines = vec![len];
                continue;
            }
            if fits_line {
                if let Some(l) = lines.last_mut() {
                    *l += 1 + len;
                }
            } else {
                lines.push(len);
            }
        } else {
            lines = vec![len];
        }
    }
    if a < words.len() {
        groups.push(a..words.len());
    }
    // text, frame-snapped times
    let fd = rate.frame_duration();
    let gap = Tick(fd.0 * rules.gap_frames.max(0));
    let mut out: Vec<CaptionBlock> = Vec::new();
    for g in groups {
        let mut text_lines: Vec<String> = vec![String::new()];
        // byte offset of each word in the joined text, tracked as the lines are built so
        // kinetic highlighting can restyle the shaped glyphs of exactly that word
        let mut spans: Vec<(usize, usize)> = Vec::with_capacity(g.len());
        let mut byte = 0usize;
        for w in &words[g.clone()] {
            let Some(l) = text_lines.last_mut() else { break };
            if l.is_empty() {
                spans.push((byte, byte + w.text.len()));
                byte += w.text.len();
                l.push_str(&w.text);
            } else if l.chars().count() + 1 + w.text.chars().count() <= max_chars {
                spans.push((byte + 1, byte + 1 + w.text.len()));
                byte += 1 + w.text.len();
                l.push(' ');
                l.push_str(&w.text);
            } else {
                spans.push((byte + 1, byte + 1 + w.text.len()));
                byte += 1 + w.text.len();
                text_lines.push(w.text.clone());
            }
        }
        let start = rate.snap(words[g.start].start);
        let mut end = rate.snap(words[g.end - 1].end);
        if end < words[g.end - 1].end {
            end += fd;
        }
        let word_spans = words[g.clone()]
            .iter()
            .zip(&spans)
            .map(|(w, &(byte_start, byte_end))| CaptionWord {
                start: (w.start - start).max(Tick::ZERO),
                end: (w.end - start).max((w.start - start).max(Tick::ZERO)),
                byte_start,
                byte_end,
                confidence: w.confidence,
            })
            .collect();
        out.push(CaptionBlock {
            start,
            end: end.max(start + fd),
            text: text_lines.join("\n"),
            speaker: words[g.start].speaker.clone(),
            words: g,
            word_spans,
        });
    }
    // no overlaps, minimum duration (into the silence after a block, never over the next one)
    for i in 0..out.len() {
        if i > 0 {
            let min_start = out[i - 1].end + gap;
            if out[i].start < min_start {
                // word offsets are relative to the block start: shift them with it
                let shift = min_start - out[i].start;
                for w in &mut out[i].word_spans {
                    w.start = (w.start - shift).max(Tick::ZERO);
                    w.end = (w.end - shift).max(w.start);
                }
                out[i].start = min_start;
                out[i].end = out[i].end.max(min_start + fd);
            }
        }
        let next = out.get(i + 1).map(|n| n.start);
        let b = &mut out[i];
        if b.end - b.start < rules.min_duration {
            let want = b.start + rules.min_duration;
            let mut e = rate.snap(want);
            if e < want {
                e += fd;
            }
            b.end = e;
        }
        if let Some(n) = next {
            b.end = b.end.min(n - gap).max(b.start + fd);
        }
    }
    out
}

/// Caption blocks as captions (ids from `ctx`).
pub fn blocks_to_captions(blocks: &[CaptionBlock], ctx: &mut EditCtx) -> Vec<Caption> {
    blocks
        .iter()
        .map(|b| Caption {
            id: ClipId(ctx.alloc()),
            start: b.start,
            duration: b.end - b.start,
            text: b.text.clone(),
            speaker: b.speaker.clone(),
            cue_id: None,
            settings: String::new(),
            words: b.word_spans.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests;
