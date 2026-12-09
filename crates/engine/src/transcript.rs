//! Text-based editing commands (`transcript.*`): the Text panel ▸ Transcript tab.
//!
//! Transcripts belong to media items (`Project::transcripts`, media time); the sequence transcript
//! is derived from them ([`filmcraft_edit::transcript::sequence_words`]). Words of the sequence
//! transcript are addressed by index (`from`, `to`, inclusive), as `transcript.inspect` lists them.
//!
//! Speech recognition goes through a [`Transcriber`]: [`Session::transcriber`] when a host or a
//! test installed one, else the Whisper model named by `model` from `<data dir>/models` (needs the
//! engine feature `whisper`; without it `transcript.generate` fails with a clear error, and agents
//! can still bring their own transcript with `transcript.set`).
//!
//! With Settings ▸ Media Analysis & Transcription ▸ Cache analysis results for re-use set to
//! "In the Media Cache", recogniser results are kept in the media cache and reused for the same
//! file, model and options in any project ([`crate::transcript_cache`]); the result lists those
//! items in `cached`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};

use filmcraft_edit as edit;
use filmcraft_edit::transcript::{self as tx, CaptionRules, SeqWord};
use filmcraft_project::{CaptionFormat, CaptionTrack, ClipId, ItemId, ItemKind, Project, TrackId, Transcript};
use filmcraft_speech::{Options, SpeechError, Transcriber};
use filmcraft_time::{TICKS_PER_SECOND, Tick, TimeRange};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal, named: crate::commands::NamedKeys::NONE }
}

/// Where downloaded speech models live (`<data dir>/models`).
pub fn models_dir() -> Option<std::path::PathBuf> {
    crate::autosave::default_data_dir().map(|d| d.join("models"))
}

/// Whether this build can transcribe with Whisper (feature `whisper`).
pub fn speech_available() -> bool {
    filmcraft_speech::available()
}

/// The words of the active sequence's transcript. Clips of a subclip read the transcript of the
/// subclip's media item, where `transcript.generate` and `transcript.set` store it.
pub fn sequence_words(s: &Session) -> Vec<SeqWord> {
    match s.active_sequence() {
        Some(q) => tx::sequence_words(q, &s.project.transcripts, |item| media_item(s, item)),
        None => Vec::new(),
    }
}

fn has_transcript(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if sequence_words(s).is_empty() { Err("the sequence has no transcript (Transcribe first)".into()) } else { Ok(()) }
}

fn has_transcripts(s: &Session) -> std::result::Result<(), String> {
    if s.project.transcripts.is_empty() { Err("there are no transcripts".into()) } else { Ok(()) }
}

/// Why speech-to-text can't run in this build (no installed transcriber, built without `whisper`).
pub(crate) const NO_SPEECH: &str =
    "speech-to-text is not available in this build (built without the `whisper` feature); import a transcript with transcript.set instead";

/// `transcript.generate` can run: a host installed a transcriber or the build has speech-to-text
/// (#97: it reported enabled and then always failed).
pub(crate) fn can_transcribe(s: &Session) -> std::result::Result<(), String> {
    if s.transcriber.is_some() || speech_available() { Ok(()) } else { Err(NO_SPEECH.into()) }
}

/// `transcript.downloadModel` can run: built with `speech-download` (#98).
fn can_download(_: &Session) -> std::result::Result<(), String> {
    if cfg!(feature = "speech-download") {
        Ok(())
    } else {
        Err("model downloads are not available in this build (built without the `speech-download` feature)".into())
    }
}

/// The media item behind a project item (subclips resolve to their parent).
fn media_item(s: &Session, item: ItemId) -> Option<ItemId> {
    s.project.resolve_media(item).map(|(root, _, _)| root)
}

fn ids_p(p: &Value, k: &str) -> Option<Vec<ItemId>> {
    p.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(ItemId).collect())
}

/// Items to transcribe: `items` / `item`, else the Project panel selection, else the media of the
/// active sequence's enabled audio clips. Subclips resolve to their media; duplicates are removed.
fn targets(s: &Session, p: &Value) -> Vec<ItemId> {
    let mut raw = ids_p(p, "items").or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)])).unwrap_or_default();
    if raw.is_empty() {
        raw = s.state.project_selection.clone();
    }
    if raw.is_empty()
        && let Some(q) = s.active_sequence()
    {
        raw = q.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|it| it.enabled).map(|it| it.item).collect();
    }
    let mut out = Vec::new();
    for i in raw {
        if let Some(m) = media_item(s, i)
            && !out.contains(&m)
        {
            out.push(m);
        }
    }
    out
}

/// Which audio of the primary stream `transcript.generate` hears (`channel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    /// Every channel mixed down to mono (the default).
    Mix,
    /// One channel (0 = the first), for example the lavalier of a file that has a boom on another.
    One(usize),
}

fn channel_p(p: &Value) -> Result<Channel> {
    match p.get("channel") {
        None | Some(Value::Null) => Ok(Channel::Mix),
        Some(Value::String(v)) if v == "mix" => Ok(Channel::Mix),
        Some(v) => {
            // `try_from`: on a 32-bit target (wasm) a larger index must not wrap to a real channel.
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .map(Channel::One)
                .ok_or_else(|| bad("transcript.generate", "`channel` is a channel index (0 = the first) or \"mix\""))
        }
    }
}

/// Which part of each item `transcript.generate` transcribes.
#[derive(Clone, Copy, Debug)]
enum Span {
    /// The whole item.
    Whole,
    /// A media-time range (`range`), clamped to each item.
    Media(TimeRange),
    /// The active sequence's In to Out (`inOut`), mapped to the media of the clips inside it.
    InOut(TimeRange),
}

fn span_p(s: &Session, p: &Value) -> Result<Span> {
    let cmd = "transcript.generate";
    let range = p.get("range").filter(|v| !v.is_null());
    let in_out = bool_p(p, "inOut").unwrap_or(false);
    match (range, in_out) {
        (Some(_), true) => Err(bad(cmd, "pass `range` or `inOut`, not both")),
        (Some(r), false) => {
            let tick = |k: &str| r.get(k).and_then(Value::as_i64).map(Tick);
            let (Some(a), Some(b)) = (tick("start"), tick("end")) else {
                return Err(bad(cmd, "`range` needs `start` and `end` (media time, ticks)"));
            };
            if a < Tick::ZERO || b <= a {
                return Err(bad(cmd, "`range` must start at 0 or later and end after it starts"));
            }
            Ok(Span::Media(TimeRange::from_bounds(a, b)))
        }
        (None, true) => {
            let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
            if q.mark_in.is_none() && q.mark_out.is_none() {
                return Err(bad(cmd, "the sequence has no In or Out point"));
            }
            Ok(Span::InOut(crate::commands::in_out_range(s)?))
        }
        (None, false) => Ok(Span::Whole),
    }
}

