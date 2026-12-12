use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use ib_providers::anthropic_api::{
    ASSISTANT_CONTENT_KEY, AnthropicConfig, AnthropicProvider,
    accepts_temperature as anthropic_accepts_temperature,
};
use ib_providers::base::{Message, ModelRequest, Provider, ToolCall};
use ib_providers::openai_compat::{
    DEFAULT_BASE_URL, MaxTokensParam, OpenAICompatConfig, OpenAICompatProvider, OpenAiApi,
    UNPARSED_ARGUMENTS_KEY, accepts_temperature as openai_accepts_temperature, default_api_key_env,
    headers_problem, is_vendor_endpoint, provider_routing_problem,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn service_tier_is_an_explicit_opt_in_for_both_openai_wire_formats() {
    for api in [OpenAiApi::ChatCompletions, OpenAiApi::Responses] {
        let mut config = OpenAICompatConfig::new("fixture-model");
        config.api = api;
        config.env_override = Some(BTreeMap::from([(
            "OPENAI_BASE_URL".into(),
            DEFAULT_BASE_URL.into(),
        )]));
        let provider = OpenAICompatProvider::new(config).unwrap();
        let mut request = ModelRequest::new("system", vec![Message::user("canonical")]);
        assert!(
            !provider
                .request_params(&request)
                .contains_key("service_tier")
        );
        request
            .params
            .extra
            .insert("service_tier".into(), json!("priority"));
        request
            .params
            .extra
            .insert("dev_parity_metadata".into(), json!(true));
        assert_eq!(
            provider.request_params(&request)["service_tier"],
            "priority"
        );
        assert!(
            !provider
                .request_params(&request)
                .contains_key("dev_parity_metadata")
        );
        assert!(!provider.request_params(&request).contains_key("tools"));
        assert!(
            !provider
                .request_params(&request)
                .contains_key("response_format")
        );
    }
}

#[tokio::test]
async fn dev_parity_metadata_is_opt_in_response_only_and_available_on_parse_errors() {
    for api in [OpenAiApi::ChatCompletions, OpenAiApi::Responses] {
        let (success, malformed) = if api == OpenAiApi::ChatCompletions {
            (
                json!({
                    "id":"chatcmpl-parity",
                    "model":"returned-model-2026-11-28",
                    "service_tier":"priority",
                    "system_fingerprint":"fp-parity",
                    "model_version":"version-parity",
                    "choices":[{"finish_reason":"stop","message":{"content":"ok"}}]
                }),
                json!({
                    "model":"fallback-chat-model",
                    "service_tier":"priority",
                    "system_fingerprint":"fp-fallback",
                    "model_version":"version-fallback",
                    "choices":"malformed"
                }),
            )
        } else {
            (
                json!({
                    "id":"resp-parity",
                    "model":"returned-model-2026-11-28",
                    "service_tier":"priority",
                    "system_fingerprint":"fp-parity",
                    "model_version":"version-parity",
                    "status":"completed",
                    "output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]
                }),
                json!({
                    "model":"fallback-responses-model",
                    "service_tier":"priority",
                    "system_fingerprint":"fp-fallback",
                    "model_version":"version-fallback",
                    "status":"completed",
                    "output":"malformed"
                }),
            )
        };
        let (base, recorded) = spawn_mock_server(vec![
            MockReply::json(200, success.clone()),
            MockReply::json(200, success),
            MockReply::json(200, malformed),
        ])
        .await;
        let mut config = openai_test_config(&base);
        config.api = api;
        let provider = OpenAICompatProvider::new(config).unwrap();

        let mut flagged = ModelRequest::new("system", vec![Message::user("public")]);
        flagged
            .params
            .extra
            .insert("service_tier".into(), json!("priority"));
        flagged
            .params
            .extra
            .insert("dev_parity_metadata".into(), json!(true));
        let params = provider.request_params(&flagged);
        assert_eq!(params["service_tier"], "priority");
        assert!(!params.contains_key("dev_parity_metadata"));

        let response = provider.complete(&flagged).await;
        assert!(response.error.is_none());
        assert_eq!(
            response.served_model.as_deref(),
            Some("returned-model-2026-11-28")
        );
        let metadata = &response.raw.as_ref().unwrap()["dev_parity_metadata"];
        assert_eq!(metadata["returned_model"], "returned-model-2026-11-28");
        assert_eq!(metadata["delivered_service_tier"], "priority");
        assert_eq!(metadata["system_fingerprint"], "fp-parity");
        assert_eq!(metadata["model_version"], "version-parity");

        let default_response = provider.complete(&ModelRequest::default()).await;
        assert!(default_response.error.is_none());
        assert!(
            !default_response
                .raw
                .as_ref()
                .unwrap()
                .contains_key("dev_parity_metadata")
        );

        let malformed_response = provider.complete(&flagged).await;
        assert!(malformed_response.error.is_some());
        assert!(malformed_response.served_model.is_none());
        let fallback = &malformed_response.raw.as_ref().unwrap()["dev_parity_metadata"];
        assert_eq!(
            fallback["returned_model"],
            if api == OpenAiApi::ChatCompletions {
                "fallback-chat-model"
            } else {
                "fallback-responses-model"
            }
        );
        assert_eq!(fallback["delivered_service_tier"], "priority");
        assert_eq!(fallback["system_fingerprint"], "fp-fallback");
        assert_eq!(fallback["model_version"], "version-fallback");

        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|request| {
            !request
                .body
                .as_object()
                .unwrap()
                .contains_key("dev_parity_metadata")
        }));
        assert_eq!(requests[0].body["service_tier"], "priority");
        assert!(
            !requests[1]
                .body
                .as_object()
                .unwrap()
                .contains_key("service_tier")
        );
    }
}

