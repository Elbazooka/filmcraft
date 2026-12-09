# Real-AI providers (LLM director + vision)

Sequence ▸ **AI Director Proposals…** / **AI Scene Analysis…**, configured in the
**AI Studio panel ▸ AI Providers**. This is the real-AI layer the master spec
reserved as an external-cost decision (§1/§2/§31): meaning-based proposals from a
model **you** configure with **your own key** — free tiers first.

## Providers (one-click presets)

| Preset | Kind | Notes |
|---|---|---|
| Google AI Studio (مجاني) | Gemini native | Free tier, no card. **Free-tier content may be used to train Google's models** — the privacy switch must be acknowledged before anything is sent. |
| Groq (مجاني) | OpenAI-compatible | Free tier, very fast; daily token cap is the binding limit. |
| OpenRouter | OpenAI-compatible | `:free` models; small daily cap until credits are bought. |
| Ollama (لوكل) | OpenAI-compatible | Local, no key, no quota, nothing leaves the machine. Needs Ollama running with a pulled model. |
| Custom | either | Any OpenAI-compatible base URL (or Gemini-shaped endpoint). |

Model names in presets are starting points — free catalogues change often. Edit
the director/vision model fields and use **Test connection** (one tiny real
request, counted in usage) to verify what actually answers. Per-task priority
(`ai.providers.setPriority`) controls failover order; HTTP 429/quota, server
errors and network failures fail over to the next provider automatically, with
every attempt reported in the result.

## Keys and privacy

- The key is typed once into a masked field and stored **only** in
  `<app-data>/ai-providers/keys.json` (0600 permissions on Unix; inside the
  per-user app-data folder on Windows/macOS). There is no OS credential-store
  dependency in the stack yet — this restricted file is the documented
  mechanism until one is adopted.
- Keys never enter the project file, command results, the session journal
  (the save command is not journaled) or logs. The UI only ever shows presence
  (`•••••••• (stored)`).
- Gemini keys travel in the `x-goog-api-key` header, never in a URL.
- A provider whose free tier may train on content is **blocked** until you flip
  its acknowledgement switch. Do not send sensitive or unpublished material —
  religious scripts included — to such a tier unknowingly.
- Before any batch send, **Estimate** shows the provider chain, frame/sentence
  count and approximate input tokens. Nothing is sent by estimating.
- Usage (requests, failures, tokens) is counted locally per provider per day
  and shown in the panel. It is a local counter, not the provider's billing.

## AI Director (`director.aiPropose`)

Flow: `estimateOnly` → `dryRun` (one send: transcript sentences with indices and
times) → accept per proposal → `confirm` (one grouped undo, rollback on
failure). Assisted mode only; nothing auto-applies; speech deletion is never
proposed.

The model proposes; **local validation disposes**:

- Structured JSON only, schema-validated; invalid replies are rejected whole.
- Evidence must match the transcript **verbatim** (normalised word sequence).
- Numbers must appear as digits in the evidence (Western or Arabic-Indic) —
  spelled-out numbers remain the rule director's job.
- Map places must exist in the Natural Earth gazetteer and be spoken.
- Names, chapter titles, quotes and Shorts hooks must be verbatim; misleading
  hooks are dropped with the reason shown.
- Quote cards always carry an **empty source line** for you to fill from a
  verified source. Religious text is never invented or attributed.
- Confidence is model-estimated, capped at 0.97, labelled as such.
- SFX suggestions and Shorts candidates land as markers pointing at
  `sfx.propose` / the Shorts generator. No music is ever proposed (§32).
- Confirm re-validates evidence against the current transcript and refuses
  kind/command mismatches, so a stale or tampered proposal cannot apply.

No key / offline / quota out is a plain named failure that points at the
offline fallback: `director.propose` (rule-based) keeps working.

## AI Scene Analysis (`scene.aiAnalyze`)

`estimateOnly` (frame count + quota estimate) → `dryRun` sends one 512px frame
per chosen picture-track clip (bounded, evenly strided, default 12) to the
vision model. Descriptions, shot types and continuity flags (clothing /
environment / lighting / appearance changes) come back **labelled
model-generated per item**, merged alongside — never overwriting — the measured
`scene.analyze` summary. Frame indices the model invents are dropped. People
are counted, never identified.

## Embeddings

The provider layer routes an `embeddings` task (Gemini `:embedContent`,
OpenAI-compatible `/embeddings`) with the same failover/privacy/usage rules.
Semantic search (§16) is not built on it yet; the routing exists so it can be.

## Build feature

Network calls need the `ai-providers` cargo feature (pure-Rust TLS, same stack
as model downloads): `cargo build -p filmcraft --features ai-providers`. The
fork's Windows build enables it. Without it, every AI command says so plainly
and the rule-based engines are unaffected.

## Honest limits

- Built and tested against recorded/mock responses; **not yet verified against
  live provider APIs** (no key on the development device). First live use is
  the Test button + one estimate→send cycle on the user's machine.
- Free-tier limits, model names and training policies are the providers' and
  change without notice; the estimate and usage counter help you stay inside
  them but cannot guarantee them.
- The model can still propose weak or wrong treatments that pass verbatim
  validation — that is why accept is per-proposal and evidence is shown.