/// The active sequence's clips that `transcript.generate` reads through In to Out: enabled audio
/// clips that play forward, as (media item, the clip's sequence range inside In to Out, the clip).
fn in_out_clips(s: &Session, seq: TimeRange) -> Vec<(ItemId, TimeRange, &filmcraft_project::TrackItem)> {
    let Some(q) = s.active_sequence() else { return Vec::new() };
    q.audio_tracks
        .iter()
        .flat_map(|t| t.items.iter())
        .filter(|it| it.enabled && !it.reverse && it.frame_hold.is_none() && it.speed > 0.0)
        .filter_map(|it| Some((media_item(s, it.item)?, it.range().intersect(&seq)?, it)))
        .collect()
}

/// Sorted, merged media ranges of `item` to transcribe for `span` (empty: nothing to transcribe).
fn media_ranges(s: &Session, item: ItemId, span: Span) -> Vec<TimeRange> {
    let Some(ItemKind::Media(m)) = s.project.item(item).map(|i| &i.kind) else { return Vec::new() };
    let whole = TimeRange::from_bounds(Tick::ZERO, m.duration());
    let mut out: Vec<TimeRange> = match span {
        Span::Whole => vec![whole],
        Span::Media(r) => r.intersect(&whole).into_iter().collect(),
        Span::InOut(seq) => in_out_clips(s, seq)
            .into_iter()
            .filter(|(media, _, _)| *media == item)
            .filter_map(|(_, r, it)| {
                let to_media = |t: Tick| it.source_in + Tick(((t - it.start).0 as f64 * it.speed).round() as i64);
                TimeRange::from_bounds(to_media(r.start), to_media(r.end())).intersect(&whole)
            })
            .collect(),
    };
    out.sort_by_key(|r| r.start);
    let mut merged: Vec<TimeRange> = Vec::new();
    for r in out {
        match merged.last_mut() {
            Some(last) if r.start <= last.end() => *last = TimeRange::from_bounds(last.start, last.end().max(r.end())),
            _ => merged.push(r),
        }
    }
    merged
}

/// The mono signal of `channel` from a decoded buffer (None: no such channel).
fn pick_channel(channels: &[Vec<f32>], channel: Channel) -> Option<Vec<f32>> {
    match channel {
        Channel::Mix => Some(filmcraft_speech::downmix(channels)),
        Channel::One(i) => channels.get(i).cloned(),
    }
}

/// Mono 16 kHz audio of the media range `range` of an item, and the media time of its first
/// sample. `Ok(None)`: the item has no audio; an error: it has no channel `channel`.
///
/// One channel is read from the original media, never a proxy: a proxy may carry fewer channels
/// (a stereo proxy of a six-channel recording), so its channel `n` is not the original's. When
/// the original can't be read (offline, missing or unreadable) that is an error: the pool would
/// hand back its slate, whose silence would replace the transcript. A file whose picture alone
/// fails to decode is still read. A read the host defers while still fetching the file's bytes is
/// refused by the caller, which checks the pending flag after this read. The mix reads the source
/// the monitors play, as before.
fn item_audio(s: &Session, item: ItemId, range: TimeRange, channel: Channel) -> Result<Option<(Vec<f32>, Tick)>> {
    let Some(ItemKind::Media(m)) = s.project.item(item).map(|i| &i.kind) else { return Ok(None) };
    let src = match channel {
        Channel::Mix => s.source(item),
        Channel::One(_) => {
            let src = s.media.full_res_source(&s.project, item, &*s.services);
            let unreadable = || {
                bad("transcript.generate", format!("item {}: the original media can't be read, and one channel is read from the original, not a proxy", item.0))
            };
            if m.offline {
                return Err(unreadable());
            }
            match s.media.offline_status(item) {
                None => src,
                // "Unreadable" is also recorded when only the picture fails to decode, and the
                // pool's source still reads the file's audio then. So open the original again:
                // if it opens, read its audio; if not, the pool's source is the silent slate.
                Some(st) if st.reason == filmcraft_render::offline::OfflineReason::Unreadable => {
                    let filmcraft_project::MediaRef::File { path } = &m.media else { return Err(unreadable()) };
                    let fresh = s.media.follow(path).ok().and_then(|file| s.media.open_file(&file, &*s.services).ok());
                    Some(fresh.ok_or_else(unreadable)?)
                }
                Some(_) => return Err(unreadable()),
            }
        }
    };
    let Some(src) = src else { return Ok(None) };
    if !src.info().has_audio() {
        return Ok(None);
    }
    let sr = filmcraft_speech::SAMPLE_RATE;
    let first = range.start.to_units_floor(sr as i64).max(0);
    let len = (range.end().to_units_floor(sr as i64) - first).max(0) as usize;
    let Ok(buf) = src.audio(first, len, sr) else { return Ok(None) };
    let mono = pick_channel(&buf.channels, channel).ok_or_else(|| {
        let n = buf.channels.len();
        bad("transcript.generate", format!("item {} has {n} audio channel{} (channels count from 0)", item.0, if n == 1 { "" } else { "s" }))
    })?;
    Ok(Some((mono, Tick::from_units(first, sr as i64))))
}

fn speech_err(e: SpeechError) -> EngineError {
    EngineError::Other(e.to_string())
}

/// The id of the model `transcript.generate` uses: the installed transcriber's, else the named
/// catalogue model (checked, not loaded).
fn model_id(s: &Session, p: &Value) -> Result<String> {
    if let Some(t) = &s.transcriber {
        return Ok(t.id());
    }
    // Settings ▸ Media Analysis & Transcription ▸ Speech model
    let model = str_p(p, "model").unwrap_or(&s.prefs.media_analysis.whisper_model);
    if filmcraft_speech::models::find(model).is_none() {
        return Err(speech_err(SpeechError::UnknownModel(model.into())));
    }
    Ok(model.to_string())
}

/// The transcriber for `model` (from [`model_id`]): the installed one, else the catalogue model.
fn transcriber(s: &Session, model: &str) -> Result<Arc<dyn Transcriber>> {
    if let Some(t) = &s.transcriber {
        return Ok(t.clone());
    }
    if !filmcraft_speech::available() {
        return Err(EngineError::Other(NO_SPEECH.into()));
    }
    let dir = models_dir().ok_or_else(|| EngineError::Other("no data directory for speech models".into()))?;
    filmcraft_speech::load(&dir, model).map_err(speech_err)
}

/// The media cache folder transcripts are kept in, when Settings ▸ Media Analysis &
/// Transcription ▸ Cache analysis results for re-use is "In the Media Cache" (None: "In the
/// project", or no media cache in this session).
fn transcript_cache(s: &Session) -> Option<std::path::PathBuf> {
    (s.prefs.media_analysis.cache_results == "mediaCache").then(|| s.media_cache_dir()).flatten()
}