#[test]
fn receipt_redaction_is_structured_preserves_public_uris_and_removes_secrets() {
    let mut config = OpenAICompatConfig::new("fixture-model");
    config.base_url_env = Some("RECEIPT_PRIVATE_URL".into());
    config.api_key_env = Some("RECEIPT_PRIVATE_KEY".into());
    config.env_override = Some(BTreeMap::from([
        (
            "RECEIPT_PRIVATE_URL".into(),
            "https://private.cpa.invalid/v1".into(),
        ),
        ("RECEIPT_PRIVATE_KEY".into(), "private-wire-key-001".into()),
    ]));
    let provider = OpenAICompatProvider::new(config).unwrap();
    let original = json!({
        "text":"Read https://forge.synthetic.invalid/modules/active?tenant=blue&mode=delta, then continue.",
        "escaped":"URL literal https:\\/\\/forge.synthetic.invalid/api/v1?q=a,b).",
        "endpoint_note":"private route https://private.cpa.invalid/v1, do not disclose",
        "escaped_private_route":"route https:\\/\\/private.cpa.invalid\\/v1, do not disclose",
        "configured_secret":"private-wire-key-001",
        "unconfigured_api_key":{"api_key":"Q4r8m2V9k1T6s3N7p5L0c8D2w4A9g6H1"},
        "authorization":"Bearer super-long-secret-value-987654321",
        "headers":{"Authorization":"opaque-short-secret","x-auth-token":"synthetic-header-secret"},
        // A schemeless header value is redacted only when it is an opaque credential; header
        // prose such as "Authorization: opaque-short-value" stays (see header_prose below).
        "header_line":"Authorization: 9f8e7d6c5b4a39281706f5e4d3c2b1a0",
        "header_prose":"The authorization: quarry-worker-2's standing business read",
        "credential_url":"https://alice:passphrase@public.synthetic.invalid/profile",
        "escaped_credential_url":"https:\\/\\/bob:passphrase@public.synthetic.invalid/profile",
        "query_secret":"https://public.synthetic.invalid/path?access_token=long-secret-value-987654321&view=summary",
        "private_ip_url":"Connect to http://192.168.1.17:8080/admin, then stop.",
        "loopback_url":"http://127.0.0.1:8123/private?mode=local",
        "module_url":"https://forge.synthetic.invalid/connectors/1"
    });

    let safe = provider.redact_receipt_value(&original);
    let serialized = serde_json::to_string(&safe).unwrap();
    let reparsed: Value = serde_json::from_str(&serialized).unwrap();
    assert_eq!(reparsed, safe);
    assert_eq!(safe["text"], original["text"]);
    assert_eq!(safe["escaped"], original["escaped"]);
    assert_eq!(safe["module_url"], original["module_url"]);
    assert!(
        safe["endpoint_note"]
            .as_str()
            .unwrap()
            .contains("<redacted>")
    );
    assert!(!serialized.contains("private.cpa.invalid"));
    assert!(!serialized.contains("private-wire-key-001"));
    assert!(!serialized.contains("Q4r8m2V9k1T6s3N7p5L0c8D2w4A9g6H1"));
    assert_eq!(safe["unconfigured_api_key"]["api_key"], "<redacted>");
    assert!(
        safe["escaped_private_route"]
            .as_str()
            .unwrap()
            .contains("<redacted>")
    );
    assert!(
        safe["authorization"]
            .as_str()
            .unwrap()
            .contains("<redacted>")
    );
    assert_eq!(safe["headers"]["Authorization"], "<redacted>");
    assert_eq!(safe["headers"]["x-auth-token"], "<redacted>");
    assert!(
        safe["header_line"]
            .as_str()
            .unwrap()
            .contains("Authorization: <redacted>")
    );
    assert!(!serialized.contains("9f8e7d6c5b4a39281706f5e4d3c2b1a0"));
    assert_eq!(safe["header_prose"], original["header_prose"]);
    assert!(
        safe["credential_url"]
            .as_str()
            .unwrap()
            .contains("<redacted>@")
    );
    assert!(
        safe["escaped_credential_url"]
            .as_str()
            .unwrap()
            .contains("<redacted>@")
    );
    assert!(
        safe["query_secret"]
            .as_str()
            .unwrap()
            .contains("access_token=<redacted>")
    );
    assert!(
        safe["query_secret"]
            .as_str()
            .unwrap()
            .contains("view=summary")
    );
    assert!(
        safe["private_ip_url"]
            .as_str()
            .unwrap()
            .contains("internal-host-redacted.invalid")
    );
    assert!(
        safe["loopback_url"]
            .as_str()
            .unwrap()
            .contains("internal-host-redacted.invalid")
    );
    assert!(!serialized.contains("192.168.1.17"));
    assert!(!serialized.contains("127.0.0.1"));
}

#[derive(Clone)]
struct MockReply {
    status: u16,
    content_type: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl MockReply {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            content_type: "application/json".to_string(),
            headers: Vec::new(),
            body: body.to_string(),
        }
    }

    fn raw(status: u16, content_type: &str, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: content_type.to_string(),
            headers: Vec::new(),
            body: body.into(),
        }
    }
}

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

