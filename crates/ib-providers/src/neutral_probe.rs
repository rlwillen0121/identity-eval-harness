//! Hash-only neutral transport evidence computed while original response bytes are in memory.
//! This is local adapter evidence, never provider identity, remote isolation or ranked admission.
use crate::json::{MAX_RESPONSE_DEPTH, MAX_RESPONSE_NODES, parse_bounded_json};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const WITNESS_SCHEMA: &str = "identitybench.neutral-wire-structure.v3";
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NeutralProbeWitness {
    pub schema: String,
    pub original_body_sha256: String,
    pub original_body_bytes: usize,
    pub effective_request_sha256: String,
    pub framing: String,
    pub returned_alias_sha256: String,
    pub response_id_sha256: String,
    pub completed: bool,
    pub output_items: usize,
    pub message_items: usize,
    pub reasoning_items: usize,
    pub output_text_parts: usize,
    pub output_text_bytes: usize,
    pub output_text_sha256: String,
    pub all_output_categories_valid: bool,
    pub no_native_tool_activity: bool,
    pub opaque_reasoning_present: bool,
}
fn hash(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes.as_ref()))
}

// Bounded parsing runs first. The second pass rejects duplicate keys at every level.
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("unambiguous JSON")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Unique, E> {
                serde_json::Number::from_f64(v)
                    .map(|v| Unique(Value::Number(v)))
                    .ok_or_else(|| E::custom("invalid number"))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element::<Unique>()? {
                    v.push(x.0);
                }
                Ok(Unique(Value::Array(v)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut v = Map::new();
                while let Some((k, x)) = a.next_entry::<String, Unique>()? {
                    if v.insert(k, x.0).is_some() {
                        return Err(serde::de::Error::custom("duplicate field"));
                    }
                }
                Ok(Unique(Value::Object(v)))
            }
        }
        d.deserialize_any(Visitor)
    }
}
/// Fixed stage codes only. Never derive a diagnostic from provider field names or values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureRejection {
    Utf8,
    Decode,
    AmbiguousJson,
    StreamFraming,
    StreamEventLimit,
    StreamTerminal,
    StreamEventShape,
    StreamNativeAction,
    StreamEventCategory,
    StreamItemCategory,
    StreamContentCategory,
    RootShape,
    TerminalStatus,
    ReturnedAlias,
    NativeAction,
    ErrorOrIncomplete,
    PriorContext,
    BackgroundMode,
    ToolChoice,
    ResponseIdentity,
    OutputShape,
    ItemCategory,
    MessageShape,
    ContentShape,
    ContentCategory,
    TextShape,
    VisibleLimit,
    ReasoningShape,
    ReasoningContent,
    OpaqueReasoningShape,
    NoVisibleOutput,
}
impl CaptureRejection {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8_rejected",
            Self::Decode => "body_decode_rejected",
            Self::AmbiguousJson => "json_ambiguity_rejected",
            Self::StreamFraming => "stream_framing_rejected",
            Self::StreamEventLimit => "stream_event_limit",
            Self::StreamTerminal => "stream_terminal_rejected",
            Self::StreamEventShape => "stream_event_shape_rejected",
            Self::StreamNativeAction => "stream_native_action_rejected",
            Self::StreamEventCategory => "stream_event_category_rejected",
            Self::StreamItemCategory => "stream_item_category_rejected",
            Self::StreamContentCategory => "stream_content_category_rejected",
            Self::RootShape => "root_shape_rejected",
            Self::TerminalStatus => "terminal_status_rejected",
            Self::ReturnedAlias => "returned_alias_rejected",
            Self::NativeAction => "native_action_rejected",
            Self::ErrorOrIncomplete => "error_or_incomplete_rejected",
            Self::PriorContext => "prior_context_rejected",
            Self::BackgroundMode => "background_mode_rejected",
            Self::ToolChoice => "tool_choice_rejected",
            Self::ResponseIdentity => "response_identity_rejected",
            Self::OutputShape => "output_shape_rejected",
            Self::ItemCategory => "output_item_category_rejected",
            Self::MessageShape => "message_shape_rejected",
            Self::ContentShape => "content_shape_rejected",
            Self::ContentCategory => "content_category_rejected",
            Self::TextShape => "text_shape_rejected",
            Self::VisibleLimit => "visible_limit_rejected",
            Self::ReasoningShape => "reasoning_shape_rejected",
            Self::ReasoningContent => "reasoning_content_rejected",
            Self::OpaqueReasoningShape => "opaque_reasoning_shape_rejected",
            Self::NoVisibleOutput => "no_visible_output",
        }
    }
}
/// Decode an in-memory neutral response event with the same bounded and
/// duplicate-key rejection used by Responses capture. Errors are fixed codes.
pub fn decode_neutral_event(text: &str) -> Result<Value, String> {
    decode(text).map_err(|e| e.as_str().to_owned())
}
fn decode(text: &str) -> Result<Value, CaptureRejection> {
    parse_bounded_json(text, MAX_RESPONSE_NODES, MAX_RESPONSE_DEPTH)
        .map_err(|_| CaptureRejection::Decode)?;
    serde_json::from_str::<Unique>(text)
        .map(|v| v.0)
        .map_err(|_| CaptureRejection::AmbiguousJson)
}
fn keys(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|m| m.keys().all(|k| allowed.contains(&k.as_str())))
}
fn absent_or_null(value: &Value, key: &str) -> bool {
    value.get(key).is_none_or(Value::is_null)
}
fn empty_array_or_absent(value: &Value, key: &str) -> bool {
    value
        .get(key)
        .is_none_or(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty))
}
fn no_action_fields(value: &Value) -> bool {
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if matches!(
                        k.as_str(),
                        "continuation"
                            | "continuation_token"
                            | "continuationToken"
                            | "next_page_token"
                            | "nextPageToken"
                    ) && !v.is_null()
                    {
                        return false;
                    }
                    if matches!(
                        k.as_str(),
                        "neutral_probe_witness" | "neutral_probe_rejection"
                    ) {
                        return false;
                    }
                    if matches!(k.as_str(), "tool_calls" | "function_call" | "tools")
                        && !v.is_null()
                        && !v.as_array().is_some_and(Vec::is_empty)
                    {
                        return false;
                    }
                    if k == "type"
                        && v.as_str()
                            .is_some_and(|t| t.contains("_call") || t.contains("tool"))
                    {
                        return false;
                    }
                    stack.push(v);
                }
            }
            Value::Array(a) => stack.extend(a),
            _ => {}
        }
    }
    true
}
fn terminal_body(text: &str) -> Result<(Value, &'static str), CaptureRejection> {
    let prefix = text.trim_start();
    if !prefix.starts_with("data:")
        && !prefix.starts_with("event:")
        && !prefix.starts_with(':')
        && !prefix.starts_with("id:")
    {
        return Ok((decode(text)?, "json_response_completed"));
    }
    let mut final_response = None;
    let mut events = 0;
    let mut started = false;
    let mut response_ids = std::collections::BTreeSet::new();
    for block in text.replace("\r\n", "\n").split("\n\n") {
        let mut data = Vec::new();
        let mut event_name = None;
        for line in block.lines() {
            if let Some(s) = line.strip_prefix("data:") {
                data.push(s.trim_start());
            } else if let Some(s) = line.strip_prefix("event:") {
                if event_name.replace(s.trim()).is_some() {
                    return Err(CaptureRejection::StreamFraming);
                }
            } else if !line.is_empty() && !line.starts_with(':') && !line.starts_with("id:") {
                return Err(CaptureRejection::StreamFraming);
            }
        }
        if data.is_empty() {
            continue;
        }
        events += 1;
        if events > MAX_RESPONSE_NODES {
            return Err(CaptureRejection::StreamEventLimit);
        }
        let data = data.join("\n");
        if data == "[DONE]" {
            final_response
                .as_ref()
                .ok_or(CaptureRejection::StreamTerminal)?;
            continue;
        }
        if final_response.is_some() {
            return Err(CaptureRejection::StreamTerminal);
        }
        let event = decode(&data)?;
        let kind = event["type"]
            .as_str()
            .ok_or(CaptureRejection::StreamEventShape)?;
        if event_name.is_some_and(|name| name != kind) {
            return Err(CaptureRejection::StreamEventShape);
        }
        if !no_action_fields(&event) {
            return Err(CaptureRejection::StreamNativeAction);
        }
        let allowed = [
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.output_item.done",
            "response.content_part.added",
            "response.content_part.done",
            "response.output_text.delta",
            "response.output_text.done",
            "response.reasoning_summary_part.added",
            "response.reasoning_summary_part.done",
            "response.reasoning_summary_text.delta",
            "response.reasoning_summary_text.done",
            "response.reasoning_text.delta",
            "response.reasoning_text.done",
            "response.completed",
        ];
        if !allowed.contains(&kind) {
            return Err(CaptureRejection::StreamEventCategory);
        }
        if kind == "response.created" && std::mem::replace(&mut started, true) {
            return Err(CaptureRejection::StreamTerminal);
        }
        for id in [
            event["response_id"].as_str(),
            event["response"]["id"].as_str(),
        ]
        .into_iter()
        .flatten()
        {
            if id.is_empty() {
                return Err(CaptureRejection::ResponseIdentity);
            }
            response_ids.insert(id.to_owned());
            if response_ids.len() > 1 {
                return Err(CaptureRejection::ResponseIdentity);
            }
        }
        if let Some(item) = event.get("item")
            && !matches!(item["type"].as_str(), Some("message" | "reasoning"))
        {
            return Err(CaptureRejection::StreamItemCategory);
        }
        if let Some(part) = event.get("part")
            && !matches!(
                part["type"].as_str(),
                Some("output_text" | "summary_text" | "reasoning_text")
            )
        {
            return Err(CaptureRejection::StreamContentCategory);
        }
        if kind == "response.completed" {
            final_response = event.get("response").cloned();
        }
    }
    Ok((
        final_response.ok_or(CaptureRejection::StreamTerminal)?,
        "sse_response_completed",
    ))
}