/// The identity of `item`'s file as it is now, if it is the one recorded on the item. The record
/// is made when the file is imported, linked or reopened after a change (`media_watch`), when the
/// media pool opens the source the audio is decoded from; a file that changed since then would be
/// transcribed from the source of the old file. None also for items without a readable file
/// (generators, offline or missing media) and items from older projects, which have no record.
fn current_identity(s: &Session, item: ItemId) -> Option<filmcraft_project::MediaIdentity> {
    let ItemKind::Media(m) = &s.project.item(item)?.kind else { return None };
    let filmcraft_project::MediaRef::File { path } = &m.media else { return None };
    if m.offline {
        return None;
    }
    let file = s.media.follow(path).ok()?;
    let identity = crate::relink::identity_of(&*s.services, &file).ok()?;
    (m.identity == Some(identity)).then_some(identity)
}

/// Whether the active audio source can use the original file's transcript cache. An attached
/// proxy can have different audio, so neither reuse nor populate that cache while proxies are on.
fn may_use_cache(s: &Session, item: ItemId) -> bool {
    !(s.media.use_proxies() && s.project.item(item).and_then(|it| it.as_media()).is_some_and(|m| m.proxy.is_some()))
}

/// What a cached transcript of `item` must match: the file's identity ([`current_identity`]), the
/// item's duration, the model and the options.
fn cache_key(s: &Session, item: ItemId, model: &str, opts: &Options) -> Option<crate::transcript_cache::Key> {
    let identity = current_identity(s, item)?;
    let ItemKind::Media(m) = &s.project.item(item)?.kind else { return None };
    Some(crate::transcript_cache::Key {
        identity,
        duration: m.duration().0,
        model: model.to_string(),
        language: opts.language.clone(),
        diarize: opts.diarize,
        max_speakers: if opts.diarize { opts.max_speakers } else { 0 },
    })
}

fn generate(s: &mut Session, p: &Value) -> Result<Value> {
    let channel = channel_p(p)?;
    let span = span_p(s, p)?;
    let merge = bool_p(p, "merge").unwrap_or(false);
    let explicit = p.get("items").is_some() || p.get("item").is_some();
    let items = match span {
        // In to Out reads the sequence, so without `items` it takes the media of the clips there
        // rather than the Project panel selection.
        Span::InOut(seq) if !explicit => {
            let mut v: Vec<ItemId> = Vec::new();
            for (m, _, _) in in_out_clips(s, seq) {
                if !v.contains(&m) {
                    v.push(m);
                }
            }
            v
        }
        _ => targets(s, p),
    };
    if items.is_empty() {
        return Err(bad("transcript.generate", "nothing to transcribe (pass `items`, select clips, or open a sequence with audio)"));
    }
    let model = model_id(s, p)?;
    // Settings ▸ Media Analysis & Transcription: language (or auto-detect) and speaker labelling
    let ma = &s.prefs.media_analysis;
    let default_language = if ma.language_auto_detect { None } else { Some(ma.default_language.clone()) };
    let opts = Options {
        language: match str_p(p, "language") {
            Some(l) => Some(l).filter(|l| !l.is_empty() && *l != "auto").map(str::to_string),
            None => default_language,
        },
        diarize: bool_p(p, "diarize").unwrap_or(ma.speaker_labeling != "off"),
        max_speakers: u64_p(p, "maxSpeakers").map(|n| n.clamp(1, 32) as usize).unwrap_or(Options::default().max_speakers),
    };
    // Only a whole-item mix that replaces the transcript is the file's transcript; a channel, a
    // range or a merge neither reuses the media cache nor stores in it.
    let cache = transcript_cache(s).filter(|_| matches!(span, Span::Whole) && channel == Channel::Mix && !merge);
    // Loaded at the first item the cache doesn't have, so reusing never loads the model.
    let mut t: Option<Arc<dyn Transcriber>> = None;
    let mut done: Vec<(ItemId, Transcript, Vec<TimeRange>)> = Vec::new();
    let mut skipped = Vec::new();
    let mut cached = Vec::new();
    'items: for item in items {
        let ranges = media_ranges(s, item, span);
        let key = cache.as_ref().filter(|_| may_use_cache(s, item)).and_then(|_| cache_key(s, item, &model, &opts));
        if let (Some(dir), Some(key)) = (&cache, &key)
            && let Some(tr) = crate::transcript_cache::load(dir, key)
        {
            cached.push(item.0);
            done.push((item, tr, ranges));
            continue;
        }
        // The recogniser is loaded before the audio is decoded, so a model that fails to load
        // fails before a long recording is read. (One channel is read from the original, which
        // `item_audio` checks itself.)
        if channel == Channel::Mix && !s.source(item).is_some_and(|src| src.info().has_audio()) {
            skipped.push(item.0);
            continue;
        }
        let rec = match &t {
            Some(t) => t.clone(),
            None => t.insert(transcriber(s, &model)?).clone(),
        };
        // Without `merge` the result replaces the transcript; with it, the words outside the
        // transcribed ranges stay.
        let mut out = if merge { s.project.transcripts.get(&item).map(|t| (**t).clone()).unwrap_or_default() } else { Transcript::default() };
        let mut heard = false;
        // Whether every read came from the file itself: neither the offline slate's silence nor a
        // read the host deferred while still fetching the file's bytes (the web build).
        let mut from_file = true;
        for &range in &ranges {
            // A deferral flagged before this read is not this read's: it neither refuses this read
            // nor counts as one, and it is set again for whoever set it.
            let earlier = filmcraft_media::pending::take();
            let read = item_audio(s, item, range, channel);
            let deferred = filmcraft_media::pending::take();
            if earlier || deferred {
                filmcraft_media::pending::mark();
            }
            // A read the host deferred while still fetching the file's bytes (the web build) got the
            // pool's stand-in, not the file's audio. A channel, a range or a merge would splice it into
            // the transcript or replace it, so refuse; the caller retries once the bytes are here. (A
            // whole-file mix is kept as before, and not cached: `from_file` below.)
            if deferred && (channel != Channel::Mix || !matches!(span, Span::Whole) || merge) {
                return Err(bad("transcript.generate", format!("item {}: the media is still loading; transcribe it again once it has loaded", item.0)));
            }
            let Some((audio, offset)) = read? else {
                skipped.push(item.0);
                continue 'items;
            };
            from_file &= !deferred && s.media.offline_status(item).is_none();
            let mut tr = rec.transcribe(&audio, &opts, &mut |_, _| true).map_err(speech_err)?;
            tr.normalize();
            if matches!(span, Span::Whole) && !merge {
                out = tr;
            } else {
                for w in &mut tr.words {
                    w.start += offset;
                    w.end += offset;
                }
                out.splice(range, &tr).map_err(|e| bad("transcript.generate", format!("item {}: {e}", item.0)))?;
            }
            heard = true;
        }
        if !heard {
            skipped.push(item.0);
            continue;
        }
        // Stored only if the audio came from the file itself, and the file still is what the key
        // says after decoding (a cheap guard: the fingerprint covers the size and both ends, not
        // every byte).
        if let (Some(dir), Some(key)) = (&cache, &key)
            && from_file
            && current_identity(s, item) == Some(key.identity)
            && let Err(e) = crate::transcript_cache::store(dir, key, &out)
        {
            // The transcript is still used; only the next project has to transcribe it again.
            log::warn!("could not cache the transcript of item {}: {e}", item.0);
        }
        done.push((item, out, ranges));
    }
    if done.is_empty() {
        let msg =
            if matches!(span, Span::Whole) { "none of the clips has audio to transcribe" } else { "none of the clips has audio in the range to transcribe" };
        return Err(EngineError::Other(msg.into()));
    }
    let report: Vec<Value> = done
        .iter()
        .map(|(i, t, ranges)| {
            let mut v = json!({"item": i.0, "words": t.words.len(), "speakers": t.speakers.len(), "language": t.language, "source": t.source});
            if !matches!(span, Span::Whole) {
                v["ranges"] = ranges.iter().map(|r| range_json(*r)).collect();
            }
            v
        })
        .collect();
    let done: Vec<(ItemId, Transcript)> = done.into_iter().map(|(i, t, _)| (i, t)).collect();
    s.edit("Transcribe", move |pr, _| {
        for (i, t) in done {
            pr.transcripts.insert(i, Arc::new(t));
        }
        Ok(())
    })?;
    Ok(json!({"items": report, "skipped": skipped, "cached": cached}))
}

