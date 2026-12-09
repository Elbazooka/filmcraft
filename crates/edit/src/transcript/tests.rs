//! Deterministic tests of the transcript → sequence mapping and the text-based edits, on the
//! hand-made interview transcript (`tests/fixtures/interview.transcript.json`, 10 s, two speakers,
//! a 2 s pause after "show.", fillers "Um," and "uh", phrase "you know.").

use super::*;
use filmcraft_project::{Label, Project, SequenceSettings, TrackItem};
use filmcraft_time::FrameRate;

const R: FrameRate = FrameRate { num: 25, den: 1 };
const MEDIA: ItemId = ItemId(1);

fn s(x: f64) -> Tick {
    Tick((x * TICKS_PER_SECOND as f64).round() as i64)
}

fn fixture() -> Transcript {
    let mut t: Transcript = serde_json::from_str(include_str!("../../tests/fixtures/interview.transcript.json")).unwrap();
    t.normalize();
    t.check().unwrap();
    t
}

fn transcripts() -> Transcripts {
    let mut m = Transcripts::new();
    m.insert(MEDIA, Arc::new(fixture()));
    m
}

fn seq() -> Sequence {
    let mut p = Project::new("t");
    let id = p.new_sequence("s", SequenceSettings { frame_rate: R, ..Default::default() }, 1, 2, None);
    p.sequence(id).unwrap().clone()
}

fn clip(id: u64, start: f64, dur: f64, src_in: f64) -> TrackItem {
    TrackItem {
        custom_label_color: None,
        id: ClipId(id),
        item: MEDIA,
        name: "interview".into(),
        label: Label::Iris,
        start: s(start),
        duration: s(dur),
        source_in: s(src_in),
        speed: 1.0,
        reverse: false,
        enabled: true,
        link: None,
        group: None,
        effects: vec![],
        markers: vec![],
        gain_db: 0.0,
        frame_hold: None,
        scale_to_frame: false,
        essential: None,
        multicam: None,
        time_interpolation: Default::default(),
        maintain_pitch: false,
        hold_filters: false,
        field_options: None,
        source_channels: Vec::new(),
        audio_stream: 0,
        graphic: None,
    }
}

fn texts(w: &[SeqWord]) -> Vec<&str> {
    w.iter().map(|w| w.text.as_str()).collect()
}

fn media_dur(_: ItemId) -> Option<Tick> {
    Some(s(10.0))
}

fn whole() -> Sequence {
    let mut q = seq();
    q.audio_tracks[0].items.push(clip(100, 0.0, 10.0, 0.0));
    q
}

#[test]
fn words_map_through_the_clip() {
    let mut q = seq();
    // media 3.5 s – 6.5 s at timeline 2 s
    q.audio_tracks[0].items.push(clip(100, 2.0, 3.0, 3.5));
    let w = sequence_words(&q, &transcripts(), Some);
    assert_eq!(texts(&w), ["Um,", "today", "we", "talk", "about", "rivers."]);
    assert_eq!(w[0].start, s(2.2));
    assert_eq!(w[0].end, s(2.5));
    assert_eq!(w[5].end, s(4.4));
    assert!(w.iter().all(|x| x.clip == ClipId(100) && x.item == MEDIA && x.track == 0));
    assert_eq!(w[0].index, 4);
    assert_eq!(w[0].speaker.as_deref(), Some("Speaker 1"));
}

#[test]
fn a_cut_word_is_kept_by_its_midpoint_and_clamped() {
    let mut q = seq();
    // cut inside "show." (1.20–1.70, midpoint 1.45): the clip starts at media 1.4
    q.audio_tracks[0].items.push(clip(100, 0.0, 1.0, 1.4));
    let w = sequence_words(&q, &transcripts(), Some);
    assert_eq!(texts(&w), ["show."]);
    assert_eq!(w[0].start, Tick::ZERO);
    assert_eq!(w[0].end, s(0.3));
}

