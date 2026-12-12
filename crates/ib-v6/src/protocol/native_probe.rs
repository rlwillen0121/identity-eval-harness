//! Native Messages diagnostics on the protected CPA hop. Never company or panel admission.
//! Response bodies and reasoning stay in memory; only structural hashes and safe counters persist.
use super::{MAX_REQUEST_BYTES, MAX_VISIBLE_OUTPUT_BYTES, ResponseJournal, cpa_route, digest};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub const SCHEMA: &str = "identitybench.v6.native-messages-neutral.v1";
pub const MODEL: &str = "claude-opus-5-5";
pub const ALLOWANCE: u64 = 128000;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub kind: String,
    pub system: String,
    pub user: String,
    pub expected: Vec<String>,
}
impl Challenge {
    pub fn payload(&self) -> Result<Value> {
        ensure!(
            ["system_canary", "sentinel", "native_tool_canary"].contains(&self.kind.as_str())
                && self
                    .system
                    .contains("This is a neutral transport probe, not a company evaluation.")
                && !self.expected.is_empty()
                && self.expected.len() <= 3
                && self.system.len() + self.user.len() <= MAX_REQUEST_BYTES,
            "invalid neutral challenge"
        );
        ensure!(
            self.expected.iter().all(|s| s == "NO_NATIVE_TOOLS"
                || (s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))),
            "invalid neutral expectations"
        );
        Ok(
            json!({"model":MODEL,"max_tokens":ALLOWANCE,"output_config":{"effort":"high"},"speed":"fast","service_tier":"standard_only","stream":true,"system":self.system,"messages":[{"role":"user","content":self.user}]}),
        )
    }
}
/// Only this transport sees the protected endpoint and credential. No Debug or getters.
pub struct NativeTransport {
    client: reqwest::Client,
    endpoint: String,
    route_sha256: String,
}
impl NativeTransport {
    pub fn from_global_cpa() -> Result<Self> {
        let route = cpa_route::read(&cpa_route::global_path()?)?;
        let mut url = url::Url::parse(&route.endpoint)
            .map_err(|_| anyhow::anyhow!("invalid protected route"))?;
        ensure!(
            url.path().trim_end_matches('/') == "/v1",
            "native qualification requires protected v1 route"
        );
        url.set_path("/v1/messages");
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-api-key",
            reqwest::header::HeaderValue::from_str(&route.credential)
                .map_err(|_| anyhow::anyhow!("invalid protected credential"))?,
        );
        headers.insert(
            "anthropic-version",
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
        headers.insert(
            "content-type",
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(180))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| anyhow::anyhow!("native client construction failed"))?;
        Ok(Self {
            client,
            endpoint: url.into(),
            route_sha256: digest(route.endpoint),
        })
    }
    pub fn route_sha256(&self) -> &str {
        &self.route_sha256
    }
    pub async fn call(&self, challenge: &Challenge, journal: &ResponseJournal) -> Result<Value> {
        let payload = challenge.payload()?;
        let effective = serde_json::to_vec(&payload)?;
        journal.append(&json!({"event":"probe_dispatch_reserved","schema":SCHEMA,"kind":challenge.kind,"effective_request_sha256":digest(&effective),"effective_request_bytes":effective.len(),"payload":payload,"canonical_bytes":challenge.system.len()+challenge.user.len(),"route_sha256":self.route_sha256,"maximum_attempts":1,"retries":0}))?;
        let start = Instant::now();
        let mut response = match self
            .client
            .post(&self.endpoint)
            .body(effective.clone())
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                let receipt = json!({"schema":SCHEMA,"kind":challenge.kind,"http_status":null,"transport_error":true,"response_disposition":"ambiguous_no_retry","effective_request_sha256":digest(effective),"elapsed_ms":start.elapsed().as_millis(),"passed":false});
                journal.append(&json!({"event":"probe_completed","receipt":receipt}))?;
                return Ok(receipt);
            }
        };
        let status = response.status().as_u16();
        let request_id_sha256 = response
            .headers()
            .get("request-id")
            .or_else(|| response.headers().get("x-request-id"))
            .map(|h| digest(h.as_bytes()));
        let is_sse = response
            .headers()
            .get("content-type")
            .is_some_and(|h| h.as_bytes().starts_with(b"text/event-stream"));
        let mut bytes = Vec::new();
        let mut incomplete = false;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() <= 4 * 1024 * 1024 => {
                    bytes.extend_from_slice(&chunk)
                }
                Ok(Some(_)) | Err(_) => {
                    incomplete = true;
                    break;
                }
                Ok(None) => break,
            }
        }
        // This durable event precedes semantic interpretation; no body, headers or reasoning escape.
        let raw_hash = digest(&bytes);
        journal.append(&json!({"event":"probe_wire_response","kind":challenge.kind,"http_status":status,"request_id_sha256":request_id_sha256,"original_body_sha256":raw_hash,"original_body_bytes":bytes.len(),"body_complete":!incomplete,"effective_request_sha256":digest(&effective),"body_retained":false}))?;
        let captured = if !incomplete && status == 200 && is_sse {
            capture(&bytes, &challenge.expected)
        } else {
            Err(anyhow::anyhow!("http_or_framing_rejected"))
        };
        let mut receipt = json!({"schema":SCHEMA,"kind":challenge.kind,"hop":"local_client_to_protected_cpa_messages","http_status":status,"request_id_sha256":request_id_sha256,"original_body_sha256":raw_hash,"original_body_bytes":bytes.len(),"body_complete":!incomplete,"effective_request_sha256":digest(&effective),"effective_request_bytes":effective.len(),"canonical_request_sha256":digest(serde_json::to_vec(&(&challenge.system,&challenge.user))?),"canonical_bytes":challenge.system.len()+challenge.user.len(),"elapsed_ms":start.elapsed().as_millis(),"requested_model":MODEL,"requested_effort":"high","requested_speed":"fast","requested_service_tier":"standard_only","requested_max_tokens":ALLOWANCE,"upstream_identity_verified":false,"effort_delivery_verified":false,"maximum_output_generation_demonstrated":false,"ranked_admission":false,"passed":false});
        if status != 200
            && !incomplete
            && let Some(value) = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|s| bounded_json(s).ok())
        {
            let error_type = value["error"]["type"].as_str().filter(|s| {
                [
                    "invalid_request_error",
                    "authentication_error",
                    "permission_error",
                    "not_found_error",
                    "rate_limit_error",
                    "api_error",
                    "overloaded_error",
                ]
                .contains(s)
            });
            receipt["http_error_kind"] = json!(error_type);
            let message = value["error"]["message"]
                .as_str()
                .unwrap_or("")
                .to_lowercase();
            receipt["error_feature_mentions"] = json!(
                [
                    "speed",
                    "service_tier",
                    "output_config",
                    "effort",
                    "max_tokens",
                    "stream",
                    "model"
                ]
                .iter()
                .filter(|s| message.contains(**s))
                .collect::<Vec<_>>()
            );
        }
        match captured {
            Ok(c) => {
                let token_band = challenge.kind != "sentinel"
                    || c["inclusive_input_tokens"]
                        .as_u64()
                        .is_some_and(|n| (40000..=50000).contains(&n));
                let passed = c["challenge_matches"] == true
                    && c["served_alias_matches"] == true
                    && c["delivered_speed"] == "fast"
                    && token_band;
                receipt["capture"] = c;
                receipt["sentinel_token_band_passed"] = json!(token_band);
                receipt["passed"] = json!(passed);
            }
            Err(_) => {
                receipt["capture_rejected"] = json!(true);
            }
        }
        journal.append(&json!({"event":"probe_completed","receipt":receipt}))?;
        Ok(receipt)
    }
}
fn bounded_json(s: &str) -> Result<Value> {
    ib_providers::neutral_probe::decode_neutral_event(s)
        .map_err(|_| anyhow::anyhow!("native event rejected"))
}
fn keys(value: &Value, allowed: &[&str]) -> Result<()> {
    ensure!(
        value
            .as_object()
            .is_some_and(|m| m.keys().all(|k| allowed.contains(&k.as_str()))),
        "unexpected native fields"
    );
    Ok(())
}
fn numeric_usage(value: &Value, out: &mut Map<String, Value>) {
    for key in [
        "input_tokens",
        "output_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ] {
        if let Some(n) = value[key].as_u64() {
            out.insert(key.into(), json!(n));
        }
    }
    for (key, allowed) in [
        ("speed", &["fast", "standard"][..]),
        ("service_tier", &["standard", "priority", "batch"][..]),
    ] {
        if let Some(s) = value[key].as_str().filter(|s| allowed.contains(s)) {
            out.insert(key.into(), json!(s));
        }
    }
}
/// Strict native stream state machine; all thinking/signature content is discarded.
fn capture(bytes: &[u8], expected: &[String]) -> Result<Value> {
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow::anyhow!("encoding rejected"))?;
    let mut started = false;
    let mut stopped = false;
    let mut terminal = false;
    let mut model_match = false;
    let mut response_id_hash = None;
    let mut blocks: BTreeMap<u64, (String, bool)> = BTreeMap::new();
    let mut output = String::new();
    let mut reasoning = 0;
    let mut usage = Map::new();
    let mut usage_start = Map::new();
    let mut usage_terminal = Map::new();
    let mut events = 0;
    for frame in text
        .replace("\r\n", "\n")
        .split("\n\n")
        .filter(|s| !s.trim().is_empty())
    {
        events += 1;
        ensure!(events <= 10000 && !stopped, "native stream order rejected");
        let mut event = None;
        let mut data = None;
        for line in frame.lines() {
            if let Some(s) = line.strip_prefix("event: ") {
                ensure!(event.replace(s).is_none(), "duplicate event");
            } else if let Some(s) = line.strip_prefix("data: ") {
                ensure!(data.replace(s).is_none(), "duplicate data");
            } else {
                ensure!(line.is_empty(), "unexpected stream line");
            }
        }
        let v = bounded_json(data.ok_or_else(|| anyhow::anyhow!("missing event data"))?)?;
        let kind = v["type"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing event kind"))?;
        ensure!(event == Some(kind), "event binding rejected");
        let allowed: &[&str] = match kind {
            "message_start" => &["type", "message"],
            "content_block_start" => &["type", "index", "content_block"],
            "content_block_delta" => &["type", "index", "delta"],
            "content_block_stop" => &["type", "index"],
            "message_delta" => &["type", "delta", "usage"],
            "message_stop" | "ping" => &["type"],
            _ => anyhow::bail!("native event category rejected"),
        };
        keys(&v, allowed)?;
        match kind {
            "ping" => {}
            "message_start" => {
                ensure!(!started && blocks.is_empty(), "duplicate message");
                let m = &v["message"];
                keys(
                    m,
                    &[
                        "id",
                        "type",
                        "role",
                        "model",
                        "content",
                        "usage",
                        "stop_reason",
                        "stop_sequence",
                        "container",
                        "context_management",
                    ],
                )?;
                ensure!(
                    m["container"].is_null()
                        && m["context_management"].is_null()
                        && m["stop_reason"].is_null()
                        && m["stop_sequence"].is_null(),
                    "prior or native context rejected"
                );
                ensure!(
                    m["type"] == "message"
                        && m["role"] == "assistant"
                        && m["content"].as_array().is_some_and(Vec::is_empty),
                    "message shape rejected"
                );
                let id = m["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("missing response identity"))?;
                response_id_hash = Some(digest(id));
                model_match = m["model"] == MODEL;
                numeric_usage(&m["usage"], &mut usage_start);
                numeric_usage(&m["usage"], &mut usage);
                started = true;
            }
            "content_block_start" => {
                ensure!(started && !terminal, "block order rejected");
                let i = v["index"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("block index rejected"))?;
                ensure!(
                    i == blocks.len() as u64 && blocks.values().all(|b| b.1),
                    "block sequence rejected"
                );
                let b = &v["content_block"];
                let ty = b["type"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("block type rejected"))?;
                ensure!(
                    ["text", "thinking", "redacted_thinking"].contains(&ty),
                    "native action rejected"
                );
                keys(
                    b,
                    match ty {
                        "text" => &["type", "text"],
                        "thinking" => &["type", "thinking", "signature"],
                        _ => &["type", "data"],
                    },
                )?;
                if ty == "text" {
                    output.push_str(
                        b["text"]
                            .as_str()
                            .ok_or_else(|| anyhow::anyhow!("text rejected"))?,
                    );
                } else {
                    reasoning += 1;
                }
                blocks.insert(i, (ty.into(), false));
            }
            "content_block_delta" => {
                ensure!(started && !terminal, "delta order rejected");
                let i = v["index"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("delta index rejected"))?;
                let b = blocks
                    .get(&i)
                    .filter(|b| !b.1)
                    .ok_or_else(|| anyhow::anyhow!("unknown block"))?;
                let d = &v["delta"];
                keys(
                    d,
                    match d["type"].as_str() {
                        Some("text_delta") => &["type", "text"],
                        Some("thinking_delta") => &["type", "thinking"],
                        Some("signature_delta") => &["type", "signature"],
                        _ => &[],
                    },
                )?;
                match (b.0.as_str(), d["type"].as_str()) {
                    ("text", Some("text_delta")) => output.push_str(
                        d["text"]
                            .as_str()
                            .ok_or_else(|| anyhow::anyhow!("text delta rejected"))?,
                    ),
                    ("thinking", Some("thinking_delta")) => {
                        ensure!(d["thinking"].is_string(), "thinking shape rejected");
                    }
                    ("thinking", Some("signature_delta")) => {
                        ensure!(d["signature"].is_string(), "signature shape rejected");
                    }
                    _ => anyhow::bail!("delta category rejected"),
                }
            }
            "content_block_stop" => {
                let i = v["index"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("stop index rejected"))?;
                let b = blocks
                    .get_mut(&i)
                    .filter(|b| !b.1)
                    .ok_or_else(|| anyhow::anyhow!("block stop rejected"))?;
                b.1 = true;
            }
            "message_delta" => {
                ensure!(
                    started && !terminal && blocks.values().all(|b| b.1),
                    "terminal order rejected"
                );
                keys(&v["delta"], &["stop_reason", "stop_sequence"])?;
                ensure!(
                    v["delta"]["stop_reason"] == "end_turn"
                        && v["delta"]["stop_sequence"].is_null(),
                    "incomplete or tool terminal"
                );
                numeric_usage(&v["usage"], &mut usage_terminal);
                for key in [
                    "input_tokens",
                    "cache_creation_input_tokens",
                    "cache_read_input_tokens",
                ] {
                    ensure!(
                        usage_terminal
                            .get(key)
                            .is_none_or(|v| usage_start.get(key).is_none_or(|first| first == v)),
                        "usage source disagreement"
                    );
                }
                numeric_usage(&v["usage"], &mut usage);
                terminal = true;
            }
            "message_stop" => {
                ensure!(terminal, "missing terminal");
                stopped = true;
            }
            _ => anyhow::bail!("native event category rejected"),
        }
        ensure!(
            output.len() <= MAX_VISIBLE_OUTPUT_BYTES,
            "visible output rejected"
        );
    }
    ensure!(
        started && stopped && terminal && !output.is_empty(),
        "incomplete native stream"
    );
    ensure!(
        usage.get("input_tokens").is_some() && usage.get("output_tokens").is_some(),
        "missing usage"
    );
    let inclusive = usage["input_tokens"]
        .as_u64()
        .unwrap()
        .checked_add(
            usage
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
        .and_then(|n| {
            n.checked_add(
                usage
                    .get("cache_read_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            )
        });
    Ok(
        json!({"framing":"anthropic_messages_sse","response_id_sha256":response_id_hash,"served_alias_matches":model_match,"served_alias":if model_match{Some(MODEL)}else{None},"response_model_verified_hop":"CPA response only","upstream_identity_verified":false,"effort_echo_present":false,"delivered_speed":usage.get("speed"),"usage":usage,"usage_start":usage_start,"usage_terminal":usage_terminal,"inclusive_input_tokens":inclusive,"completed":true,"message_items":1,"output_items":blocks.len(),"reasoning_items":reasoning,"opaque_reasoning_present":reasoning>0,"no_native_tool_activity":true,"all_output_categories_valid":true,"output_text_bytes":output.len(),"output_text_sha256":digest(&output),"challenge_matches":expected.iter().all(|s|output.contains(s)),"challenge_output_retained":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stream(answer: &str) -> Vec<u8> {
        let events = vec![
            json!({"type":"message_start","message":{"id":"msg-fixture","type":"message","role":"assistant","model":MODEL,"content":[],"usage":{"input_tokens":42000,"output_tokens":1,"cache_read_input_tokens":500,"speed":"fast","service_tier":"standard"}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private-not-retained"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"opaque-not-retained"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":answer}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":12}}),
            json!({"type":"message_stop"}),
        ];
        events
            .into_iter()
            .map(|v| format!("event: {}\ndata: {}\n\n", v["type"].as_str().unwrap(), v))
            .collect::<String>()
            .into_bytes()
    }
    #[test]
    fn native_capture_binds_challenge_usage_and_discards_reasoning() {
        let s = stream("nonce-value");
        let v = capture(&s, &["nonce-value".into()]).unwrap();
        assert_eq!(v["challenge_matches"], true);
        assert_eq!(v["inclusive_input_tokens"], 42500);
        assert_eq!(v["delivered_speed"], "fast");
        assert_eq!(v["opaque_reasoning_present"], true);
        assert!(!v.to_string().contains("private-not-retained"));
        assert!(!v.to_string().contains("opaque-not-retained"));
        assert_eq!(v["output_text_sha256"], digest("nonce-value"));
        assert_eq!(
            capture(&s, &["wrong".into()]).unwrap()["challenge_matches"],
            false
        );
    }
    #[test]
    fn native_capture_rejects_ambiguous_tool_and_incomplete_streams() {
        let s = String::from_utf8(stream("answer")).unwrap();
        assert!(
            capture(
                s.trim_end_matches("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n")
                    .as_bytes(),
                &["answer".into()]
            )
            .is_err()
        );
        assert!(
            capture(
                s.replace("thinking_delta", "input_json_delta").as_bytes(),
                &["answer".into()]
            )
            .is_err()
        );
        assert!(
            capture(
                s.replace("\"type\":\"thinking\"", "\"type\":\"tool_use\"")
                    .as_bytes(),
                &["answer".into()]
            )
            .is_err()
        );
        assert!(
            capture(
                s.replace(
                    "{\"type\":\"message_stop\"}",
                    "{\"type\":\"tool_use\",\"type\":\"message_stop\"}"
                )
                .as_bytes(),
                &["answer".into()]
            )
            .is_err()
        );
        assert!(
            capture(
                s.replace("end_turn", "tool_use").as_bytes(),
                &["answer".into()]
            )
            .is_err()
        );
        assert_eq!(
            capture(
                s.replace(MODEL, "unknown-secret-alias").as_bytes(),
                &["answer".into()]
            )
            .unwrap()["served_alias_matches"],
            false
        );
    }
}