/// Enabled audio placements, including media inside nested sequences, without recursive walks.
fn audio_placements(project: &Project) -> impl Iterator<Item = (ItemId, ClipId, ItemId)> + '_ {
    project.sequences().filter_map(|item| item.as_sequence().map(|q| (item.id, q))).flat_map(|(sequence, q)| {
        q.audio_tracks.iter().flat_map(|track| &track.items).filter(|clip| clip.enabled).map(move |clip| (sequence, clip.id, clip.item))
    })
}

/// Transcribe newly placed audio once per underlying media item. This runs after the outermost
/// editing command so every placement route shares the same scope, including paste and expansion.
pub(crate) fn auto_transcribe_sequence_clips(s: &mut Session, before: &Project) -> Result<()> {
    let old: HashSet<_> = audio_placements(before).collect();
    let items: BTreeSet<_> = audio_placements(&s.project)
        .filter(|placement| !old.contains(placement))
        .filter_map(|(_, _, item)| s.project.resolve_media(item))
        .filter(|(root, media, _)| media.info.has_audio() && !s.project.transcripts.contains_key(root))
        .map(|(root, _, _)| root.0)
        .collect();
    if items.is_empty() {
        return Ok(());
    }
    // Fold the transcript into the placement's undo step. Preserve the whole history, including
    // its bounded oldest entry and merge key; generate's own edit must not consume another slot.
    let history = s.history.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| generate(s, &json!({"items": items}))))
        .unwrap_or_else(|_| Err(EngineError::Other("internal error during automatic transcription (see the crash log); the clips were placed".into())));
    s.history = history;
    result.map(|_| ())
}

fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let item = u64_p(p, "item").map(ItemId).ok_or_else(|| bad("transcript.set", "`item` is required"))?;
    let item = media_item(s, item).ok_or_else(|| bad("transcript.set", "no such media item"))?;
    let v = p.get("transcript").cloned().ok_or_else(|| bad("transcript.set", "`transcript` is required"))?;
    let mut t: Transcript = serde_json::from_value(v).map_err(|e| bad("transcript.set", e.to_string()))?;
    if t.source.is_empty() {
        t.source = "imported".into();
    }
    t.normalize();
    t.check().map_err(|e| bad("transcript.set", e))?;
    let n = t.words.len();
    s.edit("Set Transcript", move |pr, _| {
        pr.transcripts.insert(item, Arc::new(t));
        Ok(())
    })?;
    Ok(json!({"item": item.0, "words": n}))
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let items: Vec<ItemId> = match ids_p(p, "items").or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)])) {
        Some(v) => v.into_iter().filter_map(|i| media_item(s, i)).collect(),
        None => s.project.transcripts.keys().copied().collect(),
    };
    let n = items.iter().filter(|i| s.project.transcripts.contains_key(i)).count();
    if n == 0 {
        return Err(EngineError::Other("no transcript to delete".into()));
    }
    s.edit("Delete Transcript", move |pr, _| {
        for i in items {
            pr.transcripts.remove(&i);
        }
        Ok(())
    })?;
    Ok(json!({"deleted": n}))
}

fn word_json(i: usize, w: &SeqWord) -> Value {
    json!({"i": i, "text": w.text, "start": w.start.0, "end": w.end.0, "speaker": w.speaker, "clip": w.clip.0, "item": w.item.0, "confidence": w.confidence, "uncertain": w.is_uncertain()})
}

/// Correct one transcript word's text (the human half of the §6 review: the system flags
/// uncertain words, a person fixes them — nothing is guess-corrected). Addressed by
/// `{item, index}` in the stored transcript, or `{from}` as a sequence-transcript word index.
/// A corrected word is certain by definition (confidence 1.0). One undo step.
fn set_word_text(s: &mut Session, p: &Value) -> Result<Value> {
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad("transcript.setWordText", "`text` is required"))?.to_string();
    let (item, index) = match (u64_p(p, "item"), u64_p(p, "index"), u64_p(p, "from")) {
        (Some(item), Some(index), _) => {
            let item = media_item(s, ItemId(item)).ok_or_else(|| bad("transcript.setWordText", "no such media item"))?;
            (item, index as usize)
        }
        (_, _, Some(from)) => {
            let words = sequence_words(s);
            let w = words.get(from as usize).ok_or_else(|| bad("transcript.setWordText", format!("word index out of range (the transcript has {} words)", words.len())))?;
            (w.item, w.index)
        }
        _ => return Err(bad("transcript.setWordText", "`item` + `index`, or `from` (sequence word index), is required")),
    };
    let old = s
        .project
        .transcripts
        .get(&item)
        .and_then(|t| t.words.get(index))
        .map(|w| w.text.clone())
        .ok_or_else(|| bad("transcript.setWordText", "no such transcript word"))?;
    let corrected = text.clone();
    s.edit("Correct Transcript Word", move |pr, _| {
        if let Some(t) = pr.transcripts.get_mut(&item) {
            let t = Arc::make_mut(t);
            if let Some(w) = t.words.get_mut(index) {
                w.text = corrected;
                w.confidence = 1.0;
            }
        }
        Ok(())
    })?;
    Ok(json!({"item": item.0, "index": index, "text": text, "was": old, "confidence": 1.0}))
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let gap = Tick::from_seconds_f64(f64_p(p, "paragraphGapSeconds").unwrap_or(1.5));
    let paras: Vec<Value> = tx::paragraphs(&words, gap)
        .into_iter()
        .map(|r| {
            let text = words[r.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            json!({"from": r.start, "to": r.end - 1, "speaker": words[r.start].speaker, "start": words[r.start].start.0, "end": words[r.end - 1].end.0, "text": text})
        })
        .collect();
    let speakers: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for w in &words {
            if let Some(n) = &w.speaker
                && !v.contains(n)
            {
                v.push(n.clone());
            }
        }
        v
    };
    let current = tx::word_at(&words, s.playhead());
    Ok(json!({
        "words": words.iter().enumerate().map(|(i, w)| word_json(i, w)).collect::<Vec<_>>(),
        "paragraphs": paras,
        "speakers": speakers,
        "current": current,
        "items": s.project.transcripts.iter().map(|(i, t)| json!({"item": i.0, "words": t.words.len(), "language": t.language, "source": t.source, "speakers": t.speakers.iter().map(|k| &k.name).collect::<Vec<_>>()})).collect::<Vec<_>>(),
    }))
}