async fn spawn_mock_server(
    replies: Vec<MockReply>,
) -> (String, Arc<Mutex<Vec<RecordedHttpRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let q_clone = Arc::clone(&queue);
    let rec_clone = Arc::clone(&recorded);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let q = Arc::clone(&q_clone);
            let rec = Arc::clone(&rec_clone);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_length = 0usize;

                loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr_str.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && buf.len() >= he + content_length
                    {
                        break;
                    }
                }

                let he = header_end.unwrap_or(buf.len());
                let hdr_str = String::from_utf8_lossy(&buf[..he]);
                let first_line = hdr_str.lines().next().unwrap_or("");
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut hdrs = BTreeMap::new();
                for line in hdr_str.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        hdrs.insert(k.trim().to_lowercase(), v.trim().to_string());
                    }
                }
                let body_bytes = &buf[he..buf.len().min(he + content_length)];
                let body_val = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);
                rec.lock().unwrap().push(RecordedHttpRequest {
                    path,
                    headers: hdrs,
                    body: body_val,
                });

                let reply = q.lock().unwrap().pop_front().unwrap_or_else(|| {
                    MockReply::json(500, json!({"error": {"message": "exhausted"}}))
                });

                let mut resp_text = format!(
                    "HTTP/1.1 {} OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.content_type,
                    reply.body.len()
                );
                for (k, v) in reply.headers {
                    resp_text.push_str(&format!("{k}: {v}\r\n"));
                }
                resp_text.push_str("\r\n");
                let _ = socket.write_all(resp_text.as_bytes()).await;
                let _ = socket.write_all(reply.body.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    (format!("http://{addr}"), recorded)
}

async fn spawn_truncated_http_body_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut chunk = [0u8; 2048];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                request.extend_from_slice(&chunk[..n]);
            }
            let _ = socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 50\r\nConnection: close\r\n\r\n{\"id\":\"truncated\"}",
                )
                .await;
            let _ = socket.shutdown().await;
        }
    });
    format!("http://{addr}")
}

fn openai_test_config(base: &str) -> OpenAICompatConfig {
    let mut config = OpenAICompatConfig::new("responses-fixture");
    config.api = OpenAiApi::Responses;
    config.base_url_env = Some("WIRE_TEST_URL".into());
    config.api_key_env = Some("WIRE_TEST_KEY".into());
    config.retry_base_delay_s = 0.0;
    config.timeout_s = 2.0;
    config.env_override = Some(BTreeMap::from([
        ("WIRE_TEST_URL".into(), format!("{base}/v1")),
        ("WIRE_TEST_KEY".into(), "private-wire-key-001".into()),
    ]));
    config
}