#[test]
fn speed_scales_word_times() {
    let mut q = seq();
    let mut c = clip(100, 0.0, 5.0, 0.0);
    c.speed = 2.0;
    q.audio_tracks[0].items.push(c);
    let w = sequence_words(&q, &transcripts(), Some);
    assert_eq!(w.len(), 20);
    assert_eq!((w[3].start, w[3].end), (s(0.6), s(0.85)));
}

#[test]
fn duplicate_tracks_read_once_and_disabled_or_reversed_clips_are_silent() {
    let mut q = whole();
    q.audio_tracks[1].items.push(clip(101, 0.0, 10.0, 0.0));
    let w = sequence_words(&q, &transcripts(), Some);
    assert_eq!(w.len(), 20);
    assert!(w.iter().all(|x| x.track == 0));
    q.audio_tracks[0].items[0].enabled = false;
    let w = sequence_words(&q, &transcripts(), Some);
    assert_eq!(w.len(), 20);
    assert!(w.iter().all(|x| x.track == 1));
    q.audio_tracks[1].items[0].reverse = true;
    assert!(sequence_words(&q, &transcripts(), Some).is_empty());
}

#[test]
fn two_clips_of_the_same_media_repeat_words_in_edit_order() {
    let mut q = seq();
    // "rivers." twice: media 5.3–5.9 at 0 s and again at 1 s
    q.audio_tracks[0].items.push(clip(100, 0.0, 1.0, 5.2));
    q.audio_tracks[0].items.push(clip(101, 1.0, 1.0, 5.2));
    let w = sequence_words(&q, &transcripts(), Some);
    assert_eq!(texts(&w), ["rivers.", "rivers."]);
    assert_eq!(w[1].start, s(1.1));
    assert_eq!(w[1].clip, ClipId(101));
}

#[test]
fn search_word_at_and_paragraphs() {
    let w = sequence_words(&whole(), &transcripts(), Some);
    assert_eq!(search(&w, "rivers"), vec![9..10, 17..18]);
    assert_eq!(search(&w, "YOU kn"), vec![18..20]);
    assert_eq!(search(&w, "talk about"), vec![7..9]);
    assert!(search(&w, "  ").is_empty());
    assert_eq!(word_at(&w, s(4.2)), Some(5));
    assert_eq!(word_at(&w, s(2.5)), None); // in the pause
    assert_eq!(word_at(&w, s(0.1)), None);
    // pause ≥ 1.5 s after "show.", speaker change before "Thanks"
    assert_eq!(paragraphs(&w, s(1.5)), vec![0..4, 4..10, 10..20]);
}

#[test]
fn word_ranges_snap_outward() {
    let w = sequence_words(&whole(), &transcripts(), Some);
    // "Welcome to the show." 0.50–1.70 → frames 12..43 (0.48–1.72)
    let r = word_range(&w, 3, 0, R).unwrap();
    assert_eq!((r.start, r.end()), (s(0.48), s(1.72)));
    let m = media_word_range(&fixture(), 4, 9, R).unwrap();
    assert_eq!((m.start, m.end()), (s(3.68), s(5.92)));
    assert!(word_range(&w, 0, 99, R).is_none());
}

#[test]
fn extract_text_closes_the_gap() {
    let mut q = whole();
    let w = sequence_words(&q, &transcripts(), Some);
    let r = word_range(&w, 0, 3, R).unwrap();
    let mut next = 1000;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    let tracks: Vec<TrackId> = q.all_tracks().map(|t| t.id).collect();
    crate::extract(&mut q, &tracks, r, &mut ctx);
    q.check().unwrap();
    let w2 = sequence_words(&q, &transcripts(), Some);
    assert_eq!(w2.len(), 16);
    assert_eq!(w2[0].text, "Um,");
    assert_eq!(w2[0].start, s(3.70) - r.duration);
}