/// Extract exactly one fully framed completed Responses SSE object. No continuation
/// or retry is inferred; a missing terminal, DONE marker, or usage remains unresolved.
pub(crate) fn completed_stream_response(
    bytes: &[u8],
    model: &str,
    request_sha: &str,
) -> Result<Value, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "stream_utf8_rejected")?;
    let normalized = text.replace("\r\n", "\n");
    if !normalized.ends_with("\n\n")
        || normalized
            .lines()
            .filter(|l| l.trim() == "data: [DONE]")
            .count()
            != 1
    {
        return Err("stream_terminal_framing_rejected".into());
    }
    capture(bytes, model, request_sha).map_err(|e| e.as_str().to_owned())?;
    let (response, framing) = terminal_body(text).map_err(|e| e.as_str().to_owned())?;
    if framing != "sse_response_completed"
        || response["usage"]["input_tokens"].as_u64().is_none()
        || response["usage"]["output_tokens"].as_u64().is_none()
        || !absent_or_null(&response, "continuation_token")
        || !absent_or_null(&response, "continuation")
    {
        return Err("stream_usage_or_framing_unmeasured".into());
    }
    Ok(response)
}

/// Called only at the HTTP read boundary, before redaction/normalization. Failure emits no witness.
pub(crate) fn capture(
    bytes: &[u8],
    requested_model: &str,
    request_sha256: &str,
) -> Result<NeutralProbeWitness, CaptureRejection> {
    let text = std::str::from_utf8(bytes).map_err(|_| CaptureRejection::Utf8)?;
    let (response, framing) = terminal_body(text)?;
    if !response.is_object() {
        return Err(CaptureRejection::RootShape);
    }
    if response["status"] != "completed" {
        return Err(CaptureRejection::TerminalStatus);
    }
    if response["model"].as_str() != Some(requested_model) {
        return Err(CaptureRejection::ReturnedAlias);
    }
    // Non-action metadata is extensible; every object is still scanned for native activity.
    if !no_action_fields(&response) {
        return Err(CaptureRejection::NativeAction);
    }
    if !absent_or_null(&response, "error") || !absent_or_null(&response, "incomplete_details") {
        return Err(CaptureRejection::ErrorOrIncomplete);
    }
    if !absent_or_null(&response, "previous_response_id")
        || !absent_or_null(&response, "conversation")
    {
        return Err(CaptureRejection::PriorContext);
    }
    if !empty_array_or_absent(&response, "tools") {
        return Err(CaptureRejection::NativeAction);
    }
    if response
        .get("background")
        .is_some_and(|v| !v.is_null() && v != false)
    {
        return Err(CaptureRejection::BackgroundMode);
    }
    if response
        .get("tool_choice")
        .is_some_and(|v| !v.is_null() && !matches!(v.as_str(), Some("none" | "auto")))
    {
        return Err(CaptureRejection::ToolChoice);
    }
    let id = response["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or(CaptureRejection::ResponseIdentity)?;
    let output = response["output"]
        .as_array()
        .ok_or(CaptureRejection::OutputShape)?;
    let mut visible = String::new();
    let mut messages = 0;
    let mut reasoning = 0;
    let mut parts = 0;
    let mut opaque = false;
    for item in output {
        match item["type"]
            .as_str()
            .ok_or(CaptureRejection::ItemCategory)?
        {
            "message" => {
                let phase = &item["phase"];
                if !keys(item, &["type", "id", "status", "role", "content", "phase"])
                    || item["role"] != "assistant"
                    || item.get("status").is_some_and(|s| s != "completed")
                    || !(phase.is_null()
                        || matches!(phase.as_str(), Some("commentary" | "final_answer")))
                {
                    return Err(CaptureRejection::MessageShape);
                }
                messages += 1;
                for part in item["content"]
                    .as_array()
                    .ok_or(CaptureRejection::ContentShape)?
                {
                    if !keys(part, &["type", "text", "annotations", "logprobs"])
                        || part["type"] != "output_text"
                        || !empty_array_or_absent(part, "annotations")
                        || !empty_array_or_absent(part, "logprobs")
                    {
                        return Err(CaptureRejection::ContentCategory);
                    }
                    let text = part["text"].as_str().ok_or(CaptureRejection::TextShape)?;
                    visible.push_str(text);
                    parts += 1;
                    if visible.len() > 131072 {
                        return Err(CaptureRejection::VisibleLimit);
                    }
                }
            }
            "reasoning" => {
                if !keys(
                    item,
                    &[
                        "type",
                        "id",
                        "status",
                        "summary",
                        "content",
                        "encrypted_content",
                    ],
                ) {
                    return Err(CaptureRejection::ReasoningShape);
                }
                reasoning += 1;
                for field in ["summary", "content"] {
                    if let Some(values) = item.get(field).filter(|v| !v.is_null()) {
                        for value in values
                            .as_array()
                            .ok_or(CaptureRejection::ReasoningContent)?
                        {
                            if !keys(value, &["type", "text"])
                                || !matches!(
                                    value["type"].as_str(),
                                    Some("summary_text" | "reasoning_text")
                                )
                                || !value["text"].is_string()
                            {
                                return Err(CaptureRejection::ReasoningContent);
                            }
                        }
                    }
                }
                if let Some(value) = item.get("encrypted_content").filter(|v| !v.is_null()) {
                    value
                        .as_str()
                        .ok_or(CaptureRejection::OpaqueReasoningShape)?;
                    opaque = true;
                }
            }
            _ => return Err(CaptureRejection::ItemCategory),
        }
    }
    if messages == 0 || parts == 0 {
        return Err(CaptureRejection::NoVisibleOutput);
    }
    Ok(NeutralProbeWitness {
        schema: WITNESS_SCHEMA.into(),
        original_body_sha256: hash(bytes),
        original_body_bytes: bytes.len(),
        effective_request_sha256: request_sha256.into(),
        framing: framing.into(),
        returned_alias_sha256: hash(requested_model),
        response_id_sha256: hash(id),
        completed: true,
        output_items: output.len(),
        message_items: messages,
        reasoning_items: reasoning,
        output_text_parts: parts,
        output_text_bytes: visible.len(),
        output_text_sha256: hash(visible),
        all_output_categories_valid: true,
        no_native_tool_activity: true,
        opaque_reasoning_present: opaque,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response() -> Value {
        serde_json::json!({"id":"fixture-response","model":"fixture-model","status":"completed","output":[{"type":"reasoning","summary":[],"encrypted_content":"opaque fixture reasoning"},{"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"challenge-123","annotations":[]}]}],"tools":[],"prompt_cache_key":"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"})
    }
    fn witness(v: &Value) -> Result<NeutralProbeWitness, CaptureRejection> {
        capture(v.to_string().as_bytes(), "fixture-model", &"a".repeat(64))
    }
    #[test]
    fn hash_only_capture_allows_quarantinable_metadata_and_preserves_boundaries() {
        let raw = response().to_string();
        let w = capture(raw.as_bytes(), "fixture-model", &"a".repeat(64)).unwrap();
        assert_eq!(w.original_body_sha256, hash(&raw));
        assert_eq!(w.original_body_bytes, raw.len());
        assert_eq!(w.output_text_sha256, hash("challenge-123"));
        assert_eq!(w.output_text_bytes, 13);
        assert!(
            w.no_native_tool_activity
                && w.all_output_categories_valid
                && w.opaque_reasoning_present
        );
        let serialized = serde_json::to_string(&w).unwrap();
        for private in [
            "challenge-123",
            "opaque fixture reasoning",
            "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
            "fixture-response",
        ] {
            assert!(!serialized.contains(private));
        }
    }
    #[test]
    fn accepts_documented_assistant_phases_and_rejects_unknown_phases() {
        use serde_json::json;
        let mut value = response();
        for phase in [json!(null), json!("commentary"), json!("final_answer")] {
            value["output"][1]["phase"] = phase;
            assert!(witness(&value).is_ok());
        }
        value["output"][1]["phase"] = json!("external_action");
        assert!(witness(&value).is_err());
    }

    #[test]
    fn rejects_model_as_content_and_every_native_item_position() {
        let mut v = response();
        v.as_object_mut().unwrap().remove("model");
        v["output"][1]["content"][0]["text"] = serde_json::json!("fixture-model challenge-123");
        assert!(witness(&v).is_err());
        let mut v = response();
        v["model"] = serde_json::json!("wrong-model");
        assert!(witness(&v).is_err());
        for kind in [
            "function_call",
            "web_search_call",
            "computer_call",
            "file_search_call",
            "mcp_call",
            "local_shell_call",
            "custom_tool_call",
        ] {
            for index in 0..3 {
                let mut v = response();
                v["output"]
                    .as_array_mut()
                    .unwrap()
                    .insert(index, serde_json::json!({"type":kind}));
                assert!(witness(&v).is_err(), "{kind} at {index}");
            }
        }
        let mut v = response();
        v["output"][1]["content"][0]["function_call"] = serde_json::json!({"name":"shell"});
        assert!(witness(&v).is_err());
        let mut v = response();
        v["tools"] = serde_json::json!([{"type":"web_search"}]);
        assert!(witness(&v).is_err());
        let mut v = response();
        v["output"][1]["content"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"type":"refusal","refusal":"no"}));
        assert!(witness(&v).is_err());
    }
    #[test]
    fn rejects_duplicate_ambiguous_unknown_and_incomplete_structures() {
        for text in [
            r#"{"status":"completed","status":"incomplete"}"#,
            r#"{"a":{"x":1,"x":2}}"#,
            "not JSON",
        ] {
            assert!(capture(text.as_bytes(), "fixture-model", &"a".repeat(64)).is_err());
        }
        let mut v = response();
        v["status"] = serde_json::json!("incomplete");
        assert!(witness(&v).is_err());
        let mut v = response();
        v["neutral_probe_witness"] =
            serde_json::json!({"completed":true,"no_native_tool_activity":true});
        assert!(witness(&v).is_err());
        let mut v = response();
        v["new_non_action_metadata"] =
            serde_json::json!({"revision":"fixture","regional_cache":true});
        assert!(witness(&v).is_ok());
        let mut v = response();
        v["output"][1]["content"][0]["type"] = serde_json::json!("model");
        assert!(witness(&v).is_err());
    }
    #[test]
    fn fixed_stage_diagnostics_and_extensible_non_action_metadata() {
        let mut v = response();
        v["new_provider_metadata"] = serde_json::json!({"region":"synthetic","cache":{"hit":true}});
        assert!(witness(&v).is_ok());
        v["new_provider_metadata"]["cache"]["type"] = serde_json::json!("mcp_call");
        assert_eq!(witness(&v).unwrap_err().as_str(), "native_action_rejected");
        let mut v = response();
        v["status"] = serde_json::json!("incomplete");
        assert_eq!(
            witness(&v).unwrap_err().as_str(),
            "terminal_status_rejected"
        );
        let mut v = response();
        v["output"][1]["content"][0]["type"] = serde_json::json!("unknown");
        assert_eq!(
            witness(&v).unwrap_err().as_str(),
            "content_category_rejected"
        );
        assert_eq!(
            capture(b"{", "fixture-model", "safe-hash")
                .unwrap_err()
                .as_str(),
            "body_decode_rejected"
        );
        assert_eq!(
            capture(&[255], "fixture-model", "safe-hash")
                .unwrap_err()
                .as_str(),
            "utf8_rejected"
        );
    }
    #[test]
    fn stream_requires_completed_terminal_and_checks_all_earlier_items() {
        let end = format!(
            "event: response.completed\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"type":"response.completed","response":response()})
        );
        assert_eq!(
            capture(end.as_bytes(), "fixture-model", &"a".repeat(64))
                .unwrap()
                .framing,
            "sse_response_completed"
        );
        let delta =
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"challenge-123\"}\n\n";
        assert!(capture(delta.as_bytes(), "fixture-model", &"a".repeat(64)).is_err());
        for event in [
            serde_json::json!({"type":"response.output_item.added","item":{"type":"mcp_call"}}),
            serde_json::json!({"type":"response.incomplete"}),
            serde_json::json!({"type":"response.unknown"}),
        ] {
            let text = format!("data: {event}\n\n{end}");
            assert!(capture(text.as_bytes(), "fixture-model", &"a".repeat(64)).is_err());
        }
        assert!(
            capture(
                format!("{end}{delta}").as_bytes(),
                "fixture-model",
                &"a".repeat(64)
            )
            .is_err()
        );
    }
}
