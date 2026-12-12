//! Audit-only xAI authorization and retained-wire verification. No implicit provider route.
use super::*;
use ib_v6::audit::endpoint_evidence::{
    ENDPOINT_AUDIT_PROTOTYPE, EndpointAuditRegistration, ExpectedAuditCall,
    verify_endpoint_audit_ledger_for_protocol,
};
use ib_v6::official_endpoint_attestation::{
    AuditEndpointAuthorization, SignedAuditEndpointAuthorization,
    verify_audit_endpoint_authorization,
};

pub(super) const TRANSPORT: &str = "audit_official_endpoint_v1";
pub(super) const OFFICIAL_BASE: &str = "https://api.x.ai/v1";

fn observed_official_transport(value: &Value) -> bool {
    value["final_url_sha256"] == protocol::digest(format!("{OFFICIAL_BASE}/chat/completions"))
        && value["tls_peer_certificate_sha256"]
            .as_str()
            .is_some_and(|v| {
                v.len() == 64
                    && v.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        && matches!(value["tls_version"].as_str(), Some("tls_1_2" | "tls_1_3"))
}

fn observed_probe_transport(pin: &Value) -> bool {
    pin["endpoint_observations"]["classification"]
        == "operator_tool_reported_not_independently_verified"
        && pin["endpoint_observations"]["observations"]
            .as_array()
            .is_some_and(|v| v.len() == 3 && v.iter().all(observed_official_transport))
}

/// A successful result proves local wire consistency and a signed operator assertion; it
/// does not establish vendor-side isolation, account terms, or independent audit acceptance.
pub(super) fn verify_authorization(
    signed: &SignedAuditEndpointAuthorization,
    public_key: &[u8; 32],
    expected_sha256: &str,
    company: &companies::DevCompany,
    corpus: &str,
    custody_sha256: Option<&str>,
    pins: &audit::ConditionalPins,
    fingerprint: &Value,
    probe_pin: &Value,
) -> Result<()> {
    verify_audit_endpoint_authorization(signed, public_key)?;
    let p: &AuditEndpointAuthorization = &signed.payload;
    ensure!(
        protocol::digest(serde_json::to_vec(signed)?) == expected_sha256
            && p.company == company.id
            && p.company_sha256 == protocol::digest(serde_json::to_vec(company)?)
            && p.corpus == corpus
            && p.custody_record_sha256.as_deref() == custody_sha256
            && p.conditional_pins == *pins
            && p.fingerprint == *fingerprint
            && p.requested_model == fingerprint["model"]
            && fingerprint["expected_served_models"] == json!([p.served_model])
            && fingerprint["endpoint_observation"] == "xai_response_metadata_diagnostic_v1"
            && fingerprint["route_sha256"] == protocol::digest(OFFICIAL_BASE)
            && observed_probe_transport(probe_pin)
            && p.probe_pin_sha256 == protocol::digest(serde_json::to_vec(probe_pin)?)
            && probe_pin["binary_sha256"] == pins.binary_sha256
            && probe_pin["spec_sha256"] == pins.spec_sha256,
        "audit authorization does not bind the exact company, route, probe or artifacts"
    );
    Ok(())
}

pub(super) fn verify_session(
    exe: &Path,
    dir: &Path,
    session: &Value,
    requests: &[protocol::RenderedRequest],
    rows: &[Value],
) -> Result<super::EndpointVerifiedSession> {
    let signed: SignedAuditEndpointAuthorization =
        super::super::attest::read_json(&dir.join("endpoint-authorization.json"))?;
    let key_bytes = hex::decode(&signed.operator_public_key_hex)
        .map_err(|_| anyhow!("invalid operator public pin"))?;
    let key: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| anyhow!("invalid operator public pin"))?;
    verify_audit_endpoint_authorization(&signed, &key)?;
    let admission = protocol::digest(serde_json::to_vec(&signed)?);
    let payload = &signed.payload;
    ensure!(
        session["transport"] == TRANSPORT
            && session["endpoint_admission_sha256"] == admission
            && session["adapter"] == payload.fingerprint
            && session["company"] == payload.company
            && session["company_sha256"] == payload.company_sha256
            && session["corpus"] == payload.corpus
            && session["conditional_pins"] == serde_json::to_value(&payload.conditional_pins)?
            && payload.conditional_pins.system_sha256
                == protocol::digest(audit::derive_system(&payload.conditional_pins.protocol))
            && session["auditor"]["vendor"] == "xai"
            && session["auditor"]["cli"] == "xai_chat_completions"
            && session["auditor"]["model"] == payload.requested_model
            && session["auditor"]["effort"] == payload.fingerprint["effort"],
        "endpoint session differs from authorization"
    );
    let probe_dir = dir.join(
        session["probe_run_dir"]
            .as_str()
            .context("probe path missing")?,
    );
    let pin = super::super::probe_endpoint::verify_endpoint_probe(
        exe,
        &probe_dir,
        &payload.fingerprint,
        false,
    )?;
    ensure!(
        protocol::digest(serde_json::to_vec(&pin)?) == payload.probe_pin_sha256
            && session["probe_pin"] == pin
            && observed_probe_transport(&pin),
        "endpoint probe differs from authorization"
    );
    let (groups, rest) = rows.as_chunks::<5>();
    ensure!(
        rest.is_empty() && groups.len() == requests.len() && !groups.is_empty(),
        "invalid endpoint journal coverage"
    );
    let registration = EndpointAuditRegistration {
        transport: ENDPOINT_AUDIT_PROTOTYPE.into(),
        session_id: session["session"]
            .as_str()
            .context("session missing")?
            .into(),
        vendor: "xai".into(),
        requested_model: payload.requested_model.clone(),
        served_model: payload.served_model.clone(),
        effort: payload.fingerprint["effort"]
            .as_str()
            .context("effort missing")?
            .into(),
        fingerprint: payload.fingerprint.clone(),
    };
    let mut expected = Vec::new();
    for (request, group) in requests.iter().zip(groups) {
        let obs = &group[2]["wire"]["endpoint_observation"];
        ensure!(
            observed_official_transport(obs),
            "endpoint origin or TLS observation unavailable"
        );
        expected.push(ExpectedAuditCall {
            request: request.clone(),
            reservation: serde_json::from_value(group[0]["reservation"].clone())?,
        });
    }
    let proof = verify_endpoint_audit_ledger_for_protocol(
        &payload.conditional_pins.protocol,
        &registration,
        &registration,
        &expected,
        rows,
        dir,
    )?;
    Ok(super::EndpointVerifiedSession {
        admission_sha256: admission,
        served_model: payload.served_model.clone(),
        calls_verified: proof.calls_verified,
        operator_public_key_hex: signed.operator_public_key_hex,
        transport: TRANSPORT.into(),
        evidence_class: "operator_attested_official_xai_endpoint_wire_receipts".into(),
    })
}

/// Prepare the exact operator-reviewable authorization without credentials or dispatch.
#[derive(Debug, clap::Args)]
pub(super) struct PrepareArgs {
    #[arg(long)]
    pub company: String,
    #[arg(long)]
    pub model: String,
    #[arg(long)]
    pub effort: String,
    #[arg(long)]
    pub served_model: Option<String>,
    #[arg(long)]
    pub max_output_tokens: u64,
    #[arg(long, default_value_t = 1800)]
    pub timeout_s: u64,
    #[arg(long)]
    pub probe_dir: PathBuf,
    #[arg(long, requires_all=["pack_sha256", "custody", "custody_sha256"])]
    pub pack: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    pub pack_sha256: Option<String>,
    #[arg(long, requires = "pack")]
    pub custody: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    pub custody_sha256: Option<String>,
    #[arg(long, required = true)]
    pub attest_account_use: bool,
    #[arg(long, required = true)]
    pub attest_custody_and_isolation: bool,
    #[arg(long, required = true)]
    pub attest_direct_route: bool,
    #[arg(long)]
    pub out: PathBuf,
}

pub(super) fn prepare(root: &Path, exe: &Path, args: PrepareArgs) -> Result<Value> {
    ensure!(
        args.attest_account_use && args.attest_custody_and_isolation && args.attest_direct_route,
        "operator attestations required"
    );
    let pack = super::pack_arguments(
        &args.pack,
        &args.pack_sha256,
        &args.custody,
        &args.custody_sha256,
    )?;
    let (company, corpus) = match pack {
        Some((pack, pin, custody, custody_pin)) => {
            let (pack, listed) = super::audit_corpus_pack(root, pack, pin, custody, custody_pin)?;
            ensure!(
                listed.audit_session_registry_head.is_none(),
                "custody already binds a registry head"
            );
            (
                pack.companies
                    .into_iter()
                    .find(|c| c.id == args.company)
                    .context("unknown audit pack company")?,
                pin.to_owned(),
            )
        }
        None => (
            dev::find_company(&args.company)?,
            audit::DEV_CORPUS.to_owned(),
        ),
    };
    let config = protocol::DevModelConfig {
        model: args.model.clone(),
        effort: args.effort,
        max_output_tokens: Some(args.max_output_tokens),
    };
    // This placeholder only constructs a fingerprint. No client is built and no request is sent.
    let adapter = protocol::CpaDevAdapter::from_observed_official_xai_endpoint(
        config,
        OFFICIAL_BASE,
        Some("offline-authorization-placeholder".into()),
        args.timeout_s,
        args.served_model.as_deref(),
    )
    .map_err(|_| anyhow!("invalid endpoint configuration"))?;
    let fingerprint = adapter.fingerprint();
    let pin = super::super::probe_endpoint::verify_endpoint_probe(
        exe,
        &resolve(root, &args.probe_dir),
        &fingerprint,
        false,
    )?;
    ensure!(
        observed_probe_transport(&pin),
        "probe lacks observed official TLS transport"
    );
    let payload = AuditEndpointAuthorization {
        schema: "identitybench.v6.audit-endpoint-authorization.v1".into(),
        vendor: "xai".into(),
        requested_model: args.model,
        served_model: fingerprint["expected_served_models"][0]
            .as_str()
            .context("served model missing")?
            .into(),
        fingerprint,
        corpus,
        company: company.id.clone(),
        company_sha256: protocol::digest(serde_json::to_vec(&company)?),
        conditional_pins: super::conditional_pins_for(exe, "conditional-v3")?,
        probe_pin_sha256: protocol::digest(serde_json::to_vec(&pin)?),
        custody_record_sha256: args.custody_sha256,
        operator_authorizes_account_use: true,
        operator_attests_custody_and_isolation: true,
        direct_official_route_without_fallback: true,
    };
    let value = serde_json::to_value(&payload)?;
    private_write(&resolve(root, &args.out), &value)?;
    Ok(
        json!({"authorization_payload_sha256":protocol::digest(serde_json::to_vec(&payload)?),"provider_calls":0,"operator_asserted_only":true}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ib_providers::base::{GenerationParams, Message, ModelRequest};
    use ib_providers::openai_compat::{OpenAICompatConfig, OpenAICompatProvider};
    use ib_v6::official_endpoint_attestation::sign_audit_endpoint_authorization;
    use ib_v6::protocol::{CpaDevAdapter, DevModelConfig, Transcript};
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    fn store(path: &Path, value: &Value) {
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    #[test]
    fn authenticated_probe_and_five_wire_records_fail_closed_on_tampering() {
        let exe = std::env::current_exe().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let session_dir = temp.path().join("session");
        let probe_dir = temp.path().join("probe");
        fs::create_dir(&session_dir).unwrap();
        fs::create_dir(&probe_dir).unwrap();
        let adapter = CpaDevAdapter::from_observed_official_xai_endpoint(
            DevModelConfig {
                model: "fixture-request".into(),
                effort: "transport_default".into(),
                max_output_tokens: Some(128),
            },
            OFFICIAL_BASE,
            Some("synthetic-only".into()),
            30,
            Some("fixture-served"),
        )
        .unwrap();
        let fingerprint = adapter.fingerprint();
        let nonces = ["1".repeat(32), "2".repeat(32), "3".repeat(32)];
        let system_canary = "4".repeat(32);
        let plan = json!({"schema":"identitybench.v6.endpoint-probe.v1","binary_sha256":protocol::digest(fs::read(&exe).unwrap()),"spec_sha256":protocol::digest(SPEC),"base_adapter":fingerprint,"nonces":nonces,"system_canary":system_canary,"maximum_calls":3});
        store(&probe_dir.join("preregistration.json"), &plan);
        let plan_sha = protocol::digest(fs::read(probe_dir.join("preregistration.json")).unwrap());
        store(
            &probe_dir.join("dispatch-reservation.json"),
            &json!({"plan_sha256":plan_sha,"maximum_calls":3}),
        );
        let canaries =
            protocol::probe_requests::transport_canaries(&nonces, &system_canary).unwrap();
        let observation = json!({"final_url_sha256":protocol::digest(format!("{OFFICIAL_BASE}/chat/completions")),"tls_peer_certificate_sha256":"a".repeat(64),"tls_version":"tls_1_3","zero_data_retention":"absent"});
        let mut probe_events = Vec::new();
        for (i, canary) in canaries.iter().enumerate() {
            let text = canary.expected.join(" ");
            let payload = json!({"model":"fixture-request","messages":[{"role":"system","content":canary.system},{"role":"user","content":canary.user}],"max_completion_tokens":128});
            let usage = json!({"prompt_tokens":100,"completion_tokens":10,"total_tokens":110});
            let body = json!({"id":format!("probe-{i}"),"model":"fixture-served","choices":[{"message":{"role":"assistant","content":text},"finish_reason":"stop"}],"usage":usage}).to_string();
            let wire = json!({"attempt":1,"http_status":200,"response_body":body,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"body_redacted":false,"body_quarantined":false,"error_class":null,"endpoint_observation":observation});
            let call = json!({"payload":payload,"response":{"text":text,"served_model":"fixture-served","error":null,"refused":false,"tool_calls":[],"raw":{"raw_usage":usage},"usage":{"input_tokens":100,"output_tokens":10,"cache_read_tokens":null,"cache_write_tokens":null,"reasoning_tokens":null}},"wire_receipts":[wire]});
            store(&probe_dir.join(format!("call-{i}.json")), &call);
            probe_events.extend([json!({"event":"probe_dispatch_reserved","payload":payload,"payload_sha256":protocol::digest(payload.to_string())}),json!({"event":"probe_wire_response","wire":wire}),json!({"event":"probe_completed","record":call})]);
        }
        fs::write(
            probe_dir.join("ledger.jsonl"),
            probe_events
                .iter()
                .map(|v| format!("{v}\n"))
                .collect::<String>(),
        )
        .unwrap();
        store(
            &probe_dir.join("probe-receipt.json"),
            &json!({"schema":"identitybench.v6.endpoint-probe.v1","plan_sha256":plan_sha,"calls":3,"passed":true,"vendor_identity_verified":false}),
        );
        let pin = super::super::super::probe_endpoint::verify_endpoint_probe(
            &exe,
            &probe_dir,
            &fingerprint,
            false,
        )
        .unwrap();
        let company = dev::find_company("cedar").unwrap();
        let pins = super::super::conditional_pins_for(&exe, "conditional-v3").unwrap();
        let payload = AuditEndpointAuthorization {
            schema: "identitybench.v6.audit-endpoint-authorization.v1".into(),
            vendor: "xai".into(),
            requested_model: "fixture-request".into(),
            served_model: "fixture-served".into(),
            fingerprint: fingerprint.clone(),
            corpus: audit::DEV_CORPUS.into(),
            company: company.id.clone(),
            company_sha256: protocol::digest(serde_json::to_vec(&company).unwrap()),
            conditional_pins: pins.clone(),
            probe_pin_sha256: protocol::digest(serde_json::to_vec(&pin).unwrap()),
            custody_record_sha256: None,
            operator_authorizes_account_use: true,
            operator_attests_custody_and_isolation: true,
            direct_official_route_without_fallback: true,
        };
        let key_path = temp.path().join("synthetic-key");
        fs::write(&key_path, [9u8; 32]).unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
        let signed = sign_audit_endpoint_authorization(payload.clone(), &key_path).unwrap();
        let public = ib_v6::attestation::operator_public_key(&key_path).unwrap();
        let admission = protocol::digest(serde_json::to_vec(&signed).unwrap());
        verify_authorization(
            &signed,
            &public,
            &admission,
            &company,
            audit::DEV_CORPUS,
            None,
            &pins,
            &fingerprint,
            &pin,
        )
        .unwrap();
        assert!(
            verify_authorization(
                &signed,
                &[8u8; 32],
                &admission,
                &company,
                audit::DEV_CORPUS,
                None,
                &pins,
                &fingerprint,
                &pin
            )
            .is_err()
        );
        let mut forged = signed.clone();
        forged.payload.operator_attests_custody_and_isolation = false;
        assert!(
            verify_authorization(
                &forged,
                &public,
                &admission,
                &company,
                audit::DEV_CORPUS,
                None,
                &pins,
                &fingerprint,
                &pin
            )
            .is_err()
        );
        let session = json!({"session":"a".repeat(64),"transport":TRANSPORT,"endpoint_admission_sha256":admission,"adapter":fingerprint,"company":company.id,"company_sha256":payload.company_sha256,"corpus":audit::DEV_CORPUS,"conditional_pins":pins,"auditor":{"vendor":"xai","cli":"xai_chat_completions","model":"fixture-request","effort":"transport_default"},"probe_run_dir":"../probe","probe_pin":pin});
        store(
            &session_dir.join("endpoint-authorization.json"),
            &serde_json::to_value(&signed).unwrap(),
        );
        let request = Transcript::new(audit::derive_system(&pins.protocol), "synthetic opening")
            .unwrap()
            .render()
            .unwrap();
        let journal_path = temp.path().join("journal.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let meter = SlotMeter::new(&"a".repeat(64)).unwrap();
        let reservation = meter.reserve(&request, None, &journal).unwrap();
        let request_payload = json!({"model":"fixture-request","messages":[{"role":"system","content":request.system},{"role":"user","content":request.user}],"max_completion_tokens":128});
        let effective = json!({"event":"dev_effective_request","reservation_id":reservation.id,"fingerprint":fingerprint,"payload_sha256":protocol::digest(serde_json::to_vec(&request_payload).unwrap()),"payload":request_payload});
        let usage = json!({"prompt_tokens":10,"completion_tokens":3,"total_tokens":13});
        let body = json!({"id":"fixture-completion","model":"fixture-served","choices":[{"message":{"role":"assistant","content":"hello","tool_calls":[]},"finish_reason":"stop"}],"usage":usage}).to_string();
        let wire = json!({"event":"provider_wire_response","reservation":reservation,"wire":{"attempt":1,"http_status":200,"response_body":body,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"body_redacted":false,"body_quarantined":false,"error_class":null,"endpoint_observation":observation}});
        let mut pc = OpenAICompatConfig::new("fixture-request");
        pc.base_url_env = Some("FIXTURE_URL".into());
        pc.env_override = Some(BTreeMap::from([(
            "FIXTURE_URL".into(),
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
        let mut response =
            serde_json::to_value(provider.parse_retained_chat_body(&body, &req).unwrap()).unwrap();
        for f in [
            "cache_read_tokens",
            "cache_write_tokens",
            "reasoning_tokens",
        ] {
            response["usage"][f] = Value::Null;
        }
        let envelope = json!({"kind":"normalized_ib_providers_response","provider_wire_receipt_sha256":[protocol::digest(serde_json::to_vec(&wire).unwrap())],"response":response,"v6_usage_normalization":{"raw_input_tokens":10,"raw_output_tokens":3,"raw_total_tokens":13,"raw_reasoning_tokens":null,"inclusive_output_tokens":3,"output_semantics":"unchanged","evidence":"total=input+output"}});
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
        let j: Vec<Value> = fs::read_to_string(journal_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let rows = vec![j[0].clone(), effective, wire, j[1].clone(), j[2].clone()];
        let verified = verify_session(
            &exe,
            &session_dir,
            &session,
            std::slice::from_ref(&request),
            &rows,
        )
        .unwrap();
        assert_eq!(verified.calls_verified, 1);
        let mut wrong_system = payload.clone();
        wrong_system.conditional_pins.system_sha256 = protocol::digest(audit::DERIVE_SYSTEM);
        let wrong_system = sign_audit_endpoint_authorization(wrong_system, &key_path).unwrap();
        store(
            &session_dir.join("endpoint-authorization.json"),
            &serde_json::to_value(&wrong_system).unwrap(),
        );
        let mut wrong_session = session.clone();
        wrong_session["conditional_pins"] = json!(wrong_system.payload.conditional_pins);
        wrong_session["endpoint_admission_sha256"] =
            json!(protocol::digest(serde_json::to_vec(&wrong_system).unwrap()));
        assert!(
            verify_session(
                &exe,
                &session_dir,
                &wrong_session,
                std::slice::from_ref(&request),
                &rows,
            )
            .unwrap_err()
            .to_string()
            .contains("endpoint session differs from authorization")
        );
        store(
            &session_dir.join("endpoint-authorization.json"),
            &serde_json::to_value(&signed).unwrap(),
        );
        for (index, pointer) in [
            (1, "/payload/model"),
            (2, "/wire/endpoint_observation/final_url_sha256"),
            (2, "/wire/response_body"),
            (4, "/usage/output_tokens"),
        ] {
            let mut bad = rows.clone();
            *bad[index].pointer_mut(pointer).unwrap() = json!("tampered");
            assert!(
                verify_session(
                    &exe,
                    &session_dir,
                    &session,
                    std::slice::from_ref(&request),
                    &bad
                )
                .is_err(),
                "{pointer}"
            );
        }
        let mut duplicate = rows.clone();
        duplicate.extend(rows.clone());
        assert!(
            verify_session(
                &exe,
                &session_dir,
                &session,
                std::slice::from_ref(&request),
                &duplicate
            )
            .is_err()
        );
        let mut changed = signed.clone();
        changed.payload.probe_pin_sha256 = "0".repeat(64);
        store(
            &session_dir.join("endpoint-authorization.json"),
            &serde_json::to_value(changed).unwrap(),
        );
        assert!(
            verify_session(
                &exe,
                &session_dir,
                &session,
                std::slice::from_ref(&request),
                &rows
            )
            .is_err()
        );
    }
}