#[test]
fn pauses_are_found_and_removed_in_one_pass() {
    let mut q = whole();
    let w = sequence_words(&q, &transcripts(), Some);
    // only the 2 s pause after "show." is ≥ 1 s; 0.1 s is kept on each side
    let p = find_pauses(&w, s(1.0), s(0.1), R);
    assert_eq!(p.len(), 1);
    assert_eq!((p[0].start, p[0].end()), (s(1.80), s(3.60)));
    // 0.4 s threshold also finds 5.90→6.40 and 7.60→8.00
    let p2 = find_pauses(&w, s(0.4), s(0.1), R);
    assert_eq!(p2.len(), 3);
    let mut next = 1000;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    let removed = ripple_delete_ranges(&mut q, p2.clone(), &mut ctx);
    q.check().unwrap();
    assert_eq!(removed, p2.iter().map(|r| r.duration).fold(Tick::ZERO, |a, b| a + b));
    let w2 = sequence_words(&q, &transcripts(), Some);
    assert_eq!(texts(&w2), texts(&w));
    // the long pause is now 0.2 s
    assert_eq!(w2[4].start - w2[3].end, s(0.2));
    assert_eq!(w2.last().unwrap().end, s(10.0) - removed);
    assert!(find_pauses(&w2, s(0.4), s(0.1), R).is_empty());
}

#[test]
fn fillers_are_found_with_phrases_and_removed() {
    let mut q = whole();
    let w = sequence_words(&q, &transcripts(), Some);
    let defaults: Vec<String> = DEFAULT_FILLERS.iter().map(|x| x.to_string()).collect();
    let hits = find_fillers(&w, &defaults);
    assert_eq!(hits, vec![4..5, 15..16]);
    let mut more = defaults.clone();
    more.push("You know".into());
    more.push("you".into());
    assert_eq!(find_fillers(&w, &more), vec![4..5, 15..16, 18..20]);
    let ranges = filler_ranges(&w, &hits, R);
    // "Um," 3.70–4.00 → nearest frames 3.68–4.00; "uh" 8.20–8.50 → 8.20–8.48
    assert_eq!(ranges.iter().map(|r| (r.start, r.end())).collect::<Vec<_>>(), vec![(s(3.68), s(4.00)), (s(8.20), s(8.48))]);
    let mut next = 1000;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    ripple_delete_ranges(&mut q, ranges, &mut ctx);
    q.check().unwrap();
    let w2 = sequence_words(&q, &transcripts(), Some);
    assert_eq!(w2.len(), 18);
    assert!(find_fillers(&w2, &defaults).is_empty());
    assert_eq!(q.audio_tracks[0].items.len(), 3);
}

#[test]
fn merge_ranges_joins_overlaps() {
    let r = |a: f64, b: f64| TimeRange::from_bounds(s(a), s(b));
    let m = merge_ranges(vec![r(5.0, 6.0), r(1.0, 2.0), r(1.5, 3.0), r(3.0, 4.0)]);
    assert_eq!(m, vec![r(1.0, 4.0), r(5.0, 6.0)]);
}

fn check_blocks(b: &[CaptionBlock], rules: &CaptionRules) {
    for (i, x) in b.iter().enumerate() {
        assert!(x.end > x.start, "{x:?}");
        assert_eq!(R.snap(x.start), x.start);
        assert_eq!(R.snap(x.end), x.end);
        let lines: Vec<&str> = x.text.lines().collect();
        assert!(lines.len() <= rules.lines, "{x:?}");
        assert!(lines.iter().all(|l| l.chars().count() <= rules.max_chars), "{x:?}");
        if i > 0 {
            assert!(x.start >= b[i - 1].end + Tick(R.frame_duration().0 * rules.gap_frames), "{:?} overlaps {:?}", b[i - 1], x);
        }
    }
}