fn search(s: &mut Session, p: &Value) -> Result<Value> {
    let q = str_p(p, "query").ok_or_else(|| bad("transcript.search", "`query` is required"))?;
    let words = sequence_words(s);
    let hits: Vec<Value> = tx::search(&words, q)
        .into_iter()
        .map(|r| json!({"from": r.start, "to": r.end - 1, "start": words[r.start].start.0, "end": words[r.end - 1].end.0}))
        .collect();
    Ok(json!({"matches": hits}))
}

/// Timeline range of the words `from..=to` (frame-snapped outward).
fn range_p(s: &Session, p: &Value, cmd: &str) -> Result<TimeRange> {
    let words = sequence_words(s);
    let from = u64_p(p, "from").ok_or_else(|| bad(cmd, "`from` (word index) is required"))? as usize;
    let to = u64_p(p, "to").map(|n| n as usize).unwrap_or(from);
    tx::word_range(&words, from, to, s.sequence_rate()).ok_or_else(|| bad(cmd, format!("word index out of range (the transcript has {} words)", words.len())))
}

fn range_json(r: TimeRange) -> Value {
    json!({"start": r.start.0, "end": r.end().0})
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let r = range_p(s, p, "transcript.select")?;
    let fd = s.sequence_rate().frame_duration();
    s.edit_sequence("Mark Transcript Selection", |q, _, _| {
        q.mark_in = Some(r.start);
        q.mark_out = Some(r.end() - fd);
        Ok(())
    })?;
    s.set_playhead(r.start);
    Ok(range_json(r))
}

fn extract_or_lift(s: &mut Session, p: &Value, extract: bool) -> Result<Value> {
    let cmd = if extract { "transcript.extract" } else { "transcript.lift" };
    let r = range_p(s, p, cmd)?;
    let tg = s.targeting().targeted;
    s.edit_sequence(if extract { "Extract Text" } else { "Lift Text" }, |q, ctx, _| {
        if extract {
            edit::extract(q, &tg, r, ctx);
        } else {
            edit::lift(q, &tg, r, ctx);
        }
        q.mark_in = None;
        q.mark_out = None;
        Ok(())
    })?;
    s.set_playhead(r.start);
    Ok(range_json(r))
}

fn rename_speaker(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad("transcript.renameSpeaker", "`name` is required"))?.to_string();
    let item = u64_p(p, "item").map(ItemId).and_then(|i| media_item(s, i));
    // `speaker`: the current name (every transcript), or an index (needs `item`)
    let (old_name, index) = match p.get("speaker") {
        Some(Value::String(n)) => (Some(n.clone()), None),
        Some(v) if v.is_u64() => (None, v.as_u64().map(|n| n as usize)),
        _ => return Err(bad("transcript.renameSpeaker", "`speaker` (name, or index with `item`) is required")),
    };
    if index.is_some() && item.is_none() {
        return Err(bad("transcript.renameSpeaker", "a speaker index needs `item`"));
    }
    let mut n = 0;
    let mut next = s.project.transcripts.clone();
    for (i, t) in next.iter_mut() {
        if item.is_some_and(|x| x != *i) {
            continue;
        }
        let tt = Arc::make_mut(t);
        for (k, sp) in tt.speakers.iter_mut().enumerate() {
            if old_name.as_ref().is_some_and(|o| *o == sp.name) || index == Some(k) {
                sp.name = name.clone();
                n += 1;
            }
        }
    }
    if n == 0 {
        return Err(EngineError::Other("no such speaker".into()));
    }
    s.edit("Rename Speaker", move |pr, _| {
        pr.transcripts = next;
        Ok(())
    })?;
    Ok(json!({"renamed": n}))
}

fn remove_ranges(s: &mut Session, label: &str, ranges: Vec<TimeRange>) -> Result<Value> {
    let n = ranges.len();
    if n == 0 {
        return Ok(json!({"removed": 0, "ticks": 0}));
    }
    let total = s.edit_sequence(label, |q, ctx, _| Ok(tx::ripple_delete_ranges(q, ranges, ctx)))?;
    Ok(json!({"removed": n, "ticks": total.0, "seconds": total.0 as f64 / TICKS_PER_SECOND as f64}))
}

fn remove_pauses(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let min = Tick::from_seconds_f64(f64_p(p, "minSeconds").unwrap_or(1.0));
    let keep = Tick::from_seconds_f64(f64_p(p, "keepSeconds").unwrap_or(0.15));
    let ranges = tx::find_pauses(&words, min, keep, s.sequence_rate());
    remove_ranges(s, "Remove Pauses", ranges)
}

