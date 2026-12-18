//! Offline prototype for an endpoint-backed audit's retained evidence.
//! It does not dispatch, register, admit, compare, or establish server isolation or vendor origin.
use super::{VENDORS, derive_system};
use crate::protocol::{
    self, RenderedRequest, Reservation, ResponseJournal, ResponseOutcome, SlotMeter, WireResponse,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// A separate prototype identity, never the process-boundary or ranked transport label.
pub const ENDPOINT_AUDIT_PROTOTYPE: &str = "audit_openai_endpoint_evidence_prototype_v1";
pub const SYNTHETIC_ENDPOINT_AUDIT_TRANSPORT: &str = super::registry::SYNTHETIC_ENDPOINT_TRANSPORT;

/// Trusted, independently registered identity. This records a vendor claim; it does not prove it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EndpointAuditRegistration {
    pub transport: String,
    pub session_id: String,
    pub vendor: String,
    pub requested_model: String,
    pub served_model: String,
    pub effort: String,
    pub fingerprint: Value,
}

/// Exact request derived by the caller from the independently reconstructed audit transcript.
#[derive(Debug, Clone)]
pub struct ExpectedAuditCall {
    pub request: RenderedRequest,
    pub reservation: Reservation,
}

/// Local evidence only. Neither this record nor its digest is a clean-room acceptance decision.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct EndpointAuditEvidence {
    pub transport: &'static str,
    pub registration_sha256: String,
    pub calls_verified: usize,
    pub server_isolation_verified: bool,
    pub vendor_origin_verified: bool,
    pub clean_room_eligible: bool,
}

/// Verify a complete ordered session ledger without inference. The caller must obtain the
/// expected registration from an independently authenticated registry, reconstruct each
/// expected request from the public audit transcript, and independently establish server
/// isolation and model provenance. The scratch directory must lie inside the caller's protected
/// audit root; the private temporary journal receives audit requests and responses.
/// This function deliberately cannot confer eligibility.
pub fn verify_endpoint_audit_ledger(
    registration: &EndpointAuditRegistration,
    recorded_registration: &EndpointAuditRegistration,
    expected: &[ExpectedAuditCall],
    rows: &[Value],
    protected_scratch: &Path,
) -> Result<EndpointAuditEvidence> {
    verify_endpoint_audit_ledger_for_protocol(
        "v1",
        registration,
        recorded_registration,
        expected,
        rows,
        protected_scratch,
    )
}

