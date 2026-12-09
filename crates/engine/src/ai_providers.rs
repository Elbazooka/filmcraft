//! Real-AI provider layer (spec §1/§2/§16/§21/§22/§31): user-configured LLM and
//! vision APIs — Google AI Studio (Gemini), Groq, OpenRouter, local Ollama, or any
//! OpenAI-compatible endpoint — with the user's own key, entered once.
//!
//! Honesty and safety rules baked in here:
//! - Keys live ONLY in `<data dir>/ai-providers/keys.json` (0600 on Unix, inside the
//!   per-user app-data directory on Windows/macOS), never in the project file, never
//!   in command results, never in logs. The save command is not journaled, so a key
//!   cannot leak into the session journal either. There is no OS credential-store
//!   dependency in this stack yet; the restricted-permissions file is the documented
//!   mechanism until one is adopted.
//! - Free tiers that may train on submitted content (Gemini free tier) require a
//!   one-time explicit privacy acknowledgement per provider before anything is sent.
//!   Sensitive or unpublished material must never go out unknowingly.
//! - Nothing paid is assumed: providers are whatever the user configured. Batch
//!   sends show a quota estimate first (see `ai_director`), usage is counted locally
//!   per provider per day, and quota exhaustion (HTTP 429) fails over to the next
//!   configured provider automatically, with every attempt reported.
//! - No key / offline / quota out is a plain, named failure — callers fall back to
//!   the local rule-based engines. Results are never faked.
//! - The network transport is behind the `ai-providers` cargo feature (same pure-Rust
//!   TLS stack as the model downloads). Without it, every call says so plainly.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session};