/// Remove filler words, preview-first (spec §5/§32). Defaults are language-aware: Arabic
/// transcripts use the Egyptian tiers (hesitations auto-eligible; discourse markers like يعني
/// and آه — "yes" — review-only, never auto-deleted), other languages the English list.
/// `dryRun` returns the hits without editing. Applying removes auto hits; review hits need
/// explicit confirmation: `includeReview` (whole tier) or `confirm: [{from, to}]` (per hit,
/// inclusive sequence word indices as reported by a dry run). A hit containing an uncertain
/// word is always review-only. `fillers` overrides the auto list (review protection stays).
fn remove_fillers(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let language = sequence_language(s, &words);
    let arabic = language == "ar";
    let strings = |list: &[&str]| list.iter().map(|f| f.to_string()).collect::<Vec<_>>();
    let auto: Vec<String> = match p.get("fillers").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        None if arabic => strings(tx::ARABIC_FILLERS_AUTO),
        None => strings(tx::DEFAULT_FILLERS),
    };
    let review: Vec<String> = if arabic { strings(tx::ARABIC_FILLERS_REVIEW) } else { Vec::new() };
    let hits = tx::find_filler_hits(&words, &auto, &review);
    let hit_json = |h: &tx::FillerHit| {
        json!({
            "from": h.range.start,
            "to": h.range.end - 1,
            "text": words[h.range.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
            "tier": if h.tier == tx::FillerTier::Auto { "auto" } else { "review" },
            "confidence": words[h.range.clone()].iter().map(|w| w.confidence).fold(1.0f32, f32::min),
            "uncertain": words[h.range.clone()].iter().any(SeqWord::is_uncertain),
        })
    };
    let hits_json: Vec<Value> = hits.iter().map(hit_json).collect();
    let (n_auto, n_review) =
        (hits.iter().filter(|h| h.tier == tx::FillerTier::Auto).count(), hits.iter().filter(|h| h.tier == tx::FillerTier::Review).count());
    if bool_p(p, "dryRun").unwrap_or(false) {
        return Ok(json!({"dryRun": true, "language": language, "hits": hits_json, "auto": n_auto, "review": n_review, "removed": 0}));
    }
    let include_review = bool_p(p, "includeReview").unwrap_or(false);
    let confirmed: Vec<(usize, usize)> = p
        .get("confirm")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| Some((c.get("from")?.as_u64()? as usize, c.get("to")?.as_u64()? as usize)))
                .collect()
        })
        .unwrap_or_default();
    let selected: Vec<std::ops::Range<usize>> = hits
        .iter()
        .filter(|h| h.tier == tx::FillerTier::Auto || include_review || confirmed.contains(&(h.range.start, h.range.end - 1)))
        .map(|h| h.range.clone())
        .collect();
    let review_removed = hits.iter().filter(|h| h.tier == tx::FillerTier::Review && selected.contains(&h.range)).count();
    let ranges = tx::filler_ranges(&words, &selected, s.sequence_rate());
    let mut result = remove_ranges(s, "Remove Filler Words", ranges)?;
    if let Some(o) = result.as_object_mut() {
        o.insert("language".into(), json!(language));
        o.insert("hits".into(), json!(hits_json));
        o.insert("auto".into(), json!(n_auto));
        o.insert("review".into(), json!(n_review));
        o.insert("reviewKept".into(), json!(n_review - review_removed));
    }
    Ok(result)
}

/// Acoustic profile of one occurrence of a repeated phrase, decoded from the source media
/// (never a proxy decision: `Session::source` is what the monitors play).
struct OccurrenceAudio {
    rms_db: f32,
    speech_fraction: f32,
    seconds: f64,
    /// 10 ms frame levels in dBFS, for envelope comparison.
    envelope: Vec<f32>,
}

