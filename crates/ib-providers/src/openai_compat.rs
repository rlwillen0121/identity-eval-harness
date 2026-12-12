//! OpenAI provider (`openai_compatible`): OpenAI itself or any compatible server
//! via Chat Completions (`chat_completions`) or the Responses API (`responses`).

use std::collections::BTreeMap;
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ib_core::pyjson::{DumpOptions, PyNumber, classify_number, dumps};
use reqwest::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::base::{
    Message, ModelRequest, ModelResponse, Provider, ProviderCapabilities, Role, ToolCall, Usage,
    hash_endpoint,
};
use crate::env::paired_api_key_env;
use crate::http::{
    MAX_PROVIDER_RESPONSE_BYTES, PLACEHOLDER_API_KEY, Redactor, env_var, is_vendor_host,
    read_bounded_response_body_with_partial, redirect_provider_error, status_error_class,
};
use crate::json::{
    BoundedJsonError, MAX_RESPONSE_DEPTH, MAX_RESPONSE_NODES, bounded_token_count, load_object,
    parse_bounded_json, raw_usage_payload, sanitize_response,
};

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_BASE_URL_ENV: &str = "OPENAI_BASE_URL";
pub const DEFAULT_API_KEY_ENV: &str = "OPENAI_API_KEY";
pub const UNPARSED_ARGUMENTS_KEY: &str = "_unparsed_arguments";

const VENDOR_HOST: &str = "api.openai.com";
pub const NO_TEMPERATURE_MODELS: &[&str] = &["gpt-5", "o1", "o3", "o4"];

static CREDENTIAL_FIELD_MARKER_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r#"(?i)["']?(?:authorization|proxy[_-]?authorization|www[_-]?authenticate|api[_-]?key|client[_-]?secret|access[_-]?token|refresh[_-]?token|password|passwd|credential|cookie|secret|token)["']?\s*[:=]"#,
    )
    .expect("valid credential field marker regex")
});

fn credential_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "www-authenticate"
            | "proxy-authenticate"
            | "api-key"
            | "x-api-key"
            | "x-goog-api-key"
            | "anthropic-api-key"
            | "cookie"
            | "set-cookie"
    ) {
        return true;
    }
    let chars: Vec<char> = name.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    for (index, ch) in chars.iter().copied().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current).to_ascii_lowercase());
            }
            continue;
        }
        let previous = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
        let next = chars.get(index + 1).copied();
        let camel_boundary = previous.is_some_and(|prev| {
            (prev.is_ascii_lowercase() || prev.is_ascii_digit()) && ch.is_ascii_uppercase()
        }) || (previous.is_some_and(|prev| prev.is_ascii_uppercase())
            && ch.is_ascii_uppercase()
            && next.is_some_and(|next| next.is_ascii_lowercase()));
        if camel_boundary && !current.is_empty() {
            parts.push(std::mem::take(&mut current).to_ascii_lowercase());
        }
        current.push(ch);
    }
    if !current.is_empty() {
        parts.push(current.to_ascii_lowercase());
    }
    if parts.iter().any(|part| {
        matches!(
            part.as_str(),
            "auth"
                | "authz"
                | "authenticate"
                | "authentication"
                | "authorization"
                | "token"
                | "secret"
                | "password"
                | "passwd"
                | "credential"
                | "credentials"
                | "cookie"
        )
    }) {
        return true;
    }
    (parts
        .windows(2)
        .any(|pair| pair[0] == "api" && pair[1] == "key")
        && !parts
            .windows(3)
            .any(|triple| triple[0] == "api" && triple[1] == "key" && triple[2] == "id"))
        || parts
            .windows(2)
            .any(|pair| pair[0] == "client" && pair[1] == "secret")
        || parts.iter().any(|part| {
            matches!(
                part.as_str(),
                "apikey" | "authtoken" | "accesstoken" | "refreshtoken" | "clientsecret"
            )
        })
        || parts.iter().enumerate().any(|(index, part)| {
            part == "key"
                && !parts
                    .get(index + 1)
                    .is_some_and(|next| matches!(next.as_str(), "id" | "name" | "type" | "version"))
        })
}

fn sensitive_header_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "authorization"
            | "proxy-authorization"
            | "www-authenticate"
            | "proxy-authenticate"
            | "api-key"
            | "x-api-key"
            | "x-goog-api-key"
            | "anthropic-api-key"
            | "cookie"
            | "set-cookie"
            | "x-auth-token"
            | "x-access-token"
            | "x-refresh-token"
            | "x-session-token"
    )
}

fn contains_credential_field_marker(text: &str) -> bool {
    CREDENTIAL_FIELD_MARKER_RE.is_match(text)
}

fn credential_auth_scheme(value: &str) -> bool {
    let mut words = value.split_ascii_whitespace();
    let Some(scheme) = words.next() else {
        return false;
    };
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "bearer"
            | "basic"
            | "token"
            | "apikey"
            | "api-key"
            | "oauth"
            | "oauth1"
            | "oauth2"
            | "digest"
            | "negotiate"
            | "signature"
            | "hmac"
            | "aws4-hmac-sha256"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxTokensParam {
    #[default]
    MaxCompletionTokens,
    MaxTokens,
}

impl MaxTokensParam {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MaxCompletionTokens => "max_completion_tokens",
            Self::MaxTokens => "max_tokens",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiApi {
    #[default]
    ChatCompletions,
    Responses,
}

/// A response-only HTTP receipt emitted before the provider parses the body.
///
/// `response_body` is the exact UTF-8 body when it contains no credential material. If redaction
/// changes it, the redacted text is stored; if the body is invalid UTF-8 or contains a
/// credential-bearing JSON field, the body is quarantined and only its digest and byte count are
/// retained. No request headers, response headers, endpoint, or credentials are included.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAICompatWireReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neutral_probe_witness: Option<crate::neutral_probe::NeutralProbeWitness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neutral_probe_rejection: Option<String>,
    pub attempt: u32,
    pub http_status: Option<u16>,
    pub response_body: Option<String>,
    pub original_body_sha256: Option<String>,
    pub original_body_bytes: Option<usize>,
    pub body_redacted: bool,
    pub body_quarantined: bool,
    pub error_class: Option<String>,
    /// Diagnostic transport observations only; never an admission or retention guarantee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_observation: Option<XaiEndpointObservation>,
    /// Synthetic-mediated route observations. Kept separate from xAI's legacy receipt shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthetic_endpoint_observation: Option<SyntheticEndpointObservation>,
}

/// Whitelisted observations, bound to the wire receipt but not independently attested.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XaiEndpointObservation {
    pub final_url_sha256: String,
    pub tls_peer_certificate_sha256: Option<String>,
    pub tls_version: String,
    pub zero_data_retention: String,
}

/// Whitelisted response-route metadata for the fixed Synthetic OpenAI-compatible origin.
/// The raw URL, response headers, credentials, and provider account data are never retained.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntheticEndpointObservation {
    pub final_url_sha256: String,
    pub tls_peer_certificate_sha256: String,
    pub tls_version: String,
}