/// Task types a provider can be routed for.
pub(crate) const TASKS: &[&str] = &["director", "vision", "embeddings"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ProviderKind {
    /// Google Gemini native API (`:generateContent`, `x-goog-api-key` header).
    Gemini,
    /// OpenAI-compatible chat completions (Groq, OpenRouter, Ollama, custom).
    OpenAiCompatible,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct TaskModels {
    pub director: String,
    pub vision: String,
    pub embeddings: String,
}

impl TaskModels {
    pub(crate) fn get(&self, task: &str) -> &str {
        match task {
            "vision" => &self.vision,
            "embeddings" => &self.embeddings,
            _ => &self.director,
        }
    }
    fn set(&mut self, task: &str, model: String) {
        match task {
            "vision" => self.vision = model,
            "embeddings" => self.embeddings = model,
            _ => self.director = model,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub models: TaskModels,
    /// The provider's free tier may use submitted content to train models.
    pub free_tier_trains: bool,
    /// One-time explicit acknowledgement of the privacy notice above.
    pub privacy_acknowledged: bool,
    /// Local endpoints (Ollama) need no key.
    pub key_optional: bool,
    pub enabled: bool,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: String::new(),
            models: TaskModels::default(),
            free_tier_trains: false,
            privacy_acknowledged: false,
            key_optional: false,
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Usage {
    /// UTC day the counters belong to (`YYYY-MM-DD`); reset when the day rolls.
    pub day: String,
    pub requests: u64,
    pub failures: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Store {
    pub providers: Vec<ProviderConfig>,
    /// Per-task provider priority (provider ids, first tried first).
    pub priority: BTreeMap<String, Vec<String>>,
    pub usage: BTreeMap<String, Usage>,
}

/// One-click presets. Model names are starting points the user can edit — free-tier
/// catalogues change often; the Test button verifies what actually answers.
pub(crate) fn presets() -> Vec<ProviderConfig> {
    vec![
        ProviderConfig {
            id: "google-ai-studio".into(),
            name: "Google AI Studio (مجاني)".into(),
            kind: ProviderKind::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
            models: TaskModels { director: "gemini-3.5-flash-lite".into(), vision: "gemini-3.5-flash-lite".into(), embeddings: "gemini-embedding-001".into() },
            free_tier_trains: true,
            ..Default::default()
        },
        ProviderConfig {
            id: "groq".into(),
            name: "Groq (مجاني)".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "https://api.groq.com/openai/v1".into(),
            models: TaskModels { director: "openai/gpt-oss-120b".into(), vision: String::new(), embeddings: String::new() },
            ..Default::default()
        },
        ProviderConfig {
            id: "openrouter".into(),
            name: "OpenRouter".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "https://openrouter.ai/api/v1".into(),
            models: TaskModels { director: "google/gemma-4-31b-it:free".into(), vision: String::new(), embeddings: String::new() },
            ..Default::default()
        },
        ProviderConfig {
            id: "ollama".into(),
            name: "Ollama (لوكل)".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "http://localhost:11434/v1".into(),
            models: TaskModels { director: "llama3.1".into(), vision: String::new(), embeddings: "nomic-embed-text".into() },
            key_optional: true,
            ..Default::default()
        },
    ]
}

// --------------------------------------------------------------------- storage

fn store_dir() -> Option<PathBuf> {
    crate::autosave::default_data_dir().map(|d| d.join("ai-providers"))
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &PathBuf) -> T {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_restricted(path: &PathBuf, contents: &str) -> std::result::Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).map_err(|e| format!("cannot restrict permissions on {}: {e}", tmp.display()))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

pub(crate) fn load_store() -> Store {
    match store_dir() {
        Some(dir) => read_json(&dir.join("providers.json")),
        None => Store::default(),
    }
}

fn save_store(store: &Store) -> std::result::Result<(), String> {
    let dir = store_dir().ok_or("no data directory for AI provider settings")?;
    let text = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    write_restricted(&dir.join("providers.json"), &text)
}

fn load_keys() -> BTreeMap<String, String> {
    match store_dir() {
        Some(dir) => read_json(&dir.join("keys.json")),
        None => BTreeMap::new(),
    }
}

fn save_keys(keys: &BTreeMap<String, String>) -> std::result::Result<(), String> {
    let dir = store_dir().ok_or("no data directory for AI provider keys")?;
    let text = serde_json::to_string(keys).map_err(|e| e.to_string())?;
    write_restricted(&dir.join("keys.json"), &text)
}

fn today_utc() -> String {
    let ts = crate::autosave::unix_now();
    chrono::DateTime::from_timestamp(ts, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

fn record_usage(store: &mut Store, provider_id: &str, ok: bool, input_tokens: Option<u64>, output_tokens: Option<u64>) {
    let today = today_utc();
    let usage = store.usage.entry(provider_id.to_string()).or_default();
    if usage.day != today {
        *usage = Usage { day: today, ..Default::default() };
    }
    usage.requests += 1;
    if !ok {
        usage.failures += 1;
    }
    usage.input_tokens += input_tokens.unwrap_or(0);
    usage.output_tokens += output_tokens.unwrap_or(0);
}

// ------------------------------------------------------------------- transport

#[derive(Clone, Debug)]
pub(crate) struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
    pub timeout_secs: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct HttpResponse {
    pub status: u16,
    pub body: String,
}

pub(crate) trait Transport: Send + Sync {
    fn post(&self, req: &HttpRequest) -> std::result::Result<HttpResponse, String>;
}

/// Test hook: recorded/mock responses injected from Rust tests only. There is no
/// command parameter that can set this — automation cannot fake an AI result.
static TRANSPORT_OVERRIDE: Mutex<Option<Arc<dyn Transport>>> = Mutex::new(None);

pub(crate) fn set_transport_override(transport: Option<Arc<dyn Transport>>) {
    *TRANSPORT_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = transport;
}

fn transport() -> Arc<dyn Transport> {
    if let Some(t) = TRANSPORT_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        return t;
    }
    Arc::new(RealTransport)
}

struct RealTransport;

impl Transport for RealTransport {
    #[cfg(feature = "ai-providers")]
    fn post(&self, req: &HttpRequest) -> std::result::Result<HttpResponse, String> {
        let provider = Arc::new(rustls_rustcrypto::provider());
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::Rustls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .unversioned_rustls_crypto_provider(provider)
                    .build(),
            )
            .timeout_connect(Some(std::time::Duration::from_secs(15)))
            .timeout_global(Some(std::time::Duration::from_secs(req.timeout_secs.max(5))))
            // HTTP error statuses are data for the failover logic, not transport errors.
            .http_status_as_error(false)
            .build()
            .into();
        let mut call = agent.post(&req.url).header("content-type", "application/json");
        for (name, value) in &req.headers {
            call = call.header(name, value);
        }
        let payload = serde_json::to_string(&req.body).map_err(|e| format!("cannot encode request: {e}"))?;
        let mut response = call.send(payload.as_str()).map_err(|e| format!("network error: {e}"))?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().map_err(|e| format!("cannot read response body: {e}"))?;
        Ok(HttpResponse { status, body })
    }

    #[cfg(not(feature = "ai-providers"))]
    fn post(&self, _req: &HttpRequest) -> std::result::Result<HttpResponse, String> {
        Err("this build has no AI provider network support (built without the ai-providers feature); use the local rule-based engines".into())
    }
}

/// Recorded-response transport for tests: replays queued responses in order and
/// records every request so tests can assert URL/headers/body shape.
#[derive(Default)]
pub(crate) struct MockTransport {
    pub responses: Mutex<VecDeque<std::result::Result<HttpResponse, String>>>,
    pub requests: Mutex<Vec<HttpRequest>>,
}

impl MockTransport {
    pub(crate) fn new(responses: Vec<std::result::Result<HttpResponse, String>>) -> Arc<Self> {
        Arc::new(Self { responses: Mutex::new(responses.into()), requests: Mutex::new(Vec::new()) })
    }
}

impl Transport for MockTransport {
    fn post(&self, req: &HttpRequest) -> std::result::Result<HttpResponse, String> {
        self.requests.lock().unwrap_or_else(|p| p.into_inner()).push(req.clone());
        self.responses.lock().unwrap_or_else(|p| p.into_inner()).pop_front().unwrap_or_else(|| Err("mock transport: no recorded response left".into()))
    }
}

// ------------------------------------------------------------------------ chat

#[derive(Clone, Debug)]
pub(crate) struct ImagePart {
    pub mime: String,
    pub base64: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ChatRequest {
    pub system: String,
    pub user: String,
    pub images: Vec<ImagePart>,
    /// JSON Schema the reply must follow; validated again locally either way.
    pub json_schema: Option<Value>,
    pub max_output_tokens: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Attempt {
    pub provider_id: String,
    pub model: String,
    pub outcome: String,
}

impl Attempt {
    pub(crate) fn json(&self) -> Value {
        json!({"provider": self.provider_id, "model": self.model, "outcome": self.outcome})
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ChatOutcome {
    pub text: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub attempts: Vec<Attempt>,
}

#[derive(Debug)]
pub(crate) enum AiError {
    /// No enabled provider with a model (and key, when required) for the task.
    NoProvider { task: String, detail: String },
    /// Every usable provider is blocked by the un-acknowledged privacy notice.
    PrivacyNotAcknowledged { provider_id: String, provider_name: String },
    /// Providers were tried and all failed (quota, HTTP, network, bad reply).
    AllFailed { attempts: Vec<Attempt> },
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AiError::NoProvider { task, detail } => {
                write!(f, "no AI provider is configured for {task} ({detail}); add one in AI Studio ▸ AI Providers, or use the local rule-based engine")
            }
            AiError::PrivacyNotAcknowledged { provider_name, .. } => write!(
                f,
                "{provider_name}'s free tier may use submitted content to train models; acknowledge the privacy notice in AI Studio ▸ AI Providers before anything is sent"
            ),
            AiError::AllFailed { attempts } => {
                let summary: Vec<String> = attempts.iter().map(|a| format!("{} ({}): {}", a.provider_id, a.model, a.outcome)).collect();
                write!(f, "every configured AI provider failed — {}", summary.join("; "))
            }
        }
    }
}

/// Providers usable for `task`, in priority order (explicit priority first, then
/// configuration order), each with its key when one is stored.
fn routed_providers(store: &Store, keys: &BTreeMap<String, String>, task: &str) -> Vec<(ProviderConfig, Option<String>)> {
    let priority = store.priority.get(task).cloned().unwrap_or_default();
    let mut ordered: Vec<&ProviderConfig> = Vec::new();
    for id in &priority {
        if let Some(p) = store.providers.iter().find(|p| &p.id == id) {
            ordered.push(p);
        }
    }
    for p in &store.providers {
        if !ordered.iter().any(|o| o.id == p.id) {
            ordered.push(p);
        }
    }
    ordered
        .into_iter()
        .filter(|p| p.enabled && !p.models.get(task).trim().is_empty())
        .map(|p| (p.clone(), keys.get(&p.id).cloned().filter(|k| !k.trim().is_empty())))
        .collect()
}

/// What a send would involve, before anything leaves the machine: the provider
/// chain, rough token estimate and privacy warnings. Used for quota estimates.
pub(crate) fn estimate(task: &str, approx_input_chars: usize, images: usize) -> Value {
    let store = load_store();
    let keys = load_keys();
    let routed = routed_providers(&store, &keys, task);
    let chain: Vec<Value> = routed
        .iter()
        .map(|(p, key)| {
            json!({
                "provider": p.id,
                "name": p.name,
                "model": p.models.get(task),
                "hasKey": key.is_some() || p.key_optional,
                "freeTierTrains": p.free_tier_trains,
                "privacyAcknowledged": p.privacy_acknowledged,
                "blockedByPrivacy": p.free_tier_trains && !p.privacy_acknowledged,
                "usageToday": usage_json(&store, &p.id),
            })
        })
        .collect();
    json!({
        "task": task,
        "requests": 1,
        "images": images,
        "approxInputTokens": approx_input_chars / 4 + images * 1000,
        "providerChain": chain,
        "note": "Estimate only — nothing was sent. Free-tier quotas are the provider's; a 429 fails over to the next provider automatically.",
    })
}

fn usage_json(store: &Store, provider_id: &str) -> Value {
    match store.usage.get(provider_id) {
        Some(u) if u.day == today_utc() => {
            json!({"day": u.day, "requests": u.requests, "failures": u.failures, "inputTokens": u.input_tokens, "outputTokens": u.output_tokens})
        }
        _ => json!({"day": today_utc(), "requests": 0, "failures": 0, "inputTokens": 0, "outputTokens": 0}),
    }
}

fn gemini_request(provider: &ProviderConfig, key: &str, model: &str, req: &ChatRequest) -> HttpRequest {
    let mut parts: Vec<Value> = vec![json!({"text": req.user})];
    for image in &req.images {
        parts.push(json!({"inline_data": {"mime_type": image.mime, "data": image.base64}}));
    }
    let mut generation = json!({"temperature": 0.4});
    if req.max_output_tokens > 0 {
        generation["maxOutputTokens"] = json!(req.max_output_tokens);
    }
    if let Some(schema) = &req.json_schema {
        generation["responseMimeType"] = json!("application/json");
        generation["responseSchema"] = schema.clone();
    }
    HttpRequest {
        url: format!("{}/models/{}:generateContent", provider.base_url.trim_end_matches('/'), model),
        // Header, never a URL query parameter: URLs end up in logs, headers do not.
        headers: vec![("x-goog-api-key".into(), key.to_string())],
        body: json!({
            "systemInstruction": {"parts": [{"text": req.system}]},
            "contents": [{"role": "user", "parts": parts}],
            "generationConfig": generation,
        }),
        timeout_secs: 120,
    }
}

fn openai_request(provider: &ProviderConfig, key: Option<&str>, model: &str, req: &ChatRequest, schema_mode: bool) -> HttpRequest {
    let mut content: Vec<Value> = vec![json!({"type": "text", "text": req.user})];
    for image in &req.images {
        content.push(json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", image.mime, image.base64)}}));
    }
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": req.system},
            {"role": "user", "content": content},
        ],
        "temperature": 0.4,
    });
    if req.max_output_tokens > 0 {
        body["max_tokens"] = json!(req.max_output_tokens);
    }
    if let Some(schema) = &req.json_schema {
        body["response_format"] = if schema_mode {
            json!({"type": "json_schema", "json_schema": {"name": "filmcraft_ai", "strict": true, "schema": schema}})
        } else {
            json!({"type": "json_object"})
        };
    }
    let mut headers = Vec::new();
    if let Some(key) = key {
        headers.push(("authorization".into(), format!("Bearer {key}")));
    }
    HttpRequest { url: format!("{}/chat/completions", provider.base_url.trim_end_matches('/')), headers, body, timeout_secs: 120 }
}

fn parse_gemini(body: &str) -> std::result::Result<(String, Option<u64>, Option<u64>), String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("unparseable Gemini reply: {e}"))?;
    if let Some(err) = v.get("error") {
        return Err(format!("Gemini error: {}", err["message"].as_str().unwrap_or("unknown")));
    }
    let text = v["candidates"][0]["content"]["parts"]
        .as_array()
        .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(""))
        .unwrap_or_default();
    if text.trim().is_empty() {
        let reason = v["candidates"][0]["finishReason"].as_str().unwrap_or("no candidates");
        return Err(format!("Gemini returned no text ({reason})"));
    }
    let usage = &v["usageMetadata"];
    Ok((text, usage["promptTokenCount"].as_u64(), usage["candidatesTokenCount"].as_u64()))
}

fn parse_openai(body: &str) -> std::result::Result<(String, Option<u64>, Option<u64>), String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("unparseable provider reply: {e}"))?;
    if let Some(err) = v.get("error") {
        let message = err["message"].as_str().or_else(|| err.as_str()).unwrap_or("unknown");
        return Err(format!("provider error: {message}"));
    }
    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string();
    if text.trim().is_empty() {
        return Err("provider returned no text".into());
    }
    let usage = &v["usage"];
    Ok((text, usage["prompt_tokens"].as_u64(), usage["completion_tokens"].as_u64()))
}

fn http_failure(status: u16, body: &str) -> String {
    let detail: String = body.chars().take(300).collect();
    match status {
        429 => format!("quota/rate limit (HTTP 429): {detail}"),
        401 | 403 => format!("key rejected (HTTP {status}): {detail}"),
        404 => format!("model or endpoint not found (HTTP 404) — check the model name: {detail}"),
        s if s >= 500 => format!("provider server error (HTTP {s}): {detail}"),
        s => format!("HTTP {s}: {detail}"),
    }
}

/// Send one chat request for `task`, failing over across configured providers on
/// quota (429), server errors, network failures and unparseable replies.
pub(crate) fn chat(task: &str, req: &ChatRequest) -> std::result::Result<ChatOutcome, AiError> {
    let mut store = load_store();
    let keys = load_keys();
    let result = chat_with(&mut store, &keys, transport().as_ref(), task, req);
    let _ = save_store(&store);
    result
}

pub(crate) fn chat_with(
    store: &mut Store,
    keys: &BTreeMap<String, String>,
    transport: &dyn Transport,
    task: &str,
    req: &ChatRequest,
) -> std::result::Result<ChatOutcome, AiError> {
    let routed = routed_providers(store, keys, task);
    if routed.is_empty() {
        return Err(AiError::NoProvider { task: task.into(), detail: "no enabled provider has a model set for this task".into() });
    }
    let mut attempts: Vec<Attempt> = Vec::new();
    let mut privacy_blocked: Option<(String, String)> = None;
    let mut any_keyed = false;
    for (provider, key) in &routed {
        let model = provider.models.get(task).to_string();
        if key.is_none() && !provider.key_optional {
            attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: "no API key stored".into() });
            continue;
        }
        any_keyed = true;
        if provider.free_tier_trains && !provider.privacy_acknowledged {
            privacy_blocked = Some((provider.id.clone(), provider.name.clone()));
            attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: "blocked: free-tier privacy notice not acknowledged".into() });
            continue;
        }
        // OpenAI-compatible providers differ on structured outputs: try strict
        // json_schema first, retry once with json_object on a 400.
        let mut schema_modes: Vec<bool> = vec![true];
        if provider.kind == ProviderKind::OpenAiCompatible && req.json_schema.is_some() {
            schema_modes.push(false);
        }
        let mut last_error = String::new();
        for schema_mode in schema_modes {
            let http = match provider.kind {
                ProviderKind::Gemini => gemini_request(provider, key.as_deref().unwrap_or_default(), &model, req),
                ProviderKind::OpenAiCompatible => openai_request(provider, key.as_deref(), &model, req, schema_mode),
            };
            match transport.post(&http) {
                Ok(resp) if (200..300).contains(&(resp.status as i32)) => {
                    let parsed = match provider.kind {
                        ProviderKind::Gemini => parse_gemini(&resp.body),
                        ProviderKind::OpenAiCompatible => parse_openai(&resp.body),
                    };
                    match parsed {
                        Ok((text, input_tokens, output_tokens)) => {
                            record_usage(store, &provider.id, true, input_tokens, output_tokens);
                            attempts.push(Attempt { provider_id: provider.id.clone(), model: model.clone(), outcome: "ok".into() });
                            return Ok(ChatOutcome {
                                text,
                                provider_id: provider.id.clone(),
                                provider_name: provider.name.clone(),
                                model,
                                input_tokens,
                                output_tokens,
                                attempts,
                            });
                        }
                        Err(e) => last_error = e,
                    }
                }
                Ok(resp) => {
                    last_error = http_failure(resp.status, &resp.body);
                    if resp.status != 400 {
                        break;
                    }
                }
                Err(e) => {
                    last_error = e;
                    break;
                }
            }
        }
        record_usage(store, &provider.id, false, None, None);
        attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: last_error });
    }
    if !any_keyed {
        return Err(AiError::NoProvider { task: task.into(), detail: "providers are configured but no API key is stored".into() });
    }
    if attempts.iter().all(|a| a.outcome.starts_with("blocked:")) {
        if let Some((provider_id, provider_name)) = privacy_blocked {
            return Err(AiError::PrivacyNotAcknowledged { provider_id, provider_name });
        }
    }
    Err(AiError::AllFailed { attempts })
}

