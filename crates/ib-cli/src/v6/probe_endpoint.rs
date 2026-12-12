//! Offline-verifiable, single-invocation neutral probe for an endpoint transport.
use super::*;
use ib_v6::protocol::probe_requests::transport_canaries;
use ib_v6::protocol::{CpaDevAdapter, DevModelConfig, ResponseJournal};
use serde::{Deserialize, Serialize};
use std::io::Read;

const SCHEMA: &str = "identitybench.v6.endpoint-probe.v1";
pub(super) const PIN_SCHEMA: &str = "identitybench.v6.endpoint-probe-pin.v1";
const SPEC: &[u8] = include_bytes!("../../../../SPEC-v6.md");

#[derive(Debug, Args, Default)]
pub(super) struct EndpointArgs {
    /// Environment variable containing the endpoint URL. Its value is never persisted.
    #[arg(long, conflicts_with = "synthetic_api_key_env")]
    pub openai_endpoint_url_env: Option<String>,
    /// Optional environment variable containing the endpoint API key.
    #[arg(long, requires = "openai_endpoint_url_env")]
    pub openai_endpoint_key_env: Option<String>,
    /// Exact served model identifier when different from the requested identifier.
    #[arg(long)]
    pub endpoint_served_model: Option<String>,
    /// Observe whitelisted xAI response metadata as an unverified diagnostic assertion.
    #[arg(
        long,
        requires = "openai_endpoint_url_env",
        conflicts_with = "synthetic_api_key_env"
    )]
    pub observe_official_xai: bool,
    /// Environment variable for the fixed, allowlisted Synthetic audit endpoint.
    #[arg(long, conflicts_with = "openai_endpoint_url_env")]
    pub synthetic_api_key_env: Option<String>,
    /// Per-call timeout in seconds. Plan only.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub endpoint_timeout_s: Option<u32>,
}
impl EndpointArgs {
    pub fn requested(&self) -> bool {
        self.openai_endpoint_url_env.is_some() || self.synthetic_api_key_env.is_some()
    }
    pub fn adapter(
        &self,
        model: &str,
        effort: &str,
        max_output_tokens: Option<u64>,
        timeout_seconds: u64,
        registered_served_model: Option<&str>,
    ) -> Result<CpaDevAdapter> {
        if let Some(key_name) = &self.synthetic_api_key_env {
            let tuple = protocol::synthetic_audit_model(model)
                .context("unsupported Synthetic audit model")?;
            ensure!(
                self.openai_endpoint_url_env.is_none()
                    && self.openai_endpoint_key_env.is_none()
                    && key_name == "SYNTHETIC_API_KEY"
                    && effort == "high"
                    && self
                        .endpoint_served_model
                        .as_deref()
                        .is_none_or(|served| served == tuple.served_model)
                    && registered_served_model.is_none_or(|served| served == tuple.served_model),
                "Synthetic probe requires the exact model, effort, and credential environment"
            );
            let key = std::env::var(key_name)
                .map_err(|_| anyhow::anyhow!("Synthetic credential unavailable"))?;
            return CpaDevAdapter::from_synthetic_audit_endpoint(
                DevModelConfig {
                    model: model.into(),
                    effort: effort.into(),
                    max_output_tokens,
                },
                key,
                timeout_seconds,
                Some(tuple.served_model),
            )
            .map_err(|_| anyhow::anyhow!("invalid Synthetic endpoint configuration"));
        }
        let name = self
            .openai_endpoint_url_env
            .as_ref()
            .context("endpoint URL environment variable required")?;
        let url = std::env::var(name)
            .map_err(|_| anyhow::anyhow!("endpoint URL environment variable unavailable"))?;
        let key = self
            .openai_endpoint_key_env
            .as_ref()
            .map(|name| {
                std::env::var(name)
                    .map_err(|_| anyhow::anyhow!("endpoint key environment variable unavailable"))
            })
            .transpose()?;
        let config = DevModelConfig {
            model: model.into(),
            effort: effort.into(),
            max_output_tokens,
        };
        let served = self
            .endpoint_served_model
            .as_deref()
            .or(registered_served_model);
        if self.observe_official_xai {
            CpaDevAdapter::from_observed_official_xai_endpoint(
                config,
                &url,
                key,
                timeout_seconds,
                served,
            )
        } else {
            CpaDevAdapter::from_openai_endpoint_with_served_model(
                config,
                &url,
                key,
                timeout_seconds,
                served,
            )
        }
        .map_err(|_| anyhow::anyhow!("invalid endpoint configuration"))
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    binary_sha256: String,
    spec_sha256: String,
    base_adapter: Value,
    nonces: [String; 3],
    system_canary: String,
    maximum_calls: usize,
}
fn nonce() -> Result<String> {
    let mut b = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(protocol::digest(b)[..32].into())
}
fn read(path: &Path) -> Result<Value> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_file() && m.len() <= 16 * 1024 * 1024,
        "invalid bounded probe file"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn validate(plan: &Plan, executable: &Path, base: &Value) -> Result<()> {
    ensure!(
        plan.schema == SCHEMA
            && plan.maximum_calls == 3
            && plan.binary_sha256 == protocol::digest(fs::read(executable)?)
            && plan.spec_sha256 == protocol::digest(SPEC)
            && plan.base_adapter == *base,
        "endpoint probe candidate changed"
    );
    ensure!(
        base["provider"] == "openai_compatible_endpoint"
            && base["transport_mode"] == "chat_nonstreaming"
            && base["max_adapter_retries"] == 0,
        "invalid endpoint fingerprint"
    );
    ensure!(
        base["expected_served_models"]
            .as_array()
            .is_some_and(|models| models.len() == 1
                && models[0].as_str().is_some_and(|m| !m.is_empty()
                    && m.len() <= 256
                    && !m.chars().any(char::is_control))),
        "invalid exact endpoint served model pin"
    );
    if !base["mediated_route"].is_null() {
        ensure!(
            protocol::synthetic_audit_fingerprint(base).is_some(),
            "invalid Synthetic audit fingerprint"
        );
    } else {
        ensure!(
            base["mediated_route"].is_null()
                && base["credential_env"].is_null()
                && base["upstream_vendor"].is_null()
                && base["endpoint_observation"] != "synthetic_final_url_tls_diagnostic_v1",
            "Synthetic route fields on a non-Synthetic endpoint"
        );
    }
    ensure!(
        plan.nonces
            .iter()
            .chain(std::iter::once(&plan.system_canary))
            .all(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid challenges"
    );
    Ok(())
}
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn inspect(plan: &Plan, index: usize, call: &Value) -> bool {
    let Ok(reqs) = transport_canaries(&plan.nonces, &plan.system_canary) else {
        return false;
    };
    let req = &reqs[index];
    let payload = &call["payload"];
    let response = &call["response"];
    let Some(wire) = call["wire_receipts"]
        .as_array()
        .filter(|a| a.len() == 1)
        .and_then(|a| a.first())
    else {
        return false;
    };
    let Some(body) = wire["response_body"].as_str() else {
        return false;
    };
    let Ok(raw) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let Some(text) = raw["choices"][0]["message"]["content"].as_str() else {
        return false;
    };
    let usage = &raw["usage"];
    let model = &plan.base_adapter["model"];
    let served = &plan.base_adapter["expected_served_models"][0];
    let mut expected = json!({"model":model,"messages":[{"role":"system","content":req.system},{"role":"user","content":req.user}]});
    if let Some(cap) = plan.base_adapter["requested_output_tokens"].as_u64() {
        expected["max_completion_tokens"] = json!(cap);
    }
    if plan.base_adapter["effort"] != "transport_default" {
        expected["reasoning_effort"] = plan.base_adapter["effort"].clone();
    }
    let observed =
        plan.base_adapter["endpoint_observation"] == "xai_response_metadata_diagnostic_v1";
    let observation_valid = if observed {
        let o = &wire["endpoint_observation"];
        let final_url_bound = ["https://api.x.ai/v1", "https://us.api.x.ai/v1"]
            .iter()
            .any(|base| {
                plan.base_adapter["route_sha256"] == protocol::digest(base)
                    && o["final_url_sha256"] == protocol::digest(format!("{base}/chat/completions"))
            });
        o.as_object().is_some_and(|v| {
            v.len() == 4
                && [
                    "final_url_sha256",
                    "tls_peer_certificate_sha256",
                    "tls_version",
                    "zero_data_retention",
                ]
                .iter()
                .all(|key| v.contains_key(*key))
        }) && final_url_bound
            && o["final_url_sha256"].as_str().is_some_and(valid_digest)
            && (o["tls_peer_certificate_sha256"].is_null()
                || o["tls_peer_certificate_sha256"]
                    .as_str()
                    .is_some_and(valid_digest))
            && matches!(
                o["tls_version"].as_str(),
                Some("tls_1_2" | "tls_1_3" | "unknown_or_other")
            )
            && matches!(
                o["zero_data_retention"].as_str(),
                Some("reported_true" | "reported_false" | "absent" | "invalid_or_multiple")
            )
    } else if plan.base_adapter["endpoint_observation"] == "synthetic_final_url_tls_diagnostic_v1" {
        let observation = &wire["synthetic_endpoint_observation"];
        let expected_url = protocol::digest(format!(
            "{}/chat/completions",
            ib_v6::protocol::SYNTHETIC_OFFICIAL_BASE
        ));
        observation.as_object().is_some_and(|value| {
            value.len() == 3
                && value.contains_key("final_url_sha256")
                && value.contains_key("tls_peer_certificate_sha256")
                && value.contains_key("tls_version")
        }) && observation["final_url_sha256"] == expected_url
            && observation["tls_peer_certificate_sha256"]
                .as_str()
                .is_some_and(valid_digest)
            && matches!(
                observation["tls_version"].as_str(),
                Some("tls_1_2" | "tls_1_3")
            )
            && wire.get("endpoint_observation").is_none()
    } else {
        wire.get("synthetic_endpoint_observation").is_none()
    };
    payload == &expected
        && observation_valid
        && protocol::endpoint_chat_wire_shape(&raw)
        && wire["http_status"] == 200
        && wire["attempt"] == 1
        && wire["body_redacted"] == false
        && wire["body_quarantined"] == false
        && wire["original_body_sha256"] == protocol::digest(body)
        && wire["original_body_bytes"] == body.len()
        && raw["model"] == *served
        && response["served_model"] == *served
        && raw["choices"].as_array().is_some_and(|a| a.len() == 1)
        && raw["choices"][0]["finish_reason"] == "stop"
        && raw["choices"][0]["message"]["function_call"].is_null()
        && raw["choices"][0]["message"]["refusal"].is_null()
        && response["text"] == text
        && response["error"].is_null()
        && response["refused"] == false
        && response["tool_calls"].as_array().is_some_and(Vec::is_empty)
        && usage["prompt_tokens"].as_u64().is_some()
        && usage["completion_tokens"].as_u64().is_some()
        && response["raw"]["raw_usage"] == *usage
        && usage["prompt_tokens"].as_u64().is_some_and(|n| {
            let cache = usage["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0);
            let write = usage["prompt_tokens_details"]["cache_write_tokens"]
                .as_u64()
                .unwrap_or(0);
            cache.checked_add(write).is_some_and(|c| c <= n)
                && response["usage"]["input_tokens"]
                    == n.saturating_sub(cache).saturating_sub(write)
                && response["usage"]["cache_read_tokens"]
                    == usage["prompt_tokens_details"]["cached_tokens"]
                && response["usage"]["cache_write_tokens"]
                    == usage["prompt_tokens_details"]["cache_write_tokens"]
        })
        && response["usage"]["output_tokens"] == usage["completion_tokens"]
        && response["usage"]["reasoning_tokens"]
            == usage["completion_tokens_details"]["reasoning_tokens"]
        && usage["total_tokens"].as_u64().is_none_or(|total| {
            usage["prompt_tokens"].as_u64().and_then(|a| {
                usage["completion_tokens"]
                    .as_u64()
                    .and_then(|b| a.checked_add(b))
            }) == Some(total)
        })
        && req.expected.iter().all(|n| text.contains(n))
}
pub(super) fn is_endpoint_plan(v: &Value) -> bool {
    v["schema"] == SCHEMA
}
pub(super) fn plan(
    executable: &Path,
    model: &str,
    effort: &str,
    max: Option<u64>,
    out: &Path,
    args: &EndpointArgs,
) -> Result<(Value, u8)> {
    ensure!(max != Some(0), "output allowance must be positive");
    let timeout = u64::from(args.endpoint_timeout_s.unwrap_or(1800));
    let adapter = args.adapter(model, effort, max, timeout, None)?;
    let p = Plan {
        schema: SCHEMA.into(),
        binary_sha256: protocol::digest(fs::read(executable)?),
        spec_sha256: protocol::digest(SPEC),
        base_adapter: adapter.fingerprint(),
        nonces: [nonce()?, nonce()?, nonce()?],
        system_canary: nonce()?,
        maximum_calls: 3,
    };
    validate(&p, executable, &p.base_adapter)?;
    new_json(out, &p)?;
    Ok((
        json!({"plan_sha256":protocol::digest(fs::read(out)?),"maximum_calls":3,"provider_calls":0}),
        0,
    ))
}
pub(super) async fn execute(
    executable: &Path,
    path: &Path,
    out: &Path,
    args: &EndpointArgs,
) -> Result<(Value, u8)> {
    let p: Plan = serde_json::from_value(read(path)?)?;
    validate(&p, executable, &p.base_adapter)?;
    ensure!(
        args.endpoint_timeout_s.is_none(),
        "the endpoint timeout comes from the registered plan"
    );
    let a = args.adapter(
        p.base_adapter["model"].as_str().context("model missing")?,
        p.base_adapter["effort"]
            .as_str()
            .context("effort missing")?,
        p.base_adapter["requested_output_tokens"].as_u64(),
        p.base_adapter["per_call_timeout_s"]
            .as_u64()
            .context("timeout missing")?,
        p.base_adapter["expected_served_models"][0].as_str(),
    )?;
    ensure!(
        a.fingerprint() == p.base_adapter,
        "endpoint fingerprint changed"
    );
    let mut marker = path.as_os_str().to_owned();
    marker.push(".dispatch-reserved.json");
    new_json(
        Path::new(&marker),
        &json!({"plan_sha256":protocol::digest(fs::read(path)?),"maximum_calls":3}),
    )?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(out)?;
    new_json(&out.join("preregistration.json"), &p)?;
    new_json(
        &out.join("dispatch-reservation.json"),
        &read(Path::new(&marker))?,
    )?;
    let journal = ResponseJournal::create(out.join("ledger.jsonl"))?;
    let reqs = transport_canaries(&p.nonces, &p.system_canary)?;
    let mut count = 0;
    let mut passed = true;
    for (i, r) in reqs.iter().enumerate() {
        let call = a.probe_call(&r.system, &r.user, &journal).await?;
        new_json(&out.join(format!("call-{i}.json")), &call)?;
        count += 1;
        if !inspect(&p, i, &call) {
            passed = false;
            break;
        }
    }
    let receipt = json!({"schema":SCHEMA,"plan_sha256":protocol::digest(fs::read(path)?),"calls":count,"passed":passed && count==3,"vendor_identity_verified":false});
    new_json(&out.join("probe-receipt.json"), &receipt)?;
    Ok((receipt, if passed && count == 3 { 0 } else { 3 }))
}
// Called only after all three calls and the journal have passed offline verification.
// These are observations about retained bytes, not authenticated provider assertions.
fn preflight_evidence(plan: &Plan, sentinel_call: &Value) -> Result<Value> {
    let requests = transport_canaries(&plan.nonces, &plan.system_canary)?;
    let sentinel = &requests[1];
    let body = sentinel_call["wire_receipts"][0]["response_body"]
        .as_str()
        .context("missing verified sentinel body")?;
    let raw: Value = serde_json::from_str(body)?;
    let input = raw["usage"]["prompt_tokens"]
        .as_u64()
        .context("missing verified sentinel usage")?;
    let requested = sentinel_call["payload"]["max_completion_tokens"].as_u64();
    Ok(json!({
        "classification":"offline_retained_bytes_not_authenticated_provider_evidence",
        "canonical_sentinel_bytes":sentinel.system.len() + sentinel.user.len(),
        "sentinel_markers_recovered":true,
        "reported_gross_input_tokens":input,
        "spec_input_token_band":{"minimum":40000,"maximum":50000,"within_band":(40000..=50000).contains(&input)},
        "requested_output_parameter":requested.map(|_| "max_completion_tokens"),
        "requested_output_tokens":requested,
        "vendor_identity_verified":null,
        "tls_peer_verified":null,
        "zero_data_retention_verified":null,
        "usage_trust_verified":null,
        "vendor_maximum_output_allowance_verified":null,
        "server_isolation_verified":null,
        "ranked_admission":false,
        "clean_room_eligibility":null
    }))
}
pub(super) fn verify_endpoint_probe(
    executable: &Path,
    dir: &Path,
    base: &Value,
    include_preflight_evidence: bool,
) -> Result<Value> {
    let path = dir.join("preregistration.json");
    let p: Plan = serde_json::from_value(read(&path)?)?;
    validate(&p, executable, base)?;
    let plan_sha = protocol::digest(fs::read(&path)?);
    let reservation = read(&dir.join("dispatch-reservation.json"))?;
    ensure!(
        reservation == json!({"plan_sha256":plan_sha,"maximum_calls":3}),
        "reservation mismatch"
    );
    let ledger = fs::read_to_string(dir.join("ledger.jsonl"))?;
    ensure!(ledger.len() <= 64 * 1024 * 1024, "ledger too large");
    let events = ledger
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(events.len() == 9, "incomplete endpoint ledger");
    let mut observations = Vec::new();
    let mut synthetic_observations = Vec::new();
    let mut sentinel_call = None;
    for i in 0..3 {
        let c = read(&dir.join(format!("call-{i}.json")))?;
        if p.base_adapter["endpoint_observation"] == "xai_response_metadata_diagnostic_v1" {
            observations.push(c["wire_receipts"][0]["endpoint_observation"].clone());
        }
        if p.base_adapter["endpoint_observation"] == "synthetic_final_url_tls_diagnostic_v1" {
            synthetic_observations
                .push(c["wire_receipts"][0]["synthetic_endpoint_observation"].clone());
        }
        ensure!(inspect(&p, i, &c), "endpoint canary failed");
        let g = &events[i * 3..i * 3 + 3];
        ensure!(
            g[0]["event"] == "probe_dispatch_reserved"
                && g[0]["payload"] == c["payload"]
                && g[0]["payload_sha256"] == protocol::digest(c["payload"].to_string())
                && g[1]["event"] == "probe_wire_response"
                && g[1]["wire"] == c["wire_receipts"][0]
                && g[2]["event"] == "probe_completed"
                && g[2]["record"] == c,
            "endpoint ledger mismatch"
        );
        if include_preflight_evidence && i == 1 {
            sentinel_call = Some(c);
        }
    }
    ensure!(!dir.join("call-3.json").exists(), "extra endpoint call");
    let receipt = read(&dir.join("probe-receipt.json"))?;
    ensure!(
        receipt
            == json!({"schema":SCHEMA,"plan_sha256":plan_sha,"calls":3,"passed":true,"vendor_identity_verified":false}),
        "endpoint receipt mismatch"
    );
    let mut result = json!({"schema":PIN_SCHEMA,"binary_sha256":p.binary_sha256,"spec_sha256":p.spec_sha256,"base_adapter_sha256":protocol::digest(base.to_string()),"probe_plan_sha256":plan_sha,"probe_receipt_sha256":protocol::digest(fs::read(dir.join("probe-receipt.json"))?),"dispatch_reservation_sha256":protocol::digest(fs::read(dir.join("dispatch-reservation.json"))?)});
    if let Some(sentinel_call) = sentinel_call {
        result["offline_preflight_evidence"] = preflight_evidence(&p, &sentinel_call)?;
    }
    if !observations.is_empty() {
        result["endpoint_observations"] = json!({"classification":"operator_tool_reported_not_independently_verified", "observations":observations});
    }
    if !synthetic_observations.is_empty() {
        result["synthetic_endpoint_observations"] = json!({
            "classification":"operator-recorded Synthetic route URL and TLS metadata; not independent provider evidence; upstream execution and identity remain operator-attested",
            "observations":synthetic_observations
        });
    }
    Ok(result)
}

/// Verify the neutral bundle against the separately signed registration, entirely offline.
/// The signed declaration binds the adapter fingerprint, not the probe plan or its timestamp.
#[allow(clippy::too_many_arguments)]
pub(super) fn verify_official_audit(
    root: &Path,
    executable: &Path,
    plan_path: &Path,
    run_dir: &Path,
    declaration_path: &Path,
    signature_path: &Path,
    registration_path: &Path,
    source_path: &Path,
    public_key_path: &Path,
) -> Result<Value> {
    use ib_v6::audit::endpoint_evidence::EndpointAuditRegistration;
    use ib_v6::audit::official_endpoint::{OfficialVendorDeclaration, TrustedOfficialPins};
    use ib_v6::official_endpoint_attestation::{
        OfficialArtifactBytes, OfficialDeclarationSignature, verify_authenticated_official_endpoint,
    };
    let declaration: OfficialVendorDeclaration =
        super::attest::read_json(&resolve(root, declaration_path))?;
    let signature: OfficialDeclarationSignature =
        super::attest::read_json(&resolve(root, signature_path))?;
    let registration_bytes =
        super::attest::bounded_read(&resolve(root, registration_path), 1024 * 1024)?;
    let registration: EndpointAuditRegistration = serde_json::from_slice(&registration_bytes)?;
    let source_bytes = super::attest::bounded_read(&resolve(root, source_path), 16 * 1024 * 1024)?;
    let key = super::attest::read_public_pin(&resolve(root, public_key_path))?;
    let executable_bytes = fs::read(executable)?;
    let plan = read(&resolve(root, plan_path))?;
    ensure!(is_endpoint_plan(&plan), "expected endpoint probe plan");
    let dir = resolve(root, run_dir);
    ensure!(
        plan == read(&dir.join("preregistration.json"))?,
        "probe plan differs from bundle"
    );
    ensure!(
        plan["base_adapter"] == registration.fingerprint,
        "probe adapter differs from signed registration"
    );
    let route = ["https://api.x.ai/v1", "https://us.api.x.ai/v1"]
        .into_iter()
        .find(|url| declaration.route_sha256 == protocol::digest(url))
        .context("unapproved official endpoint route")?;
    // These values are covered by the signed declaration, not separately published pins.
    let pins = TrustedOfficialPins {
        declaration_sha256: protocol::digest(serde_json::to_vec(&declaration)?),
        source_sha256: declaration.source_sha256.clone(),
        binary_sha256: declaration.binary_sha256.clone(),
        spec_sha256: declaration.spec_sha256.clone(),
        registration_sha256: declaration.registration_sha256.clone(),
    };
    let attestation = verify_authenticated_official_endpoint(
        route,
        &declaration,
        &registration,
        &pins,
        &key,
        &signature,
        &OfficialArtifactBytes {
            source_pin_preimage: &source_bytes,
            executable: &executable_bytes,
            spec: SPEC,
            registration: &registration_bytes,
        },
    )?;
    let probe = verify_endpoint_probe(executable, &dir, &registration.fingerprint, true)?;
    Ok(json!({
        "schema":"identitybench.v6.official-audit-endpoint-offline-evidence.v1",
        "kind":"offline_operator_evidence_not_admission",
        "attestation":attestation,
        "neutral_probe":probe,
        "probe_bundle_authenticated_by_operator_signature":false,
        "probe_timing_or_provenance_verified":false,
        "public_key_authority_independently_established_by_caller":null,
        "provider_identity_verified":null,
        "account_terms_verified":null,
        "tls_peer_verified":null,
        "usage_custody_verified":null,
        "zero_data_retention_verified":null,
        "server_isolation_verified":null,
        "auditor_session_verified":false,
        "clean_room_eligible":false,
        "ranked_admission":false,
        "provider_calls":0
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn official_audit_cli_verifies_synthetic_bundle_and_rejects_tampering() {
        use clap::Parser;
        use ib_v6::audit::endpoint_evidence::{
            ENDPOINT_AUDIT_PROTOTYPE, EndpointAuditRegistration,
        };
        use ib_v6::audit::official_endpoint::OfficialVendorDeclaration;
        use ib_v6::official_endpoint_attestation::{
            OfficialDeclarationSignature, official_declaration_signing_bytes,
        };
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let exe = root.join("exe");
        fs::write(&exe, b"synthetic binary").unwrap();
        let source = b"synthetic source pin preimage";
        fs::write(root.join("source"), source).unwrap();
        let base = json!({"provider":"openai_compatible_endpoint", "transport_class":"openai_compatible_endpoint", "transport_mode":"chat_nonstreaming", "model":"fixture", "expected_served_models":["fixture"], "effort":"transport_default", "max_adapter_retries":0, "requested_output_tokens":128, "per_call_timeout_s":30, "ranked_admission":false, "route_sha256":protocol::digest("https://api.x.ai/v1")});
        let plan = Plan {
            schema: SCHEMA.into(),
            binary_sha256: protocol::digest(b"synthetic binary"),
            spec_sha256: protocol::digest(SPEC),
            base_adapter: base.clone(),
            nonces: ["1".repeat(32), "2".repeat(32), "3".repeat(32)],
            system_canary: "4".repeat(32),
            maximum_calls: 3,
        };
        let registration = EndpointAuditRegistration {
            transport: ENDPOINT_AUDIT_PROTOTYPE.into(),
            session_id: "a".repeat(64),
            vendor: "xai".into(),
            requested_model: "fixture".into(),
            served_model: "fixture".into(),
            effort: "transport_default".into(),
            fingerprint: base,
        };
        let reg = serde_json::to_vec(&registration).unwrap();
        fs::write(root.join("registration"), &reg).unwrap();
        let declaration = OfficialVendorDeclaration {
            schema: "identitybench.v6.audit-official-vendor-declaration.prototype.v1".into(),
            vendor: "xai".into(),
            requested_model: "fixture".into(),
            served_model: "fixture".into(),
            route_sha256: protocol::digest("https://api.x.ai/v1"),
            source_sha256: protocol::digest(source),
            binary_sha256: plan.binary_sha256.clone(),
            spec_sha256: plan.spec_sha256.clone(),
            registration_sha256: protocol::digest(&reg),
        };
        fs::write(
            root.join("declaration"),
            serde_json::to_vec(&declaration).unwrap(),
        )
        .unwrap();
        let signer = Ed25519KeyPair::from_seed_unchecked(&[23; 32]).unwrap();
        fs::write(root.join("key"), signer.public_key().as_ref()).unwrap();
        let signature = OfficialDeclarationSignature {
            signature_hex: hex::encode(
                signer
                    .sign(&official_declaration_signing_bytes(&declaration).unwrap())
                    .as_ref(),
            ),
        };
        fs::write(
            root.join("signature"),
            serde_json::to_vec(&signature).unwrap(),
        )
        .unwrap();
        let dir = root.join("bundle");
        fs::create_dir(&dir).unwrap();
        let plan_bytes = serde_json::to_vec(&plan).unwrap();
        fs::write(root.join("plan"), &plan_bytes).unwrap();
        fs::write(dir.join("preregistration.json"), &plan_bytes).unwrap();
        let plan_sha = protocol::digest(&plan_bytes);
        fs::write(
            dir.join("dispatch-reservation.json"),
            json!({"plan_sha256":plan_sha,"maximum_calls":3}).to_string(),
        )
        .unwrap();
        let mut events = Vec::new();
        for (i, req) in transport_canaries(&plan.nonces, &plan.system_canary)
            .unwrap()
            .iter()
            .enumerate()
        {
            let text = req.expected.join(" ");
            let usage = json!({"prompt_tokens":45000,"completion_tokens":10,"total_tokens":45010});
            let body = json!({"model":"fixture","choices":[{"message":{"content":text},"finish_reason":"stop"}],"usage":usage}).to_string();
            let call = json!({"payload":{"model":"fixture","messages":[{"role":"system","content":req.system},{"role":"user","content":req.user}],"max_completion_tokens":128},"response":{"text":text,"served_model":"fixture","error":null,"refused":false,"tool_calls":[],"raw":{"raw_usage":usage},"usage":{"input_tokens":45000,"output_tokens":10,"cache_read_tokens":null,"cache_write_tokens":null,"reasoning_tokens":null}},"wire_receipts":[{"http_status":200,"attempt":1,"body_redacted":false,"body_quarantined":false,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"response_body":body}]});
            events.push(json!({"event":"probe_dispatch_reserved","payload":call["payload"],"payload_sha256":protocol::digest(call["payload"].to_string())}));
            events.push(json!({"event":"probe_wire_response","wire":call["wire_receipts"][0]}));
            events.push(json!({"event":"probe_completed","record":call}));
            fs::write(dir.join(format!("call-{i}.json")), call.to_string()).unwrap();
        }
        fs::write(
            dir.join("ledger.jsonl"),
            events.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
        fs::write(dir.join("probe-receipt.json"), json!({"schema":SCHEMA,"plan_sha256":plan_sha,"calls":3,"passed":true,"vendor_identity_verified":false}).to_string()).unwrap();
        let verify = || {
            verify_official_audit(
                root,
                &exe,
                Path::new("plan"),
                Path::new("bundle"),
                Path::new("declaration"),
                Path::new("signature"),
                Path::new("registration"),
                Path::new("source"),
                Path::new("key"),
            )
        };
        let result = verify().unwrap();
        assert_eq!(
            result["neutral_probe"]["offline_preflight_evidence"]["spec_input_token_band"]["within_band"],
            true
        );
        assert_eq!(
            result["attestation"]["binding"]["operator_attestation_authenticated"],
            true
        );
        assert_eq!(
            result["probe_bundle_authenticated_by_operator_signature"],
            false
        );
        for key in [
            "provider_identity_verified",
            "account_terms_verified",
            "tls_peer_verified",
            "usage_custody_verified",
            "server_isolation_verified",
        ] {
            assert!(result[key].is_null(), "{key}");
        }
        assert_eq!(result["clean_room_eligible"], false);
        assert!(
            crate::Cli::try_parse_from([
                "identitybench",
                "v6",
                "probe",
                "verify-official-audit",
                "--plan",
                "plan",
                "--run-dir",
                "bundle",
                "--declaration",
                "declaration",
                "--signature",
                "signature",
                "--registration",
                "registration",
                "--source-pin-preimage",
                "source",
                "--public-key-file",
                "key"
            ])
            .is_ok()
        );
        fs::write(root.join("source"), b"tampered").unwrap();
        assert!(verify().is_err());
        fs::write(root.join("source"), source).unwrap();
        fs::write(root.join("key"), [42u8; 32]).unwrap();
        assert!(verify().is_err());
        fs::write(root.join("key"), signer.public_key().as_ref()).unwrap();
        fs::write(dir.join("call-1.json"), "{}").unwrap();
        assert!(verify().is_err());
    }

    #[test]
    fn offline_preflight_reports_band_and_does_not_infer_trust() {
        let p = Plan {
            schema: SCHEMA.into(),
            binary_sha256: "0".repeat(64),
            spec_sha256: "0".repeat(64),
            base_adapter: json!({}),
            nonces: ["1".repeat(32), "2".repeat(32), "3".repeat(32)],
            system_canary: "4".repeat(32),
            maximum_calls: 3,
        };
        for (tokens, within) in [(39999, false), (40000, true), (50000, true), (50001, false)] {
            let body = json!({"usage":{"prompt_tokens":tokens}}).to_string();
            let call = json!({"wire_receipts":[{"response_body":body}], "payload":{"max_completion_tokens":123}});
            let evidence = preflight_evidence(&p, &call).unwrap();
            assert_eq!(evidence["canonical_sentinel_bytes"], 176000);
            assert_eq!(evidence["spec_input_token_band"]["within_band"], within);
            assert_eq!(evidence["requested_output_tokens"], 123);
            for field in [
                "vendor_identity_verified",
                "tls_peer_verified",
                "zero_data_retention_verified",
                "usage_trust_verified",
                "vendor_maximum_output_allowance_verified",
                "server_isolation_verified",
                "clean_room_eligibility",
            ] {
                assert!(evidence[field].is_null(), "{field}");
            }
            assert_eq!(evidence["ranked_admission"], false);
        }
    }
    #[test]
    fn offline_canary_binds_request_wire_model_usage_and_answer() {
        let p = Plan {
            schema: SCHEMA.into(),
            binary_sha256: "0".repeat(64),
            spec_sha256: "0".repeat(64),
            base_adapter: json!({"model":"fixture","expected_served_models":["fixture"],"effort":"transport_default","requested_output_tokens":100}),
            nonces: ["1".repeat(32), "2".repeat(32), "3".repeat(32)],
            system_canary: "4".repeat(32),
            maximum_calls: 3,
        };
        let req = transport_canaries(&p.nonces, &p.system_canary)
            .unwrap()
            .remove(0);
        let text = req.expected.join(" ");
        let usage = json!({"prompt_tokens":100,"completion_tokens":10,"total_tokens":110});
        let raw = json!({"model":"fixture","choices":[{"message":{"content":text},"finish_reason":"stop"}],"usage":usage});
        let body = raw.to_string();
        let call = json!({"payload":{"model":"fixture","messages":[{"role":"system","content":req.system},{"role":"user","content":req.user}],"max_completion_tokens":100},"response":{"text":text,"served_model":"fixture","error":null,"refused":false,"tool_calls":[],"raw":{"raw_usage":usage},"usage":{"input_tokens":100,"output_tokens":10,"cache_read_tokens":null,"cache_write_tokens":null,"reasoning_tokens":null}},"wire_receipts":[{"http_status":200,"attempt":1,"body_redacted":false,"body_quarantined":false,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"response_body":body}]});
        assert!(inspect(&p, 0, &call));
        let mut observed_plan = p.clone();
        observed_plan.base_adapter["endpoint_observation"] =
            json!("xai_response_metadata_diagnostic_v1");
        observed_plan.base_adapter["route_sha256"] = json!(protocol::digest("https://api.x.ai/v1"));
        assert!(!inspect(&observed_plan, 0, &call));
        let mut observed_call = call.clone();
        observed_call["wire_receipts"][0]["endpoint_observation"] = json!({
            "final_url_sha256":protocol::digest("https://api.x.ai/v1/chat/completions"),
            "tls_peer_certificate_sha256":null,"tls_version":"unknown_or_other",
            "zero_data_retention":"reported_true"
        });
        assert!(inspect(&observed_plan, 0, &observed_call));
        observed_call["wire_receipts"][0]["endpoint_observation"]["final_url_sha256"] =
            json!("0".repeat(64));
        assert!(!inspect(&observed_plan, 0, &observed_call));
        let mut empty_calls = call.clone();
        let mut body: Value = serde_json::from_str(
            empty_calls["wire_receipts"][0]["response_body"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        body["choices"][0]["message"]["tool_calls"] = json!([]);
        let body = body.to_string();
        empty_calls["wire_receipts"][0]["response_body"] = json!(body);
        empty_calls["wire_receipts"][0]["original_body_sha256"] = json!(protocol::digest(&body));
        empty_calls["wire_receipts"][0]["original_body_bytes"] = json!(body.len());
        assert!(inspect(&p, 0, &empty_calls));
        let mut alias_plan = p.clone();
        alias_plan.base_adapter["expected_served_models"] = json!(["served-fixture"]);
        let mut alias_call = empty_calls.clone();
        let mut alias_body: Value = serde_json::from_str(
            alias_call["wire_receipts"][0]["response_body"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        alias_body["model"] = json!("served-fixture");
        let alias_body = alias_body.to_string();
        alias_call["response"]["served_model"] = json!("served-fixture");
        alias_call["wire_receipts"][0]["response_body"] = json!(alias_body);
        alias_call["wire_receipts"][0]["original_body_sha256"] =
            json!(protocol::digest(&alias_body));
        alias_call["wire_receipts"][0]["original_body_bytes"] = json!(alias_body.len());
        assert!(inspect(&alias_plan, 0, &alias_call));
        assert!(!inspect(&p, 0, &alias_call));
        let mut invalid = empty_calls.clone();
        let mut body: Value = serde_json::from_str(
            invalid["wire_receipts"][0]["response_body"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        body["choices"][0]["message"]["tool_calls"] = json!([{}]);
        let body = body.to_string();
        invalid["wire_receipts"][0]["response_body"] = json!(body);
        invalid["wire_receipts"][0]["original_body_sha256"] = json!(protocol::digest(&body));
        invalid["wire_receipts"][0]["original_body_bytes"] = json!(body.len());
        assert!(!inspect(&p, 0, &invalid));
        for pointer in [
            "/payload/model",
            "/response/text",
            "/response/served_model",
            "/response/raw/raw_usage/prompt_tokens",
            "/wire_receipts/0/original_body_sha256",
        ] {
            let mut bad = call.clone();
            *bad.pointer_mut(pointer).unwrap() = json!("altered");
            assert!(!inspect(&p, 0, &bad), "{pointer}");
        }
    }
}