fn official_xai_url(url: &reqwest::Url, path: &str) -> bool {
    url.scheme() == "https"
        && matches!(url.host_str(), Some("api.x.ai" | "us.api.x.ai"))
        && url.port_or_known_default() == Some(443)
        && url.path().trim_end_matches('/') == path
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn official_synthetic_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("api.synthetic.new")
        && url.port_or_known_default() == Some(443)
        && url.path() == "/openai/v1/chat/completions"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn official_synthetic_base_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("api.synthetic.new")
        && url.port_or_known_default() == Some(443)
        && url.path().trim_end_matches('/') == "/openai/v1"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn synthetic_observation(
    url: &reqwest::Url,
    tls: Option<&reqwest::tls::TlsInfo>,
) -> Option<SyntheticEndpointObservation> {
    if !official_synthetic_url(url) {
        return None;
    }
    let tls = tls?;
    let tls_version = match tls.version() {
        Some(reqwest::tls::Version::TLS_1_2) => "tls_1_2",
        Some(reqwest::tls::Version::TLS_1_3) => "tls_1_3",
        _ => return None,
    };
    let certificate = tls.peer_certificate()?;
    Some(SyntheticEndpointObservation {
        final_url_sha256: hex::encode(Sha256::digest(url.as_str().as_bytes())),
        tls_peer_certificate_sha256: hex::encode(Sha256::digest(certificate)),
        tls_version: tls_version.into(),
    })
}

fn xai_observation(
    url: &reqwest::Url,
    headers: &HeaderMap,
    tls: Option<&reqwest::tls::TlsInfo>,
) -> Option<XaiEndpointObservation> {
    if !official_xai_url(url, "/v1/chat/completions") {
        return None;
    }
    let mut values = headers.get_all("x-zero-data-retention").iter();
    let retention = match (values.next(), values.next()) {
        (None, _) => "absent",
        (Some(value), None) if value.as_bytes() == b"true" => "reported_true",
        (Some(value), None) if value.as_bytes() == b"false" => "reported_false",
        _ => "invalid_or_multiple",
    };
    let version = match tls.and_then(|info| info.version()) {
        Some(reqwest::tls::Version::TLS_1_2) => "tls_1_2",
        Some(reqwest::tls::Version::TLS_1_3) => "tls_1_3",
        _ => "unknown_or_other",
    };
    Some(XaiEndpointObservation {
        final_url_sha256: hex::encode(Sha256::digest(url.as_str().as_bytes())),
        tls_peer_certificate_sha256: tls
            .and_then(|info| info.peer_certificate())
            .map(|cert| hex::encode(Sha256::digest(cert))),
        tls_version: version.into(),
        zero_data_retention: retention.into(),
    })
}

fn attach_xai_observation(
    receipt: &mut OpenAICompatWireReceipt,
    observation: Option<XaiEndpointObservation>,
) {
    if let Some(mut observation) = observation {
        let valid_body = receipt
            .response_body
            .as_deref()
            .and_then(|body| parse_bounded_json(body, MAX_RESPONSE_NODES, MAX_RESPONSE_DEPTH).ok())
            .is_some_and(|(value, _)| {
                value.get("error").is_none()
                    && value
                        .get("model")
                        .and_then(Value::as_str)
                        .is_some_and(|v| !v.is_empty())
                    && value.get("usage").is_some_and(|usage| {
                        usage.get("prompt_tokens").and_then(Value::as_u64).is_some()
                            && usage
                                .get("completion_tokens")
                                .and_then(Value::as_u64)
                                .is_some()
                    })
                    && value
                        .get("choices")
                        .and_then(Value::as_array)
                        .is_some_and(|choices| {
                            choices.len() == 1
                                && choices[0]
                                    .get("finish_reason")
                                    .and_then(Value::as_str)
                                    .is_some()
                                && choices[0].get("message").is_some_and(|message| {
                                    message.get("role").and_then(Value::as_str) == Some("assistant")
                                        && message.get("content").and_then(Value::as_str).is_some()
                                })
                        })
            });
        if receipt.http_status != Some(200)
            || receipt.error_class.is_some()
            || receipt.body_redacted
            || receipt.body_quarantined
            || !valid_body
        {
            observation.zero_data_retention = "not_evaluated".into();
        }
        receipt.endpoint_observation = Some(observation);
    }
}

impl OpenAICompatWireReceipt {
    fn wire_error(attempt: u32, status: Option<u16>, class: &str) -> Self {
        Self {
            endpoint_observation: None,
            synthetic_endpoint_observation: None,
            neutral_probe_witness: None,
            neutral_probe_rejection: None,
            attempt,
            http_status: status,
            response_body: None,
            original_body_sha256: None,
            original_body_bytes: None,
            body_redacted: false,
            body_quarantined: false,
            error_class: Some(class.to_string()),
        }
    }
}

impl OpenAiApi {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
        }
    }
}

#[must_use]
pub fn headers_problem(value: &Value) -> Option<String> {
    let Some(map) = value.as_object() else {
        return Some("must be a non-empty mapping".to_string());
    };
    if map.is_empty() {
        return Some("must be a non-empty mapping".to_string());
    }
    for (name, val) in map {
        if name.trim().is_empty() || !val.is_string() {
            return Some("must map non-empty header names to string values".to_string());
        }
        if credential_header_name(name) || val.as_str().is_some_and(credential_auth_scheme) {
            return Some(format!(
                "must not set credential-bearing header {name:?}: credentials come from api_key_env"
            ));
        }
    }
    None
}

#[must_use]
pub fn provider_routing_problem(value: &Value) -> Option<String> {
    let Some(map) = value.as_object() else {
        return Some("must be a non-empty mapping".to_string());
    };
    if map.is_empty() {
        return Some("must be a non-empty mapping".to_string());
    }
    if map.keys().any(|k| k.is_empty()) {
        return Some("keys must be non-empty strings".to_string());
    }
    let opts = DumpOptions {
        sort_keys: true,
        separators: Some((",".to_string(), ":".to_string())),
        allow_nan: false,
        ..DumpOptions::default()
    };
    if dumps(value, &opts).is_err() {
        return Some(
            "values must be JSON (strings, numbers, booleans, lists, mappings)".to_string(),
        );
    }
    if let Some(order) = map.get("order") {
        let valid_order = order.as_array().is_some_and(|arr| {
            arr.iter()
                .all(|item| item.as_str().is_some_and(|s| !s.is_empty()))
        });
        if !valid_order {
            return Some("order must be a list of host names".to_string());
        }
    }
    for flag in ["allow_fallbacks", "require_parameters"] {
        if let Some(v) = map.get(flag)
            && !v.is_boolean()
        {
            return Some(format!("{flag} must be true or false"));
        }
    }
    None
}

#[must_use]
pub fn accepts_temperature(model: &str) -> bool {
    let name = model.strip_prefix("ft:").unwrap_or(model);
    !NO_TEMPERATURE_MODELS.iter().any(|family| {
        name == *family
            || name.starts_with(&format!("{family}-"))
            || name.starts_with(&format!("{family}."))
    })
}

#[must_use]
pub fn is_vendor_endpoint(base_url: Option<&str>) -> bool {
    is_vendor_host(base_url, VENDOR_HOST)
}

#[must_use]
pub fn default_api_key_env(base_url_env: Option<&str>) -> Option<String> {
    match base_url_env {
        None | Some(DEFAULT_BASE_URL_ENV) => Some(DEFAULT_API_KEY_ENV.to_string()),
        Some(other) => paired_api_key_env(other),
    }
}

fn usd_from_value(value: Option<&Value>) -> Option<f64> {
    let Value::Number(n) = value? else {
        return None;
    };
    let num = match classify_number(n) {
        PyNumber::Int(s) => s.parse::<f64>().ok()?,
        PyNumber::Float(f) => f,
    };
    if num.is_finite() && num >= 0.0 {
        Some(num)
    } else {
        None
    }
}

fn chat_usage(usage_val: Option<&Value>) -> Usage {
    let Some(usage) = usage_val.and_then(Value::as_object) else {
        return Usage::default();
    };
    let prompt_details = usage
        .get("prompt_tokens_details")
        .and_then(Value::as_object);
    let completion_details = usage
        .get("completion_tokens_details")
        .and_then(Value::as_object);
    let cached = bounded_token_count(prompt_details.and_then(|d| d.get("cached_tokens")));
    let cache_write = bounded_token_count(prompt_details.and_then(|d| d.get("cache_write_tokens")));
    let reasoning = bounded_token_count(completion_details.and_then(|d| d.get("reasoning_tokens")));
    let prompt = bounded_token_count(usage.get("prompt_tokens"));
    Usage {
        input_tokens: prompt.saturating_sub(cached).saturating_sub(cache_write),
        output_tokens: bounded_token_count(usage.get("completion_tokens")),
        cache_read_tokens: cached,
        cache_write_tokens: cache_write,
        reasoning_tokens: reasoning,
    }
}

fn responses_usage(usage_val: Option<&Value>) -> Usage {
    let Some(usage) = usage_val.and_then(Value::as_object) else {
        return Usage::default();
    };
    let input_details = usage.get("input_tokens_details").and_then(Value::as_object);
    let output_details = usage
        .get("output_tokens_details")
        .and_then(Value::as_object);
    let cached = bounded_token_count(input_details.and_then(|d| d.get("cached_tokens")));
    let cache_write = bounded_token_count(input_details.and_then(|d| d.get("cache_write_tokens")));
    let reasoning = bounded_token_count(output_details.and_then(|d| d.get("reasoning_tokens")));
    let input = bounded_token_count(usage.get("input_tokens"));
    Usage {
        input_tokens: input.saturating_sub(cached).saturating_sub(cache_write),
        output_tokens: bounded_token_count(usage.get("output_tokens")),
        cache_read_tokens: cached,
        cache_write_tokens: cache_write,
        reasoning_tokens: reasoning,
    }
}

fn reported_cost(usage_val: Option<&Value>) -> (Option<f64>, bool) {
    let Some(usage) = usage_val.and_then(Value::as_object) else {
        return (None, false);
    };
    let is_byok = usage.get("is_byok") == Some(&Value::Bool(true));
    let cost = usd_from_value(usage.get("cost"));
    let Some(c) = cost else {
        return (None, is_byok);
    };
    if !is_byok {
        return (Some(c), false);
    }
    let upstream = usage
        .get("cost_details")
        .and_then(Value::as_object)
        .and_then(|d| usd_from_value(d.get("upstream_inference_cost")));
    (upstream.map(|u| c + u), true)
}

fn gateway_raw(reply: &Map<String, Value>) -> Map<String, Value> {
    let mut raw = Map::new();
    if let Some(upstream) = reply.get("provider").and_then(Value::as_str)
        && !upstream.is_empty()
    {
        raw.insert(
            "upstream_provider".to_string(),
            Value::String(upstream.to_string()),
        );
    }
    if reply
        .get("usage")
        .and_then(Value::as_object)
        .and_then(|u| u.get("is_byok"))
        == Some(&Value::Bool(true))
    {
        raw.insert("is_byok".to_string(), Value::Bool(true));
    }
    raw
}