/// Embeddings (§16 semantic search groundwork): one text in, one vector out,
/// same routing/failover/privacy rules as chat.
pub(crate) fn embed(text: &str) -> std::result::Result<(Vec<f32>, ChatOutcome), AiError> {
    let mut store = load_store();
    let keys = load_keys();
    let result = embed_with(&mut store, &keys, transport().as_ref(), text);
    let _ = save_store(&store);
    result
}

pub(crate) fn embed_with(
    store: &mut Store,
    keys: &BTreeMap<String, String>,
    transport: &dyn Transport,
    text: &str,
) -> std::result::Result<(Vec<f32>, ChatOutcome), AiError> {
    let routed = routed_providers(store, keys, "embeddings");
    if routed.is_empty() {
        return Err(AiError::NoProvider { task: "embeddings".into(), detail: "no enabled provider has an embeddings model set".into() });
    }
    let mut attempts = Vec::new();
    for (provider, key) in &routed {
        let model = provider.models.embeddings.clone();
        if key.is_none() && !provider.key_optional {
            attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: "no API key stored".into() });
            continue;
        }
        if provider.free_tier_trains && !provider.privacy_acknowledged {
            attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: "blocked: free-tier privacy notice not acknowledged".into() });
            continue;
        }
        let http = match provider.kind {
            ProviderKind::Gemini => HttpRequest {
                url: format!("{}/models/{}:embedContent", provider.base_url.trim_end_matches('/'), model),
                headers: vec![("x-goog-api-key".into(), key.clone().unwrap_or_default())],
                body: json!({"model": format!("models/{model}"), "content": {"parts": [{"text": text}]}}),
                timeout_secs: 60,
            },
            ProviderKind::OpenAiCompatible => HttpRequest {
                url: format!("{}/embeddings", provider.base_url.trim_end_matches('/')),
                headers: key.as_ref().map(|k| vec![("authorization".into(), format!("Bearer {k}"))]).unwrap_or_default(),
                body: json!({"model": model, "input": text}),
                timeout_secs: 60,
            },
        };
        match transport.post(&http) {
            Ok(resp) if (200..300).contains(&(resp.status as i32)) => {
                let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
                let values = match provider.kind {
                    ProviderKind::Gemini => v["embedding"]["values"].as_array().cloned(),
                    ProviderKind::OpenAiCompatible => v["data"][0]["embedding"].as_array().cloned(),
                };
                if let Some(values) = values.filter(|a| !a.is_empty()) {
                    let vector: Vec<f32> = values.iter().filter_map(|n| n.as_f64().map(|f| f as f32)).collect();
                    record_usage(store, &provider.id, true, None, None);
                    attempts.push(Attempt { provider_id: provider.id.clone(), model: model.clone(), outcome: "ok".into() });
                    return Ok((
                        vector,
                        ChatOutcome {
                            text: String::new(),
                            provider_id: provider.id.clone(),
                            provider_name: provider.name.clone(),
                            model,
                            input_tokens: None,
                            output_tokens: None,
                            attempts,
                        },
                    ));
                }
                attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: "reply held no embedding vector".into() });
            }
            Ok(resp) => attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: http_failure(resp.status, &resp.body) }),
            Err(e) => attempts.push(Attempt { provider_id: provider.id.clone(), model, outcome: e }),
        }
        record_usage(store, &provider.id, false, None, None);
    }
    Err(AiError::AllFailed { attempts })
}