#[tokio::test]
async fn openai_wire_hook_records_exact_safe_body_before_parse_and_quarantines_credentials() {
    let original = r#"{"id":"resp_wire","model":"responses-fixture-2026-11-28","status":"completed","version":"wire-v1","output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]}],"usage":{"input_tokens":45,"output_tokens":5,"total_tokens":121,"input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":71}}}"#;
    let synthetic_body = r#"{"id":"resp_synthetic","model":"responses-fixture","status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"Synthetic config references api_key, password, and client_secret fields."}]}],"usage":{},"config":{"api_key":"fixture-key","password":"synthetic-password","client_secret":"example-secret"}}"#;
    let configured_credential_body = r#"{"id":"resp_private","model":"responses-fixture","status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]}],"usage":{},"debug":{"api_key":"private-wire-key-001"}}"#;
    let header_credential_body = r#"{"id":"resp_header_secret","model":"responses-fixture","status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]}],"usage":{},"headers":{"Authorization":"opaque-short-secret"}}"#;
    let unicode_escaped_secret_body = r#"{"id":"resp_escaped_secret","model":"responses-fixture","status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"echo \u0070rivate-wire-key-001 end"}]}],"usage":{}}"#;
    let escaped_header_uri_body = r#"{"id":"resp_escaped_header_uri","model":"responses-fixture","status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"Authorization: Bearer synthetic-private-token-12345, route https:\\/\\/alice:passphrase@forge.synthetic.invalid/admin?q=a,b). Private route http://192.168.1.17:8080/control."}]}],"usage":{}}"#;
    let malformed = "{\"id\":";
    let malformed_credential = r#"{"api_key":"opaque-short-secret""#;
    let (base, recorded) = spawn_mock_server(vec![
        MockReply::raw(200, "application/json", original),
        MockReply::raw(200, "application/json", synthetic_body),
        MockReply::raw(200, "application/json", configured_credential_body),
        MockReply::raw(200, "application/json", header_credential_body),
        MockReply::raw(200, "application/json", unicode_escaped_secret_body),
        MockReply::raw(200, "application/json", escaped_header_uri_body),
        MockReply::raw(200, "application/json", malformed),
        MockReply::raw(200, "application/json", malformed_credential),
    ])
    .await;
    let mut config = openai_test_config(&base);
    config.user_agent = Some("identitybench-dev/6".into());
    config.accept = Some("application/json".into());
    let provider = OpenAICompatProvider::new(config).unwrap();
    let request = ModelRequest::new("system", vec![Message::user("public request")]);

    let mut receipts = Vec::new();
    let response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(response.error.is_none());
    assert_eq!(response.raw.as_ref().unwrap()["id"], "resp_wire");
    assert_eq!(
        response.served_model.as_deref(),
        Some("responses-fixture-2026-11-28")
    );
    assert_eq!(
        response.raw.as_ref().unwrap()["raw_usage"]["output_tokens_details"]["reasoning_tokens"],
        71
    );
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].http_status, Some(200));
    assert_eq!(receipts[0].response_body.as_deref(), Some(original));
    assert!(!receipts[0].body_redacted);
    assert!(!receipts[0].body_quarantined);
    assert_eq!(receipts[0].original_body_bytes, Some(original.len()));
    assert_eq!(receipts[0].attempt, 1);

    let synthetic_response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(synthetic_response.error.is_none());
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[1].response_body.as_deref(), Some(synthetic_body));
    assert!(!receipts[1].body_redacted);
    assert!(!receipts[1].body_quarantined);

    let private_response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(private_response.error.is_none());
    assert_eq!(receipts.len(), 3);
    assert!(receipts[2].response_body.is_some());
    assert!(receipts[2].body_redacted);
    assert!(!receipts[2].body_quarantined);
    assert_eq!(
        receipts[2].original_body_bytes,
        Some(configured_credential_body.len())
    );
    assert!(
        !serde_json::to_string(&receipts[2])
            .unwrap()
            .contains("private-wire-key-001")
    );

    let header_response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(header_response.error.is_none());
    assert_eq!(receipts.len(), 4);
    assert!(receipts[3].response_body.is_none());
    assert!(receipts[3].body_quarantined);
    assert_eq!(
        receipts[3].error_class.as_deref(),
        Some("credential_field_quarantined")
    );
    assert!(
        !serde_json::to_string(&receipts[3])
            .unwrap()
            .contains("opaque-short-secret")
    );

    for (index, original) in [unicode_escaped_secret_body, escaped_header_uri_body]
        .into_iter()
        .enumerate()
    {
        let response = provider
            .complete_with_wire_hook(&request, |receipt| {
                receipts.push(receipt.clone());
                Ok::<(), ()>(())
            })
            .await
            .unwrap();
        assert!(response.error.is_none());
        let receipt = &receipts[4 + index];
        assert!(receipt.body_redacted);
        assert!(!receipt.body_quarantined);
        let safe_body = receipt.response_body.as_deref().unwrap();
        let safe_json: Value = serde_json::from_str(safe_body).unwrap();
        assert_eq!(serde_json::to_string(&safe_json).unwrap(), safe_body);
        assert!(!safe_body.contains("private-wire-key-001"));
        if index == 0 {
            assert!(safe_body.contains("echo <redacted> end"));
        } else {
            let text = safe_json["output"][0]["content"][0]["text"]
                .as_str()
                .unwrap();
            assert!(text.contains("Authorization: <redacted>"));
            assert!(text.contains("<redacted>@forge.synthetic.invalid/admin?q=a,b)."));
            assert!(text.contains("internal-host-redacted.invalid:8080/control."));
            assert!(!text.contains("synthetic-private-token-12345"));
            assert!(!text.contains("alice:passphrase"));
            assert!(!text.contains("192.168.1.17"));
        }
        assert_eq!(receipt.original_body_bytes, Some(original.len()));
    }

    let malformed_response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(malformed_response.error.is_some());
    assert_eq!(receipts.len(), 7);
    assert_eq!(receipts[6].response_body.as_deref(), Some(malformed));
    let malformed_credential_response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(malformed_credential_response.error.is_some());
    assert_eq!(receipts.len(), 8);
    assert!(receipts[7].response_body.is_none());
    assert!(receipts[7].body_quarantined);
    assert_eq!(
        receipts[7].error_class.as_deref(),
        Some("malformed_credential_response_quarantined")
    );
    assert!(
        !serde_json::to_string(&receipts[7])
            .unwrap()
            .contains("opaque-short-secret")
    );
    let requests = recorded.lock().unwrap();
    assert_eq!(requests.len(), 8);
    assert_eq!(requests[0].path, "/v1/responses");
    assert_eq!(requests[0].headers["user-agent"], "identitybench-dev/6");
    assert_eq!(requests[0].headers["accept"], "application/json");
    assert_eq!(
        requests[0].headers["authorization"],
        "Bearer private-wire-key-001"
    );
}

