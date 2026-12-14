//! Allowlisted Synthetic audit authorization and retained-wire verification.
use super::*;
use ib_v6::audit::endpoint_evidence::{
    EndpointAuditRegistration, ExpectedAuditCall, SYNTHETIC_ENDPOINT_AUDIT_TRANSPORT,
    verify_endpoint_audit_ledger_for_protocol,
};
use ib_v6::official_endpoint_attestation::{
    SignedSyntheticAuditEndpointAuthorization, SyntheticAuditEndpointAuthorization,
    validate_synthetic_audit_endpoint_authorization, verify_synthetic_audit_endpoint_authorization,
};

pub(super) const TRANSPORT: &str = ib_v6::audit::SYNTHETIC_ENDPOINT_TRANSPORT;
const BASE: &str = ib_v6::protocol::SYNTHETIC_OFFICIAL_BASE;
const REQUESTED_MODEL: &str = ib_v6::protocol::SYNTHETIC_DEEPSEEK_MODEL;
const CREDENTIAL_ENV: &str = "SYNTHETIC_API_KEY";
const CONTEXT_SCOPE: &str = "public_v6_audit_material_only";

#[derive(Debug, clap::Args)]
pub(super) struct PrepareArgs {
    #[arg(long)]
    pub company: String,
    /// Exact requested model from the Synthetic audit allowlist.
    #[arg(long, default_value = REQUESTED_MODEL)]
    pub model: String,
    #[arg(long)]
    pub max_output_tokens: u64,
    #[arg(long, default_value_t = 1800)]
    pub timeout_s: u64,
    #[arg(long)]
    pub probe_dir: PathBuf,
    #[arg(long, requires_all = ["pack_sha256", "custody", "custody_sha256"])]
    pub pack: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    pub pack_sha256: Option<String>,
    #[arg(long, requires = "pack")]
    pub custody: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    pub custody_sha256: Option<String>,
    #[arg(long, required = true)]
    pub attest_current_included_account: bool,
    #[arg(long, required = true)]
    pub attest_current_terms_allow_audit: bool,
    #[arg(long, required = true)]
    pub attest_public_context_scope_and_data_handling: bool,
    #[arg(long)]
    pub out: PathBuf,
}

fn adapter(model: &str, max_output_tokens: u64, timeout_s: u64) -> Result<protocol::CpaDevAdapter> {
    protocol::CpaDevAdapter::from_synthetic_audit_endpoint(
        protocol::DevModelConfig {
            model: model.into(),
            effort: "high".into(),
            max_output_tokens: Some(max_output_tokens),
        },
        "offline-authorization-placeholder".into(),
        timeout_s,
        None,
    )
    .map_err(|_| anyhow!("invalid Synthetic endpoint configuration"))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn observed_probe_transport(pin: &Value) -> bool {
    pin["endpoint_observations"].is_null()
        && pin["synthetic_endpoint_observations"]["observations"]
            .as_array()
            .is_some_and(|observations| {
                observations.len() == 3
                    && observations.iter().all(|observation| {
                        let cert = observation["tls_peer_certificate_sha256"]
                            .as_str()
                            .unwrap_or_default();
                        observation["final_url_sha256"]
                            == protocol::digest(format!("{BASE}/chat/completions"))
                            && valid_digest(cert)
                            && matches!(
                                observation["tls_version"].as_str(),
                                Some("tls_1_2" | "tls_1_3")
                            )
                    })
            })
        && pin["synthetic_endpoint_observations"]["classification"]
            == "operator-recorded Synthetic route URL and TLS metadata; not independent provider evidence; upstream execution and identity remain operator-attested"
}

pub(super) fn prepare(root: &Path, exe: &Path, args: PrepareArgs) -> Result<Value> {
    ensure!(
        args.attest_current_included_account
            && args.attest_current_terms_allow_audit
            && args.attest_public_context_scope_and_data_handling,
        "Synthetic account, terms and context attestations are required"
    );
    ensure!(
        args.max_output_tokens > 0,
        "output allowance must be positive"
    );
    let model = protocol::synthetic_audit_model(&args.model)
        .context("unsupported Synthetic audit model")?;
    ensure!(
        !model.public_dev_only || args.pack.is_none(),
        "this Synthetic audit model is authorized for public Dev only"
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
                    .find(|company| company.id == args.company)
                    .context("unknown audit pack company")?,
                pin.to_owned(),
            )
        }
        None => (
            dev::find_company(&args.company)?,
            audit::DEV_CORPUS.to_owned(),
        ),
    };
    let adapter = adapter(&args.model, args.max_output_tokens, args.timeout_s)?;
    let fingerprint = adapter.fingerprint();
    let probe_pin = super::super::probe_endpoint::verify_endpoint_probe(
        exe,
        &resolve(root, &args.probe_dir),
        &fingerprint,
        false,
    )?;
    ensure!(
        observed_probe_transport(&probe_pin),
        "probe lacks three exact Synthetic route and TLS observations"
    );
    let payload = SyntheticAuditEndpointAuthorization {
        schema: "identitybench.v6.audit-synthetic-endpoint-authorization.v1".into(),
        vendor: model.vendor.into(),
        inference_host: "synthetic".into(),
        route: BASE.into(),
        credential_env: CREDENTIAL_ENV.into(),
        requested_model: args.model,
        served_model: model.served_model.into(),
        effort: "high".into(),
        fingerprint,
        corpus,
        company: company.id.clone(),
        company_sha256: protocol::digest(serde_json::to_vec(&company)?),
        conditional_pins: super::conditional_pins_for(exe, "conditional-v3")?,
        probe_pin_sha256: protocol::digest(serde_json::to_vec(&probe_pin)?),
        custody_record_sha256: args.custody_sha256,
        account_scope: "current_included_account".into(),
        context_scope: CONTEXT_SCOPE.into(),
        operator_attests_current_included_account: true,
        operator_attests_current_terms_allow_audit: true,
        operator_attests_public_context_scope_and_data_handling: true,
        operator_attests_no_fallbacks_retries_or_tools: true,
        third_party_xai_receipts_permitted: false,
    };
    validate_synthetic_audit_endpoint_authorization(&payload)?;
    private_write(&resolve(root, &args.out), &serde_json::to_value(&payload)?)?;
    Ok(json!({
        "authorization_payload_sha256":protocol::digest(serde_json::to_vec(&payload)?),
        "provider_calls":0,
        "operator_asserted_only":true,
        "evidence_class":model.evidence_class,
        "ranked":false
    }))
}