// -------------------------------------------------------------------- commands

fn provider_json(store: &Store, keys: &BTreeMap<String, String>, p: &ProviderConfig) -> Value {
    json!({
        "id": p.id,
        "name": p.name,
        "kind": match p.kind { ProviderKind::Gemini => "gemini", ProviderKind::OpenAiCompatible => "openAiCompatible" },
        "baseUrl": p.base_url,
        "models": {"director": p.models.director, "vision": p.models.vision, "embeddings": p.models.embeddings},
        "freeTierTrains": p.free_tier_trains,
        "privacyAcknowledged": p.privacy_acknowledged,
        "keyOptional": p.key_optional,
        "enabled": p.enabled,
        // Presence only — the key itself never leaves the keys file.
        "hasKey": keys.get(&p.id).is_some_and(|k| !k.trim().is_empty()),
        "maskedKey": if keys.get(&p.id).is_some_and(|k| !k.trim().is_empty()) { "••••••••" } else { "" },
        "usageToday": usage_json(store, &p.id),
    })
}

fn list_cmd(_s: &mut Session, _p: &Value) -> Result<Value> {
    let store = load_store();
    let keys = load_keys();
    Ok(json!({
        "providers": store.providers.iter().map(|p| provider_json(&store, &keys, p)).collect::<Vec<_>>(),
        "presets": presets().iter().map(|p| provider_json(&store, &keys, p)).collect::<Vec<_>>(),
        "priority": store.priority,
        "keyStorage": "Keys are stored only in the per-user app-data folder (ai-providers/keys.json, restricted permissions), never in the project file.",
        "networkSupport": cfg!(feature = "ai-providers"),
    }))
}

