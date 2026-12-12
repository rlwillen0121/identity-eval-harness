//! Neutral three-call transport probes. Local receipts are diagnostics, not attestations.
use super::*;
use ib_v6::capabilities::{Capability, capability, neutral_capability};
use ib_v6::protocol::probe_policy::{
    AttemptDecision, AttemptDisposition, MAX_PRE_INFERENCE_RETRIES, ObservedUsage,
    PreInferenceTrust, ProbeGuard, SpendPolicy,
};
use ib_v6::protocol::probe_requests::{FILLER_ID, transport_canaries};
use ib_v6::protocol::{CpaDevAdapter, DevModelConfig, ResponseJournal};
use serde::{Deserialize, Serialize};
use std::io::Read;

const SCHEMA: &str = "identitybench.v6.transport-probe.v6";

#[derive(Debug, Args)]
pub struct ProbeArgs {
    #[command(subcommand)]
    command: ProbeCommand,
}
#[derive(Debug, Subcommand)]
enum ProbeCommand {
    /// Preregister fresh neutral requests and source-reviewed capability; no inference.
    /// With --native-cli, preregister the four-call process-boundary probe instead.
    Plan {
        #[arg(long)]
        model: String,
        #[arg(long)]
        effort: String,
        #[arg(
            long,
            required_unless_present_any = ["native_cli", "openai_endpoint_url_env", "synthetic_api_key_env"],
            conflicts_with = "native_cli"
        )]
        max_output_tokens: Option<u64>,
        #[arg(long)]
        out: PathBuf,
        /// Register only the short system-channel capture preflight; it cannot pass the full set.
        #[arg(long, conflicts_with = "native_cli")]
        short_system_canary: bool,
        #[command(flatten)]
        native: probe_native::NativeArgs,
        #[command(flatten)]
        endpoint: probe_endpoint::EndpointArgs,
    },
    /// Execute registered neutral requests; retries require dispatch-bound signed pre-inference proof.
    /// A process-boundary plan is executed once and never retried.
    Execute {
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, required = true)]
        authorize_neutral_probe: bool,
        #[command(flatten)]
        native: probe_native::NativeArgs,
        #[command(flatten)]
        endpoint: probe_endpoint::EndpointArgs,
    },
    /// Verify a retained neutral endpoint probe and an independently signed audit declaration offline.
    VerifyOfficialAudit {
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        run_dir: PathBuf,
        #[arg(long)]
        declaration: PathBuf,
        #[arg(long)]
        signature: PathBuf,
        #[arg(long)]
        registration: PathBuf,
        /// Exact source-pin preimage; composite digests do not prove their constituent files.
        #[arg(long)]
        source_pin_preimage: PathBuf,
        /// Independently pinned 32-byte Ed25519 public key.
        #[arg(long)]
        public_key_file: PathBuf,
    },
    /// Recompute verdicts from local request and provider-wire receipts. Never dispatches.
    Verify {
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        run_dir: PathBuf,
        #[command(flatten)]
        native: probe_native::NativeArgs,
        #[command(flatten)]
        endpoint: probe_endpoint::EndpointArgs,
    },
}

