use super::*;

fn provider(id: &str, kind: ProviderKind) -> ProviderConfig {
    ProviderConfig {
        id: id.into(),
        name: id.into(),
        kind,
        base_url: match kind {
            ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta".into(),
            ProviderKind::OpenAiCompatible => "https://api.groq.com/openai/v1".into(),
        },
        models: TaskModels { director: "model-a".into(), vision: "model-v".into(), embeddings: "model-e".into() },
        ..Default::default()
    }
}

fn store_with(providers: Vec<ProviderConfig>) -> Store {
    Store { providers, ..Default::default() }
}

fn keys(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn ok(body: Value) -> std::result::Result<HttpResponse, String> {
    Ok(HttpResponse { status: 200, body: body.to_string() })
}

fn gemini_reply(text: &str) -> Value {
    json!({"candidates": [{"content": {"parts": [{"text": text}]}, "finishReason": "STOP"}],
           "usageMetadata": {"promptTokenCount": 120, "candidatesTokenCount": 40}})
}

fn openai_reply(text: &str) -> Value {
    json!({"choices": [{"message": {"content": text}}], "usage": {"prompt_tokens": 90, "completion_tokens": 30}})
}

fn req() -> ChatRequest {
    ChatRequest { system: "sys".into(), user: "hello".into(), images: Vec::new(), json_schema: Some(json!({"type": "object"})), max_output_tokens: 128 }
}

#[test]
fn gemini_request_shape_and_key_in_header_never_url() {
    let mut store = store_with(vec![provider("g", ProviderKind::Gemini)]);
    let mock = MockTransport::new(vec![ok(gemini_reply("{\"proposals\":[]}"))]);
    let outcome = chat_with(&mut store, &keys(&[("g", "secret-key-123")]), mock.as_ref(), "director", &req()).unwrap();
    assert_eq!(outcome.provider_id, "g");
    assert_eq!(outcome.input_tokens, Some(120));
    let sent = mock.requests.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].url.ends_with("/models/model-a:generateContent"), "{}", sent[0].url);
    assert!(!sent[0].url.contains("secret-key-123"), "key must never be in the URL");
    assert!(sent[0].headers.iter().any(|(n, v)| n == "x-goog-api-key" && v == "secret-key-123"));
    assert_eq!(sent[0].body["generationConfig"]["responseMimeType"], json!("application/json"));
    assert_eq!(store.usage["g"].requests, 1);
    assert_eq!(store.usage["g"].input_tokens, 120);
}

#[test]
fn openai_compatible_shape_and_bearer_header() {
    let mut store = store_with(vec![provider("groq", ProviderKind::OpenAiCompatible)]);
    let mock = MockTransport::new(vec![ok(openai_reply("ok"))]);
    let outcome = chat_with(&mut store, &keys(&[("groq", "gsk_test")]), mock.as_ref(), "director", &req()).unwrap();
    assert_eq!(outcome.text, "ok");
    let sent = mock.requests.lock().unwrap();
    assert!(sent[0].url.ends_with("/chat/completions"));
    assert!(sent[0].headers.iter().any(|(n, v)| n == "authorization" && v == "Bearer gsk_test"));
    assert_eq!(sent[0].body["response_format"]["type"], json!("json_schema"));
}

#[test]
fn quota_exhaustion_fails_over_to_next_provider() {
    let mut store = store_with(vec![provider("g", ProviderKind::Gemini), provider("groq", ProviderKind::OpenAiCompatible)]);
    let mock = MockTransport::new(vec![Ok(HttpResponse { status: 429, body: "{\"error\":{\"message\":\"quota\"}}".into() }), ok(openai_reply("from groq"))]);
    let outcome = chat_with(&mut store, &keys(&[("g", "k1"), ("groq", "k2")]), mock.as_ref(), "director", &req()).unwrap();
    assert_eq!(outcome.provider_id, "groq");
    assert_eq!(outcome.attempts.len(), 2);
    assert!(outcome.attempts[0].outcome.contains("429"), "{:?}", outcome.attempts);
    assert_eq!(store.usage["g"].failures, 1);
    assert_eq!(store.usage["groq"].requests, 1);
}

#[test]
fn schema_rejection_retries_with_json_object() {
    let mut store = store_with(vec![provider("groq", ProviderKind::OpenAiCompatible)]);
    let mock = MockTransport::new(vec![Ok(HttpResponse { status: 400, body: "response_format unsupported".into() }), ok(openai_reply("ok"))]);
    let outcome = chat_with(&mut store, &keys(&[("groq", "k")]), mock.as_ref(), "director", &req()).unwrap();
    assert_eq!(outcome.text, "ok");
    let sent = mock.requests.lock().unwrap();
    assert_eq!(sent[1].body["response_format"]["type"], json!("json_object"));
}