#[test]
fn captions_follow_line_length_speaker_and_pause_rules() {
    let w = sequence_words(&whole(), &transcripts(), Some);
    let rules = CaptionRules::default();
    let b = caption_blocks(&w, &rules, R);
    check_blocks(&b, &rules);
    assert_eq!(
        b.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(),
        ["Welcome to the show.", "Um, today we talk about rivers.", "Thanks for having me. I uh love rivers,\nyou know."]
    );
    assert_eq!((b[0].start, b[0].end), (s(0.48), s(1.72)));
    assert_eq!(b[2].speaker.as_deref(), Some("Speaker 2"));
    assert_eq!(b[2].words, 10..20);

    // single 20-character lines, two-frame gaps, 3 s minimum
    let tight = CaptionRules { max_chars: 20, lines: 1, gap_frames: 2, min_duration: s(3.0), ..Default::default() };
    let b = caption_blocks(&w, &tight, R);
    check_blocks(&b, &tight);
    assert!(b.len() >= 5);
    // the first block is extended to 3 s (room before "Um,")
    assert_eq!(b[0].end - b[0].start, s(3.0));
    // every word is shown exactly once, in order
    let all: Vec<usize> = b.iter().flat_map(|x| x.words.clone()).collect();
    assert_eq!(all, (0..20).collect::<Vec<_>>());
}

#[test]
fn captions_never_overlap_with_dense_words() {
    // 30 one-frame words back to back
    let words: Vec<SeqWord> = (0..30)
        .map(|i| SeqWord {
            text: format!("w{i}."),
            start: R.tick_of(i),
            end: R.tick_of(i + 1),
            clip: ClipId(1),
            item: MEDIA,
            index: i as usize,
            track: 0,
            speaker: if i % 3 == 0 { Some("A".into()) } else { Some("B".into()) },
            confidence: 1.0,
        })
        .collect();
    let rules = CaptionRules { gap_frames: 1, ..Default::default() };
    let b = caption_blocks(&words, &rules, R);
    check_blocks(&b, &rules);
}

/// Higher-track coverage merges into sorted disjoint ranges and answers like the ranges it was
/// built from (a binary search, not a scan of every clip per word).
#[test]
fn coverage_merges_ranges_and_matches_a_linear_scan() {
    let r = |a: i64, b: i64| TimeRange::from_bounds(Tick(a), Tick(b));
    let ranges = [r(10, 20), r(15, 30), r(30, 35), r(50, 60), r(70, 70), r(90, 80), r(-5, 0)];
    let mut c = Coverage::default();
    c.add(ranges[..3].to_vec());
    c.add(ranges[3..].to_vec());
    assert_eq!(c.0, vec![(Tick(-5), Tick(0)), (Tick(10), Tick(35)), (Tick(50), Tick(60))]);
    for t in -10..100 {
        assert_eq!(c.contains(Tick(t)), ranges.iter().any(|x| x.contains(Tick(t))), "t = {t}");
    }
}

fn sw(text: &str, i: usize) -> SeqWord {
    SeqWord {
        text: text.into(),
        start: Tick(i as i64),
        end: Tick(i as i64 + 1),
        clip: ClipId(1),
        item: MEDIA,
        index: i,
        track: 0,
        speaker: None,
        confidence: 1.0,
    }
}

/// The straightforward search: restart the query at every position.
fn naive_search(words: &[SeqWord], query: &str) -> Vec<std::ops::Range<usize>> {
    let q: Vec<String> = query.split_whitespace().map(filmcraft_project::transcript::normalize_word).filter(|s| !s.is_empty()).collect();
    let norm: Vec<String> = words.iter().map(SeqWord::normalized).collect();
    let mut out = Vec::new();
    for i in 0..norm.len().saturating_sub(q.len().saturating_sub(1)) {
        if !q.is_empty() && q.iter().enumerate().all(|(k, qw)| if k + 1 == q.len() { norm[i + k].starts_with(qw.as_str()) } else { norm[i + k] == *qw }) {
            out.push(i..i + q.len());
        }
    }
    out
}