/// Save (add or update) a provider. `preset` starts from a one-click preset;
/// `provider` fields override. `apiKey` is stored in the keys file only and this
/// command is NOT journaled, so the key cannot reach the session journal or logs.
fn save_cmd(_s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.providers.save";
    let mut store = load_store();
    let mut config = if let Some(preset_id) = p.get("preset").and_then(Value::as_str) {
        presets().into_iter().find(|pr| pr.id == preset_id).ok_or_else(|| bad(cmd, format!("unknown preset `{preset_id}`")))?
    } else {
        ProviderConfig::default()
    };
    if let Some(fields) = p.get("provider").and_then(Value::as_object) {
        if let Some(v) = fields.get("id").and_then(Value::as_str) {
            config.id = v.trim().to_string();
        }
        if let Some(v) = fields.get("name").and_then(Value::as_str) {
            config.name = v.trim().to_string();
        }
        if let Some(v) = fields.get("kind").and_then(Value::as_str) {
            config.kind = match v {
                "gemini" => ProviderKind::Gemini,
                "openAiCompatible" => ProviderKind::OpenAiCompatible,
                other => return Err(bad(cmd, format!("unknown provider kind `{other}` (gemini|openAiCompatible)"))),
            };
        }
        if let Some(v) = fields.get("baseUrl").and_then(Value::as_str) {
            config.base_url = v.trim().trim_end_matches('/').to_string();
        }
        if let Some(models) = fields.get("models").and_then(Value::as_object) {
            for task in TASKS {
                if let Some(v) = models.get(*task).and_then(Value::as_str) {
                    config.models.set(task, v.trim().to_string());
                }
            }
        }
        if let Some(v) = fields.get("freeTierTrains").and_then(Value::as_bool) {
            config.free_tier_trains = v;
        }
        if let Some(v) = fields.get("keyOptional").and_then(Value::as_bool) {
            config.key_optional = v;
        }
        if let Some(v) = fields.get("enabled").and_then(Value::as_bool) {
            config.enabled = v;
        }
    }
    if config.id.is_empty() {
        config.id = config.name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect::<String>().trim_matches('-').to_string();
    }
    if config.id.is_empty() || config.base_url.is_empty() {
        return Err(bad(cmd, "a provider needs an id (or name) and a baseUrl"));
    }
    if config.name.is_empty() {
        config.name = config.id.clone();
    }
    // Keep a prior privacy acknowledgement when re-saving the same provider.
    if let Some(existing) = store.providers.iter().find(|pr| pr.id == config.id) {
        config.privacy_acknowledged = existing.privacy_acknowledged;
    }
    match store.providers.iter_mut().find(|pr| pr.id == config.id) {
        Some(existing) => *existing = config.clone(),
        None => store.providers.push(config.clone()),
    }
    save_store(&store).map_err(|e| bad(cmd, e))?;
    if let Some(key) = p.get("apiKey").and_then(Value::as_str) {
        let mut keys = load_keys();
        if key.trim().is_empty() {
            keys.remove(&config.id);
        } else {
            keys.insert(config.id.clone(), key.trim().to_string());
        }
        save_keys(&keys).map_err(|e| bad(cmd, e))?;
    }
    let keys = load_keys();
    Ok(json!({"provider": provider_json(&store, &keys, &config), "saved": true}))
}