#[test]
fn privacy_notice_blocks_send_until_acknowledged() {
    let mut p = provider("g", ProviderKind::Gemini);
    p.free_tier_trains = true;
    let mut store = store_with(vec![p]);
    let mock = MockTransport::new(vec![ok(gemini_reply("hi"))]);
    let err = chat_with(&mut store, &keys(&[("g", "k")]), mock.as_ref(), "director", &req()).unwrap_err();
    assert!(matches!(err, AiError::PrivacyNotAcknowledged { .. }), "{err}");
    assert!(mock.requests.lock().unwrap().is_empty(), "nothing may be sent before acknowledgement");
    store.providers[0].privacy_acknowledged = true;
    let mock = MockTransport::new(vec![ok(gemini_reply("hi"))]);
    assert!(chat_with(&mut store, &keys(&[("g", "k")]), mock.as_ref(), "director", &req()).is_ok());
}

#[test]
fn no_provider_and_no_key_are_plain_failures() {
    let mut store = store_with(vec![]);
    let mock = MockTransport::new(vec![]);
    let err = chat_with(&mut store, &keys(&[]), mock.as_ref(), "director", &req()).unwrap_err();
    assert!(matches!(err, AiError::NoProvider { .. }), "{err}");
    let mut store = store_with(vec![provider("groq", ProviderKind::OpenAiCompatible)]);
    let err = chat_with(&mut store, &keys(&[]), mock.as_ref(), "director", &req()).unwrap_err();
    assert!(matches!(err, AiError::NoProvider { .. }), "{err}");
    assert!(mock.requests.lock().unwrap().is_empty());
}

#[test]
fn priority_order_is_respected() {
    let mut store = store_with(vec![provider("a", ProviderKind::OpenAiCompatible), provider("b", ProviderKind::OpenAiCompatible)]);
    store.priority.insert("director".into(), vec!["b".into(), "a".into()]);
    let mock = MockTransport::new(vec![ok(openai_reply("ok"))]);
    let outcome = chat_with(&mut store, &keys(&[("a", "k"), ("b", "k")]), mock.as_ref(), "director", &req()).unwrap();
    assert_eq!(outcome.provider_id, "b");
}

#[test]
fn embeddings_parse_both_shapes() {
    let mut store = store_with(vec![provider("g", ProviderKind::Gemini)]);
    let mock = MockTransport::new(vec![ok(json!({"embedding": {"values": [0.1, 0.2, 0.3]}}))]);
    let (vector, _) = embed_with(&mut store, &keys(&[("g", "k")]), mock.as_ref(), "text").unwrap();
    assert_eq!(vector.len(), 3);
    let mut store = store_with(vec![provider("o", ProviderKind::OpenAiCompatible)]);
    let mock = MockTransport::new(vec![ok(json!({"data": [{"embedding": [1.0, 2.0]}]}))]);
    let (vector, _) = embed_with(&mut store, &keys(&[("o", "k")]), mock.as_ref(), "text").unwrap();
    assert_eq!(vector, vec![1.0, 2.0]);
}

#[test]
fn key_file_is_restricted_and_config_holds_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let keys_path = dir.path().join("keys.json");
    write_restricted(&keys_path, "{\"g\":\"secret\"}").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&keys_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "keys file must be owner-only");
    }
    // The provider config serialisation has no key field at all.
    let text = serde_json::to_string(&store_with(vec![provider("g", ProviderKind::Gemini)])).unwrap();
    assert!(!text.contains("secret") && !text.to_lowercase().contains("apikey"), "{text}");
    // The save command must never be journaled (params may carry the key).
    let save = commands().into_iter().find(|c| c.id == "ai.providers.save").unwrap();
    assert!(!save.journal);
}

#[test]
fn presets_are_sane_and_honest() {
    let presets = presets();
    assert_eq!(presets.len(), 4);
    let gemini = presets.iter().find(|p| p.id == "google-ai-studio").unwrap();
    assert!(gemini.free_tier_trains, "Gemini free tier training must be flagged");
    assert!(!gemini.privacy_acknowledged);
    let ollama = presets.iter().find(|p| p.id == "ollama").unwrap();
    assert!(ollama.key_optional && ollama.base_url.contains("localhost"));
    for p in &presets {
        assert!(!p.models.director.is_empty(), "{} needs a director model", p.id);
    }
}