#[test]
fn phrase_search_matches_the_plain_search_on_repeated_words() {
    let mut x = 12345u32;
    let mut next = || {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (x >> 16) as usize
    };
    for _ in 0..300 {
        let words: Vec<SeqWord> = (0..(next() % 30)).map(|i| sw(["a", "ab", "b"][next() % 3], i)).collect();
        let query: Vec<&str> = (0..(1 + next() % 5)).map(|_| ["a", "ab", "b"][next() % 3]).collect();
        let query = query.join(" ");
        assert_eq!(search(&words, &query), naive_search(&words, &query), "{query:?}");
    }
}

#[test]
fn a_long_repeated_prefix_does_not_make_search_quadratic() {
    let words: Vec<SeqWord> = (0..20_000).map(|i| sw("a", i)).collect();
    let query = format!("{}b", "a ".repeat(5_000));
    // (a quadratic search would need ~10^8 comparisons here; the result is the check, not a clock)
    assert!(search(&words, &query).is_empty());
}

/// A linked V1/A1 pair plus an A2 music clip that is not sync-locked, and a sync-locked caption
/// track with one caption after the pause. The pause to remove is 4 s..6 s.
fn linked_seq() -> Sequence {
    let mut q = seq();
    let mut v = clip(100, 0.0, 10.0, 0.0);
    v.link = Some(7);
    let mut a = clip(101, 0.0, 10.0, 0.0);
    a.link = Some(7);
    q.video_tracks[0].items.push(v);
    q.audio_tracks[0].items.push(a);
    q.audio_tracks[1].items.push(clip(102, 0.0, 10.0, 0.0));
    q.audio_tracks[1].sync_lock = false;
    let mut ct = filmcraft_project::CaptionTrack::new(TrackId(900), "Subtitle".into(), filmcraft_project::CaptionFormat::Subtitle);
    ct.captions.push(Caption { id: ClipId(200), start: s(7.0), duration: s(1.0), text: "after".into(), speaker: None, cue_id: None, settings: String::new(), words: Vec::new() });
    q.caption_tracks.push(ct);
    q
}

fn ctx(next: &mut u64) -> EditCtx<'_> {
    EditCtx { next_id: next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() }
}

#[test]
fn extract_ranges_cuts_named_and_sync_locked_tracks_but_not_unlocked_others() {
    let mut q = linked_seq();
    let mut next = 1000;
    let tracks = vec![q.video_tracks[0].id, q.audio_tracks[0].id];
    let removed = extract_ranges(&mut q, &tracks, vec![TimeRange::from_bounds(s(4.0), s(6.0))], &mut ctx(&mut next));
    assert_eq!(removed, s(2.0));
    // The linked pair is two pieces each, still in sync, closing the gap.
    for items in [&q.video_tracks[0].items, &q.audio_tracks[0].items] {
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].range(), TimeRange::from_bounds(s(0.0), s(4.0)));
        assert_eq!(items[1].range(), TimeRange::from_bounds(s(4.0), s(8.0)));
        assert_eq!(items[1].source_in, s(6.0), "the right piece keeps its media time");
    }
    assert_eq!(q.video_tracks[0].items[1].link, q.audio_tracks[0].items[1].link, "right pieces stay linked");
    // The non-sync-locked music track is untouched (it falls out of sync; the caller warns).
    assert_eq!(q.audio_tracks[1].items.len(), 1);
    assert_eq!(q.audio_tracks[1].items[0].range(), TimeRange::from_bounds(s(0.0), s(10.0)));
    // The sync-locked caption follows the ripple.
    assert_eq!(q.caption_tracks[0].captions[0].start, s(5.0));
    q.check().unwrap();
}