#[tokio::test]
async fn openai_wire_hook_records_response_framing_and_connection_failures() {
    let base = spawn_truncated_http_body_server().await;
    let provider = OpenAICompatProvider::new(openai_test_config(&base)).unwrap();
    let request = ModelRequest::default();
    let mut receipts = Vec::new();
    let response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(response.error.is_some());
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].http_status, Some(200));
    assert_eq!(
        receipts[0].error_class.as_deref(),
        Some("response_body_read_failed")
    );
    assert_eq!(
        receipts[0].response_body.as_deref(),
        Some("{\"id\":\"truncated\"}")
    );
    assert_eq!(
        receipts[0].original_body_bytes,
        Some("{\"id\":\"truncated\"}".len())
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let provider =
        OpenAICompatProvider::new(openai_test_config(&format!("http://{addr}"))).unwrap();
    let response = provider
        .complete_with_wire_hook(&request, |receipt| {
            receipts.push(receipt.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(response.error.is_some());
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[1].http_status, None);
    assert_eq!(receipts[1].error_class.as_deref(), Some("connection_error"));
    assert!(receipts[1].response_body.is_none());
}

#[test]
fn endpoint_helpers_and_temperature_tables() {
    assert!(is_vendor_endpoint(Some(DEFAULT_BASE_URL)));
    assert!(!is_vendor_endpoint(Some("http://127.0.0.1:8000/v1")));
    assert!(!openai_accepts_temperature("gpt-5"));
    assert!(!openai_accepts_temperature("ft:o3-mini"));
    assert!(openai_accepts_temperature("gpt-50"));
    assert!(openai_accepts_temperature("o1x"));

    assert_eq!(default_api_key_env(None).as_deref(), Some("OPENAI_API_KEY"));
    assert_eq!(
        default_api_key_env(Some("OPENROUTER_BASE_URL")).as_deref(),
        Some("OPENROUTER_API_KEY")
    );
    assert_eq!(default_api_key_env(Some("ANTHROPIC_BASE_URL")), None);

    assert!(!anthropic_accepts_temperature("claude-opus-5-5"));
    assert!(!anthropic_accepts_temperature(
        "us.anthropic.claude-opus-4-8-v1"
    ));
    assert!(anthropic_accepts_temperature("claude-haiku-4-5"));

    assert!(headers_problem(&json!({"Authorization": "Bearer k"})).is_some());
    assert!(headers_problem(&json!({"x-opencode-session": "id"})).is_none());
    for name in [
        "x-refresh-token",
        "x-client-secret",
        "x-clientPassword",
        "x-authToken",
        "x-identity-auth",
        "x-api-key",
    ] {
        assert!(
            headers_problem(&json!({name: "opaque-test-marker"})).is_some(),
            "{name}"
        );
    }
    for value in [
        "Bearer opaque-test-marker",
        "Basic opaque-test-marker",
        "OAuth opaque-test-marker",
    ] {
        let problem = headers_problem(&json!({"x-opencode-session": value}));
        assert!(problem.is_some(), "{value}");
        assert!(!problem.unwrap().contains("opaque-test-marker"));
    }
    assert!(headers_problem(&json!({"openai-organization": "research"})).is_none());
    assert!(headers_problem(&json!({"x-api-version": "2024-01"})).is_none());
    assert!(headers_problem(&json!({"x-key-id": "public-key-2"})).is_none());
    assert!(headers_problem(&json!({"x-api-key-id": "public-key-2"})).is_none());
    assert!(provider_routing_problem(&json!({"allow_fallbacks": "false"})).is_some());
    assert!(
        provider_routing_problem(&json!({"order": ["Baidu"], "allow_fallbacks": false})).is_none()
    );
}

#[tokio::test]
async fn openai_chat_completions_byok_cost_routing_headers_and_usage() {
    let ok_reply = MockReply::json(
        200,
        json!({
            "id": "chatcmpl_1",
            "model": "deepseek/deepseek-v4",
            "provider": "Baidu",
            "system_fingerprint": "fp_1",
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 40,
                "prompt_tokens_details": {"cached_tokens": 20},
                "completion_tokens_details": {"reasoning_tokens": 10},
                "cost": 0.0001,
                "is_byok": true,
                "cost_details": {"upstream_inference_cost": 0.002}
            },
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": "{\"decision\":\"DENY\"}",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "get_identity", "arguments": "{bad-json"}
                    }]
                }
            }]
        }),
    );

    let (base, recorded) = spawn_mock_server(vec![ok_reply]).await;
    let env = BTreeMap::from([
        ("OPENROUTER_BASE_URL".to_string(), format!("{base}/v1")),
        (
            "OPENROUTER_API_KEY".to_string(),
            "or-secret-key-9999".to_string(),
        ),
        (
            "OPENAI_API_KEY".to_string(),
            "sk-should-never-be-sent".to_string(),
        ),
    ]);
    let mut cfg = OpenAICompatConfig::new("deepseek/deepseek-v4");
    cfg.base_url_env = Some("OPENROUTER_BASE_URL".to_string());
    cfg.headers = Some(BTreeMap::from([(
        "x-opencode-session".to_string(),
        "ib".to_string(),
    )]));
    cfg.provider_routing = Some(
        json!({"order": ["Baidu"], "allow_fallbacks": false})
            .as_object()
            .unwrap()
            .clone(),
    );
    cfg.max_tokens_param = MaxTokensParam::MaxTokens;
    cfg.retry_base_delay_s = 0.0;
    cfg.env_override = Some(env);

    let p = OpenAICompatProvider::new(cfg).unwrap();
    let mut req = ModelRequest::new("SYS", vec![Message::user("Decide.")]);
    req.params.temperature = Some(0.2);
    req.params.effort = Some("low".to_string());

    let resp = p.complete(&req).await;
    assert!(resp.ok());
    assert_eq!(resp.usage.input_tokens, 100);
    assert_eq!(resp.usage.cache_read_tokens, 20);
    assert_eq!(resp.usage.output_tokens, 40);
    assert_eq!(resp.usage.reasoning_tokens, 10);
    assert!((resp.reported_cost_usd.unwrap() - 0.0021).abs() < 1e-12);
    assert_eq!(resp.text.as_deref(), Some("{\"decision\":\"DENY\"}"));
    assert_eq!(
        resp.tool_calls[0].arguments,
        json!({UNPARSED_ARGUMENTS_KEY: "{bad-json"})
            .as_object()
            .unwrap()
            .clone()
    );
    let raw = resp.raw.as_ref().unwrap();
    assert_eq!(raw["upstream_provider"], json!("Baidu"));
    assert_eq!(raw["is_byok"], json!(true));
    assert_eq!(raw["system_fingerprint"], json!("fp_1"));

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].path, "/v1/chat/completions");
    assert_eq!(
        reqs[0].headers["authorization"],
        "Bearer or-secret-key-9999"
    );
    assert_eq!(reqs[0].headers["x-opencode-session"], "ib");
    assert_eq!(reqs[0].body["provider"]["order"], json!(["Baidu"]));
    assert_eq!(reqs[0].body["max_tokens"], json!(4096));
}