fn looks_like_credential_value(value: &Value) -> bool {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(text) => {
                let value = text.trim();
                let lower = value.to_ascii_lowercase();
                if value.len() >= 32
                    && !lower.contains("fixture")
                    && !lower.contains("synthetic")
                    && !lower.contains("example")
                    && !lower.contains("redacted")
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._~-+/=".contains(&byte))
                {
                    let unique = value
                        .bytes()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len();
                    if unique >= 12 {
                        return true;
                    }
                }
                if lower.starts_with("bearer ") && value.len() >= 24 {
                    return true;
                }
            }
            Value::Array(items) => pending.extend(items),
            // A credential-named object may contain its own independently named fields. Do not
            // redact the whole parent object; inspect those child fields at their own keys.
            Value::Object(_) => {}
            _ => {}
        }
    }
    false
}

fn contains_credential_field(value: &Value) -> bool {
    let mut pending = vec![(value, false)];
    while let Some((value, in_headers)) = pending.pop() {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let credential_header =
                        sensitive_header_name(key) || (in_headers && credential_header_name(key));
                    let credential_field =
                        credential_header_name(key) && looks_like_credential_value(child);
                    if (credential_header || credential_field)
                        && !matches!(child, Value::String(value) if value == "<redacted>")
                    {
                        return true;
                    }
                    pending.push((child, in_headers || key.eq_ignore_ascii_case("headers")));
                }
            }
            Value::Array(items) => pending.extend(items.iter().map(|item| (item, in_headers))),
            _ => {}
        }
    }
    false
}

fn scrub_receipt_value(value: &Value, redactor: &Redactor<'_>, in_headers: bool) -> Value {
    match value {
        Value::String(text) => Value::String(redactor.receipt_text(text)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_receipt_value(item, redactor, in_headers))
                .collect(),
        ),
        Value::Object(map) => {
            let mut safe = Map::new();
            for (key, child) in map {
                let safe_key = redactor.receipt_text(key);
                let credential_header =
                    sensitive_header_name(key) || (in_headers && credential_header_name(key));
                let safe_child = if credential_header
                    || (credential_header_name(key) && looks_like_credential_value(child))
                {
                    Value::String("<redacted>".into())
                } else {
                    scrub_receipt_value(child, redactor, key.eq_ignore_ascii_case("headers"))
                };
                safe.insert(safe_key, safe_child);
            }
            Value::Object(safe)
        }
        _ => value.clone(),
    }
}