#[test]
fn extract_ranges_moves_sync_locked_tracks_that_were_not_named() {
    let mut q = linked_seq();
    q.audio_tracks[1].sync_lock = true;
    let mut next = 1000;
    let tracks = vec![q.video_tracks[0].id, q.audio_tracks[0].id];
    extract_ranges(&mut q, &tracks, vec![TimeRange::from_bounds(s(4.0), s(6.0))], &mut ctx(&mut next));
    assert_eq!(q.audio_tracks[1].items.len(), 2, "sync-locked A2 is extracted too");
    assert_eq!(q.audio_tracks[1].items[1].start, s(4.0));
    q.check().unwrap();
}

#[test]
fn lift_ranges_leaves_gaps_and_shifts_nothing() {
    let mut q = linked_seq();
    let mut next = 1000;
    let tracks = vec![q.video_tracks[0].id, q.audio_tracks[0].id];
    let lifted = lift_ranges(&mut q, &tracks, vec![TimeRange::from_bounds(s(4.0), s(6.0))], &mut ctx(&mut next));
    assert_eq!(lifted, s(2.0));
    for items in [&q.video_tracks[0].items, &q.audio_tracks[0].items] {
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].range(), TimeRange::from_bounds(s(6.0), s(10.0)), "later material stays put");
    }
    assert_eq!(q.caption_tracks[0].captions[0].start, s(7.0), "captions are not lifted");
    q.check().unwrap();
}

#[test]
fn extract_ranges_merges_and_removes_right_to_left() {
    let mut q = linked_seq();
    let mut next = 1000;
    let tracks = vec![q.video_tracks[0].id, q.audio_tracks[0].id];
    // Overlapping and out-of-order ranges merge into 2..3 and 5..7.
    let removed = extract_ranges(
        &mut q,
        &tracks,
        vec![TimeRange::from_bounds(s(5.0), s(6.0)), TimeRange::from_bounds(s(2.0), s(3.0)), TimeRange::from_bounds(s(5.5), s(7.0))],
        &mut ctx(&mut next),
    );
    assert_eq!(removed, s(3.0));
    let spans: Vec<TimeRange> = q.audio_tracks[0].items.iter().map(|i| i.range()).collect();
    assert_eq!(
        spans,
        vec![TimeRange::from_bounds(s(0.0), s(2.0)), TimeRange::from_bounds(s(2.0), s(4.0)), TimeRange::from_bounds(s(4.0), s(7.0))]
    );
    q.check().unwrap();
}

#[test]
fn locked_tracks_are_never_modified_by_range_removal() {
    let mut q = linked_seq();
    q.audio_tracks[0].locked = true;
    let mut next = 1000;
    let tracks = vec![q.video_tracks[0].id, q.audio_tracks[0].id];
    extract_ranges(&mut q, &tracks, vec![TimeRange::from_bounds(s(4.0), s(6.0))], &mut ctx(&mut next));
    assert_eq!(q.audio_tracks[0].items.len(), 1, "locked A1 untouched (the engine refuses this case before applying)");
    assert_eq!(q.audio_tracks[0].items[0].range(), TimeRange::from_bounds(s(0.0), s(10.0)));
}

fn seq_words(list: &[(&str, f32)]) -> Vec<SeqWord> {
    list.iter()
        .enumerate()
        .map(|(i, (text, confidence))| SeqWord {
            text: text.to_string(),
            start: s(i as f64),
            end: s(i as f64 + 0.5),
            clip: ClipId(1),
            item: MEDIA,
            index: i,
            track: 0,
            speaker: None,
            confidence: *confidence,
        })
        .collect()
}