/// Verify the system instruction for the independently pinned expectations protocol.
/// The caller must authenticate this selection along with the expected registration.
/// The legacy verifier above retains the original v1 system instruction.
pub fn verify_endpoint_audit_ledger_for_protocol(
    expectations_protocol: &str,
    registration: &EndpointAuditRegistration,
    recorded_registration: &EndpointAuditRegistration,
    expected: &[ExpectedAuditCall],
    rows: &[Value],
    protected_scratch: &Path,
) -> Result<EndpointAuditEvidence> {
    ensure!(
        matches!(
            expectations_protocol,
            "v1" | "conditional-v2" | "conditional-v3"
        ),
        "unsupported endpoint audit expectations protocol"
    );
    ensure!(
        registration == recorded_registration,
        "audit session identity differs from trusted registration"
    );
    let synthetic_mediated = registration.transport == SYNTHETIC_ENDPOINT_AUDIT_TRANSPORT;
    ensure!(
        registration.transport == ENDPOINT_AUDIT_PROTOTYPE || synthetic_mediated,
        "wrong audit transport"
    );
    ensure!(
        registration.session_id.len() == 64
            && registration
                .session_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid audit session identity"
    );
    ensure!(
        VENDORS.contains(&registration.vendor.as_str()),
        "unknown auditor vendor"
    );
    let fp = &registration.fingerprint;
    ensure!(
        fp["provider"] == "openai_compatible_endpoint"
            && fp["transport_class"] == "openai_compatible_endpoint"
            && fp["transport_mode"] == "chat_nonstreaming"
            && fp["model"] == registration.requested_model
            && fp["effort"] == registration.effort
            && fp["expected_served_models"] == json!([registration.served_model])
            && fp["max_adapter_retries"] == 0
            && fp["ranked_admission"] == false
            && fp["route_sha256"].as_str().is_some_and(|s| s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        "audit endpoint registration differs from fingerprint"
    );
    if synthetic_mediated {
        ensure!(
            protocol::synthetic_audit_fingerprint(fp).is_some_and(|model| {
                registration.vendor == model.vendor
                    && registration.served_model == model.served_model
            }),
            "Synthetic endpoint tuple differs from its fixed mediated route"
        );
    }
    ensure!(
        !expected.is_empty()
            && expected.len() <= protocol::MAX_GENERATIONS
            && rows.len() == expected.len() * 5,
        "incomplete or extra audit evidence"
    );
    let temp = tempfile::tempdir_in(protected_scratch)?;
    let replay_journal = ResponseJournal::create(temp.path().join("audit-replay.jsonl"))?;
    let meter = SlotMeter::new(&registration.session_id)?;
    for (call, group) in expected.iter().zip(rows.as_chunks::<5>().0) {
        ensure!(
            group.iter().map(|r| r["event"].as_str()).eq([
                Some("reservation"),
                Some("dev_effective_request"),
                Some("provider_wire_response"),
                Some("raw_response"),
                Some("classification")
            ]),
            "duplicate, missing or out-of-order audit evidence"
        );
        ensure!(
            call.request.system == derive_system(expectations_protocol),
            "audit system instruction changed"
        );
        let reconstructed = meter.reserve(&call.request, None, &replay_journal)?;
        ensure!(
            reconstructed == call.reservation
                && group[0]["reservation"] == serde_json::to_value(&call.reservation)?
                && group[0]["request"] == serde_json::to_value(&call.request)?
                && group[1]["reservation_id"] == call.reservation.id
                && group[2]["reservation"] == serde_json::to_value(&call.reservation)?
                && group[3]["reservation"] == serde_json::to_value(&call.reservation)?
                && group[4]["reservation_id"] == call.reservation.id,
            "audit reservation or canonical request mismatch"
        );
        ensure!(
            group[2]["wire"]["response_body"]
                .as_str()
                .is_some_and(|body| body.len() <= 20 * 1024 * 1024),
            "missing or oversized audit wire body"
        );
        if synthetic_mediated {
            let observation = &group[2]["wire"]["synthetic_endpoint_observation"];
            let cert_sha = observation["tls_peer_certificate_sha256"]
                .as_str()
                .unwrap_or_default();
            ensure!(
                group[2]["wire"].get("endpoint_observation").is_none()
                    && observation["final_url_sha256"]
                        == protocol::digest(format!(
                            "{}/chat/completions",
                            protocol::SYNTHETIC_OFFICIAL_BASE
                        ))
                    && cert_sha.len() == 64
                    && cert_sha
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && matches!(
                        observation["tls_version"].as_str(),
                        Some("tls_1_2" | "tls_1_3")
                    ),
                "Synthetic response origin or TLS receipt differs"
            );
        } else {
            ensure!(
                group[2]["wire"]
                    .get("synthetic_endpoint_observation")
                    .is_none(),
                "xAI endpoint ledger contains a Synthetic receipt"
            );
        }
        let response: WireResponse = serde_json::from_value(group[3]["response"].clone())?;
        protocol::verify_endpoint_scored_evidence(
            fp,
            &call.request,
            &group[1],
            &group[2],
            &response,
        )?;
        let outcome = meter.record_response(&reconstructed, response, &replay_journal)?;
        ensure!(
            matches!(
                outcome,
                ResponseOutcome::Generation { .. } | ResponseOutcome::Terminal { .. }
            ) && group[4]["outcome"] == serde_json::to_value(&outcome)?
                && group[4]["raw_receipt_sha256"]
                    == protocol::digest(serde_json::to_vec(&group[3])?),
            "audit classification does not match retained response"
        );
        let entries = meter.entries()?;
        let entry = entries
            .iter()
            .find(|entry| entry.reservation.id == reconstructed.id)
            .ok_or_else(|| anyhow::anyhow!("missing audit meter entry"))?;
        ensure!(
            group[4]["usage"] == serde_json::to_value(&entry.usage)?,
            "audit usage differs from retained response"
        );
    }
    Ok(EndpointAuditEvidence {
        transport: if synthetic_mediated {
            SYNTHETIC_ENDPOINT_AUDIT_TRANSPORT
        } else {
            ENDPOINT_AUDIT_PROTOTYPE
        },
        registration_sha256: protocol::digest(serde_json::to_vec(registration)?),
        calls_verified: expected.len(),
        server_isolation_verified: false,
        vendor_origin_verified: false,
        clean_room_eligible: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CpaDevAdapter, DevModelConfig, FinishReason, Transcript, UsageCounters};
    use ib_providers::base::{GenerationParams, Message, ModelRequest};
    use ib_providers::openai_compat::{OpenAICompatConfig, OpenAICompatProvider};
    use serde_json::json;
    use std::collections::BTreeMap;

    // A fully synthetic local wire record. No endpoint, socket or provider is called.
    fn fixture() -> (
        EndpointAuditRegistration,
        Vec<ExpectedAuditCall>,
        Vec<Value>,
    ) {
        fixture_with_system(super::super::DERIVE_SYSTEM)
    }

    fn fixture_with_system(
        system: &str,
    ) -> (
        EndpointAuditRegistration,
        Vec<ExpectedAuditCall>,
        Vec<Value>,
    ) {
        let config = DevModelConfig {
            model: "requested-fixture".into(),
            effort: "transport_default".into(),
            max_output_tokens: Some(128),
        };
        let adapter = CpaDevAdapter::from_openai_endpoint_with_served_model(
            config,
            "http://127.0.0.1/v1",
            None,
            30,
            Some("served-fixture"),
        )
        .unwrap();
        let fingerprint = adapter.fingerprint();
        let registration = EndpointAuditRegistration {
            transport: ENDPOINT_AUDIT_PROTOTYPE.into(),
            session_id: "a".repeat(64),
            vendor: "xai".into(),
            requested_model: "requested-fixture".into(),
            served_model: "served-fixture".into(),
            effort: "transport_default".into(),
            fingerprint,
        };
        let request = Transcript::new(system, "synthetic opening")
            .unwrap()
            .render()
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.jsonl");
        let journal = ResponseJournal::create(&path).unwrap();
        let meter = SlotMeter::new(&registration.session_id).unwrap();
        let reservation = meter.reserve(&request, None, &journal).unwrap();
        let payload = json!({"model":"requested-fixture","messages":[{"role":"system","content":request.system},{"role":"user","content":request.user}],"max_completion_tokens":128});
        let effective = json!({"event":"dev_effective_request","reservation_id":reservation.id,"fingerprint":registration.fingerprint,"payload_sha256":protocol::digest(serde_json::to_vec(&payload).unwrap()),"payload":payload});
        let raw_usage = json!({"prompt_tokens":10,"completion_tokens":3,"total_tokens":13});
        let body = json!({"id":"fixture-completion","model":"served-fixture","choices":[{"message":{"role":"assistant","content":"hello","tool_calls":[]},"finish_reason":"stop"}],"usage":raw_usage}).to_string();
        let wire = json!({"event":"provider_wire_response","reservation":reservation,"wire":{"attempt":1,"http_status":200,"response_body":body,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"body_redacted":false,"body_quarantined":false,"error_class":null}});
        let mut pc = OpenAICompatConfig::new("requested-fixture");
        pc.base_url_env = Some("IB_FIXTURE_URL".into());
        pc.env_override = Some(BTreeMap::from([(
            "IB_FIXTURE_URL".into(),
            "http://127.0.0.1/v1".into(),
        )]));
        let provider = OpenAICompatProvider::new(pc).unwrap();
        let req = ModelRequest {
            system: request.system.clone(),
            messages: vec![Message::user(&request.user)],
            params: GenerationParams {
                max_output_tokens: 128,
                temperature: None,
                effort: None,
                extra: Default::default(),
            },
        };
        let response = provider.parse_retained_chat_body(&body, &req).unwrap();
        let mut response = serde_json::to_value(response).unwrap();
        for field in [
            "cache_read_tokens",
            "cache_write_tokens",
            "reasoning_tokens",
        ] {
            response["usage"][field] = Value::Null;
        }
        let envelope = json!({"kind":"normalized_ib_providers_response","provider_wire_receipt_sha256":[protocol::digest(serde_json::to_vec(&wire).unwrap())],"response":response,
            "v6_usage_normalization":{"raw_input_tokens":10,"raw_output_tokens":3,"raw_total_tokens":13,"raw_reasoning_tokens":null,"inclusive_output_tokens":3,"output_semantics":"unchanged","evidence":"total=input+output"}});
        meter
            .record_response(
                &reservation,
                WireResponse::Complete {
                    completion_id: "fixture-completion".into(),
                    text: "hello".into(),
                    finish: FinishReason::End,
                    usage: UsageCounters {
                        input_tokens: Some(10),
                        output_tokens: Some(3),
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                    },
                    raw_envelope: envelope,
                    elapsed_micros: 0,
                },
                &journal,
            )
            .unwrap();
        let journal_rows: Vec<Value> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let rows = vec![
            journal_rows[0].clone(),
            effective,
            wire,
            journal_rows[1].clone(),
            journal_rows[2].clone(),
        ];
        (
            registration,
            vec![ExpectedAuditCall {
                request,
                reservation,
            }],
            rows,
        )
    }

    #[test]
    fn v3_endpoint_system_binding_accepts_the_selected_system() {
        let (registration, expected, rows) =
            fixture_with_system(super::super::derive_system("conditional-v3"));
        let replay_dir = tempfile::tempdir().unwrap();
        assert!(
            verify_endpoint_audit_ledger_for_protocol(
                "conditional-v3",
                &registration,
                &registration,
                &expected,
                &rows,
                replay_dir.path(),
            )
            .is_ok()
        );
        for selected in ["v1", "conditional-v2", "unknown"] {
            assert!(
                verify_endpoint_audit_ledger_for_protocol(
                    selected,
                    &registration,
                    &registration,
                    &expected,
                    &rows,
                    replay_dir.path(),
                )
                .is_err(),
                "{selected}"
            );
        }
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &rows,
                replay_dir.path(),
            )
            .is_err()
        );
        let (registration, expected, rows) = fixture();
        for selected in ["conditional-v3", "unknown"] {
            assert!(
                verify_endpoint_audit_ledger_for_protocol(
                    selected,
                    &registration,
                    &registration,
                    &expected,
                    &rows,
                    replay_dir.path(),
                )
                .is_err(),
                "{selected}"
            );
        }
        for selected in ["v1", "conditional-v2"] {
            assert!(
                verify_endpoint_audit_ledger_for_protocol(
                    selected,
                    &registration,
                    &registration,
                    &expected,
                    &rows,
                    replay_dir.path(),
                )
                .is_ok(),
                "{selected}"
            );
        }
    }

    #[test]
    fn endpoint_audit_replay_binds_identity_request_body_and_accounting() {
        let replay_dir = tempfile::tempdir().unwrap();
        let (registration, expected, rows) = fixture();
        let proof = verify_endpoint_audit_ledger(
            &registration,
            &registration,
            &expected,
            &rows,
            replay_dir.path(),
        )
        .unwrap();
        assert_eq!(proof.calls_verified, 1);
        assert!(
            !proof.clean_room_eligible
                && !proof.server_isolation_verified
                && !proof.vendor_origin_verified
        );
        let mut wrong_vendor = registration.clone();
        wrong_vendor.vendor = "alibaba".into();
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &wrong_vendor,
                &expected,
                &rows,
                replay_dir.path()
            )
            .is_err()
        );
        for pointer in [
            "/1/payload/messages/0/content",
            "/2/wire/response_body",
            "/3/response/usage/input_tokens",
            "/4/outcome/outcome",
            "/2/reservation/id",
        ] {
            let mut bad = Value::Array(rows.clone());
            *bad.pointer_mut(pointer).unwrap() = json!("tampered");
            assert!(
                verify_endpoint_audit_ledger(
                    &registration,
                    &registration,
                    &expected,
                    bad.as_array().unwrap(),
                    replay_dir.path()
                )
                .is_err(),
                "{pointer}"
            );
        }
        let mut duplicate = rows.clone();
        duplicate.insert(2, rows[1].clone());
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &duplicate,
                replay_dir.path()
            )
            .is_err()
        );
        let mut missing = rows.clone();
        missing.remove(2);
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &missing,
                replay_dir.path()
            )
            .is_err()
        );
        let mut rehashed_request = rows.clone();
        rehashed_request[1]["payload"]["messages"][0]["content"] = json!("altered system");
        rehashed_request[1]["payload_sha256"] = json!(protocol::digest(
            serde_json::to_vec(&rehashed_request[1]["payload"]).unwrap()
        ));
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &rehashed_request,
                replay_dir.path()
            )
            .is_err()
        );
        let mut with_tools = rows.clone();
        with_tools[1]["payload"]["tools"] = json!([{"type":"function"}]);
        with_tools[1]["payload_sha256"] = json!(protocol::digest(
            serde_json::to_vec(&with_tools[1]["payload"]).unwrap()
        ));
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &with_tools,
                replay_dir.path()
            )
            .is_err()
        );
        let mut wrong_model = rows.clone();
        let mut body: Value =
            serde_json::from_str(wrong_model[2]["wire"]["response_body"].as_str().unwrap())
                .unwrap();
        body["model"] = json!("different-served-model");
        let body = body.to_string();
        wrong_model[2]["wire"]["response_body"] = json!(body);
        wrong_model[2]["wire"]["original_body_sha256"] = json!(protocol::digest(&body));
        wrong_model[2]["wire"]["original_body_bytes"] = json!(body.len());
        wrong_model[3]["response"]["raw_envelope"]["provider_wire_receipt_sha256"][0] = json!(
            protocol::digest(serde_json::to_vec(&wrong_model[2]).unwrap())
        );
        wrong_model[4]["raw_receipt_sha256"] = json!(protocol::digest(
            serde_json::to_vec(&wrong_model[3]).unwrap()
        ));
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &wrong_model,
                replay_dir.path()
            )
            .is_err()
        );
        let mut tool_call = rows.clone();
        let mut body: Value =
            serde_json::from_str(tool_call[2]["wire"]["response_body"].as_str().unwrap()).unwrap();
        body["choices"][0]["message"]["tool_calls"] =
            json!([{"id":"fixture-call","function":{"name":"read_file","arguments":"{}"}}]);
        let body = body.to_string();
        tool_call[2]["wire"]["response_body"] = json!(body);
        tool_call[2]["wire"]["original_body_sha256"] = json!(protocol::digest(&body));
        tool_call[2]["wire"]["original_body_bytes"] = json!(body.len());
        tool_call[3]["response"]["raw_envelope"]["provider_wire_receipt_sha256"][0] =
            json!(protocol::digest(serde_json::to_vec(&tool_call[2]).unwrap()));
        tool_call[4]["raw_receipt_sha256"] =
            json!(protocol::digest(serde_json::to_vec(&tool_call[3]).unwrap()));
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &expected,
                &tool_call,
                replay_dir.path()
            )
            .is_err()
        );
        let mut replay = rows.clone();
        replay.extend(rows.clone());
        let repeated = vec![expected[0].clone(), expected[0].clone()];
        assert!(
            verify_endpoint_audit_ledger(
                &registration,
                &registration,
                &repeated,
                &replay,
                replay_dir.path()
            )
            .is_err()
        );
        let mut bad_fp = registration.clone();
        bad_fp.served_model = "other".into();
        assert!(
            verify_endpoint_audit_ledger(&bad_fp, &bad_fp, &expected, &rows, replay_dir.path())
                .is_err()
        );
    }
}