fn receipt_for_body(
    attempt: u32,
    status: u16,
    bytes: &[u8],
    redactor: &Redactor<'_>,
) -> OpenAICompatWireReceipt {
    let original_body_sha256 = hex::encode(Sha256::digest(bytes));
    let original_body_bytes = bytes.len();
    let Ok(text) = std::str::from_utf8(bytes) else {
        return OpenAICompatWireReceipt {
            endpoint_observation: None,
            synthetic_endpoint_observation: None,
            neutral_probe_witness: None,
            neutral_probe_rejection: None,
            attempt,
            http_status: Some(status),
            response_body: None,
            original_body_sha256: Some(original_body_sha256),
            original_body_bytes: Some(original_body_bytes),
            body_redacted: false,
            body_quarantined: true,
            error_class: Some("non_utf8_response_body".into()),
        };
    };

    match parse_bounded_json(text, MAX_RESPONSE_NODES, MAX_RESPONSE_DEPTH) {
        Ok((value, _)) => {
            let safe = scrub_receipt_value(&value, redactor, false);
            let redaction_applied = safe != value;
            if contains_credential_field(&value) {
                return OpenAICompatWireReceipt {
                    endpoint_observation: None,
                    synthetic_endpoint_observation: None,
                    neutral_probe_witness: None,
                    neutral_probe_rejection: None,
                    attempt,
                    http_status: Some(status),
                    response_body: None,
                    original_body_sha256: Some(original_body_sha256),
                    original_body_bytes: Some(original_body_bytes),
                    body_redacted: redaction_applied,
                    body_quarantined: true,
                    error_class: Some("credential_field_quarantined".into()),
                };
            }

            let response_body = if redaction_applied {
                match serde_json::to_string(&safe) {
                    Ok(serialized) => serialized,
                    Err(_) => {
                        return OpenAICompatWireReceipt {
                            endpoint_observation: None,
                            synthetic_endpoint_observation: None,
                            neutral_probe_witness: None,
                            neutral_probe_rejection: None,
                            attempt,
                            http_status: Some(status),
                            response_body: None,
                            original_body_sha256: Some(original_body_sha256),
                            original_body_bytes: Some(original_body_bytes),
                            body_redacted: true,
                            body_quarantined: true,
                            error_class: Some("sanitized_response_serialization_failed".into()),
                        };
                    }
                }
            } else {
                text.to_owned()
            };
            OpenAICompatWireReceipt {
                endpoint_observation: None,
                synthetic_endpoint_observation: None,
                neutral_probe_witness: None,
                neutral_probe_rejection: None,
                attempt,
                http_status: Some(status),
                response_body: Some(response_body),
                original_body_sha256: Some(original_body_sha256),
                original_body_bytes: Some(original_body_bytes),
                body_redacted: redaction_applied,
                body_quarantined: false,
                error_class: None,
            }
        }
        Err(BoundedJsonError::TooManyNodes | BoundedJsonError::TooDeep) => {
            OpenAICompatWireReceipt {
                endpoint_observation: None,
                synthetic_endpoint_observation: None,
                neutral_probe_witness: None,
                neutral_probe_rejection: None,
                attempt,
                http_status: Some(status),
                response_body: None,
                original_body_sha256: Some(original_body_sha256),
                original_body_bytes: Some(original_body_bytes),
                body_redacted: false,
                body_quarantined: true,
                error_class: Some("uninspectable_response_body_quarantined".into()),
            }
        }
        Err(BoundedJsonError::Invalid) => {
            // Invalid JSON cannot be scrubbed structurally. Redact only to detect sensitive
            // material, then retain no body if the fallback changed anything. This also keeps
            // escaped protected values from being copied through an unparseable document.
            let fallback = redactor.receipt_text(text);
            let redaction_applied = fallback != text;
            let sensitive_escape = text.contains(r"\u") || text.contains(r"\/");
            let credential_marker = contains_credential_field_marker(text)
                || contains_credential_field_marker(&fallback);
            if redaction_applied || sensitive_escape || credential_marker {
                OpenAICompatWireReceipt {
                    endpoint_observation: None,
                    synthetic_endpoint_observation: None,
                    neutral_probe_witness: None,
                    neutral_probe_rejection: None,
                    attempt,
                    http_status: Some(status),
                    response_body: None,
                    original_body_sha256: Some(original_body_sha256),
                    original_body_bytes: Some(original_body_bytes),
                    body_redacted: redaction_applied,
                    body_quarantined: true,
                    error_class: Some(if credential_marker {
                        "malformed_credential_response_quarantined".into()
                    } else {
                        "malformed_response_body_quarantined".into()
                    }),
                }
            } else {
                OpenAICompatWireReceipt {
                    endpoint_observation: None,
                    synthetic_endpoint_observation: None,
                    neutral_probe_witness: None,
                    neutral_probe_rejection: None,
                    attempt,
                    http_status: Some(status),
                    response_body: Some(text.to_owned()),
                    original_body_sha256: Some(original_body_sha256),
                    original_body_bytes: Some(original_body_bytes),
                    body_redacted: false,
                    body_quarantined: false,
                    error_class: None,
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct OpenAICompatConfig {
    pub model: String,
    pub api_key_env: Option<String>,
    pub base_url_env: Option<String>,
    pub cache_namespace: Option<String>,
    pub allow_custom_endpoint: bool,
    pub reasoning_effort_param: bool,
    pub max_tokens_param: MaxTokensParam,
    pub provider_routing: Option<Map<String, Value>>,
    pub headers: Option<BTreeMap<String, String>>,
    /// Optional request metadata overrides. Defaults preserve the historical provider headers.
    pub user_agent: Option<String>,
    pub accept: Option<String>,
    pub api: OpenAiApi,
    /// Explicit provisional Responses SSE; never inferred from returned metadata.
    pub stream_responses: bool,
    /// Omit Authorization for explicitly configured keyless endpoints.
    pub omit_authorization: bool,
    /// Disable ambient proxy settings for an explicitly selected endpoint.
    pub disable_system_proxy: bool,
    /// Strict official xAI HTTPS diagnostic observations; never enables admission.
    pub observe_official_xai: bool,
    /// Strict Synthetic HTTPS route observations; never enables admission.
    pub observe_synthetic_endpoint: bool,
    pub max_retries: u32,
    pub timeout_s: f64,
    pub retry_base_delay_s: f64,
    pub env_override: Option<BTreeMap<String, String>>,
}

impl std::fmt::Debug for OpenAICompatConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAICompatConfig").finish_non_exhaustive()
    }
}

impl OpenAICompatConfig {
    #[must_use]
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            api_key_env: None,
            base_url_env: Some(DEFAULT_BASE_URL_ENV.to_string()),
            cache_namespace: None,
            allow_custom_endpoint: false,
            reasoning_effort_param: true,
            max_tokens_param: MaxTokensParam::ChatCompletionsDefault,
            provider_routing: None,
            headers: None,
            user_agent: None,
            accept: None,
            api: OpenAiApi::ChatCompletions,
            stream_responses: false,
            omit_authorization: false,
            disable_system_proxy: false,
            observe_official_xai: false,
            observe_synthetic_endpoint: false,
            // SPEC-v5.2 §7.4: no adapter-internal retries; the runner owns the retry cap.
            max_retries: 0,
            timeout_s: 600.0,
            retry_base_delay_s: 0.5,
            env_override: None,
        }
    }
}

impl MaxTokensParam {
    #[allow(non_upper_case_globals)]
    pub const ChatCompletionsDefault: Self = Self::MaxCompletionTokens;
}

pub struct OpenAICompatProvider {
    timeout: Duration,
    config: OpenAICompatConfig,
    resolved_api_key_env: Option<String>,
    routing_json: Option<String>,
    provider_routing: Option<Map<String, Value>>,
    base_url: Option<String>,
    drops_temperature: bool,
    client: OnceLock<Result<reqwest::Client, String>>,
}

impl OpenAICompatProvider {
    #[must_use]
    pub fn official_xai_observation_enabled(&self) -> bool {
        self.config.observe_official_xai
    }

    #[must_use]
    pub fn synthetic_observation_enabled(&self) -> bool {
        self.config.observe_synthetic_endpoint
    }

    pub fn new(config: OpenAICompatConfig) -> Result<Self, String> {
        let timeout =
            crate::base::provider_timeout(config.timeout_s)?.max(Duration::from_millis(1));
        if config.stream_responses && config.api != OpenAiApi::Responses {
            return Err("stream_responses requires the Responses API".to_string());
        }
        if config.api == OpenAiApi::Responses
            && config.max_tokens_param != MaxTokensParam::MaxCompletionTokens
        {
            return Err("max_tokens_param does not apply to api 'responses'".to_string());
        }

        let (routing_json, provider_routing) = if let Some(ref routing) = config.provider_routing {
            let val = Value::Object(routing.clone());
            if let Some(prob) = provider_routing_problem(&val) {
                return Err(format!("provider_routing {prob}"));
            }
            let opts = DumpOptions {
                sort_keys: true,
                separators: Some((",".to_string(), ":".to_string())),
                ..DumpOptions::default()
            };
            let canonical = dumps(&val, &opts).map_err(|e| format!("provider_routing {e}"))?;
            // The canonical (key-sorted) form feeds `endpoint_identity`; the request body carries
            // the configured object verbatim.
            (Some(canonical), Some(routing.clone()))
        } else {
            (None, None)
        };

        if let Some(ref headers) = config.headers {
            let mut hmap = Map::new();
            for (k, v) in headers {
                hmap.insert(k.clone(), Value::String(v.clone()));
            }
            if let Some(prob) = headers_problem(&Value::Object(hmap)) {
                return Err(format!("headers {prob}"));
            }
        }

        let resolved_api_key_env = config
            .api_key_env
            .clone()
            .or_else(|| default_api_key_env(config.base_url_env.as_deref()));

        let base_url =
            resolve_base_url(config.base_url_env.as_deref(), config.env_override.as_ref());
        if matches!(
            config.base_url_env.as_deref(),
            None | Some(DEFAULT_BASE_URL_ENV)
        ) && !is_vendor_endpoint(base_url.as_deref())
            && !config.allow_custom_endpoint
        {
            return Err(
                "openai_compatible: custom vendor endpoint requires extra.allow_custom_endpoint: true; vendor credentials and prompts would be sent to another host".to_string(),
            );
        }
        if config.observe_official_xai {
            let valid_base = base_url
                .as_deref()
                .and_then(|base| reqwest::Url::parse(base).ok())
                .is_some_and(|url| official_xai_url(&url, "/v1"));
            if !valid_base
                || !config.disable_system_proxy
                || config.omit_authorization
                || config.max_retries != 0
                || config.stream_responses
                || config.api != OpenAiApi::ChatCompletions
                || config.headers.is_some()
            {
                return Err("invalid official xAI observation configuration".into());
            }
        }
        if config.observe_synthetic_endpoint {
            let valid_base = base_url
                .as_deref()
                .and_then(|base| reqwest::Url::parse(base).ok())
                .is_some_and(|url| official_synthetic_base_url(&url));
            if !valid_base
                || !config.disable_system_proxy
                || config.omit_authorization
                || config.max_retries != 0
                || config.stream_responses
                || config.api != OpenAiApi::ChatCompletions
                || config.headers.is_some()
                || config.observe_official_xai
            {
                return Err("invalid Synthetic endpoint observation configuration".into());
            }
        }
        let drops_temperature =
            is_vendor_endpoint(base_url.as_deref()) && !accepts_temperature(&config.model);

        Ok(Self {
            timeout,
            config,
            resolved_api_key_env,
            routing_json,
            provider_routing,
            base_url,
            drops_temperature,
            client: OnceLock::new(),
        })
    }

    #[must_use]
    pub fn api(&self) -> OpenAiApi {
        self.config.api
    }

    #[must_use]
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    #[must_use]
    pub fn api_key_env(&self) -> Option<&str> {
        self.resolved_api_key_env.as_deref()
    }

    #[must_use]
    pub fn max_tokens_param(&self) -> MaxTokensParam {
        self.config.max_tokens_param
    }

    #[must_use]
    pub fn reasoning_effort_param(&self) -> bool {
        self.config.reasoning_effort_param
    }

    /// Redact a JSON value for local operator receipts, including normalized model text.
    /// Ordinary provider diagnostics intentionally preserve model output for replay fidelity.
    #[must_use]
    pub fn redact_receipt_value(&self, value: &Value) -> Value {
        scrub_receipt_value(value, &self.redactor(), false)
    }

    fn redactor(&self) -> Redactor<'_> {
        Redactor::new(
            self.config.env_override.as_ref(),
            self.resolved_api_key_env.as_deref(),
            self.config.base_url_env.as_deref(),
        )
    }

    #[must_use]
    pub fn request_params(&self, request: &ModelRequest) -> Map<String, Value> {
        if self.config.api == OpenAiApi::Responses {
            return self.responses_params(request);
        }
        let mut messages = Vec::new();
        if !request.system.is_empty() {
            let mut sys = Map::new();
            sys.insert("role".to_string(), Value::String("system".to_string()));
            sys.insert("content".to_string(), Value::String(request.system.clone()));
            messages.push(Value::Object(sys));
        }
        for m in &request.messages {
            messages.push(Value::Object(self.api_message(m)));
        }

        let mut params = Map::new();
        params.insert(
            "model".to_string(),
            Value::String(self.config.model.clone()),
        );
        params.insert("messages".to_string(), Value::Array(messages));
        params.insert(
            self.config.max_tokens_param.as_str().to_string(),
            Value::from(request.params.max_output_tokens),
        );

        if let Some(temp) = request.params.temperature
            && !self.drops_temperature
        {
            params.insert("temperature".to_string(), Value::from(temp));
        }
        if let Some(ref effort) = request.params.effort
            && self.config.reasoning_effort_param
        {
            params.insert(
                "reasoning_effort".to_string(),
                Value::String(effort.clone()),
            );
        }
        if let Some(ref routing) = self.provider_routing {
            params.insert("provider".to_string(), Value::Object(routing.clone()));
        }
        // Explicit opt-in used by the v6 public Dev adapter. Existing requests omit the key.
        if let Some(tier) = request
            .params
            .extra
            .get("service_tier")
            .and_then(Value::as_str)
            && matches!(tier, "auto" | "default" | "flex" | "priority")
        {
            params.insert("service_tier".to_string(), Value::String(tier.to_owned()));
        }
        params
    }

    fn responses_params(&self, request: &ModelRequest) -> Map<String, Value> {
        let mut params = Map::new();
        params.insert(
            "model".to_string(),
            Value::String(self.config.model.clone()),
        );
        if !request.system.is_empty() {
            params.insert(
                "instructions".to_string(),
                Value::String(request.system.clone()),
            );
        }
        let input: Vec<Value> = request
            .messages
            .iter()
            .flat_map(Self::input_items)
            .map(Value::Object)
            .collect();
        params.insert("input".to_string(), Value::Array(input));
        params.insert(
            "max_output_tokens".to_string(),
            Value::from(request.params.max_output_tokens),
        );
        params.insert("store".to_string(), Value::Bool(false));
        if self.config.stream_responses {
            params.insert("stream".to_string(), Value::Bool(true));
        }

        if let Some(temp) = request.params.temperature
            && !self.drops_temperature
        {
            params.insert("temperature".to_string(), Value::from(temp));
        }
        if let Some(ref effort) = request.params.effort
            && self.config.reasoning_effort_param
        {
            let mut r = Map::new();
            r.insert("effort".to_string(), Value::String(effort.clone()));
            params.insert("reasoning".to_string(), Value::Object(r));
        }
        if let Some(ref routing) = self.provider_routing {
            params.insert("provider".to_string(), Value::Object(routing.clone()));
        }
        if let Some(tier) = request
            .params
            .extra
            .get("service_tier")
            .and_then(Value::as_str)
            && matches!(tier, "auto" | "default" | "flex" | "priority")
        {
            params.insert("service_tier".to_string(), Value::String(tier.to_owned()));
        }
        params
    }

    fn input_items(message: &Message) -> Vec<Map<String, Value>> {
        let role = match message.role {
            Role::User => "user",
            // An empty assistant turn sends no input item.
            Role::Assistant if message.content.is_empty() => return Vec::new(),
            Role::Assistant => "assistant",
        };
        let mut m = Map::new();
        m.insert("role".to_string(), Value::String(role.to_string()));
        m.insert(
            "content".to_string(),
            Value::String(message.content.clone()),
        );
        vec![m]
    }

    fn api_message(&self, message: &Message) -> Map<String, Value> {
        match message.role {
            Role::Assistant => {
                let mut m = Map::new();
                m.insert("role".to_string(), Value::String("assistant".to_string()));
                m.insert(
                    "content".to_string(),
                    if message.content.is_empty() {
                        Value::Null
                    } else {
                        Value::String(message.content.clone())
                    },
                );
                if self.config.model.contains("reflection/")
                    || self.config.model.contains("beam-1.0")
                {
                    let val = if message.content.is_empty() {
                        " "
                    } else {
                        &message.content
                    };
                    m.insert(
                        "reasoning_content".to_string(),
                        Value::String(val.to_string()),
                    );
                    m.insert("reasoning".to_string(), Value::String(val.to_string()));
                }
                if self.config.model.contains("cohere/") && message.content.trim().is_empty() {
                    m.insert("content".to_string(), Value::String(".".to_string()));
                }
                m
            }
            Role::User => {
                let mut m = Map::new();
                m.insert("role".to_string(), Value::String("user".to_string()));
                m.insert(
                    "content".to_string(),
                    Value::String(message.content.clone()),
                );
                m
            }
        }
    }

    fn ignored_params(&self, request: &ModelRequest) -> Vec<String> {
        let mut ignored = Vec::new();
        if request.params.temperature.is_some() && self.drops_temperature {
            ignored.push("temperature".to_string());
        }
        if request.params.effort.is_some() && !self.config.reasoning_effort_param {
            ignored.push("effort".to_string());
        }
        ignored
    }

    fn resolve_api_key(&self) -> Result<String, String> {
        let key = self
            .resolved_api_key_env
            .as_deref()
            .and_then(|name| env_var(self.config.env_override.as_ref(), name))
            .filter(|v| !v.is_empty());
        if let Some(k) = key {
            return Ok(k);
        }
        if self.base_url.as_deref() == Some(DEFAULT_BASE_URL) {
            let name = self
                .resolved_api_key_env
                .as_deref()
                .unwrap_or(DEFAULT_API_KEY_ENV);
            return Err(format!("environment variable {name} is not set"));
        }
        Ok(PLACEHOLDER_API_KEY.to_string())
    }

    fn get_client(&self) -> Result<&reqwest::Client, String> {
        self.client
            .get_or_init(|| {
                let key = self.resolve_api_key()?;
                let mut headers = HeaderMap::new();
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                if let Some(accept) = &self.config.accept {
                    let value = HeaderValue::from_str(accept)
                        .map_err(|_| "invalid Accept header value".to_string())?;
                    headers.insert(ACCEPT, value);
                }
                if let Some(user_agent) = &self.config.user_agent {
                    let value = HeaderValue::from_str(user_agent)
                        .map_err(|_| "invalid User-Agent header value".to_string())?;
                    headers.insert(USER_AGENT, value);
                }
                if !self.config.omit_authorization {
                    let auth_val = HeaderValue::from_str(&format!("Bearer {key}"))
                        .map_err(|_| "invalid api key header".to_string())?;
                    headers.insert(AUTHORIZATION, auth_val);
                }
                if let Some(ref extra_headers) = self.config.headers {
                    for (name, val) in extra_headers {
                        let hn = HeaderName::from_bytes(name.as_bytes())
                            .map_err(|e| format!("invalid header name {name:?}: {e}"))?;
                        let hv = HeaderValue::from_str(val)
                            .map_err(|e| format!("invalid header value for {name:?}: {e}"))?;
                        headers.insert(hn, hv);
                    }
                }
                let mut builder = reqwest::Client::builder()
                    .timeout(self.timeout)
                    .redirect(reqwest::redirect::Policy::none())
                    .default_headers(headers);
                if self.config.observe_official_xai || self.config.observe_synthetic_endpoint {
                    builder = builder.tls_info(true);
                }
                if self.config.disable_system_proxy {
                    builder = builder.no_proxy();
                }
                builder
                    .build()
                    .map_err(|e| format!("failed to build HTTP client: {e}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn fail(&self, message: &str, raw: Option<Map<String, Value>>) -> ModelResponse {
        self.redactor().fail("openai_compatible", message, raw)
    }

    fn dev_parity_metadata_enabled(request: &ModelRequest) -> bool {
        request
            .params
            .extra
            .get("dev_parity_metadata")
            .and_then(Value::as_bool)
            == Some(true)
    }

    fn add_dev_parity_metadata(
        &self,
        raw: &mut Map<String, Value>,
        request: &ModelRequest,
        reply: &Map<String, Value>,
    ) {
        if !Self::dev_parity_metadata_enabled(request) {
            return;
        }
        let string_or_null = |name: &str| {
            reply
                .get(name)
                .and_then(Value::as_str)
                .map_or(Value::Null, |value| Value::String(value.to_owned()))
        };
        raw.insert(
            "dev_parity_metadata".into(),
            Value::Object(Map::from_iter([
                ("returned_model".into(), string_or_null("model")),
                (
                    "delivered_service_tier".into(),
                    string_or_null("service_tier"),
                ),
                (
                    "system_fingerprint".into(),
                    string_or_null("system_fingerprint"),
                ),
                ("model_version".into(), string_or_null("model_version")),
            ])),
        );
    }

    /// Complete one request and synchronously hand each response-only wire receipt to `record`
    /// before parsing the body. A receipt persistence error aborts provider parsing and is
    /// returned unchanged to the caller.
    pub async fn complete_with_wire_hook<E, F>(
        &self,
        request: &ModelRequest,
        record: F,
    ) -> Result<ModelResponse, E>
    where
        F: FnMut(&OpenAICompatWireReceipt) -> Result<(), E>,
    {
        let start = Instant::now();
        let mut response = self.complete_observed(request, record, false).await?;
        response.latency_s = start.elapsed().as_secs_f64();
        Ok(response)
    }

    /// Separate neutral-only witness mode. Computes hash-only structure before normalization,
    /// preserving normal body quarantine. Ordinary benchmark transport never enables this mode.
    pub async fn complete_neutral_probe_with_wire_hook<E, F>(
        &self,
        request: &ModelRequest,
        record: F,
    ) -> Result<ModelResponse, E>
    where
        F: FnMut(&OpenAICompatWireReceipt) -> Result<(), E>,
    {
        let start = Instant::now();
        let mut response = self.complete_observed(request, record, true).await?;
        response.latency_s = start.elapsed().as_secs_f64();
        Ok(response)
    }

    async fn complete_observed<E, F>(
        &self,
        request: &ModelRequest,
        mut record: F,
        neutral_probe: bool,
    ) -> Result<ModelResponse, E>
    where
        F: FnMut(&OpenAICompatWireReceipt) -> Result<(), E>,
    {
        let mut response = sanitize_response(
            self.complete_inner(request, &mut record, neutral_probe)
                .await?,
            self.kind(),
        );
        let ignored = self.ignored_params(request);
        if !ignored.is_empty() {
            let mut raw = response.raw.take().unwrap_or_default();
            raw.insert(
                "ignored_params".to_string(),
                Value::Array(ignored.into_iter().map(Value::String).collect()),
            );
            response.raw = Some(raw);
        }
        self.redactor().response(&mut response);
        Ok(response)
    }

    async fn complete_inner<E, F>(
        &self,
        request: &ModelRequest,
        record: &mut F,
        neutral_probe: bool,
    ) -> Result<ModelResponse, E>
    where
        F: FnMut(&OpenAICompatWireReceipt) -> Result<(), E>,
    {
        let Some(ref base) = self.base_url else {
            let env_name = self
                .config
                .base_url_env
                .as_deref()
                .unwrap_or(DEFAULT_BASE_URL_ENV);
            record(&OpenAICompatWireReceipt::wire_error(
                1,
                None,
                "endpoint_unavailable",
            ))?;
            return Ok(self.fail(&format!("environment variable {env_name} is not set"), None));
        };
        let client = match self.get_client() {
            Ok(c) => c,
            Err(err) => {
                record(&OpenAICompatWireReceipt::wire_error(
                    1,
                    None,
                    "client_initialization_failed",
                ))?;
                return Ok(self.fail(&format!("OpenAIError: {err}"), None));
            }
        };
        let path = match self.config.api {
            OpenAiApi::ChatCompletions => "chat/completions",
            OpenAiApi::Responses => "responses",
        };
        let url = format!("{base}/{path}");
        let body = Value::Object(self.request_params(request));

        let mut last_resp = None;
        let max_attempts = self.config.max_retries.saturating_add(1);
        for attempt_idx in 0..max_attempts {
            let attempt = attempt_idx.saturating_add(1);
            match client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let observation = if self.config.observe_official_xai {
                        match xai_observation(
                            resp.url(),
                            resp.headers(),
                            resp.extensions().get::<reqwest::tls::TlsInfo>(),
                        ) {
                            Some(observation) => Some(observation),
                            None => {
                                record(&OpenAICompatWireReceipt::wire_error(
                                    attempt,
                                    Some(status),
                                    "unexpected_response_origin",
                                ))?;
                                return Ok(self.fail("unexpected response origin", None));
                            }
                        }
                    } else {
                        None
                    };
                    let synthetic_observation = if self.config.observe_synthetic_endpoint {
                        match synthetic_observation(
                            resp.url(),
                            resp.extensions().get::<reqwest::tls::TlsInfo>(),
                        ) {
                            Some(observation) => Some(observation),
                            None => {
                                record(&OpenAICompatWireReceipt::wire_error(
                                    attempt,
                                    Some(status),
                                    "unexpected_synthetic_response_origin_or_tls",
                                ))?;
                                return Ok(
                                    self.fail("unexpected Synthetic response origin or TLS", None)
                                );
                            }
                        }
                    } else {
                        None
                    };
                    let req_id = resp
                        .headers()
                        .get("x-request-id")
                        .or_else(|| resp.headers().get("request-id"))
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let should_retry_hdr = resp
                        .headers()
                        .get("x-should-retry")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    if (300..400).contains(&status) {
                        let mut receipt = OpenAICompatWireReceipt::wire_error(
                            attempt,
                            Some(status),
                            "redirect_not_followed",
                        );
                        attach_xai_observation(&mut receipt, observation);
                        receipt.synthetic_endpoint_observation = synthetic_observation.clone();
                        record(&receipt)?;
                        let error = redirect_provider_error(status, req_id);
                        return Ok(self.fail(&error.message, error.to_raw_map()));
                    }
                    let (read_result, partial_body) =
                        read_bounded_response_body_with_partial(resp, MAX_PROVIDER_RESPONSE_BYTES)
                            .await;
                    let response_body = match read_result {
                        Ok(body) => body,
                        Err(body_error) => {
                            let class = match body_error {
                                crate::http::ResponseBodyError::TooLarge => {
                                    "response_body_too_large"
                                }
                                crate::http::ResponseBodyError::ReadFailed => {
                                    "response_body_read_failed"
                                }
                                crate::http::ResponseBodyError::AllocationFailed => {
                                    "response_body_allocation_failed"
                                }
                            };
                            let mut receipt = if body_error
                                == crate::http::ResponseBodyError::ReadFailed
                                && !partial_body.is_empty()
                            {
                                let mut receipt = receipt_for_body(
                                    attempt,
                                    status,
                                    &partial_body,
                                    &self.redactor(),
                                );
                                receipt.error_class = Some(class.into());
                                receipt
                            } else {
                                OpenAICompatWireReceipt::wire_error(attempt, Some(status), class)
                            };
                            if receipt.error_class.is_none() {
                                receipt.error_class = Some(class.into());
                            }
                            if self.config.stream_responses {
                                receipt.response_body = None;
                                receipt.body_quarantined = true;
                            }
                            attach_xai_observation(&mut receipt, observation);
                            receipt.synthetic_endpoint_observation = synthetic_observation.clone();
                            record(&receipt)?;
                            let error = body_error.into_provider_error(status, req_id.clone());
                            return Ok(self.fail(&error.message, error.to_raw_map()));
                        }
                    };
                    let mut receipt =
                        receipt_for_body(attempt, status, &response_body, &self.redactor());
                    attach_xai_observation(&mut receipt, observation);
                    receipt.synthetic_endpoint_observation = synthetic_observation;
                    if self.config.stream_responses && status == 200 {
                        // SSE can contain opaque reasoning or provider-only content. Keep only
                        // bounded structural evidence and original-body digest, never the stream.
                        receipt.response_body = None;
                        receipt.body_quarantined = true;
                    }
                    if neutral_probe && status == 200 && self.config.api == OpenAiApi::Responses {
                        let request_sha256 = hex::encode(Sha256::digest(
                            serde_json::to_vec(&body).expect("serializable request"),
                        ));
                        match crate::neutral_probe::capture(
                            &response_body,
                            &self.config.model,
                            &request_sha256,
                        ) {
                            Ok(witness) => receipt.neutral_probe_witness = Some(witness),
                            Err(stage) => {
                                receipt.neutral_probe_rejection = Some(stage.as_str().into())
                            }
                        }
                    }
                    record(&receipt)?;
                    let text_body = String::from_utf8_lossy(&response_body).into_owned();

                    if status >= 400 {
                        let parsed_err = load_object(&text_body);
                        let err_obj = parsed_err
                            .as_ref()
                            .and_then(|m| m.get("error"))
                            .and_then(Value::as_object);
                        let code = err_obj
                            .and_then(|e| e.get("code").or_else(|| e.get("type")))
                            .or_else(|| parsed_err.as_ref().and_then(|m| m.get("code")))
                            .and_then(Value::as_str)
                            .unwrap_or_else(|| status_error_class(status));
                        let msg = err_obj
                            .and_then(|e| e.get("message"))
                            .or_else(|| parsed_err.as_ref().and_then(|m| m.get("message")))
                            .and_then(Value::as_str)
                            .unwrap_or(text_body.as_str());

                        let mut err_raw = Map::new();
                        err_raw.insert("http_status".to_string(), Value::from(status));
                        err_raw.insert("error_code".to_string(), Value::String(code.to_string()));
                        if let Some(rid) = req_id {
                            err_raw.insert("request_id".to_string(), Value::String(rid));
                        }
                        if let Some(reply) = parsed_err.as_ref() {
                            self.add_dev_parity_metadata(&mut err_raw, request, reply);
                        }
                        let cls = status_error_class(status);
                        let retryable = err_raw.get("proven_unanswered")
                            == Some(&Value::Bool(true))
                            && should_retry_hdr.as_deref() != Some("false")
                            && (matches!(status, 408 | 409 | 429) || status >= 500);
                        let failed = self.fail(&format!("{cls} {status}: {msg}"), Some(err_raw));
                        last_resp = Some(failed);
                        if !retryable || attempt_idx + 1 >= max_attempts {
                            return Ok(last_resp.expect("set"));
                        }
                    } else {
                        let parsed_val: Value = if self.config.stream_responses {
                            let request_sha256 = hex::encode(Sha256::digest(
                                serde_json::to_vec(&body).expect("serializable request"),
                            ));
                            match crate::neutral_probe::completed_stream_response(&response_body, &self.config.model, &request_sha256) {
                                Ok(value) => value,
                                Err(_) => return Ok(self.fail("unresolved streamed response; no continuation or retry permitted", None)),
                            }
                        } else {
                            match parse_bounded_json(
                                &text_body,
                                MAX_RESPONSE_NODES,
                                MAX_RESPONSE_DEPTH,
                            ) {
                                Ok((value, _)) => value,
                                Err(BoundedJsonError::TooManyNodes | BoundedJsonError::TooDeep) => {
                                    return Ok(self.fail(
                                        "malformed response (response exceeds structural limits)",
                                        None,
                                    ));
                                }
                                Err(BoundedJsonError::Invalid) => {
                                    let err = serde_json::from_str::<Value>(&text_body)
                                        .expect_err("bounded JSON scan rejected invalid JSON");
                                    let label =
                                        if err.to_string().contains("recursion limit exceeded") {
                                            "RecursionError"
                                        } else {
                                            "JSONDecodeError"
                                        };
                                    return Ok(self.fail(
                                        &format!("unparseable response body ({label}: {err})"),
                                        None,
                                    ));
                                }
                            }
                        };
                        let Some(reply_map) = parsed_val.as_object() else {
                            return Ok(self.fail("malformed response (expected JSON object)", None));
                        };
                        let outcome = match self.config.api {
                            OpenAiApi::Responses => self.parse_responses_reply(reply_map, request),
                            OpenAiApi::ChatCompletions => self.to_response(reply_map, request),
                        };
                        return Ok(match outcome {
                            Ok(resp) => resp,
                            Err(problem) => {
                                let mut failed =
                                    self.fail(&format!("malformed response ({problem})"), None);
                                self.keep_accounting(&mut failed, reply_map, request);
                                failed
                            }
                        });
                    }
                }
                Err(err) => {
                    let class = if err.is_timeout() {
                        "request_timeout"
                    } else {
                        "connection_error"
                    };
                    record(&OpenAICompatWireReceipt::wire_error(attempt, None, class))?;
                    let failed = if err.is_timeout() {
                        let mut raw = Map::new();
                        raw.insert(
                            "error_code".to_string(),
                            Value::String("APITimeoutError".to_string()),
                        );
                        raw.insert("ambiguous_timeout".to_string(), Value::Bool(true));
                        self.fail(&format!("APITimeoutError: {err}"), Some(raw))
                    } else {
                        let mut raw = Map::new();
                        raw.insert(
                            "error_code".to_string(),
                            Value::String("APIConnectionError".to_string()),
                        );
                        raw.insert(
                            "error_class".to_string(),
                            Value::String("TRANSIENT_FAILURE".to_string()),
                        );
                        self.fail(&format!("APIConnectionError: {err}"), Some(raw))
                    };
                    let proven_unanswered = failed
                        .raw
                        .as_ref()
                        .and_then(|raw| raw.get("proven_unanswered"))
                        == Some(&Value::Bool(true));
                    last_resp = Some(failed);
                    if !proven_unanswered || attempt_idx + 1 >= max_attempts {
                        return Ok(last_resp.expect("set"));
                    }
                }
            }

            let delay = self.config.retry_base_delay_s * 2.0_f64.powi(attempt_idx as i32);
            if delay > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(delay)).await;
            }
        }
        Ok(last_resp.unwrap_or_else(|| self.fail("no response", None)))
    }

    fn keep_accounting(
        &self,
        response: &mut ModelResponse,
        reply: &Map<String, Value>,
        request: &ModelRequest,
    ) {
        let usage_val = reply.get("usage");
        response.usage = if self.config.api == OpenAiApi::Responses {
            responses_usage(usage_val)
        } else {
            chat_usage(usage_val)
        };
        let (cost, _) = reported_cost(usage_val);
        response.reported_cost_usd = cost;
        let mut raw = response.raw.take().unwrap_or_default();
        for (k, v) in gateway_raw(reply) {
            raw.insert(k, v);
        }
        if let Some(ru) = usage_val.and_then(raw_usage_payload) {
            raw.insert("raw_usage".to_string(), Value::Object(ru));
        }
        self.add_dev_parity_metadata(&mut raw, request, reply);
        if !raw.is_empty() {
            response.raw = Some(raw);
        }
    }

    /// Parse a retained chat body with the same bounds and decoder as live transport.
    /// This performs no network access and does not infer success from an HTTP status.
    pub fn parse_retained_chat_body(
        &self,
        body: &str,
        request: &ModelRequest,
    ) -> Result<ModelResponse, String> {
        if self.config.api != OpenAiApi::ChatCompletions || body.len() > MAX_PROVIDER_RESPONSE_BYTES
        {
            return Err("invalid retained chat response".into());
        }
        let (value, _) = parse_bounded_json(body, MAX_RESPONSE_NODES, MAX_RESPONSE_DEPTH)
            .map_err(|_| "invalid retained chat response".to_string())?;
        let object = value
            .as_object()
            .ok_or_else(|| "invalid retained chat response".to_string())?;
        self.to_response(object, request)
    }

    fn to_response(
        &self,
        completion: &Map<String, Value>,
        request: &ModelRequest,
    ) -> Result<ModelResponse, String> {
        let usage_val = completion.get("usage");
        let (cost, _) = reported_cost(usage_val);
        let mut raw = Map::new();
        if let Some(id) = completion.get("id") {
            raw.insert("id".to_string(), id.clone());
        }
        if let Some(ru) = usage_val.and_then(raw_usage_payload) {
            raw.insert("raw_usage".to_string(), Value::Object(ru));
        }
        if let Some(fp) = completion
            .get("system_fingerprint")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            raw.insert(
                "system_fingerprint".to_string(),
                Value::String(fp.to_string()),
            );
        }
        for (k, v) in gateway_raw(completion) {
            raw.insert(k, v);
        }
        self.add_dev_parity_metadata(&mut raw, request, completion);

        let mut response = ModelResponse {
            usage: chat_usage(usage_val),
            served_model: completion
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            reported_cost_usd: cost,
            raw: Some(raw),
            ..ModelResponse::default()
        };

        let choices = completion
            .get("choices")
            .and_then(Value::as_array)
            .ok_or_else(|| "missing choices".to_string())?;
        if choices.is_empty() {
            response.error = Some(
                self.redactor()
                    .text("openai_compatible: response has no choices"),
            );
            return Ok(response);
        }

        let choice = choices[0]
            .as_object()
            .ok_or_else(|| "choice must be an object".to_string())?;
        let message = choice
            .get("message")
            .and_then(Value::as_object)
            .ok_or_else(|| "choice missing message".to_string())?;
        response.stop_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string);

        if let Some(content) = message.get("content")
            && !content.is_null()
        {
            let text = content
                .as_str()
                .ok_or_else(|| "message.content must be text or null".to_string())?;
            if !text.is_empty() {
                response.text = Some(text.to_string());
            }
        }

        let refusal = message
            .get("refusal")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if refusal.is_some() || response.stop_reason.as_deref() == Some("content_filter") {
            response.refused = true;
            if let Some(ref_str) = refusal
                && let Some(ref mut r) = response.raw
            {
                r.insert("refusal".to_string(), Value::String(ref_str.to_string()));
            }
            return Ok(response);
        }

        if let Some(tc_arr) = message.get("tool_calls").and_then(Value::as_array) {
            for item in tc_arr {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(function) = obj.get("function").and_then(Value::as_object) else {
                    continue;
                };
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "tool call missing id".to_string())?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "tool call missing name".to_string())?;
                let raw_args = function
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let arguments = if raw_args.trim().is_empty() {
                    Map::new()
                } else if let Some(obj_args) = load_object(raw_args) {
                    obj_args
                } else {
                    let mut m = Map::new();
                    m.insert(
                        UNPARSED_ARGUMENTS_KEY.to_string(),
                        Value::String(raw_args.to_string()),
                    );
                    m
                };
                response.tool_calls.push(ToolCall {
                    id: id.to_string(),
                    name: name.to_string(),
                    arguments,
                });
            }
        }
        Ok(response)
    }

    fn parse_responses_reply(
        &self,
        reply: &Map<String, Value>,
        request: &ModelRequest,
    ) -> Result<ModelResponse, String> {
        let usage_val = reply.get("usage");
        let (cost, _) = reported_cost(usage_val);
        let mut raw = Map::new();
        if let Some(id) = reply.get("id") {
            raw.insert("id".to_string(), id.clone());
        }
        for (k, v) in gateway_raw(reply) {
            raw.insert(k, v);
        }
        self.add_dev_parity_metadata(&mut raw, request, reply);
        if let Some(ru) = usage_val.and_then(raw_usage_payload) {
            raw.insert("raw_usage".to_string(), Value::Object(ru));
        }

        let mut response = ModelResponse {
            usage: responses_usage(usage_val),
            served_model: reply
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            reported_cost_usd: cost,
            raw: Some(raw),
            ..ModelResponse::default()
        };

        let status = reply.get("status").and_then(Value::as_str);
        let err_obj = reply.get("error").filter(|v| !v.is_null());
        if status == Some("failed") || err_obj.is_some() {
            let detail = err_obj
                .and_then(Value::as_object)
                .map(|e| {
                    let code = e.get("code").and_then(Value::as_str).unwrap_or("error");
                    let msg = e.get("message").and_then(Value::as_str).unwrap_or("");
                    format!("{code}: {msg}")
                })
                .unwrap_or_else(|| "no error given".to_string());
            response.error = Some(
                self.redactor()
                    .text(&format!("openai_compatible: response failed ({detail})")),
            );
            return Ok(response);
        }

        let output = reply
            .get("output")
            .and_then(Value::as_array)
            .ok_or_else(|| "response missing output".to_string())?;
        let mut texts = Vec::new();
        let mut refusals = Vec::new();
        let mut calls = Vec::new();
        let mut native_tool_events = std::collections::BTreeSet::new();
        for item_val in output {
            let item = item_val
                .as_object()
                .ok_or_else(|| "output item must be an object".to_string())?;
            let item_type = item
                .get("type")
                .and_then(Value::as_str)
                .ok_or_else(|| "output item missing type".to_string())?;
            if item_type == "message" {
                let parts = item
                    .get("content")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "message item missing content".to_string())?;
                for part_val in parts {
                    let part = part_val
                        .as_object()
                        .ok_or_else(|| "content part must be object".to_string())?;
                    match part.get("type").and_then(Value::as_str) {
                        Some("output_text") => {
                            if let Some(t) = part.get("text").and_then(Value::as_str) {
                                texts.push(t.to_string());
                            }
                        }
                        Some("refusal") => {
                            if let Some(r) = part.get("refusal").and_then(Value::as_str) {
                                refusals.push(r.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            } else if item_type == "function_call" {
                let call_id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "function_call missing call_id".to_string())?;
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "function_call missing name".to_string())?;
                let raw_args = item.get("arguments").and_then(Value::as_str).unwrap_or("");
                let arguments = if raw_args.trim().is_empty() {
                    Map::new()
                } else if let Some(obj_args) = load_object(raw_args) {
                    obj_args
                } else {
                    let mut m = Map::new();
                    m.insert(
                        UNPARSED_ARGUMENTS_KEY.to_string(),
                        Value::String(raw_args.to_string()),
                    );
                    m
                };
                calls.push(ToolCall {
                    id: call_id.to_string(),
                    name: name.to_string(),
                    arguments,
                });
            } else if matches!(
                item_type,
                "web_search_call"
                    | "mcp_call"
                    | "local_shell_call"
                    | "code_interpreter_call"
                    | "file_search_call"
                    | "computer_call"
            ) {
                native_tool_events.insert(item_type.to_owned());
            }
        }
        if !native_tool_events.is_empty()
            && let Some(ref mut r) = response.raw
        {
            r.insert(
                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                Value::Bool(true),
            );
            r.insert(
                crate::base::NATIVE_TOOL_EVENTS.to_owned(),
                Value::Array(native_tool_events.into_iter().map(Value::String).collect()),
            );
        }

        let joined_text = texts.concat();
        response.text = if joined_text.is_empty() {
            None
        } else {
            Some(joined_text)
        };

        let reason = reply
            .get("incomplete_details")
            .and_then(Value::as_object)
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str);

        if status == Some("incomplete") {
            response.stop_reason = Some(match reason {
                Some("max_output_tokens") => "length".to_string(),
                Some(r) => r.to_string(),
                None => "incomplete".to_string(),
            });
        } else {
            response.stop_reason = Some(if calls.is_empty() {
                "stop".to_string()
            } else {
                "tool_calls".to_string()
            });
        }

        if !refusals.is_empty() || reason == Some("content_filter") {
            response.refused = true;
            if reason == Some("content_filter") {
                response.stop_reason = Some("content_filter".to_string());
            }
            if !refusals.is_empty()
                && let Some(ref mut r) = response.raw
            {
                r.insert("refusal".to_string(), Value::String(refusals.concat()));
            }
            return Ok(response);
        }

        response.tool_calls = calls;
        Ok(response)
    }
}