#[test]
fn egyptian_filler_tiers_never_auto_remove_meaning() {
    // آه means "yes"; يعني/بص/كدة are discourse markers; only the hesitation is auto.
    let w = seq_words(&[("آه", 1.0), ("يعنى", 1.0), ("بصّ", 1.0), ("كدة", 1.0), ("اممم", 1.0), ("على", 1.0), ("فكرة", 1.0), ("تمام", 1.0)]);
    let auto: Vec<String> = ARABIC_FILLERS_AUTO.iter().map(|x| x.to_string()).collect();
    let review: Vec<String> = ARABIC_FILLERS_REVIEW.iter().map(|x| x.to_string()).collect();
    let hits = find_filler_hits(&w, &auto, &review);
    let tier = |i: usize| hits.iter().find(|h| h.range.start == i).map(|h| h.tier);
    assert_eq!(tier(0), Some(FillerTier::Review), "آه (yes) is never auto-removed");
    assert_eq!(tier(1), Some(FillerTier::Review), "يعنى variant matches يعني, review-only");
    assert_eq!(tier(2), Some(FillerTier::Review));
    assert_eq!(tier(3), Some(FillerTier::Review), "كدة variant matches كده, review-only");
    assert_eq!(tier(4), Some(FillerTier::Auto), "hesitation sound is auto-eligible");
    assert!(hits.iter().any(|h| h.range == (5..7) && h.tier == FillerTier::Review), "phrase على فكرة: {hits:?}");
    assert_eq!(tier(7), Some(FillerTier::Review));
    // Tier B is disjoint from Tier A by match key, so nothing can be both.
    let a: Vec<String> = ARABIC_FILLERS_AUTO.iter().map(|x| filler_match_key(x)).collect();
    assert!(ARABIC_FILLERS_REVIEW.iter().all(|x| !a.contains(&filler_match_key(x))));
}

#[test]
fn filler_match_key_folds_arabic_variants_only_for_matching() {
    assert_eq!(filler_match_key("يعنى،"), filler_match_key("يعني"));
    assert_eq!(filler_match_key("كدة"), filler_match_key("كده"));
    assert_eq!(filler_match_key("آه"), filler_match_key("اه"));
    assert_eq!(filler_match_key("أصل"), filler_match_key("اصل"));
    assert_eq!(filler_match_key("بصّ"), filler_match_key("بص"));
    assert_eq!(filler_match_key("حرفيًّا"), filler_match_key("حرفيا"));
    assert_eq!(filler_match_key("Um,"), "um");
}

#[test]
fn uncertain_filler_hit_is_demoted_to_review() {
    let w = seq_words(&[("اممم", 0.3), ("ممم", 0.95)]);
    let auto: Vec<String> = ARABIC_FILLERS_AUTO.iter().map(|x| x.to_string()).collect();
    let hits = find_filler_hits(&w, &auto, &[]);
    assert_eq!(hits[0].tier, FillerTier::Review, "low-confidence hesitation must be reviewed");
    assert_eq!(hits[1].tier, FillerTier::Auto);
}

fn dup_words(list: &[&str]) -> Vec<SeqWord> {
    seq_words(&list.iter().map(|t| (*t, 1.0)).collect::<Vec<_>>())
}