fn delete_cmd(_s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.providers.delete";
    let id = p.get("id").and_then(Value::as_str).ok_or_else(|| bad(cmd, "need `id`"))?;
    let mut store = load_store();
    let before = store.providers.len();
    store.providers.retain(|pr| pr.id != id);
    store.usage.remove(id);
    for ids in store.priority.values_mut() {
        ids.retain(|i| i != id);
    }
    save_store(&store).map_err(|e| bad(cmd, e))?;
    let mut keys = load_keys();
    keys.remove(id);
    save_keys(&keys).map_err(|e| bad(cmd, e))?;
    Ok(json!({"deleted": before != store.providers.len(), "id": id}))
}

fn acknowledge_cmd(_s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.providers.acknowledgePrivacy";
    let id = p.get("id").and_then(Value::as_str).ok_or_else(|| bad(cmd, "need `id`"))?;
    let acknowledged = p.get("acknowledged").and_then(Value::as_bool).unwrap_or(true);
    let mut store = load_store();
    let provider = store.providers.iter_mut().find(|pr| pr.id == id).ok_or_else(|| bad(cmd, format!("no provider `{id}`")))?;
    provider.privacy_acknowledged = acknowledged;
    let name = provider.name.clone();
    save_store(&store).map_err(|e| bad(cmd, e))?;
    Ok(json!({"id": id, "name": name, "privacyAcknowledged": acknowledged}))
}