// Exact source-reviewed tuples only. A caller's JSON or a returned alias cannot add a pin.
pub(super) fn calibrated_capability(model: &str, effort: &str, allowance: u64) -> Result<Value> {
    Ok(serde_json::to_value(capability(model, effort, allowance)?)?)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ProbeRequest {
    kind: String,
    system: String,
    user: String,
    expected: Vec<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProbeScope {
    TransportCanaries,
    ShortSystemCanary,
}
impl ProbeScope {
    fn maximum_calls(self) -> usize {
        match self {
            Self::TransportCanaries => 3,
            Self::ShortSystemCanary => 1,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    scope: ProbeScope,
    registered_unix_millis: u128,
    binary_sha256: String,
    spec_sha256: String,
    system_sha256: String,
    route_sha256: String,
    adapter: Value,
    base_adapter: Value,
    capability: Capability,
    nonces: [String; 3],
    system_canary: String,
    requests: Vec<ProbeRequest>,
    maximum_calls: usize,
    retries: usize,
    spend_policy: SpendPolicy,
    spend_nonce: String,
    pre_inference_trust: Value,
    ranked_admission: bool,
}
fn nonce() -> Result<String> {
    let mut b = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(protocol::digest(b)[..32].to_owned())
}
const MIN_SENTINEL_INPUT_TOKENS: u64 = 40_000;
const MAX_SENTINEL_INPUT_TOKENS: u64 = 50_000;
/// The three neutral requests are built once, in the library, for this probe and the
/// process-boundary probe alike.
fn requests(nonces: &[String; 3], canary: &str) -> Result<Vec<ProbeRequest>> {
    Ok(transport_canaries(nonces, canary)?
        .into_iter()
        .map(|request| ProbeRequest {
            kind: request.kind.into(),
            system: request.system,
            user: request.user,
            expected: request.expected,
        })
        .collect())
}
fn scoped_requests(
    nonces: &[String; 3],
    canary: &str,
    scope: ProbeScope,
) -> Result<Vec<ProbeRequest>> {
    let mut requests = requests(nonces, canary)?;
    if scope == ProbeScope::ShortSystemCanary {
        requests.truncate(1);
    }
    Ok(requests)
}
fn probe_fingerprint_value(base_adapter: &Value) -> Value {
    let mut value = base_adapter.clone();
    value["capability_registry_version"] = json!(ib_v6::capabilities::REGISTRY_VERSION);
    value["neutral_probe_receipt_mode"] = json!(ib_providers::neutral_probe::WITNESS_SCHEMA);
    value["neutral_probe_padding"] = json!(FILLER_ID);
    value["sentinel_admission"] = json!({"exact_canonical_bytes":176000,"independent_markers":3,"token_count_is_admission_gate":false,"spend_policy":ib_v6::protocol::probe_policy::POLICY_ID});
    value
}
fn probe_fingerprint(adapter: &CpaDevAdapter) -> Value {
    probe_fingerprint_value(&adapter.fingerprint())
}
fn adapter(cap: &Capability) -> Result<CpaDevAdapter> {
    ensure!(
        cap.api == "responses"
            && cap.output_parameter == "max_output_tokens"
            && cap.wire_service_tier == "priority",
        "source-reviewed capability does not match this transport"
    );
    let adapter = CpaDevAdapter::from_global_cpa(DevModelConfig {
        model: cap.model.clone(),
        effort: cap.effort.clone(),
        max_output_tokens: Some(cap.max_output_tokens),
    })?;
    ensure!(
        cap.transport_mode
            .as_deref()
            .is_none_or(|mode| adapter.fingerprint()["transport_mode"] == mode),
        "capability transport mode differs from exact adapter"
    );
    Ok(adapter)
}
fn validate(plan: &Plan, root: &Path, executable: &Path) -> Result<()> {
    ensure!(
        plan.schema == SCHEMA
            && plan.maximum_calls == plan.scope.maximum_calls()
            && plan.retries == usize::from(MAX_PRE_INFERENCE_RETRIES)
            && !plan.ranked_admission,
        "invalid probe contract"
    );
    ensure!(
        plan.capability
            == neutral_capability(
                &plan.capability.model,
                &plan.capability.effort,
                plan.capability.max_output_tokens
            )?,
        "unrecognized capability evidence"
    );
    ensure!(
        plan.spend_policy
            == SpendPolicy::for_model(&plan.capability.model, plan.capability.max_output_tokens)?
            && valid_digest(&plan.spend_nonce),
        "invalid prospective spend policy"
    );
    ensure!(
        plan.capability.evidence_sha256.len() == 64,
        "reviewed capability evidence is not pinned; refusing spend"
    );
    ensure!(
        plan.binary_sha256 == protocol::digest(fs::read(executable)?)
            && plan.spec_sha256 == protocol::digest(fs::read(root.join("SPEC-v6.md"))?)
            && plan.system_sha256 == protocol::digest(dev::SYSTEM),
        "probe candidate changed"
    );
    ensure!(
        plan.nonces
            .iter()
            .all(|n| n.len() == 32 && n.bytes().all(|c| c.is_ascii_hexdigit()))
            && plan.system_canary.len() == 32,
        "invalid probe challenge"
    );
    ensure!(
        plan.requests == scoped_requests(&plan.nonces, &plan.system_canary, plan.scope)?,
        "probe request differs from preregistration"
    );
    ensure!(
        plan.base_adapter.is_object(),
        "probe base adapter must be an object"
    );
    ensure!(
        plan.capability
            .transport_mode
            .as_deref()
            .is_none_or(|mode| plan.base_adapter["transport_mode"] == mode),
        "registered capability transport mode differs from adapter"
    );
    ensure!(
        plan.adapter == probe_fingerprint_value(&plan.base_adapter),
        "neutral probe fingerprint differs from registered base adapter"
    );
    Ok(())
}
fn probe_json_file(path: &Path) -> Result<Value> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && metadata.len() <= 16 * 1024 * 1024,
        "probe input must be a bounded regular file"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn fresh_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}
fn expected_payload(plan: &Plan, request: &ProbeRequest) -> Value {
    let mut payload = json!({
        "model":plan.capability.model,
        "max_output_tokens":plan.capability.max_output_tokens,
        "reasoning":{"effort":plan.capability.effort},
        "service_tier":"priority",
        "instructions":request.system,
        "input":[{"role":"user","content":request.user}],
        "store":false
    });
    if plan.capability.transport_mode.as_deref() == Some("responses_sse_provisional") {
        payload["stream"] = json!(true);
    }
    payload
}
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn witness_matches(plan: &Plan, payload: &Value, response: &Value, wire: &Value) -> bool {
    use ib_providers::neutral_probe::{NeutralProbeWitness, WITNESS_SCHEMA};
    let Ok(witness) =
        serde_json::from_value::<NeutralProbeWitness>(wire["neutral_probe_witness"].clone())
    else {
        return false;
    };
    let Some(text) = response["text"].as_str() else {
        return false;
    };
    let request_digest = protocol::digest(json!(payload).to_string());
    let frame_valid =
        if plan.capability.transport_mode.as_deref() == Some("responses_sse_provisional") {
            witness.framing == "sse_response_completed"
        } else {
            matches!(
                witness.framing.as_str(),
                "json_response_completed" | "sse_response_completed"
            )
        };
    let body_bound = wire["original_body_sha256"] == witness.original_body_sha256
        && wire["original_body_bytes"] == witness.original_body_bytes
        && valid_digest(&witness.original_body_sha256)
        && witness.original_body_bytes > 0;
    let retained_body_matches = wire["response_body"].as_str().is_none_or(|body| {
        protocol::digest(body) == witness.original_body_sha256
            && body.len() == witness.original_body_bytes
    });
    let structure_valid = witness.completed
        && witness.all_output_categories_valid
        && witness.no_native_tool_activity
        && witness.output_items == witness.message_items + witness.reasoning_items
        && witness.message_items > 0
        && witness.output_text_parts > 0
        && valid_digest(&witness.response_id_sha256);
    let text_bound = witness.output_text_sha256 == protocol::digest(text)
        && witness.output_text_bytes == text.len()
        && text.len() <= protocol::MAX_VISIBLE_OUTPUT_BYTES;
    let alias_bound = witness.returned_alias_sha256
        == protocol::digest(&plan.capability.expected_served_alias)
        && response["served_model"] == plan.capability.expected_served_alias;
    let expected_error =
        wire["error_class"].is_null() || wire["error_class"] == "credential_field_quarantined";
    witness.schema == WITNESS_SCHEMA
        && witness.effective_request_sha256 == request_digest
        && frame_valid
        && body_bound
        && retained_body_matches
        && structure_valid
        && text_bound
        && alias_bound
        && expected_error
}
fn capacity_evidence(request: &ProbeRequest, response: &Value) -> Value {
    let usage = &response["raw"]["raw_usage"];
    let input = usage["input_tokens"].as_u64();
    let cache = usage["input_tokens_details"]["cached_tokens"].as_u64();
    let status = if request.kind != "sentinel" {
        "not_applicable"
    } else {
        match input {
            None => "unmeasured",
            Some(n) if cache.is_some_and(|cached| cached > n) => "inconsistent_usage",
            Some(n) if n < MIN_SENTINEL_INPUT_TOKENS => "below_legacy_v5_band",
            Some(n) if n > MAX_SENTINEL_INPUT_TOKENS => "above_legacy_v5_band",
            Some(_) => "within_legacy_v5_band",
        }
    };
    json!({"status":status,"inclusive_input_tokens":input,"reported_cached_input_tokens":cache,
        "minimum_inclusive":MIN_SENTINEL_INPUT_TOKENS,"maximum_inclusive":MAX_SENTINEL_INPUT_TOKENS,
        "source":"adapter_reported_raw_usage.input_tokens","admission_gate":false,"vendor_telemetry_attested":false})
}
fn inspect_call(plan: &Plan, request: &ProbeRequest, record: &Value) -> Value {
    let payload = &record["payload"];
    let response = &record["response"];
    let wire = record["wire_receipts"]
        .as_array()
        .filter(|w| w.len() == 1)
        .and_then(|w| w.first());
    let payload_matches = *payload == expected_payload(plan, request);
    let no_local_native_tools = payload.get("tools").is_none()
        && response["tool_calls"].as_array().is_some_and(Vec::is_empty)
        && response["raw"]["native_tool_activity"] != true;
    let wire_matches = wire.is_some_and(|wire| {
        wire["http_status"] == 200
            && wire["attempt"] == 1
            && wire["neutral_probe_rejection"].is_null()
            && witness_matches(plan, payload, response, wire)
    });
    let text = response["text"].as_str().unwrap_or("");
    let challenge_matches = request.expected.iter().all(|nonce| text.contains(nonce));
    let successful = response["error"].is_null() && response["refused"] == false;
    let served_identity_status = match response["served_model"].as_str() {
        None => "unmeasured",
        Some(alias) if alias == plan.capability.expected_served_alias => "matches_exact_pin",
        Some(_) => "served_identity_mismatch",
    };
    let capacity = capacity_evidence(request, response);
    let capacity_passed =
        request.kind != "sentinel" || capacity["status"] == "within_legacy_v5_band";
    let passed =
        wire_matches && payload_matches && no_local_native_tools && challenge_matches && successful;
    json!({
        "kind":request.kind,"passed":passed,
        "legacy_v5_token_band_diagnostic":capacity,
        "canonical_sentinel_passed":request.kind=="sentinel" && passed,
        "legacy_v5_band_diagnostic_only":capacity_passed,
        "wire_structure_matches_normalized_text":wire_matches,
        "canonical_request_matches":payload_matches,
        "independent_challenge_matches":challenge_matches,
        "no_native_tools_in_local_request_or_response":no_local_native_tools && wire_matches,
        "http_status":wire.map(|w|w["http_status"].clone()),
        "served_alias":response["served_model"],
        "expected_served_alias":plan.capability.expected_served_alias,
        "served_identity_status":served_identity_status,
        "body_quarantined":wire.map(|w|w["body_quarantined"].clone()),
        "capture_rejected":wire.is_some_and(|w|w["neutral_probe_rejection"].is_string()),
        "response_sha256":protocol::digest(text),
        "request_bytes":request.system.len()+request.user.len()
    })
}
fn verdict(plan: &Plan, calls: &[Value]) -> Value {
    let rows = plan
        .requests
        .iter()
        .enumerate()
        .map(|(i, request)| {
            calls.get(i).map_or_else(
                || json!({"kind":request.kind,"passed":false,"reason":"missing_call"}),
                |record| inspect_call(plan, request, record),
            )
        })
        .collect::<Vec<_>>();
    json!({
        "schema":SCHEMA,
        "plan_value_sha256":protocol::digest(json!(plan).to_string()),
        "binary_sha256":plan.binary_sha256,"spec_sha256":plan.spec_sha256,
        "system_sha256":plan.system_sha256,"route_sha256":plan.route_sha256,
        "capability":plan.capability,"adapter":plan.adapter,
        "probe_scope":plan.scope,
        "calibrated_capability_admitted":capability(&plan.capability.model,&plan.capability.effort,plan.capability.max_output_tokens).is_ok(),
        "neutral_route_qualification_only":plan.capability.qualification_scope=="neutral_route_qualification_only",
        "transport_canaries_passed":plan.scope==ProbeScope::TransportCanaries && calls.len()==3 && rows.iter().all(|r|r["passed"]==true),
        "capture_preflight_passed":plan.scope==ProbeScope::ShortSystemCanary && calls.len()==1 && rows.iter().all(|r|r["passed"]==true),
        "ranked_admission":false,"vendor_identity_verified":false,"model_revision_verified":false,
        "provider_tool_isolation_verified":false,"service_tier_delivery_verified":false,
        "probes":rows,
        "limitations":[
            "Local unsigned capture-bound structural evidence only. Served alias does not attest vendor identity or exact model revision.",
            "Quarantined bodies remain withheld. A structural witness records local output categories and text hashes, not remote provider isolation.",
            "The v6 sentinel admission uses exact canonical bytes and three independent markers; token counts are telemetry. A separate prospective family spend ceiling stops further dispatch on missing, inconsistent, or excessive usage. Earlier v5 band outcomes remain unchanged.",
            "Passing canaries does not satisfy full run admission or authorize panel dispatch."
        ]
    })
}

fn guard_for(plan: &Plan) -> Result<ProbeGuard> {
    ProbeGuard::new_with_nonce(
        plan.spend_policy.clone(),
        plan.maximum_calls,
        &plan.binary_sha256,
        &plan.route_sha256,
        &plan.spend_nonce,
    )
}
fn disposition(
    plan: &Plan,
    call: &Value,
    trust: &PreInferenceTrust,
    observed: u64,
) -> AttemptDisposition {
    let Some(wire) = call["wire_receipts"]
        .as_array()
        .filter(|a| a.len() == 1)
        .and_then(|a| a.first())
    else {
        return AttemptDisposition::Ambiguous;
    };
    if wire["http_status"] == 200 && call["response"]["error"].is_null() {
        return AttemptDisposition::Completed;
    }
    verified_wire_rejection(plan, call, wire, trust, observed)
        .map_or(AttemptDisposition::Ambiguous, |proof| {
            AttemptDisposition::VerifiedPreInference(Box::new(proof))
        })
}
fn verified_wire_rejection(
    plan: &Plan,
    call: &Value,
    wire: &Value,
    trust: &PreInferenceTrust,
    observed: u64,
) -> Option<ib_v6::protocol::probe_policy::VerifiedPreInference> {
    if wire["body_redacted"] == true || wire["body_quarantined"] == true {
        return None;
    }
    let body = wire["response_body"].as_str()?;
    let status = u16::try_from(wire["http_status"].as_u64()?).ok()?;
    if wire["original_body_sha256"] != protocol::digest(body)
        || wire["original_body_bytes"] != body.len()
    {
        return None;
    }
    trust.verify_error(
        body.as_bytes(),
        status,
        &protocol::digest(call["payload"].to_string()),
        &plan.binary_sha256,
        &plan.route_sha256,
        observed,
    )
}

fn guarded_verdict(plan: &Plan, calls: &[Value], guard: &ProbeGuard) -> Value {
    let mut receipt = verdict(plan, calls);
    let summary = guard.summary();
    let complete = summary["halted"] == false && summary["logical_calls_completed"] == calls.len();
    receipt["byte_marker_transport_canaries_passed"] = receipt["transport_canaries_passed"].clone();
    receipt["transport_canaries_passed"] =
        json!(receipt["transport_canaries_passed"] == true && complete);
    receipt["capture_preflight_passed"] =
        json!(receipt["capture_preflight_passed"] == true && complete);
    receipt["spend_guard"] = summary;
    receipt
}
fn verify_bundle(plan: &Plan, dir: &Path) -> Result<(Value, u8)> {
    verify_bundle_with_trust(plan, dir, &PreInferenceTrust::from_global_cpa()?)
}
fn verify_bundle_with_trust(
    plan: &Plan,
    dir: &Path,
    trust: &PreInferenceTrust,
) -> Result<(Value, u8)> {
    let captured: Plan =
        serde_json::from_value(probe_json_file(&dir.join("preregistration.json"))?)?;
    ensure!(
        serde_json::to_value(&captured)? == serde_json::to_value(plan)?,
        "probe preregistration mismatch"
    );
    ensure!(
        trust.fingerprint() == plan.pre_inference_trust,
        "pre-inference trust pins changed"
    );
    let ledger = dir.join("ledger.jsonl");
    let metadata = fs::symlink_metadata(&ledger)?;
    ensure!(
        metadata.is_file() && metadata.len() <= 64 * 1024 * 1024,
        "probe ledger must be bounded regular file"
    );
    let events = fs::read_to_string(ledger)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        !events.is_empty()
            && events.len().is_multiple_of(5)
            && events.len() <= plan.maximum_calls * 15,
        "incomplete or extra probe ledger events"
    );
    let scratch = tempfile::tempdir()?;
    let replay_journal = ResponseJournal::create(scratch.path().join("guard.jsonl"))?;
    let mut guard = guard_for(plan)?;
    let mut calls = Vec::new();
    let mut logical = 0usize;
    let mut last_was_retry = false;
    for group in events.as_chunks::<5>().0 {
        ensure!(logical < plan.requests.len(), "extra logical probe call");
        let request = &plan.requests[logical];
        let payload = expected_payload(plan, request);
        let request_sha = protocol::digest(payload.to_string());
        let reservation = guard.reserve(&request.kind, &request_sha, &replay_journal)?;
        let saved = probe_json_file(&dir.join(format!(
            "call-{logical}-attempt-{}.json",
            reservation.attempt
        )))?;
        let call = &saved["record"];
        let observed = saved["observed_unix_s"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("missing attempt capture time"))?;
        ensure!(
            observed >= u64::try_from(plan.registered_unix_millis / 1000)?,
            "capture predates registration"
        );
        ensure!(
            group[0]["event"] == "neutral_spend_reserved"
                && group[0]["reservation"] == json!(reservation)
                && group[0]["policy"] == json!(plan.spend_policy)
                && saved["reservation"] == json!(reservation),
            "spend reservation mismatch"
        );
        ensure!(
            group[1]["event"] == "probe_dispatch_reserved"
                && group[1]["payload"] == call["payload"]
                && group[1]["payload_sha256"] == protocol::digest(call["payload"].to_string())
                && call["payload"] == payload,
            "probe reservation mismatch"
        );
        ensure!(
            group[2]["event"] == "probe_wire_response"
                && group[2]["wire"] == call["wire_receipts"][0]
                && group[3]["event"] == "probe_completed"
                && group[3]["record"] == *call,
            "probe differs from durable ledger"
        );
        let decision = guard.settle_at(
            &reservation,
            ObservedUsage::from_response(&call["response"]),
            disposition(plan, call, trust, observed),
            &replay_journal,
            Some(observed),
        )?;
        let replay = fs::read_to_string(scratch.path().join("guard.jsonl"))?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            group[4] == *replay.last().unwrap() && saved["decision"] == json!(decision),
            "spend settlement mismatch"
        );
        last_was_retry = matches!(decision, AttemptDecision::Retry { .. });
        if !last_was_retry {
            ensure!(
                probe_json_file(&dir.join(format!("call-{logical}.json")))? == *call,
                "final logical attempt differs"
            );
            calls.push(call.clone());
            logical += 1;
        }
    }
    ensure!(!last_was_retry, "unfinished attested retry reservation");
    ensure!(
        !dir.join(format!("call-{logical}.json")).exists(),
        "extra probe call"
    );
    let receipt = guarded_verdict(plan, &calls, &guard);
    ensure!(
        probe_json_file(&dir.join("probe-receipt.json"))? == receipt,
        "probe receipt does not reproduce"
    );
    let code = if receipt["transport_canaries_passed"] == true
        || receipt["capture_preflight_passed"] == true
    {
        0
    } else {
        3
    };
    Ok((receipt, code))
}
/// Authoritative local probe gate for a native calibrated run. No inference occurs here.
pub(super) fn verify_calibrated_probe(
    root: &Path,
    executable: &Path,
    run_dir: &Path,
    base_adapter: &Value,
) -> Result<Value> {
    let path = run_dir.join("preregistration.json");
    let plan: Plan = serde_json::from_value(probe_json_file(&path)?)?;
    validate(&plan, root, executable)?;
    ensure!(
        plan.scope == ProbeScope::TransportCanaries,
        "short diagnostic cannot supply calibrated transport admission"
    );
    let full = capability(
        &plan.capability.model,
        &plan.capability.effort,
        plan.capability.max_output_tokens,
    )?;
    ensure!(
        full == plan.capability,
        "neutral-only capability cannot supply calibrated admission"
    );
    ensure!(
        plan.base_adapter == *base_adapter,
        "native run adapter differs from exact preregistered base adapter"
    );
    let actual = adapter(&plan.capability)?;
    ensure!(
        actual.fingerprint() == *base_adapter && actual.route_sha256()? == plan.route_sha256,
        "current native adapter or protected route differs from probe"
    );
    let (receipt, code) = verify_bundle(&plan, run_dir)?;
    ensure!(
        code == 0
            && receipt["transport_canaries_passed"] == true
            && receipt["calibrated_capability_admitted"] == true,
        "calibrated run requires a complete passing same-binary v6 transport probe and spend guard"
    );
    Ok(json!({"schema":"identitybench.v6.calibrated-probe-pin.v1",
        "probe_plan_sha256":protocol::digest(fs::read(path)?),
        "probe_receipt_sha256":protocol::digest(fs::read(run_dir.join("probe-receipt.json"))?),
        "binary_sha256":plan.binary_sha256,"spec_sha256":plan.spec_sha256,
        "base_adapter_sha256":protocol::digest(base_adapter.to_string()),
        "route_sha256":plan.route_sha256,"capability":plan.capability,
        "transport_canaries_passed":true,"token_capacity_passed":true,"token_capacity_compatibility_definition":"canonical_sentinel_and_separate_spend_guard_no_minimum_token_gate","ranked_admission":false}))
}

pub async fn execute(root: &Path, executable: &Path, args: ProbeArgs) -> Result<(Value, u8)> {
    match args.command {
        ProbeCommand::Plan {
            model,
            effort,
            max_output_tokens,
            out,
            short_system_canary,
            native,
            endpoint,
        } => {
            if endpoint.requested() {
                ensure!(
                    !native.requested() && !short_system_canary,
                    "incompatible probe modes"
                );
                return probe_endpoint::plan(
                    executable,
                    &model,
                    &effort,
                    max_output_tokens,
                    &resolve(root, &out),
                    &endpoint,
                );
            }
            if native.requested() {
                return probe_native::plan(root, executable, &model, &effort, &out, &native).await;
            }
            let max_output_tokens = max_output_tokens.context("--max-output-tokens is required")?;
            let cap = neutral_capability(&model, &effort, max_output_tokens)?;
            ensure!(
                cap.evidence_sha256.len() == 64,
                "reviewed capability evidence is not pinned"
            );
            let provider = adapter(&cap)?;
            ensure!(
                provider.fingerprint()["output_parameter"] == "max_output_tokens",
                "probe requires Responses transport"
            );
            let nonces = [nonce()?, nonce()?, nonce()?];
            let system_canary = nonce()?;
            let scope = if short_system_canary {
                ProbeScope::ShortSystemCanary
            } else {
                ProbeScope::TransportCanaries
            };
            let plan = Plan {
                schema: SCHEMA.into(),
                scope,
                registered_unix_millis: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis(),
                binary_sha256: protocol::digest(fs::read(executable)?),
                spec_sha256: protocol::digest(fs::read(root.join("SPEC-v6.md"))?),
                system_sha256: protocol::digest(dev::SYSTEM),
                route_sha256: provider.route_sha256()?,
                adapter: probe_fingerprint(&provider),
                base_adapter: provider.fingerprint(),
                requests: scoped_requests(&nonces, &system_canary, scope)?,
                nonces,
                system_canary,
                capability: cap,
                maximum_calls: scope.maximum_calls(),
                retries: usize::from(MAX_PRE_INFERENCE_RETRIES),
                spend_policy: SpendPolicy::for_model(&model, max_output_tokens)?,
                spend_nonce: format!("{}{}", nonce()?, nonce()?),
                pre_inference_trust: PreInferenceTrust::from_global_cpa()?.fingerprint(),
                ranked_admission: false,
            };
            let out = resolve(root, &out);
            new_json(&out, &plan)?;
            Ok((
                json!({"plan":out,"plan_sha256":protocol::digest(fs::read(&out)?),"provider_calls":0,"maximum_calls":plan.maximum_calls,"probe_scope":scope,"ranked_admission":false}),
                0,
            ))
        }
        ProbeCommand::Execute {
            plan,
            out,
            authorize_neutral_probe,
            native,
            endpoint,
        } => {
            ensure!(
                authorize_neutral_probe,
                "neutral probe authorization required"
            );
            let path = resolve(root, &plan);
            let registered = probe_json_file(&path)?;
            if probe_endpoint::is_endpoint_plan(&registered) {
                ensure!(!native.requested(), "incompatible probe modes");
                return probe_endpoint::execute(executable, &path, &resolve(root, &out), &endpoint)
                    .await;
            }
            ensure!(!endpoint.requested(), "plan is not an endpoint probe");
            if probe_native::is_process_plan(&registered) {
                let out = resolve(root, &out);
                return probe_native::execute(root, executable, &path, &out, &native).await;
            }
            ensure!(!native.requested(), "plan is not a process-boundary probe");
            let plan: Plan = serde_json::from_value(registered)?;
            validate(&plan, root, executable)?;
            let provider = adapter(&plan.capability)?;
            ensure!(
                provider.route_sha256()? == plan.route_sha256
                    && probe_fingerprint(&provider) == plan.adapter
                    && provider.fingerprint() == plan.base_adapter,
                "probe route or adapter changed"
            );
            let out = resolve(root, &out);
            fresh_directory(&out)?;
            let mut marker = path.as_os_str().to_owned();
            marker.push(".dispatch-reserved.json");
            new_json(
                Path::new(&marker),
                &json!({"plan_sha256":protocol::digest(fs::read(&path)?),"out":out,"maximum_calls":plan.maximum_calls,"maximum_attempts":plan.maximum_calls*3,"retries":plan.retries}),
            )?;
            new_json(&out.join("preregistration.json"), &plan)?;
            let journal = ResponseJournal::create(out.join("ledger.jsonl"))?;
            let trust = PreInferenceTrust::from_global_cpa()?;
            ensure!(
                trust.fingerprint() == plan.pre_inference_trust,
                "pre-inference trust pins changed"
            );
            let mut guard = guard_for(&plan)?;
            let mut calls = Vec::new();
            'logical: for (i, request) in plan.requests.iter().enumerate() {
                loop {
                    let request_sha =
                        protocol::digest(expected_payload(&plan, request).to_string());
                    let reservation = guard.reserve(&request.kind, &request_sha, &journal)?;
                    let call = provider
                        .probe_call(&request.system, &request.user, &journal)
                        .await?;
                    let observed = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_secs();
                    let decision = guard.settle_at(
                        &reservation,
                        ObservedUsage::from_response(&call["response"]),
                        disposition(&plan, &call, &trust, observed),
                        &journal,
                        Some(observed),
                    )?;
                    new_json(
                        &out.join(format!("call-{i}-attempt-{}.json", reservation.attempt)),
                        &json!({"record":call,"observed_unix_s":observed,"reservation":reservation,"decision":decision}),
                    )?;
                    if matches!(decision, AttemptDecision::Retry { .. }) {
                        continue;
                    }
                    new_json(&out.join(format!("call-{i}.json")), &call)?;
                    let passed = inspect_call(&plan, request, &call)["passed"] == true;
                    calls.push(call);
                    if !passed || decision != AttemptDecision::Continue {
                        break 'logical;
                    }
                    break;
                }
            }
            let receipt = guarded_verdict(&plan, &calls, &guard);
            new_json(&out.join("probe-receipt.json"), &receipt)?;
            let code = if receipt["transport_canaries_passed"] == true
                || receipt["capture_preflight_passed"] == true
            {
                0
            } else {
                3
            };
            Ok((receipt, code))
        }
        ProbeCommand::VerifyOfficialAudit {
            plan,
            run_dir,
            declaration,
            signature,
            registration,
            source_pin_preimage,
            public_key_file,
        } => {
            let result = probe_endpoint::verify_official_audit(
                root,
                executable,
                &plan,
                &run_dir,
                &declaration,
                &signature,
                &registration,
                &source_pin_preimage,
                &public_key_file,
            )?;
            Ok((result, 0))
        }
        ProbeCommand::Verify {
            plan,
            run_dir,
            native,
            endpoint,
        } => {
            let registered = probe_json_file(&resolve(root, &plan))?;
            let dir = resolve(root, &run_dir);
            if probe_endpoint::is_endpoint_plan(&registered) {
                ensure!(
                    !native.requested() && !endpoint.requested(),
                    "endpoint verification needs no route"
                );
                ensure!(
                    registered == probe_json_file(&dir.join("preregistration.json"))?,
                    "probe plan differs from bundle"
                );
                let base = registered["base_adapter"].clone();
                return Ok((
                    probe_endpoint::verify_endpoint_probe(executable, &dir, &base, true)?,
                    0,
                ));
            }
            ensure!(!endpoint.requested(), "plan is not an endpoint probe");
            if probe_native::is_process_plan(&registered) {
                return probe_native::verify(root, executable, registered, &dir, &native).await;
            }
            ensure!(!native.requested(), "plan is not a process-boundary probe");
            let plan: Plan = serde_json::from_value(registered)?;
            validate(&plan, root, executable)?;
            verify_bundle(&plan, &dir)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ib_v6::protocol::MAX_REQUEST_BYTES;
    fn plan() -> Plan {
        let nonces = ["1".repeat(32), "2".repeat(32), "3".repeat(32)];
        let system_canary = "4".repeat(32);
        Plan {
            schema: SCHEMA.into(),
            scope: ProbeScope::TransportCanaries,
            registered_unix_millis: 1,
            binary_sha256: "0".repeat(64),
            spec_sha256: "0".repeat(64),
            system_sha256: protocol::digest(dev::SYSTEM),
            route_sha256: "0".repeat(64),
            adapter: probe_fingerprint_value(&json!({})),
            base_adapter: json!({}),
            capability: capability("gpt-6.2-sol", "medium", 128000).unwrap(),
            requests: requests(&nonces, &system_canary).unwrap(),
            nonces,
            system_canary,
            maximum_calls: 3,
            retries: usize::from(MAX_PRE_INFERENCE_RETRIES),
            spend_policy: SpendPolicy::for_model("gpt-6.2-sol", 128000).unwrap(),
            spend_nonce: "5".repeat(64),
            pre_inference_trust: PreInferenceTrust::default().fingerprint(),
            ranked_admission: false,
        }
    }
    // Explicit offline wire fixtures, never accepted as live test evidence.
    fn call(plan: &Plan, index: usize) -> Value {
        let r = &plan.requests[index];
        let text = r.expected.join(" ");
        let raw = json!({"id":format!("fixture-{index}"),"model":plan.capability.model,"status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}]});
        let body = serde_json::to_string(&raw).unwrap();
        let payload = expected_payload(plan, r);
        let witness = json!({"schema":ib_providers::neutral_probe::WITNESS_SCHEMA,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"effective_request_sha256":protocol::digest(payload.to_string()),"framing":"json_response_completed","returned_alias_sha256":protocol::digest(&plan.capability.model),"response_id_sha256":protocol::digest(format!("fixture-{index}")),"completed":true,"output_items":1,"message_items":1,"reasoning_items":0,"output_text_parts":1,"output_text_bytes":text.len(),"output_text_sha256":protocol::digest(&text),"all_output_categories_valid":true,"no_native_tool_activity":true,"opaque_reasoning_present":false});
        json!({"payload":payload,"response":{"text":text,"tool_calls":[],"error":null,"refused":false,"served_model":plan.capability.model,"raw":{"raw_usage":{"input_tokens":if index==1 {45000}else{100},"output_tokens":10,"total_tokens":if index==1{45010}else{110},"input_tokens_details":{"cached_tokens":if index==1{12000}else{0}}}},"usage":{"input_tokens":33000}},"wire_receipts":[{"http_status":200,"attempt":1,"response_body":body,"original_body_sha256":protocol::digest(&body),"original_body_bytes":body.len(),"body_redacted":false,"body_quarantined":false,"neutral_probe_witness":witness}]})
    }
    #[test]
    fn exact_envelope_and_challenge_positions() {
        let p = plan();
        let r = &p.requests[1];
        assert_eq!(r.system.len() + r.user.len(), MAX_REQUEST_BYTES);
        for (i, n) in p.nonces.iter().enumerate() {
            assert_eq!(r.user.matches(n).count(), 1);
            let offset = r.system.len() + r.user.find(n).unwrap();
            if i == 0 {
                assert!((1000..2500).contains(&offset));
            } else {
                assert_eq!(offset, [1000, 88000, 175500][i]);
            }
        }
        assert_eq!(p.requests[0].kind, "system_canary");
        assert!(!p.requests[0].user.contains(&p.system_canary));
        assert!(
            p.requests
                .iter()
                .all(|r| !r.user.contains("company/handbook"))
        );
    }
    #[test]
    fn short_canary_preflight_is_separate_and_full_plan_starts_with_it() {
        let mut p = plan();
        assert_eq!(p.requests[0].kind, "system_canary");
        assert!(p.requests[0].system.len() + p.requests[0].user.len() < 2500);
        assert_eq!(p.requests[1].kind, "sentinel");
        p.scope = ProbeScope::ShortSystemCanary;
        p.maximum_calls = p.scope.maximum_calls();
        p.requests = scoped_requests(&p.nonces, &p.system_canary, p.scope).unwrap();
        let result = verdict(&p, &[call(&p, 0)]);
        assert_eq!(result["capture_preflight_passed"], true);
        assert_eq!(result["transport_canaries_passed"], false);
        assert_eq!(p.requests.len(), 1);
    }
    #[test]
    fn nested_records_are_valid_and_representative_without_whitespace_padding() {
        let p = plan();
        let request = &p.requests[1];
        let array_start = request.user.find('[').unwrap();
        let rows: Vec<String> = serde_json::from_str(&request.user[array_start..]).unwrap();
        let records = rows
            .iter()
            .filter_map(|row| serde_json::from_str::<Value>(row).ok())
            .filter(|row| row.get("person_id").is_some())
            .collect::<Vec<_>>();
        assert!(records.len() > 400);
        assert!(
            records
                .iter()
                .all(|row| row["employment"].is_object() && row["policy"].is_object())
        );
        assert!(!request.user.contains(&" ".repeat(32)));
        assert_eq!(requests(&p.nonces, &p.system_canary).unwrap(), p.requests);
        // Independently reproduced with local tiktoken 0.14.0/o200k_base: 45,762 tokens.
        // This pins the exact reference bytes, not the vendor tokenizer or live usage.
        assert_eq!(
            protocol::digest(format!("{}{}", request.system, request.user)),
            "d41096bc7a882d91f751efbbd54bc6dc55b9acdc2d2310ef8c88ff8faf4b9578"
        );
    }
    #[test]
    fn legacy_v5_band_is_diagnostic_and_not_v6_byte_marker_admission() {
        let p = plan();
        for (input, status) in [
            (8000, "below_legacy_v5_band"),
            (32000, "below_legacy_v5_band"),
            (40000, "within_legacy_v5_band"),
            (45000, "within_legacy_v5_band"),
            (50000, "within_legacy_v5_band"),
            (50001, "above_legacy_v5_band"),
        ] {
            let mut calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
            calls[1]["response"]["raw"]["raw_usage"]["input_tokens"] = json!(input);
            calls[1]["response"]["raw"]["raw_usage"]["input_tokens_details"]["cached_tokens"] =
                json!(0);
            let receipt = verdict(&p, &calls);
            assert_eq!(
                receipt["probes"][1]["legacy_v5_token_band_diagnostic"]["status"],
                status
            );
            assert_eq!(
                receipt["probes"][1]["legacy_v5_token_band_diagnostic"]["inclusive_input_tokens"],
                input
            );
            assert_eq!(receipt["transport_canaries_passed"], true);
        }
        let mut calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
        calls[1]["response"]["raw"]["raw_usage"]["input_tokens"] = Value::Null;
        calls[1]["response"]["usage"]["input_tokens"] = json!(45000);
        let receipt = verdict(&p, &calls);
        assert_eq!(
            receipt["probes"][1]["legacy_v5_token_band_diagnostic"]["status"],
            "unmeasured"
        );
        assert_eq!(receipt["transport_canaries_passed"], true);
        calls[1]["response"]["raw"]["raw_usage"]["input_tokens"] = json!(45000);
        calls[1]["response"]["raw"]["raw_usage"]["input_tokens_details"]["cached_tokens"] =
            json!(45001);
        assert_eq!(
            verdict(&p, &calls)["probes"][1]["legacy_v5_token_band_diagnostic"]["status"],
            "inconsistent_usage"
        );
    }
    #[test]
    fn inclusive_input_preserves_cache_and_avoids_normalized_semantic_assumptions() {
        let p = plan();
        let record = call(&p, 1);
        let evidence = capacity_evidence(&p.requests[1], &record["response"]);
        assert_eq!(evidence["inclusive_input_tokens"], 45000);
        assert_eq!(evidence["reported_cached_input_tokens"], 12000);
        assert_eq!(record["response"]["usage"]["input_tokens"], 33000);
        assert_eq!(evidence["status"], "within_legacy_v5_band");
    }
    #[test]
    fn neutral_vendor_allowlist_never_promotes_calibrated_capability() {
        for (model, allowance) in [
            ("claude-opus-5-5-high", 128000),
            ("claude-sonnet-5-5-high", 128000),
            ("gemini-4-argon-high", 32768),
        ] {
            let mut p = plan();
            p.capability = neutral_capability(model, "high", allowance).unwrap();
            assert_eq!(p.capability.expected_served_alias, model);
            assert!(calibrated_capability(model, "high", allowance).is_err());
            let calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
            let result = verdict(&p, &calls);
            assert_eq!(result["transport_canaries_passed"], true);
            assert_eq!(result["neutral_route_qualification_only"], true);
            assert_eq!(result["calibrated_capability_admitted"], false);
        }
        let provisional = neutral_capability("gemini-4-argon-high", "high", 65536).unwrap();
        assert_eq!(
            provisional.transport_mode.as_deref(),
            Some("responses_sse_provisional")
        );
        assert!(calibrated_capability("gemini-4-argon-high", "high", 65536).is_err());
    }
    #[test]
    fn provisional_stream_tuple_requires_explicit_stream_in_effective_payload() {
        let mut p = plan();
        p.capability = neutral_capability("gemini-4-argon-high", "high", 65536).unwrap();
        p.base_adapter["transport_mode"] = json!("responses_sse_provisional");
        p.adapter = probe_fingerprint_value(&p.base_adapter);
        let expected = expected_payload(&p, &p.requests[0]);
        assert_eq!(expected["stream"], true);
        let mut record = call(&p, 0);
        record["payload"].as_object_mut().unwrap().remove("stream");
        assert_eq!(
            inspect_call(&p, &p.requests[0], &record)["canonical_request_matches"],
            false
        );
        assert_eq!(inspect_call(&p, &p.requests[0], &record)["passed"], false);
    }
    #[test]
    fn provisional_stream_tuple_rejects_json_witness_framing() {
        let mut p = plan();
        p.capability = neutral_capability("gemini-4-argon-high", "high", 65536).unwrap();
        p.base_adapter["transport_mode"] = json!("responses_sse_provisional");
        p.adapter = probe_fingerprint_value(&p.base_adapter);
        let mut record = call(&p, 0);
        let response: Value = serde_json::from_str(
            record["wire_receipts"][0]["response_body"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let body = format!(
            "event: response.completed\ndata: {}\n\n",
            json!({"type":"response.completed","response":response})
        );
        let wire = &mut record["wire_receipts"][0];
        wire["response_body"] = json!(body);
        wire["original_body_sha256"] = json!(protocol::digest(&body));
        wire["original_body_bytes"] = json!(body.len());
        wire["neutral_probe_witness"]["original_body_sha256"] = json!(protocol::digest(&body));
        wire["neutral_probe_witness"]["original_body_bytes"] = json!(body.len());
        wire["neutral_probe_witness"]["framing"] = json!("sse_response_completed");
        assert_eq!(inspect_call(&p, &p.requests[0], &record)["passed"], true);
        record["wire_receipts"][0]["neutral_probe_witness"]["framing"] =
            json!("json_response_completed");
        assert_eq!(inspect_call(&p, &p.requests[0], &record)["passed"], false);
    }
    #[test]
    fn served_name_mismatch_is_reported_not_silently_normalized() {
        let p = plan();
        let mut calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
        calls[0]["response"]["served_model"] = json!("different-concrete-revision");
        let result = verdict(&p, &calls);
        assert_eq!(
            result["probes"][0]["served_identity_status"],
            "served_identity_mismatch"
        );
        assert_eq!(
            result["probes"][0]["served_alias"],
            "different-concrete-revision"
        );
        assert_eq!(result["transport_canaries_passed"], false);
    }
    fn write_fixture_bundle(dir: &Path, p: &Plan, calls: &[Value]) {
        new_json(&dir.join("preregistration.json"), p).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(scratch.path().join("guard.jsonl")).unwrap();
        let mut guard = guard_for(p).unwrap();
        let mut ledger = Vec::new();
        for (index, record) in calls.iter().enumerate() {
            let reservation = guard
                .reserve(
                    &p.requests[index].kind,
                    &protocol::digest(record["payload"].to_string()),
                    &journal,
                )
                .unwrap();
            let events = fs::read_to_string(scratch.path().join("guard.jsonl")).unwrap();
            ledger.push(serde_json::from_str::<Value>(events.lines().last().unwrap()).unwrap());
            new_json(&dir.join(format!("call-{index}.json")), record).unwrap();
            ledger.push(json!({"event":"probe_dispatch_reserved","payload":record["payload"],"payload_sha256":protocol::digest(record["payload"].to_string())}));
            ledger.push(json!({"event":"probe_wire_response","wire":record["wire_receipts"][0]}));
            ledger.push(json!({"event":"probe_completed","record":record}));
            let decision = guard
                .settle_at(
                    &reservation,
                    ObservedUsage::from_response(&record["response"]),
                    disposition(p, record, &PreInferenceTrust::default(), 1),
                    &journal,
                    Some(1),
                )
                .unwrap();
            new_json(&dir.join(format!("call-{index}-attempt-1.json")),&json!({"record":record,"observed_unix_s":1,"reservation":reservation,"decision":decision})).unwrap();
            let events = fs::read_to_string(scratch.path().join("guard.jsonl")).unwrap();
            ledger.push(serde_json::from_str::<Value>(events.lines().last().unwrap()).unwrap());
        }
        fs::write(
            dir.join("ledger.jsonl"),
            ledger
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        new_json(
            &dir.join("probe-receipt.json"),
            &guarded_verdict(p, calls, &guard),
        )
        .unwrap();
    }
    #[test]
    fn authoritative_bundle_recomputes_capacity_and_rejects_claimed_passage() {
        let dir = tempfile::tempdir().unwrap();
        let p = plan();
        let calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
        write_fixture_bundle(dir.path(), &p, &calls);
        assert_eq!(
            verify_bundle_with_trust(&p, dir.path(), &PreInferenceTrust::default())
                .unwrap()
                .1,
            0
        );
        let mut bad = calls[1].clone();
        bad["response"]["raw"]["raw_usage"]["input_tokens"] = json!(50001);
        bad["response"]["raw"]["raw_usage"]["total_tokens"] = json!(50011);
        fs::write(dir.path().join("call-1.json"), bad.to_string()).unwrap();
        assert!(verify_bundle_with_trust(&p, dir.path(), &PreInferenceTrust::default()).is_err());
        let bad_dir = tempfile::tempdir().unwrap();
        let mut bad_calls = calls.clone();
        bad_calls[1] = bad;
        write_fixture_bundle(bad_dir.path(), &p, &bad_calls[..2]);
        assert_eq!(
            verify_bundle_with_trust(&p, bad_dir.path(), &PreInferenceTrust::default())
                .unwrap()
                .1,
            3
        );
        let mut forged = verdict(&p, &bad_calls);
        forged["transport_canaries_passed"] = json!(true);
        fs::write(
            bad_dir.path().join("probe-receipt.json"),
            forged.to_string(),
        )
        .unwrap();
        assert!(
            verify_bundle_with_trust(&p, bad_dir.path(), &PreInferenceTrust::default()).is_err()
        );
    }
    #[test]
    fn native_gate_rejects_wrong_base_fingerprint_before_provider_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = plan();
        let binary = dir.path().join("candidate");
        fs::write(&binary, b"fixture candidate").unwrap();
        fs::write(dir.path().join("SPEC-v6.md"), b"fixture spec").unwrap();
        p.binary_sha256 = protocol::digest(b"fixture candidate");
        p.spec_sha256 = protocol::digest(b"fixture spec");
        new_json(&dir.path().join("preregistration.json"), &p).unwrap();
        let error = verify_calibrated_probe(
            dir.path(),
            &binary,
            dir.path(),
            &json!({"different":"adapter"}),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("exact preregistered base adapter")
        );
    }
    #[test]
    fn vendor_max_is_source_pinned_not_user_attested() {
        for (m, e, n) in [
            ("gpt-6.2-sol", "medium", 1),
            ("gpt-6.2-sol", "xhigh", 128000),
            ("claude-opus-5-5-high", "medium", 128000),
            ("unknown", "medium", 128000),
        ] {
            assert!(capability(m, e, n).is_err());
        }
        assert_eq!(
            capability("gpt-6.2-astra", "medium", 128000)
                .unwrap()
                .evidence_sha256
                .len(),
            64
        );
    }
    #[test]
    fn complete_wire_fixtures_recompute_but_never_attest_identity_or_isolation() {
        let p = plan();
        let calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
        let result = verdict(&p, &calls);
        assert_eq!(result["transport_canaries_passed"], true);
        for k in [
            "ranked_admission",
            "vendor_identity_verified",
            "model_revision_verified",
            "provider_tool_isolation_verified",
            "service_tier_delivery_verified",
        ] {
            assert_eq!(result[k], false);
        }
        assert_eq!(verdict(&p, &calls[..2])["transport_canaries_passed"], false);
    }
    #[test]
    fn capture_witness_allows_quarantine_but_not_missing_or_caller_claims() {
        let p = plan();
        let mut calls = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
        let wire = &mut calls[0]["wire_receipts"][0];
        wire["response_body"] = Value::Null;
        wire["body_redacted"] = json!(true);
        wire["body_quarantined"] = json!(true);
        wire["error_class"] = json!("credential_field_quarantined");
        assert_eq!(verdict(&p, &calls)["transport_canaries_passed"], true);
        let captured = calls.clone();
        for field in [
            "effective_request_sha256",
            "returned_alias_sha256",
            "output_text_sha256",
            "original_body_sha256",
        ] {
            let mut calls = captured.clone();
            calls[0]["wire_receipts"][0]["neutral_probe_witness"][field] = json!("0".repeat(64));
            assert_eq!(
                verdict(&p, &calls)["transport_canaries_passed"],
                false,
                "{field}"
            );
        }
        calls[0]["wire_receipts"][0]["neutral_probe_witness"] = Value::Null;
        calls[0]["response"]["claimed_no_native_tools"] = json!(true);
        assert_eq!(verdict(&p, &calls)["transport_canaries_passed"], false);
    }
    #[test]
    fn reject_text_spoof_native_tools_and_http_failures() {
        let p = plan();
        let original = (0..3).map(|i| call(&p, i)).collect::<Vec<_>>();
        for mutation in 0..8 {
            let mut calls = original.clone();
            match mutation {
                0 => calls[0]["response"]["text"] = json!("forged normalized text"),
                1 => calls[0]["payload"]["tools"] = json!([{"type":"shell"}]),
                2 => calls[0]["wire_receipts"][0]["http_status"] = json!(400),
                3 => calls[0]["wire_receipts"][0]["http_status"] = json!(404),
                4 => calls[0]["payload"]["max_output_tokens"] = json!(1024),
                5 => {
                    calls[0]["wire_receipts"][0]["neutral_probe_witness"]["no_native_tool_activity"] =
                        json!(false)
                }
                6 => calls[0]["wire_receipts"][0]["original_body_sha256"] = json!("0".repeat(64)),
                _ => calls[0]["response"]["tool_calls"] = json!([{"name":"shell"}]),
            }
            assert_eq!(
                verdict(&p, &calls)["transport_canaries_passed"],
                false,
                "mutation {mutation}"
            );
        }
    }
}