fn occurrence_audio(s: &Session, words: &[SeqWord], range: &std::ops::Range<usize>) -> Option<OccurrenceAudio> {
    let q = s.active_sequence()?;
    let first = words.get(range.start)?;
    let last = words.get(range.end - 1)?;
    if words[range.clone()].iter().any(|w| w.clip != first.clip || w.item != first.item) {
        return None;
    }
    let (_, it) = q.find_item(first.clip)?;
    if it.reverse || it.speed <= 0.0 {
        return None;
    }
    let to_media = |t: Tick| it.source_in + Tick(((t - it.start).0 as f64 * it.speed).round() as i64);
    let (a, b) = (to_media(first.start), to_media(last.end));
    if b <= a {
        return None;
    }
    let src = s.source(first.item)?;
    if !src.info().has_audio() {
        return None;
    }
    let sr = 16_000i64;
    let start = a.to_units_floor(sr).max(0);
    let len = (b.to_units_floor(sr) - start).max(0) as usize;
    if len == 0 {
        return None;
    }
    let buf = src.audio(start, len, sr as u32).ok()?;
    // Loudest channel, so speech on one channel of a multichannel recording is not diluted.
    let channel = buf.channels.iter().max_by(|x, y| {
        let rms = |c: &Vec<f32>| c.iter().map(|v| v * v).sum::<f32>();
        rms(x).partial_cmp(&rms(y)).unwrap_or(std::cmp::Ordering::Equal)
    })?;
    if channel.is_empty() || channel.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let frame = 160usize; // 10 ms at 16 kHz
    let envelope: Vec<f32> = channel
        .chunks(frame)
        .map(|c| {
            let rms = (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt();
            (20.0 * rms.max(1e-6).log10()).clamp(-120.0, 0.0)
        })
        .collect();
    let speech_fraction = envelope.iter().filter(|db| **db > -45.0).count() as f32 / envelope.len().max(1) as f32;
    let rms = (channel.iter().map(|v| v * v).sum::<f32>() / channel.len() as f32).sqrt();
    Some(OccurrenceAudio {
        rms_db: (20.0 * rms.max(1e-6).log10()).clamp(-120.0, 0.0),
        speech_fraction,
        seconds: channel.len() as f64 / sr as f64,
        envelope,
    })
}

/// Envelope similarity in `0.0..=1.0`: both level contours binned to 32 means, Pearson
/// correlation mapped from [-1, 1]. A flat contour carries no shape information (0.5).
fn envelope_similarity(a: &[f32], b: &[f32]) -> f32 {
    let bins = |e: &[f32]| -> Vec<f32> {
        (0..32)
            .map(|i| {
                let (lo, hi) = (i * e.len() / 32, ((i + 1) * e.len() / 32).max(i * e.len() / 32 + 1).min(e.len().max(1)));
                let slice = &e[lo.min(e.len())..hi.min(e.len())];
                if slice.is_empty() { -120.0 } else { slice.iter().sum::<f32>() / slice.len() as f32 }
            })
            .collect()
    };
    let (x, y) = (bins(a), bins(b));
    let (mx, my) = (x.iter().sum::<f32>() / 32.0, y.iter().sum::<f32>() / 32.0);
    let (mut cov, mut vx, mut vy) = (0.0f32, 0.0f32, 0.0f32);
    for i in 0..32 {
        cov += (x[i] - mx) * (y[i] - my);
        vx += (x[i] - mx).powi(2);
        vy += (y[i] - my).powi(2);
    }
    if vx <= f32::EPSILON || vy <= f32::EPSILON {
        return 0.5;
    }
    ((cov / (vx.sqrt() * vy.sqrt())) * 0.5 + 0.5).clamp(0.0, 1.0)
}

/// Find repeated speech, verified Audio + Text + Context (spec §4). Preview by default:
/// nothing is ever removed on text similarity alone. Applying needs an explicit
/// `confirm: [{firstFrom, firstTo, secondFrom, secondTo, keep: "first"|"second"}]` per
/// accepted candidate (default keep the second, complete occurrence); a candidate whose
/// audio could not be verified additionally needs `force: true` on its confirm entry —
/// the human override after seeing the stated reason. Removal ripples like filler removal
/// (captions follow), one undo step.
fn find_duplicates(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let opts = tx::DuplicateOptions {
        window: Tick::from_seconds_f64(f64_p(p, "windowSeconds").unwrap_or(30.0).clamp(1.0, 600.0)),
        min_words: u64_p(p, "minWords").map(|n| (n as usize).clamp(1, 20)).unwrap_or(2),
    };
    let candidates = tx::find_duplicates(&words, opts);
    struct Checked {
        c: tx::DuplicateCandidate,
        audio_verified: bool,
        audio_score: f32,
        audio_reason: String,
        confidence: f32,
        auto_eligible: bool,
    }
    let checked: Vec<Checked> = candidates
        .into_iter()
        .map(|c| {
            let (a, b) = (occurrence_audio(s, &words, &c.first), occurrence_audio(s, &words, &c.second));
            let (audio_verified, audio_score, audio_reason) = match (&a, &b) {
                (Some(x), Some(y)) => {
                    let speech = x.speech_fraction >= 0.3 && y.speech_fraction >= 0.3;
                    let level = (x.rms_db - y.rms_db).abs() <= 14.0;
                    let ratio = if x.seconds > 0.0 && y.seconds > 0.0 { (x.seconds / y.seconds).max(y.seconds / x.seconds) } else { f64::INFINITY };
                    let duration = ratio <= 2.0;
                    let sim = envelope_similarity(&x.envelope, &y.envelope);
                    let score = (0.45 * x.speech_fraction.min(y.speech_fraction)
                        + 0.25 * (1.0 - ((x.rms_db - y.rms_db).abs() / 28.0).min(1.0))
                        + 0.3 * sim)
                        .clamp(0.05, 0.97);
                    let reason = if !speech {
                        format!(
                            "speech energy is missing in an occurrence (speech fraction {:.0}% / {:.0}%); the transcript may not match the audio",
                            x.speech_fraction * 100.0,
                            y.speech_fraction * 100.0
                        )
                    } else if !level {
                        format!("occurrence levels differ by {:.1} dB", (x.rms_db - y.rms_db).abs())
                    } else if !duration {
                        format!("occurrence durations differ by {ratio:.1}x")
                    } else {
                        format!("both occurrences carry speech at comparable level; envelope similarity {:.0}%", sim * 100.0)
                    };
                    (speech && level && duration, score, reason)
                }
                _ => (false, 0.0, "source audio could not be decoded for both occurrences; acoustic verification unavailable".to_string()),
            };
            let mut confidence = 0.4 * c.text_score + 0.3 * c.context_score + 0.3 * audio_score;
            if c.possibly_intentional {
                confidence = confidence.min(0.6);
            }
            if !audio_verified {
                confidence = confidence.min(0.55);
            }
            let confidence = confidence.clamp(0.05, 0.97);
            let auto_eligible = audio_verified && !c.possibly_intentional && confidence >= 0.72;
            Checked { c, audio_verified, audio_score, audio_reason, confidence, auto_eligible }
        })
        .collect();
    let text_of = |r: &std::ops::Range<usize>| words[r.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    let cand_json: Vec<Value> = checked
        .iter()
        .map(|k| {
            json!({
                "first": {"from": k.c.first.start, "to": k.c.first.end - 1, "start": words[k.c.first.start].start.0, "end": words[k.c.first.end - 1].end.0, "text": text_of(&k.c.first)},
                "second": {"from": k.c.second.start, "to": k.c.second.end - 1, "start": words[k.c.second.start].start.0, "end": words[k.c.second.end - 1].end.0, "text": text_of(&k.c.second)},
                "kind": k.c.kind.name(),
                "confidence": k.confidence,
                "autoEligible": k.auto_eligible,
                "possiblyIntentional": k.c.possibly_intentional,
                "verification": {
                    "text": {"score": k.c.text_score},
                    "audio": {"verified": k.audio_verified, "score": k.audio_score, "reason": k.audio_reason},
                    "context": {"score": k.c.context_score, "possiblyIntentional": k.c.possibly_intentional},
                },
                "reasons": k.c.reasons,
            })
        })
        .collect();
    let confirm: Vec<Value> = p.get("confirm").and_then(Value::as_array).cloned().unwrap_or_default();
    if bool_p(p, "dryRun").unwrap_or(confirm.is_empty()) {
        return Ok(json!({"dryRun": true, "candidates": cand_json, "removed": 0}));
    }
    let mut remove: Vec<std::ops::Range<usize>> = Vec::new();
    for entry in &confirm {
        let get = |k: &str| entry.get(k).and_then(Value::as_u64).map(|n| n as usize);
        let (Some(ff), Some(ft), Some(sf), Some(st)) = (get("firstFrom"), get("firstTo"), get("secondFrom"), get("secondTo")) else {
            return Err(bad("transcript.findDuplicates", "each `confirm` entry needs firstFrom/firstTo/secondFrom/secondTo (word indices from a preview)"));
        };
        let Some(k) = checked.iter().find(|k| k.c.first == (ff..ft + 1) && k.c.second == (sf..st + 1)) else {
            return Err(bad("transcript.findDuplicates", format!("confirmed candidate {ff}..{ft} / {sf}..{st} is not a current duplicate candidate; preview again")));
        };
        if !k.audio_verified && !entry.get("force").and_then(Value::as_bool).unwrap_or(false) {
            return Err(bad(
                "transcript.findDuplicates",
                format!("candidate \"{}\" is not acoustically verified ({}); it is never removed on text alone — pass force:true to override after review", text_of(&k.c.first), k.audio_reason),
            ));
        }
        remove.push(if entry.get("keep").and_then(Value::as_str) == Some("first") { k.c.second.clone() } else { k.c.first.clone() });
    }
    let ranges = tx::filler_ranges(&words, &remove, s.sequence_rate());
    let mut result = remove_ranges(s, "Remove Repeated Speech", ranges)?;
    if let Some(o) = result.as_object_mut() {
        o.insert("candidates".into(), json!(cand_json));
        o.insert("accepted".into(), json!(confirm.len()));
    }
    Ok(result)
}

/// Language of the sequence transcript: majority language (by word count) of the transcripts the
/// words came from, else the Settings default. Caption tracks created from Arabic words must say
/// `ar`, not export as English.
pub(crate) fn sequence_language(s: &Session, words: &[SeqWord]) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for w in words {
        if let Some(t) = s.project.transcripts.get(&w.item) {
            let lang = t.language.trim();
            if !lang.is_empty() {
                *counts.entry(lang).or_default() += 1;
            }
        }
    }
    if let Some((lang, _)) = counts.iter().max_by_key(|(_, n)| **n) {
        return (*lang).to_string();
    }
    let d = s.prefs.media_analysis.default_language.trim();
    if d.is_empty() { "en".into() } else { d.to_string() }
}

fn create_captions(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let d = CaptionRules::default();
    let rules = CaptionRules {
        max_chars: u64_p(p, "maxChars").map(|n| n as usize).unwrap_or(d.max_chars),
        lines: u64_p(p, "lines").map(|n| n as usize).unwrap_or(d.lines),
        min_duration: f64_p(p, "minSeconds").map(Tick::from_seconds_f64).unwrap_or(d.min_duration),
        max_duration: f64_p(p, "maxSeconds").map(Tick::from_seconds_f64).unwrap_or(d.max_duration),
        gap_frames: p.get("gapFrames").and_then(Value::as_i64).unwrap_or(d.gap_frames),
        break_pause: d.break_pause,
    };
    let blocks = tx::caption_blocks(&words, &rules, s.sequence_rate());
    let format = str_p(p, "format").and_then(CaptionFormat::from_name).unwrap_or_default();
    let name = str_p(p, "name").unwrap_or("Transcript").to_string();
    let language = sequence_language(s, &words);
    // Uncertain words are reported, never silently corrected (spec §6 triple review).
    let uncertain: Vec<Value> = words
        .iter()
        .enumerate()
        .filter(|(_, w)| w.is_uncertain())
        .map(|(i, w)| json!({"i": i, "text": w.text, "confidence": w.confidence}))
        .collect();
    let n = blocks.len();
    let track_language = language.clone();
    let tid = s.edit_sequence("Create Captions", |q, ctx, st| {
        let tid = TrackId(ctx.alloc());
        let mut t = CaptionTrack::new(tid, name, format);
        t.language = track_language;
        t.captions = tx::blocks_to_captions(&blocks, ctx);
        q.caption_tracks.insert(0, t);
        st.caption_selection.clear();
        Ok(tid)
    })?;
    let timed_words: usize = blocks.iter().map(|b| b.word_spans.len()).sum();
    Ok(json!({"track": tid.0, "captions": n, "language": language, "timedWords": timed_words, "uncertainWords": uncertain.len(), "uncertain": uncertain}))
}

fn models(_: &mut Session, _: &Value) -> Result<Value> {
    let dir = models_dir();
    Ok(json!({
        "available": filmcraft_speech::available(),
        "default": filmcraft_speech::models::DEFAULT_MODEL,
        "dir": dir.as_ref().map(|d| d.to_string_lossy().to_string()),
        "models": filmcraft_speech::models::catalogue().iter().map(|m| json!({
            "id": m.id, "name": m.name, "multilingual": m.multilingual, "description": m.description,
            "license": m.license, "source": m.source, "size": m.size(),
            "installed": dir.as_ref().is_some_and(|d| filmcraft_speech::models::installed(d, m)),
        })).collect::<Vec<_>>(),
    }))
}

/// Download a catalogue model into `<data dir>/models` (feature `speech-download`). Hosts show
/// the size, source and licence (`transcript.models`) and ask before running this.
fn download_model(_: &mut Session, p: &Value) -> Result<Value> {
    let id = str_p(p, "model").unwrap_or(filmcraft_speech::models::DEFAULT_MODEL);
    let m = filmcraft_speech::models::find(id).ok_or_else(|| speech_err(SpeechError::UnknownModel(id.into())))?;
    let dir = models_dir().ok_or_else(|| EngineError::Other("no data directory for speech models".into()))?;
    #[cfg(feature = "speech-download")]
    {
        filmcraft_speech::models::download(&dir, m, &mut |_, _, _| true).map_err(speech_err)?;
        Ok(json!({"model": m.id, "dir": filmcraft_speech::models::model_dir(&dir, m).to_string_lossy()}))
    }
    #[cfg(not(feature = "speech-download"))]
    {
        let _ = (m, dir);
        Err(EngineError::Other("model downloads are not available in this build (built without the `speech-download` feature)".into()))
    }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "transcript.generate",
            "Transcribe…",
            &["Sequence", "Transcript"],
            r#"{"items":[id]?,"model":"whisper-base"?,"language":"en|auto"?,"diarize":bool?,"maxSpeakers":n?,"channel":n|"mix"?,"range":{"start":tick,"end":tick}?,"inOut":bool?,"merge":bool?}"#,
            can_transcribe,
            generate,
            true,
        ),
        spec(
            "transcript.set",
            "Import Transcript",
            &[],
            r#"{"item":id,"transcript":{"language":str,"speakers":[{"name":str}],"words":[{"text":str,"start":tick,"end":tick,"speaker":n?}]}}"#,
            always,
            set,
            true,
        ),
        spec("transcript.delete", "Delete Transcript", &["Sequence", "Transcript"], r#"{"items":[id]?}"#, has_transcripts, delete, true),
        spec("transcript.inspect", "Inspect Transcript", &[], r#"{"paragraphGapSeconds":f?}"#, always, inspect, false),
        spec("transcript.search", "Search Transcript", &[], r#"{"query":str}"#, always, search, false),
        spec("transcript.models", "List Speech Models", &[], "{}", always, models, false),
        spec("transcript.downloadModel", "Download Speech Model", &[], r#"{"model":"whisper-base"?}"#, can_download, download_model, true),
        spec("transcript.select", "Mark Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, select, true),
        spec("transcript.extract", "Extract Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, |s, p| extract_or_lift(s, p, true), true),
        spec("transcript.lift", "Lift Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, |s, p| extract_or_lift(s, p, false), true),
        spec(
            "transcript.renameSpeaker",
            "Rename Speaker…",
            &[],
            r#"{"speaker":"Speaker 1"|index,"name":str,"item":id?}"#,
            has_transcripts,
            rename_speaker,
            true,
        ),
        spec(
            "transcript.removePauses",
            "Remove Pauses",
            &["Sequence", "Transcript"],
            r#"{"minSeconds":f?,"keepSeconds":f?}"#,
            has_transcript,
            remove_pauses,
            true,
        ),
        spec(
            "transcript.removeFillers",
            "Remove Filler Words…",
            &["Sequence", "Transcript"],
            r#"{"fillers":[str]?,"dryRun":bool?,"includeReview":bool?,"confirm":[{"from":word,"to":word}]?}"#,
            has_transcript,
            remove_fillers,
            true,
        ),
        spec(
            "transcript.findDuplicates",
            "Find Repeated Speech…",
            &["Sequence", "Transcript"],
            r#"{"windowSeconds":f?,"minWords":n?,"dryRun":bool?,"confirm":[{"firstFrom":word,"firstTo":word,"secondFrom":word,"secondTo":word,"keep":"first|second"?,"force":bool?}]?}"#,
            has_transcript,
            find_duplicates,
            true,
        ),
        spec(
            "transcript.setWordText",
            "Correct Transcript Word",
            &[],
            r#"{"item":id?,"index":n?,"from":word?,"text":str}"#,
            has_transcripts,
            set_word_text,
            true,
        ),
        spec(
            "transcript.createCaptions",
            "Create Captions from Transcript…",
            &["Sequence", "Transcript"],
            r#"{"maxChars":n?,"lines":1|2?,"minSeconds":f?,"maxSeconds":f?,"gapFrames":n?,"format":str?,"name":str?}"#,
            has_transcript,
            create_captions,
            true,
        ),
    ]
}