fn priority_cmd(_s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.providers.setPriority";
    let task = p.get("task").and_then(Value::as_str).ok_or_else(|| bad(cmd, "need `task`"))?;
    if !TASKS.contains(&task) {
        return Err(bad(cmd, format!("unknown task `{task}` (director|vision|embeddings)")));
    }
    let ids: Vec<String> = p
        .get("providerIds")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .ok_or_else(|| bad(cmd, "need `providerIds` array"))?;
    let mut store = load_store();
    for id in &ids {
        if !store.providers.iter().any(|pr| &pr.id == id) {
            return Err(bad(cmd, format!("no provider `{id}`")));
        }
    }
    store.priority.insert(task.to_string(), ids);
    save_store(&store).map_err(|e| bad(cmd, e))?;
    Ok(json!({"task": task, "priority": store.priority}))
}

/// Honest connection test: one tiny real request to the named provider only
/// (no failover — the point is verifying this key/model). Counts as usage.
fn test_cmd(_s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.providers.test";
    let id = p.get("id").and_then(Value::as_str).ok_or_else(|| bad(cmd, "need `id`"))?;
    let task = p.get("task").and_then(Value::as_str).unwrap_or("director");
    let mut store = load_store();
    let keys = load_keys();
    let provider = store.providers.iter().find(|pr| pr.id == id).cloned().ok_or_else(|| bad(cmd, format!("no provider `{id}`")))?;
    let model = provider.models.get(task).to_string();
    if model.trim().is_empty() {
        return Ok(json!({"id": id, "ok": false, "detail": format!("no {task} model set for this provider")}));
    }
    let key = keys.get(id).cloned().filter(|k| !k.trim().is_empty());
    if key.is_none() && !provider.key_optional {
        return Ok(json!({"id": id, "ok": false, "detail": "no API key stored for this provider"}));
    }
    if provider.free_tier_trains && !provider.privacy_acknowledged {
        return Ok(
            json!({"id": id, "ok": false, "detail": "free-tier privacy notice not acknowledged yet — acknowledge it before any send, including this test"}),
        );
    }
    let req = ChatRequest {
        system: "You are a connection test. Reply with the single word: ok".into(),
        user: "ping".into(),
        images: Vec::new(),
        json_schema: None,
        max_output_tokens: 16,
    };
    let http = match provider.kind {
        ProviderKind::Gemini => gemini_request(&provider, key.as_deref().unwrap_or_default(), &model, &req),
        ProviderKind::OpenAiCompatible => openai_request(&provider, key.as_deref(), &model, &req, false),
    };
    match transport().post(&http) {
        Ok(resp) if (200..300).contains(&(resp.status as i32)) => {
            let parsed = match provider.kind {
                ProviderKind::Gemini => parse_gemini(&resp.body),
                ProviderKind::OpenAiCompatible => parse_openai(&resp.body),
            };
            match parsed {
                Ok((text, input_tokens, output_tokens)) => {
                    record_usage(&mut store, id, true, input_tokens, output_tokens);
                    let _ = save_store(&store);
                    Ok(
                        json!({"id": id, "ok": true, "model": model, "reply": text.trim().chars().take(80).collect::<String>(), "usageToday": usage_json(&store, id)}),
                    )
                }
                Err(e) => {
                    record_usage(&mut store, id, false, None, None);
                    let _ = save_store(&store);
                    Ok(json!({"id": id, "ok": false, "model": model, "detail": e}))
                }
            }
        }
        Ok(resp) => {
            record_usage(&mut store, id, false, None, None);
            let _ = save_store(&store);
            Ok(json!({"id": id, "ok": false, "model": model, "detail": http_failure(resp.status, &resp.body)}))
        }
        Err(e) => {
            record_usage(&mut store, id, false, None, None);
            let _ = save_store(&store);
            Ok(json!({"id": id, "ok": false, "model": model, "detail": e}))
        }
    }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "ai.providers.list",
            label: "AI Providers",
            menu: &[],
            shortcut: None,
            params: "{} (configured providers, one-click presets, priority and today's usage; keys are never returned)",
            enabled: always,
            run: list_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "ai.providers.save",
            label: "Save AI Provider",
            menu: &[],
            shortcut: None,
            params: r#"{"preset":"google-ai-studio|groq|openrouter|ollama"?, "provider":{"id":str?,"name":str?,"kind":"gemini|openAiCompatible"?,"baseUrl":str?,"models":{"director":str?,"vision":str?,"embeddings":str?}?,"freeTierTrains":bool?,"keyOptional":bool?,"enabled":bool?}?, "apiKey":str? (stored only in the restricted keys file; empty removes it; never journaled or returned)}"#,
            enabled: always,
            run: save_cmd,
            // Never journaled: params may carry an API key.
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "ai.providers.delete",
            label: "Delete AI Provider",
            menu: &[],
            shortcut: None,
            params: r#"{"id":str}"#,
            enabled: always,
            run: delete_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "ai.providers.acknowledgePrivacy",
            label: "Acknowledge AI Provider Privacy Notice",
            menu: &[],
            shortcut: None,
            params: r#"{"id":str,"acknowledged":bool=true}"#,
            enabled: always,
            run: acknowledge_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "ai.providers.setPriority",
            label: "Set AI Provider Priority",
            menu: &[],
            shortcut: None,
            params: r#"{"task":"director|vision|embeddings","providerIds":[str]}"#,
            enabled: always,
            run: priority_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "ai.providers.test",
            label: "Test AI Provider Connection",
            menu: &[],
            shortcut: None,
            params: r#"{"id":str,"task":"director|vision|embeddings"="director"} (one tiny real request to this provider only; counts toward usage)"#,
            enabled: always,
            run: test_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

#[cfg(test)]
mod tests;