#[tokio::test]
async fn openai_rate_limit_without_explicit_no_response_proof_is_not_retried() {
    let mut rate_limited = MockReply::json(
        429,
        json!({"error": {"code": "rate_limit_exceeded", "message": "slow down"}}),
    );
    rate_limited
        .headers
        .push(("x-request-id".to_string(), "req_429".to_string()));
    let success = MockReply::json(
        200,
        json!({
            "id":"chatcmpl_1",
            "model":"test-model",
            "choices":[{"message":{"role":"assistant","content":"done"},"finish_reason":"stop"}]
        }),
    );
    let (base, recorded) = spawn_mock_server(vec![rate_limited, success]).await;
    let mut config = OpenAICompatConfig::new("test-model");
    config.base_url_env = Some("OPENAI_TEST_URL".to_string());
    config.api_key_env = Some("OPENAI_TEST_KEY".to_string());
    config.retry_base_delay_s = 0.0;
    config.env_override = Some(BTreeMap::from([
        ("OPENAI_TEST_URL".to_string(), format!("{base}/v1")),
        ("OPENAI_TEST_KEY".to_string(), "test-key".to_string()),
    ]));

    let provider = OpenAICompatProvider::new(config).unwrap();
    let response = provider.complete(&ModelRequest::default()).await;
    assert!(response.error.is_some());
    let raw = response.raw.as_ref().unwrap();
    assert_eq!(raw["http_status"], json!(429));
    assert!(!raw.contains_key("proven_unanswered"));
    assert_eq!(recorded.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn anthropic_rate_limit_without_explicit_no_response_proof_is_not_retried() {
    let mut rate_limited = MockReply::json(
        429,
        json!({"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}),
    );
    rate_limited
        .headers
        .push(("request-id".to_string(), "req_429".to_string()));
    let success = MockReply::json(
        200,
        json!({
            "id":"msg_1",
            "type":"message",
            "role":"assistant",
            "model":"test-model",
            "stop_reason":"end_turn",
            "content":[{"type":"text","text":"done"}],
            "usage":{"input_tokens":1,"output_tokens":1}
        }),
    );
    let (base, recorded) = spawn_mock_server(vec![rate_limited, success]).await;
    let mut config = AnthropicConfig::new("test-model");
    config.base_url_env = Some("ANTHROPIC_TEST_URL".into());
    config.api_key_env = Some("ANTHROPIC_TEST_KEY".into());
    config.retry_base_delay_s = 0.0;
    config.env_override = Some(BTreeMap::from([
        ("ANTHROPIC_TEST_URL".into(), base),
        ("ANTHROPIC_TEST_KEY".into(), "test-key".into()),
    ]));

    let provider = AnthropicProvider::new(config).unwrap();
    let response = provider.complete(&ModelRequest::default()).await;
    assert!(response.error.is_some());
    assert!(
        response
            .error
            .as_deref()
            .unwrap()
            .contains("RateLimitError 429")
    );
    let raw = response.raw.as_ref().unwrap();
    assert!(!raw.contains_key("proven_unanswered"));
    assert_eq!(recorded.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn openai_responses_api_malformed_body_and_redacted_errors() {
    let ok_resp = MockReply::json(
        200,
        json!({
            "id": "resp_1",
            "model": "responses-model",
            "status": "completed",
            "output": [
                {"type": "reasoning", "summary": []},
                {"type": "message", "content": [{"type": "output_text", "text": "{\"decision\":\"APPROVE\"}"}]},
                {"type": "function_call", "call_id": "fc_1", "name": "get_identity", "arguments": "{\"id\":\"U1\"}"}
            ],
            "usage": {
                "input_tokens": 1000,
                "output_tokens": 300,
                "input_tokens_details": {"cached_tokens": 600},
                "output_tokens_details": {"reasoning_tokens": 200}
            }
        }),
    );
    let truncated_json = MockReply::raw(200, "application/json", "{\"id\":");
    let mut bad_req = MockReply::json(
        400,
        json!({"error": {"code": "BadCode", "message": "failed with my-secret-token-123 at https://secret-gw.invalid/v1"}}),
    );
    bad_req.headers.push((
        "x-request-id".to_string(),
        "req-my-secret-token-123".to_string(),
    ));

    let (base, recorded) = spawn_mock_server(vec![ok_resp, truncated_json, bad_req]).await;
    let env = BTreeMap::from([
        ("GW_URL".to_string(), format!("{base}/v1")),
        ("GW_KEY".to_string(), "my-secret-token-123".to_string()),
    ]);
    let mut cfg = OpenAICompatConfig::new("responses-model");
    cfg.base_url_env = Some("GW_URL".to_string());
    cfg.api_key_env = Some("GW_KEY".to_string());
    cfg.api = OpenAiApi::Responses;
    cfg.max_retries = 0;
    cfg.env_override = Some(env);

    let p = OpenAICompatProvider::new(cfg).unwrap();
    let req = ModelRequest::new("POLICY", vec![Message::user("Decide.")]);
    let r1 = p.complete(&req).await;
    assert!(r1.ok());
    assert_eq!(r1.stop_reason.as_deref(), Some("tool_calls"));
    assert_eq!(r1.usage.input_tokens, 400);
    assert_eq!(r1.usage.cache_read_tokens, 600);
    assert_eq!(r1.usage.reasoning_tokens, 200);
    assert_eq!(recorded.lock().unwrap()[0].path, "/v1/responses");
    assert_eq!(recorded.lock().unwrap()[0].body["store"], json!(false));

    let r2 = p.complete(&req).await;
    assert!(
        r2.error
            .as_deref()
            .unwrap()
            .contains("unparseable response body")
    );

    let r3 = p.complete(&req).await;
    let err3 = r3.error.as_deref().unwrap();
    assert!(!err3.contains("my-secret-token-123"));
    assert_eq!(r3.raw.as_ref().unwrap()["http_status"], json!(400));
    assert_eq!(r3.raw.as_ref().unwrap()["error_code"], json!("BadCode"));
    assert!(
        !r3.raw.as_ref().unwrap()["request_id"]
            .as_str()
            .unwrap()
            .contains("my-secret-token-123")
    );
}

#[tokio::test]
async fn anthropic_messages_tool_use_detection_sse_stream_and_isolation() {
    let first_msg = MockReply::json(
        200,
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-opus-5-5",
            "stop_reason": "tool_use",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "sig-abc"},
                {"type": "tool_use", "id": "toolu_9", "name": "get_identity", "input": {"id": "U9"}}
            ],
            "usage": {"input_tokens": 12, "output_tokens": 40, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 200, "output_tokens_details": {"thinking_tokens": 25}}
        }),
    );
    let sse_stream = MockReply::raw(
        200,
        "text/event-stream",
        concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":50,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"{\\\"decision\\\":\\\"DENY\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        ),
    );

    let (base, recorded) = spawn_mock_server(vec![first_msg, sse_stream]).await;
    let env = BTreeMap::from([
        ("LOCAL_ANTHROPIC_URL".to_string(), base),
        (
            "ANTHROPIC_API_KEY".to_string(),
            "sk-ant-real-never-sent".to_string(),
        ),
    ]);
    let mut cfg = AnthropicConfig::new("claude-opus-5-5");
    cfg.base_url_env = Some("LOCAL_ANTHROPIC_URL".to_string());
    cfg.max_retries = 0;
    cfg.env_override = Some(env);

    let p = AnthropicProvider::new(cfg).unwrap();
    assert_eq!(p.kind(), "anthropic_compatible");
    let mut req1 = ModelRequest::new("POLICY", vec![Message::user("Decide.")]);
    req1.params.temperature = Some(0.0); // dropped for claude-opus-5-5!

    let r1 = p.complete(&req1).await;
    assert!(r1.ok());
    assert_eq!(
        r1.tool_calls,
        vec![ToolCall {
            id: "toolu_9".to_string(),
            name: "get_identity".to_string(),
            arguments: json!({"id": "U9"}).as_object().unwrap().clone(),
        }]
    );
    assert_eq!(
        r1.raw.as_ref().unwrap()["ignored_params"],
        json!(["temperature"])
    );
    assert!(r1.raw.as_ref().unwrap().contains_key(ASSISTANT_CONTENT_KEY));

    // Follow-up request uses SSE (>16k tokens)
    let mut req2 = ModelRequest::new("POLICY", vec![Message::user("Decide.")]);
    req2.params.max_output_tokens = 20_000;

    let r2 = p.complete(&req2).await;
    assert!(r2.ok());
    assert_eq!(r2.text.as_deref(), Some("{\"decision\":\"DENY\"}"));

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    // Must send placeholder key, never ANTHROPIC_API_KEY!
    assert_eq!(reqs[0].headers["x-api-key"], "not-set");
    assert_eq!(reqs[0].path, "/v1/messages");
    assert!(reqs[0].body.get("temperature").is_none());
    assert_eq!(reqs[1].body["stream"], json!(true));
}

#[test]
fn provider_routing_is_sent_verbatim_and_bound_into_endpoint_identity() {
    let make = |routing: Option<Value>| {
        let mut cfg = OpenAICompatConfig::new("deepseek/deepseek-v4");
        cfg.base_url_env = Some("OPENROUTER_BASE_URL".to_string());
        cfg.env_override = Some(BTreeMap::from([(
            "OPENROUTER_BASE_URL".to_string(),
            "https://openrouter.ai/api/v1".to_string(),
        )]));
        cfg.provider_routing = routing.map(|r| r.as_object().unwrap().clone());
        OpenAICompatProvider::new(cfg).unwrap()
    };
    // Members deliberately out of sorted order: the body keeps the configured object verbatim.
    let pinned = json!({"order": ["deepinfra"], "allow_fallbacks": false});
    let reordered = json!({"allow_fallbacks": false, "order": ["deepinfra"]});
    let other = json!({"order": ["together"], "allow_fallbacks": false});
    let req = ModelRequest::new("SYS", vec![Message::user("x")]);

    let unpinned = make(None);
    assert!(unpinned.request_params(&req).get("provider").is_none());
    let p = make(Some(pinned.clone()));
    let body = p.request_params(&req);
    assert_eq!(body["provider"], pinned);
    assert_eq!(
        serde_json::to_string(&body["provider"]).unwrap(),
        r#"{"order":["deepinfra"],"allow_fallbacks":false}"#
    );

    // Upstream routing is part of the transport identity; member order is not.
    assert_ne!(p.endpoint_identity(), unpinned.endpoint_identity());
    assert_ne!(p.endpoint_identity(), make(Some(other)).endpoint_identity());
    assert_eq!(
        p.endpoint_identity(),
        make(Some(reordered)).endpoint_identity()
    );
}

#[tokio::test]
async fn neutral_probe_witness_is_opt_in_and_quarantine_stays_intact() {
    let body=json!({"id":"fixture-neutral-id","model":"responses-fixture","status":"completed","prompt_cache_key":"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ","output":[{"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"neutral-challenge","annotations":[]}]}],"tools":[],"usage":{}}).to_string();
    let (base, _) = spawn_mock_server(vec![
        MockReply::raw(200, "application/json", &body),
        MockReply::raw(200, "application/json", &body),
    ])
    .await;
    let provider = OpenAICompatProvider::new(openai_test_config(&base)).unwrap();
    let request = ModelRequest::new("neutral system", vec![Message::user("neutral challenge")]);
    let mut normal = Vec::new();
    provider
        .complete_with_wire_hook(&request, |w| {
            normal.push(w.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(normal[0].body_quarantined && normal[0].body_redacted);
    assert!(normal[0].neutral_probe_witness.is_none());
    let mut neutral = Vec::new();
    let response = provider
        .complete_neutral_probe_with_wire_hook(&request, |w| {
            neutral.push(w.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert_eq!(response.text.as_deref(), Some("neutral-challenge"));
    let wire = &neutral[0];
    assert!(wire.body_quarantined && wire.body_redacted);
    assert!(wire.response_body.is_none());
    assert_eq!(
        wire.error_class.as_deref(),
        Some("credential_field_quarantined")
    );
    let witness = wire.neutral_probe_witness.as_ref().unwrap();
    assert_eq!(
        Some(witness.original_body_sha256.clone()),
        wire.original_body_sha256
    );
    assert_eq!(Some(witness.original_body_bytes), wire.original_body_bytes);
    assert_eq!(
        witness.output_text_sha256,
        ib_core::hashing::sha256_hex(b"neutral-challenge")
    );
    assert_eq!(
        witness.effective_request_sha256,
        ib_core::hashing::sha256_hex(
            serde_json::to_vec(&Value::Object(provider.request_params(&request))).unwrap()
        )
    );
    let encoded = serde_json::to_string(wire).unwrap();
    assert!(!encoded.contains("0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"));
}

#[tokio::test]
async fn neutral_probe_rejection_exposes_only_fixed_stage_code() {
    let body=json!({"id":"fixture-neutral-id","model":"different-fixture-model","status":"completed","new_public_metadata":{"revision":"fixture"},"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"responses-fixture"}]}]}).to_string();
    let (base, _) = spawn_mock_server(vec![MockReply::raw(200, "application/json", &body)]).await;
    let provider = OpenAICompatProvider::new(openai_test_config(&base)).unwrap();
    let request = ModelRequest::new("neutral system", vec![Message::user("neutral challenge")]);
    let mut wires = Vec::new();
    provider
        .complete_neutral_probe_with_wire_hook(&request, |wire| {
            wires.push(wire.clone());
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    assert!(wires[0].neutral_probe_witness.is_none());
    assert_eq!(
        wires[0].neutral_probe_rejection.as_deref(),
        Some("returned_alias_rejected")
    );
}

#[tokio::test]
async fn provisional_responses_stream_records_one_completion_and_rejects_ambiguous_streams() {
    let response = json!({"id":"resp_sse_1","model":"responses-fixture","status":"completed","output":[{"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"synthetic","annotations":[]}]}],"usage":{"input_tokens":100,"output_tokens":10,"total_tokens":110}});
    let event = format!(
        "event: response.completed\ndata: {}\n\n",
        json!({"type":"response.completed","response":response})
    );
    let valid = format!("{event}data: [DONE]\n\n");
    let duplicate = format!("{event}{event}data: [DONE]\n\n");
    let mut unmeasured = response.clone();
    unmeasured["usage"] = json!({});
    let unmeasured = format!(
        "event: response.completed\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"type":"response.completed","response":unmeasured})
    );
    let mut continued = response;
    continued["continuation_token"] = json!("opaque");
    let continued = format!(
        "event: response.completed\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"type":"response.completed","response":continued})
    );
    let (base, recorded) = spawn_mock_server(vec![
        MockReply::raw(200, "text/event-stream", valid),
        MockReply::raw(200, "text/event-stream", event),
        MockReply::raw(200, "text/event-stream", duplicate),
        MockReply::raw(200, "text/event-stream", unmeasured),
        MockReply::raw(200, "text/event-stream", continued),
    ])
    .await;
    let mut config = openai_test_config(&base);
    config.stream_responses = true;
    let provider = OpenAICompatProvider::new(config).unwrap();
    let mut request = ModelRequest::new("system", vec![Message::user("synthetic")]);
    request.params.max_output_tokens = 65536;
    for index in 0..5 {
        let mut receipts = Vec::new();
        let result = provider
            .complete_neutral_probe_with_wire_hook(&request, |r| {
                receipts.push(r.clone());
                Ok::<(), ()>(())
            })
            .await
            .unwrap();
        assert_eq!(receipts.len(), 1);
        assert!(receipts[0].body_quarantined);
        assert!(receipts[0].response_body.is_none());
        assert_eq!(result.error.is_none(), index == 0);
        if index == 0 {
            assert_eq!(
                result.raw.as_ref().unwrap()["raw_usage"]["input_tokens"],
                100
            );
            assert_eq!(
                result.raw.as_ref().unwrap()["raw_usage"]["output_tokens"],
                10
            );
        }
    }
    let seen = recorded.lock().unwrap();
    assert_eq!(seen.len(), 5);
    assert!(
        seen.iter()
            .all(|r| r.body["stream"] == true && r.body["max_output_tokens"] == 65536)
    );
}