#[test]
fn duplicate_exact_phrase_and_false_start() {
    // Restart: the phrase is started, abandoned and said again in full.
    let w = dup_words(&["رحنا", "السوق", "رحنا", "السوق", "واشترينا", "خضار"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!((c[0].first.clone(), c[0].second.clone()), (0..2, 2..4));
    assert_eq!(c[0].kind, DuplicateKind::FalseStart);
    assert!(!c[0].possibly_intentional);
    assert!(c[0].text_score > 0.5 && c[0].context_score > 0.5 && c[0].text_score < 1.0);

    // Whole sentence repeated immediately.
    let w = dup_words(&["البيت", "كان", "ضلمة.", "البيت", "كان", "ضلمة.", "وبعدين"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0].kind, DuplicateKind::RepeatedPhrase);
    assert_eq!(c[0].first.len(), 3);
}

#[test]
fn duplicate_stuttered_word() {
    let w = dup_words(&["أنا", "أنا", "كنت", "رايح"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0].kind, DuplicateKind::RepeatedWord);
    // The same word again later is ordinary speech, not a stutter.
    let w = dup_words(&["أنا", "كنت", "هناك", "وأنا", "رجعت"]);
    assert!(find_duplicates(&w, DuplicateOptions::default()).is_empty());
}

#[test]
fn duplicate_rhetorical_repeat_is_flagged_intentional() {
    // Emphasis with exclamation, and a question–answer echo: candidates may be listed for
    // review but must be flagged possibly intentional and scored down (spec §4: never cut
    // a deliberate repeat).
    let w = dup_words(&["خد", "بالك!", "خد", "بالك!", "من", "الحتة", "دي"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert_eq!(c.len(), 1, "{c:?}");
    assert!(c[0].possibly_intentional, "{c:?}");
    assert!(c[0].context_score < 0.7);

    let w = dup_words(&["رحت", "فين؟", "رحت", "فين؟", "سألته"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert!(c.iter().all(|x| x.possibly_intentional), "{c:?}");
}

#[test]
fn duplicate_similar_but_different_does_not_match() {
    // One shared word inside the window is not a repeated phrase.
    let w = dup_words(&["رحنا", "السوق", "امبارح", "ورجعنا", "البيت", "بالليل"]);
    assert!(find_duplicates(&w, DuplicateOptions::default()).is_empty());
    // A parallel structure across a sentence boundary is flagged, not confident.
    let w = dup_words(&["رحنا", "السوق", "امبارح.", "رحنا", "السوق", "النهارده", "كمان"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert!(c.iter().all(|x| x.possibly_intentional && x.kind == DuplicateKind::NonConsecutive), "{c:?}");
}

#[test]
fn duplicate_arabic_orthographic_variants_match() {
    // ى/ي and ة/ه variants of the same restart still match (matching only; text untouched).
    let w = dup_words(&["يعنى", "الكدة", "يعني", "الكده", "تمام"]);
    let c = find_duplicates(&w, DuplicateOptions::default());
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(w[0].text, "يعنى", "transcript text is never rewritten");
}

#[test]
fn duplicate_window_limits_search() {
    let w = dup_words(&["رحنا", "السوق", "وبعدين", "رحنا", "السوق"]);
    let narrow = DuplicateOptions { window: s(2.0), min_words: 2 };
    assert!(find_duplicates(&w, narrow).is_empty(), "second occurrence starts after the window");
    assert_eq!(find_duplicates(&w, DuplicateOptions::default()).len(), 1);
}

#[test]
fn caption_blocks_carry_arabic_word_timings_as_spoken() {
    // Egyptian dialect exactly as spoken: timings + byte ranges ride along for kinetic
    // captions, the text is never rewritten.
    let w = seq_words(&[("أهلا", 0.92), ("بيكم", 0.9), ("عاملين", 0.4), ("إيه؟", 0.95)]);
    let blocks = caption_blocks(&w, &CaptionRules::default(), R);
    assert_eq!(blocks.len(), 1);
    let b = &blocks[0];
    assert_eq!(b.text, "أهلا بيكم عاملين إيه؟");
    assert_eq!(b.word_spans.len(), 4);
    for (span, word) in b.word_spans.iter().zip(&w) {
        assert_eq!(&b.text[span.byte_start..span.byte_end], word.text);
        assert_eq!(span.confidence, word.confidence);
    }
    assert!(b.word_spans[2].is_uncertain());
    assert_eq!(b.word_spans[0].start, Tick::ZERO, "offsets are relative to the block");
    // and they survive into captions, valid against the caption text
    let mut next = 500;
    let caps = blocks_to_captions(&blocks, &mut ctx(&mut next));
    assert_eq!(caps[0].words.len(), 4);
    assert!(caps[0].words_valid());
    assert_eq!(caps[0].active_word(s(2.2)), Some(2));
}