pub(super) fn verify_authorization(
    signed: &SignedSyntheticAuditEndpointAuthorization,
    public_key: &[u8; 32],
    expected_sha256: &str,
    company: &companies::DevCompany,
    corpus: &str,
    custody_sha256: Option<&str>,
    pins: &audit::ConditionalPins,
    fingerprint: &Value,
    probe_pin: &Value,
) -> Result<()> {
    verify_synthetic_audit_endpoint_authorization(signed, public_key)?;
    let payload = &signed.payload;
    ensure!(
        protocol::digest(serde_json::to_vec(signed)?) == expected_sha256
            && payload.company == company.id
            && payload.company_sha256 == protocol::digest(serde_json::to_vec(company)?)
            && payload.corpus == corpus
            && payload.custody_record_sha256.as_deref() == custody_sha256
            && payload.conditional_pins == *pins
            && payload.fingerprint == *fingerprint
            && payload.probe_pin_sha256 == protocol::digest(serde_json::to_vec(probe_pin)?)
            && payload.route == BASE
            && payload.credential_env == CREDENTIAL_ENV
            && payload.context_scope == CONTEXT_SCOPE
            && observed_probe_transport(probe_pin),
        "Synthetic authorization does not bind the exact company, route, probe or artifacts"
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
    let signed: SignedSyntheticAuditEndpointAuthorization =
        super::super::attest::read_json(&dir.join("synthetic-endpoint-authorization.json"))?;
    let key_bytes = hex::decode(&signed.operator_public_key_hex)
        .map_err(|_| anyhow!("invalid operator public pin"))?;
    let key: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| anyhow!("invalid operator public pin"))?;
    verify_synthetic_audit_endpoint_authorization(&signed, &key)?;
    let admission = protocol::digest(serde_json::to_vec(&signed)?);
    let payload = &signed.payload;
    let model = protocol::synthetic_audit_model(&payload.requested_model)
        .context("unsupported Synthetic audit model")?;
    ensure!(
        session["transport"] == TRANSPORT
            && session["endpoint_admission_sha256"] == admission
            && session["adapter"] == payload.fingerprint
            && session["company"] == payload.company
            && session["company_sha256"] == payload.company_sha256
            && session["corpus"] == payload.corpus
            && session["conditional_pins"] == serde_json::to_value(&payload.conditional_pins)?
            && payload.conditional_pins.protocol == "conditional-v3"
            && session["auditor"]["vendor"] == payload.vendor
            && session["auditor"]["cli"] == "synthetic_chat_completions"
            && session["auditor"]["model"] == payload.requested_model
            && session["auditor"]["effort"] == payload.effort
            && session["evidence"] == model.session_evidence,
        "Synthetic endpoint session differs from its authorization"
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
        "Synthetic endpoint probe differs from authorization"
    );
    let (groups, rest) = rows.as_chunks::<5>();
    ensure!(
        rest.is_empty() && groups.len() == requests.len() && !groups.is_empty(),
        "invalid Synthetic endpoint journal coverage"
    );
    let registration = EndpointAuditRegistration {
        transport: SYNTHETIC_ENDPOINT_AUDIT_TRANSPORT.into(),
        session_id: session["session"]
            .as_str()
            .context("session missing")?
            .into(),
        vendor: payload.vendor.clone(),
        requested_model: payload.requested_model.clone(),
        served_model: payload.served_model.clone(),
        effort: payload.effort.clone(),
        fingerprint: payload.fingerprint.clone(),
    };
    let mut expected = Vec::new();
    for (request, group) in requests.iter().zip(groups) {
        ensure!(
            group[2]["wire"].get("endpoint_observation").is_none()
                && group[2]["wire"]["synthetic_endpoint_observation"].is_object(),
            "Synthetic route cannot consume an xAI endpoint receipt"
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
        evidence_class: model.session_evidence.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn payload(requested: &str) -> SyntheticAuditEndpointAuthorization {
        let model = protocol::synthetic_audit_model(requested).unwrap();
        let adapter = adapter(requested, 128, 30).unwrap();
        let digest = protocol::digest("synthetic authorization fixture");
        SyntheticAuditEndpointAuthorization {
            schema: "identitybench.v6.audit-synthetic-endpoint-authorization.v1".into(),
            vendor: model.vendor.into(),
            inference_host: "synthetic".into(),
            route: BASE.into(),
            credential_env: CREDENTIAL_ENV.into(),
            requested_model: requested.into(),
            served_model: model.served_model.into(),
            effort: "high".into(),
            fingerprint: adapter.fingerprint(),
            corpus: audit::DEV_CORPUS.into(),
            company: "cedar".into(),
            company_sha256: digest.clone(),
            conditional_pins: audit::ConditionalPins {
                protocol: "conditional-v3".into(),
                vocabulary_sha256: digest.clone(),
                reference_sha256: digest.clone(),
                source_sha256: digest.clone(),
                binary_sha256: digest.clone(),
                spec_sha256: digest.clone(),
                system_sha256: digest.clone(),
            },
            probe_pin_sha256: digest,
            custody_record_sha256: None,
            account_scope: "current_included_account".into(),
            context_scope: CONTEXT_SCOPE.into(),
            operator_attests_current_included_account: true,
            operator_attests_current_terms_allow_audit: true,
            operator_attests_public_context_scope_and_data_handling: true,
            operator_attests_no_fallbacks_retries_or_tools: true,
            third_party_xai_receipts_permitted: false,
        }
    }

    #[test]
    fn synthetic_authorization_signature_binds_route_scope_and_mediation() {
        use ib_v6::official_endpoint_attestation::{
            sign_synthetic_audit_endpoint_authorization,
            verify_synthetic_audit_endpoint_authorization,
        };
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("operator-key");
        fs::write(&key_path, [7u8; 32]).unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
        let signed =
            sign_synthetic_audit_endpoint_authorization(payload(REQUESTED_MODEL), &key_path)
                .unwrap();
        let public = ib_v6::attestation::operator_public_key(&key_path).unwrap();
        verify_synthetic_audit_endpoint_authorization(&signed, &public).unwrap();

        for mutation in 0..11 {
            let mut tampered = signed.clone();
            match mutation {
                0 => tampered.payload.route = "https://api.x.ai/v1".into(),
                1 => tampered.payload.credential_env = "OPENAI_API_KEY".into(),
                2 => tampered.payload.requested_model = "DeepSeek-V4.1-Flash-1017".into(),
                3 => tampered.payload.served_model = "other-alias".into(),
                4 => tampered.payload.effort = "medium".into(),
                5 => tampered.payload.context_scope = "all_private_data".into(),
                6 => tampered.payload.operator_attests_current_terms_allow_audit = false,
                7 => {
                    tampered
                        .payload
                        .operator_attests_public_context_scope_and_data_handling = false
                }
                8 => {
                    tampered
                        .payload
                        .operator_attests_no_fallbacks_retries_or_tools = false
                }
                9 => tampered.payload.third_party_xai_receipts_permitted = true,
                _ => {
                    tampered.payload.fingerprint["endpoint_observation"] =
                        json!("xai_response_metadata_diagnostic_v1")
                }
            }
            assert!(verify_synthetic_audit_endpoint_authorization(&tampered, &public).is_err());
        }
    }

    #[test]
    fn glm_flash_authorization_binds_zhipu_identity_and_public_dev_scope() {
        let glm = payload(protocol::SYNTHETIC_GLM_FLASH_MODEL);
        assert_eq!(glm.vendor, "zhipu");
        assert!(validate_synthetic_audit_endpoint_authorization(&glm).is_ok());

        let mut wrong_vendor = glm.clone();
        wrong_vendor.vendor = "deepseek".into();
        assert!(validate_synthetic_audit_endpoint_authorization(&wrong_vendor).is_err());

        let mut wrong_fingerprint = glm.clone();
        wrong_fingerprint.fingerprint = payload(REQUESTED_MODEL).fingerprint;
        assert!(validate_synthetic_audit_endpoint_authorization(&wrong_fingerprint).is_err());

        let mut private_pack = glm;
        private_pack.corpus = protocol::digest("private audit pack");
        private_pack.custody_record_sha256 = Some(protocol::digest("private custody"));
        assert!(validate_synthetic_audit_endpoint_authorization(&private_pack).is_err());
    }

    #[test]
    fn larger_public_dev_models_bind_their_own_vendor_and_public_dev_scope() {
        for (model, served, vendor) in [
            (
                protocol::SYNTHETIC_GLM_MODEL,
                protocol::SYNTHETIC_GLM_SERVED_MODEL,
                "zhipu",
            ),
            (
                protocol::SYNTHETIC_KIMI_MODEL,
                protocol::SYNTHETIC_KIMI_SERVED_MODEL,
                "moonshot",
            ),
        ] {
            let tuple = protocol::synthetic_audit_model(model).unwrap();
            assert_eq!(
                (tuple.served_model, tuple.vendor, tuple.public_dev_only),
                (served, vendor, true)
            );
            let signed = payload(model);
            assert_eq!(signed.vendor, vendor);
            assert!(validate_synthetic_audit_endpoint_authorization(&signed).is_ok());

            let mut wrong_vendor = signed.clone();
            wrong_vendor.vendor = "deepseek".into();
            assert!(validate_synthetic_audit_endpoint_authorization(&wrong_vendor).is_err());

            // A fingerprint of another route, including GLM 5.3 Flash, is not this route.
            for other in [REQUESTED_MODEL, protocol::SYNTHETIC_GLM_FLASH_MODEL] {
                let mut wrong_fingerprint = signed.clone();
                wrong_fingerprint.fingerprint = payload(other).fingerprint;
                assert!(
                    validate_synthetic_audit_endpoint_authorization(&wrong_fingerprint).is_err()
                );
            }

            let mut private_pack = signed;
            private_pack.corpus = protocol::digest("private audit pack");
            private_pack.custody_record_sha256 = Some(protocol::digest("private custody"));
            assert!(validate_synthetic_audit_endpoint_authorization(&private_pack).is_err());
        }
        // The served label must be exact: the Flash label does not stand for GLM 5.3.
        assert_ne!(
            protocol::SYNTHETIC_GLM_SERVED_MODEL,
            protocol::SYNTHETIC_GLM_FLASH_SERVED_MODEL
        );
        assert!(protocol::synthetic_audit_model("hf:zai-org/GLM-5.3-Beta").is_none());
        assert!(protocol::synthetic_audit_model("syn:large:text").is_none());
    }

    #[test]
    fn synthetic_probe_pin_requires_three_exact_tls_observations_and_rejects_xai_receipts() {
        let url_sha = protocol::digest(format!("{BASE}/chat/completions"));
        let observation = json!({
            "final_url_sha256":url_sha,
            "tls_peer_certificate_sha256":"a".repeat(64),
            "tls_version":"tls_1_3"
        });
        let pin = json!({
            "synthetic_endpoint_observations":{
                "classification":"operator-recorded Synthetic route URL and TLS metadata; not independent provider evidence; upstream execution and identity remain operator-attested",
                "observations":[observation.clone(),observation.clone(),observation.clone()]
            }
        });
        assert!(observed_probe_transport(&pin));
        let mut wrong_count = pin.clone();
        wrong_count["synthetic_endpoint_observations"]["observations"] =
            json!([observation.clone()]);
        assert!(!observed_probe_transport(&wrong_count));
        let mut wrong_origin = pin.clone();
        wrong_origin["synthetic_endpoint_observations"]["observations"][1]["final_url_sha256"] =
            json!(protocol::digest("https://api.x.ai/v1/chat/completions"));
        assert!(!observed_probe_transport(&wrong_origin));
        let mut mixed_xai = pin;
        mixed_xai["endpoint_observations"] =
            json!({"classification":"operator_tool_reported_not_independently_verified"});
        assert!(!observed_probe_transport(&mixed_xai));
    }
}