#[async_trait]
impl Provider for OpenAICompatProvider {
    fn kind(&self) -> &str {
        "openai_compatible"
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn endpoint_identity(&self) -> String {
        let fallback_unset;
        let base = match &self.base_url {
            Some(b) => b.as_str(),
            None => {
                let env_name = self
                    .config
                    .base_url_env
                    .as_deref()
                    .unwrap_or(DEFAULT_BASE_URL_ENV);
                fallback_unset = format!("unset:{env_name}");
                &fallback_unset
            }
        };
        let mut parts: Vec<Option<&str>> = vec![
            Some(base),
            Some(self.config.model.as_str()),
            self.config.cache_namespace.as_deref(),
        ];
        if let Some(ref rj) = self.routing_json {
            parts.push(Some(rj.as_str()));
        }
        let api_part;
        if self.config.api != OpenAiApi::ChatCompletions {
            api_part = format!("api={}", self.config.api.as_str());
            parts.push(Some(&api_part));
        }
        let identity = hash_endpoint(&parts);
        if self.config.allow_custom_endpoint {
            format!("custom-endpoint-opt-in:{identity}")
        } else {
            identity
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::new(true, true, !self.drops_temperature)
    }

    async fn complete(&self, request: &ModelRequest) -> ModelResponse {
        let start = Instant::now();
        let mut no_op = |_: &OpenAICompatWireReceipt| Ok::<(), std::convert::Infallible>(());
        let mut response = match self.complete_observed(request, &mut no_op, false).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        response.latency_s = start.elapsed().as_secs_f64();
        response
    }
}

fn resolve_base_url(
    base_url_env: Option<&str>,
    env_override: Option<&BTreeMap<String, String>>,
) -> Option<String> {
    let Some(env_name) = base_url_env else {
        return Some(DEFAULT_BASE_URL.to_string());
    };
    if let Some(v) = env_var(env_override, env_name)
        && !v.is_empty()
    {
        return Some(v.trim_end_matches('/').to_string());
    }
    if env_name == DEFAULT_BASE_URL_ENV {
        Some(DEFAULT_BASE_URL.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod xai_observation_tests {
    use super::*;

    const CHAT: &str = r#"{"model":"fixture","usage":{"prompt_tokens":1,"completion_tokens":1},"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;

    fn observe(status: u16, body: &str, values: &[&'static str]) -> OpenAICompatWireReceipt {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append("x-zero-data-retention", HeaderValue::from_static(value));
        }
        headers.insert("unrelated", HeaderValue::from_static("never-retain-this"));
        let url = reqwest::Url::parse("https://api.x.ai/v1/chat/completions").unwrap();
        let observation = xai_observation(&url, &headers, None);
        let mut receipt = OpenAICompatWireReceipt::wire_error(1, Some(status), "fixture");
        receipt.error_class = None;
        receipt.response_body = Some(body.into());
        attach_xai_observation(&mut receipt, observation);
        receipt
    }

    #[test]
    fn xai_observation_whitelists_and_suppresses_failures() {
        for (values, expected) in [
            (vec!["true"], "reported_true"),
            (vec!["false"], "reported_false"),
            (vec![], "absent"),
            (vec!["true", "false"], "invalid_or_multiple"),
            (vec!["unexpected"], "invalid_or_multiple"),
        ] {
            let receipt = observe(200, CHAT, &values);
            assert_eq!(
                receipt
                    .endpoint_observation
                    .as_ref()
                    .unwrap()
                    .zero_data_retention,
                expected
            );
            assert!(
                !serde_json::to_string(&receipt)
                    .unwrap()
                    .contains("never-retain-this")
            );
        }
        for (status, body) in [(429, "{}"), (302, "{}"), (200, "not json"), (200, "[]")] {
            assert_eq!(
                observe(status, body, &["true"])
                    .endpoint_observation
                    .unwrap()
                    .zero_data_retention,
                "not_evaluated"
            );
        }
        let mut receipt = observe(200, CHAT, &["true"]);
        receipt.body_quarantined = true;
        let observation = receipt.endpoint_observation.take();
        attach_xai_observation(&mut receipt, observation);
        assert_eq!(
            receipt.endpoint_observation.unwrap().zero_data_retention,
            "not_evaluated"
        );
    }

    #[test]
    fn xai_observation_rejects_nonofficial_targets_and_preserves_old_receipts() {
        for url in [
            "http://api.x.ai/v1/chat/completions",
            "https://example.org/v1/chat/completions",
            "https://api.x.ai:444/v1/chat/completions",
            "https://api.x.ai/v1/chat/completions?key=secret",
            "https://api.x.ai/v1/other",
        ] {
            assert!(
                xai_observation(&reqwest::Url::parse(url).unwrap(), &HeaderMap::new(), None)
                    .is_none()
            );
        }
        let receipt = OpenAICompatWireReceipt::wire_error(1, None, "fixture");
        assert_eq!(
            serde_json::to_string(&receipt).unwrap(),
            r#"{"attempt":1,"http_status":null,"response_body":null,"original_body_sha256":null,"original_body_bytes":null,"body_redacted":false,"body_quarantined":false,"error_class":"fixture"}"#
        );
    }

    #[test]
    fn synthetic_observation_requires_the_fixed_origin_and_a_separate_receipt() {
        for url in [
            "http://api.synthetic.new/openai/v1/chat/completions",
            "https://example.org/openai/v1/chat/completions",
            "https://api.synthetic.new:444/openai/v1/chat/completions",
            "https://api.synthetic.new/openai/v1/chat/completions?key=secret",
            "https://api.synthetic.new/openai/v1/other",
        ] {
            assert!(!official_synthetic_url(&reqwest::Url::parse(url).unwrap()));
        }
        assert!(official_synthetic_url(
            &reqwest::Url::parse("https://api.synthetic.new/openai/v1/chat/completions").unwrap()
        ));
        let receipt = OpenAICompatWireReceipt::wire_error(1, None, "fixture");
        let json = serde_json::to_value(receipt).unwrap();
        assert!(json.get("endpoint_observation").is_none());
        assert!(json.get("synthetic_endpoint_observation").is_none());
    }
}
