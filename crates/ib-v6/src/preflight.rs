//! Local host readiness for public Dev execution, not ranked isolation admission.
use crate::{companies, drivers, ldap, protocol};
use serde_json::{Value, json};
use std::path::Path;

const FAILURE: &str = "INFRASTRUCTURE_PREFLIGHT_FAILED";
// Derived from the retained independent H2 countercheck's first successful
// workforce query for each public fixture. Arrays retain JDBC query order.
const FORGE_SHA256: &str = "5a14bc39e02d4eb3f607acc6deb635aad81fa526aa2365b5318b2129f1130b2a";
// Quarry public content revision 3 (bea6781a) moves quarry-worker-2's signed `changed_at` to
// 2030-03-10T03:00:00-05:00 (H2 renders 03:00-05:00); the other starter rows are unchanged.
const QUARRY_SHA256: &str = "a141c78c0f5769f57094e73cba120a4d42f5775fc2719932637f55fbd8d415c0";
// Quarry's public D2 affiliation enrollment (7f2fc4b5) appends one signed workforce row,
// `quarry-worker-3`, to the same JDBC source. The starter rows above remain pinned on their
// own; this pins the complete ordered projection the H2 driver returns with that row, whose
// JDBC query order places the addition first.
const QUARRY_ENROLLED_SHA256: &str =
    "fd1620ee171b991d39d8a4b78a38b7f24b15f2074f9c0ef4ebff756e772fbdc4";
const STARTER_ROWS: usize = 3;
const FIELDS: [&str; 7] = [
    "changed_at",
    "effective_date",
    "effective_timestamp",
    "ends_at",
    "id",
    "sequence",
    "status",
];

fn projection_digest(projection: &[Value]) -> Result<String, String> {
    Ok(protocol::digest(
        serde_json::to_vec(projection).map_err(|e| e.to_string())?,
    ))
}

/// Verify one JDBC witness. `enrolled` names the record IDs of rows a verified public source
/// enrollment adds to the company's starter rows; they are checked by ID and by the complete
/// ordered pin, while the starter rows must still reproduce the retained countercheck.
fn verify_witness(id: &str, rows: &[Value], enrolled: &[String]) -> Result<String, String> {
    let (starter_expected, enrolled_expected) = match id {
        "forge" => (FORGE_SHA256, None),
        "quarry" => (QUARRY_SHA256, Some(QUARRY_ENROLLED_SHA256)),
        _ => return Err("unknown JDBC witness".into()),
    };
    let complete_expected = match (enrolled.is_empty(), enrolled_expected) {
        (true, _) => starter_expected,
        (false, Some(pin)) => pin,
        (false, None) => return Err(format!("{id} JDBC witness has no enrolled-row pin")),
    };
    if rows.len() != STARTER_ROWS + enrolled.len() {
        return Err(format!("{id} JDBC witness has unexpected row count"));
    }
    let projected: Result<Vec<Value>, String> = rows
        .iter()
        .map(|row| {
            let mut object = serde_json::Map::new();
            for field in FIELDS {
                object.insert(
                    field.into(),
                    row.get(field)
                        .ok_or_else(|| format!("{id} JDBC witness missing field {field}"))?
                        .clone(),
                );
            }
            Ok(Value::Object(object))
        })
        .collect();
    let projection = projected?;
    let is_enrolled = |row: &Value| enrolled.iter().any(|record| row["id"] == record.as_str());
    let starter: Vec<Value> = projection
        .iter()
        .filter(|row| !is_enrolled(row))
        .cloned()
        .collect();
    let added: Vec<&str> = projection
        .iter()
        .filter(|row| is_enrolled(row))
        .filter_map(|row| row["id"].as_str())
        .collect();
    if starter.len() != STARTER_ROWS
        || projection_digest(&starter)? != starter_expected
        || added.len() != enrolled.len()
        || enrolled
            .iter()
            .any(|record| !added.contains(&record.as_str()))
    {
        return Err(format!(
            "{id} JDBC witness content or order differs from the pinned countercheck"
        ));
    }
    let digest = projection_digest(&projection)?;
    if digest != complete_expected {
        return Err(format!(
            "{id} JDBC witness content or order differs from the pinned countercheck"
        ));
    }
    Ok(digest)
}

fn host_inner(executable: &Path, ranked: bool) -> Result<Value, String> {
    if ranked {
        return Err("ranked host preflight refused: no admitted isolated backend is available; loopback is not ranked isolation".into());
    }
    let inventory = companies::load_dev_companies().map_err(|e| e.to_string())?;
    let mut witnesses = Vec::new();
    for id in ["forge", "quarry"] {
        let company = inventory
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("missing {id} public fixture"))?;
        let source = companies::public_sources(company)
            .into_iter()
            .find(|s| s.profile == "jdbc")
            .ok_or_else(|| format!("missing {id} JDBC source"))?;
        let result = drivers::read_public_source_observed(executable, &source)
            .map_err(|e| format!("{id} JDBC witness failed: {e}"))?;
        // Rows a verified public D2 affiliation enrollment adds to this source; an operator
        // or unverified company contributes none.
        let enrolled: Vec<String> = crate::affiliation_source::source_additions(company)
            .and_then(|additions| additions.workforce_row["id"].as_str().map(str::to_owned))
            .into_iter()
            .collect();
        let digest = verify_witness(id, &result.rows, &enrolled)?;
        witnesses.push(json!({"company":id,"profile":"jdbc","rows":result.rows.len(),"projection_sha256":digest,"driver_sha256":drivers::H2_SHA256}));
    }
    Ok(
        json!({"status":"passed","scope":"public_dev_host_readiness","ranked":false,"isolation":"loopback_unranked","jdbc_witnesses":witnesses}),
    )
}

/// Exercise both pinned JDBC fixture shapes before spending or creating slot artifacts.
pub fn check_host(executable: &Path, ranked: bool) -> Result<Value, String> {
    host_inner(executable, ranked).map_err(|e| format!("{FAILURE}: {e}"))
}

/// Additionally check the native LDAP tools when the selected company declares LDAP.
pub fn check_host_for_company(
    executable: &Path,
    company: &companies::DevCompany,
) -> Result<Value, String> {
    check_host_for_companies(executable, std::slice::from_ref(company))
}

/// Share the immutable JDBC witness across a pack and check every required local dependency
/// before starting a company or writing any slot artifacts.
pub fn check_host_for_companies(
    executable: &Path,
    companies: &[companies::DevCompany],
) -> Result<Value, String> {
    let mut receipt = check_host(executable, false)?;
    let ldap_required = companies.iter().any(|company| {
        company.topology["targets"]
            .as_array()
            .is_some_and(|targets| {
                targets
                    .iter()
                    .any(|t| t["id"] == "ldap_directory" && t["kind"] == "ldap")
            })
    });
    if ldap_required {
        ldap::NativeLdapTools::discover()
            .map_err(|e| format!("{FAILURE}: LDAP dependencies: {e}"))?;
    }
    receipt["ldap_required"] = json!(ldap_required);
    Ok(receipt)
}

/// The mechanical conditions of a ranked process-boundary admission, in order. Each is
/// recorded with the digest of its evidence; one that failed or was not checked blocks the
/// admission. `check_host(exe, true)` stays a refusal: a ranked run is admitted only here.
pub const RANKED_CONDITIONS: [&str; 14] = [
    "seal_verified",
    "spec_matches_seal",
    "sealed_pack",
    "run_digests",
    "native_cli_identity",
    "executable_signature",
    "sandbox_selftest",
    "environment_scrub",
    "probe_pin",
    "host_dependencies",
    "slots_cover_pack",
    "private_output",
    "single_registration",
    "run_nonce",
];
/// Conditions a scripted dry run cannot meet: it has no vendor process. It is admitted only as
/// its own class, which no standings rank.
pub const DRY_RUN_EXEMPT: [&str; 5] = [
    "native_cli_identity",
    "executable_signature",
    "sandbox_selftest",
    "environment_scrub",
    "probe_pin",
];
pub const PROCESS_BOUNDARY_CLASS: &str = "process_boundary";
pub const OPENAI_ENDPOINT_CLASS: &str = "openai_compatible_endpoint";
pub const DRY_RUN_CLASS: &str = "scripted_dry_run";
/// The class of the harness's own unit-test fixture entries. Like the dry run it has no vendor
/// process; no release build can open, run or rank it (`identitybench` refuses it everywhere
/// outside its own test build), and it never shares a name with a real transport.
pub const TEST_FIXTURE_CLASS: &str = "test_fixture";
/// Every class a ranked admission may name.
pub const ADMISSION_CLASSES: [&str; 4] = [
    PROCESS_BOUNDARY_CLASS,
    OPENAI_ENDPOINT_CLASS,
    DRY_RUN_CLASS,
    TEST_FIXTURE_CLASS,
];

const ENDPOINT_CONDITIONS: [&str; 11] = [
    "seal_verified",
    "spec_matches_seal",
    "sealed_pack",
    "run_digests",
    "endpoint_identity",
    "probe_pin",
    "host_dependencies",
    "slots_cover_pack",
    "private_output",
    "single_registration",
    "run_nonce",
];

pub fn ranked_conditions(class: &str) -> &'static [&'static str] {
    if class == OPENAI_ENDPOINT_CLASS {
        &ENDPOINT_CONDITIONS
    } else {
        &RANKED_CONDITIONS
    }
}

pub fn live_ranked_transport(class: &str) -> bool {
    matches!(class, PROCESS_BOUNDARY_CLASS | OPENAI_ENDPOINT_CLASS)
}

/// The conditions `class` is exempt from: those of a vendor process it does not have.
pub fn exempt(class: &str, id: &str) -> bool {
    matches!(class, DRY_RUN_CLASS | TEST_FIXTURE_CLASS) && DRY_RUN_EXEMPT.contains(&id)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub id: String,
    /// `passed`, `failed`, `unchecked` or, for a dry run only, `not_applicable_dry_run`.
    pub status: String,
    pub evidence_sha256: Option<String>,
}

impl Condition {
    /// The outcome of one check: its evidence digest when it passed.
    pub fn of(id: &str, evidence: &Result<Value, String>) -> Self {
        Self {
            id: id.into(),
            status: if evidence.is_ok() { "passed" } else { "failed" }.into(),
            evidence_sha256: evidence
                .as_ref()
                .ok()
                .map(|value| protocol::digest(value.to_string())),
        }
    }
    pub fn unchecked(id: &str, status: &str) -> Self {
        Self {
            id: id.into(),
            status: status.into(),
            evidence_sha256: None,
        }
    }
}

/// Admit a ranked run of `class` only when every condition is present once, in order, and
/// passed (a dry run's vendor-process conditions are `not_applicable_dry_run` instead).
pub fn ranked_process_decision(class: &str, conditions: &[Condition]) -> Result<(), String> {
    if !ADMISSION_CLASSES.contains(&class) {
        return Err("unknown ranked transport class".into());
    }
    let required = ranked_conditions(class);
    if conditions.len() != required.len() {
        return Err("admission conditions are incomplete".into());
    }
    for (condition, &id) in conditions.iter().zip(required) {
        let exempt = exempt(class, id);
        let ok = condition.id == id
            && if exempt {
                condition.status == "not_applicable_dry_run" && condition.evidence_sha256.is_none()
            } else {
                condition.status == "passed"
                    && condition
                        .evidence_sha256
                        .as_deref()
                        .is_some_and(crate::attestation::digest_valid)
            };
        if !ok {
            return Err(format!("admission condition {id} did not pass"));
        }
    }
    Ok(())
}

/// The run digests an admission signs, recomputed from this binary.
pub fn run_digests(binary_sha256: &str, model: &str, effort: &str) -> Value {
    json!({
        "binary_sha256":binary_sha256,
        "prompt_stack_sha256":protocol::digest(crate::dev::SYSTEM),
        "schema_abi_sha256":protocol::digest(json!({"protocol":protocol::PROTOCOL_ID,"actions":protocol::ACTION_NAMES,
            "max_actions":protocol::MAX_ACTIONS,"max_request_bytes":protocol::MAX_REQUEST_BYTES,
            "max_visible_output_bytes":protocol::MAX_VISIBLE_OUTPUT_BYTES}).to_string()),
        "compaction_sha256":protocol::digest(protocol::COMPACTION_ID),
        "meter_sha256":protocol::digest(json!({"max_generations":protocol::MAX_GENERATIONS,
            "pre_inference_retries":2,"max_adapter_retries":0}).to_string()),
        "sampling_sha256":protocol::digest(json!({"model":model,"effort":effort,"requested_output_tokens":null}).to_string()),
    })
}

/// The sealed pack: its exact bytes reproduce the signed digest, it holds the tier's number
/// of companies and it passed the structural audit.
pub fn check_sealed_pack(
    seal: &crate::attestation::VerifiedSeal,
    pack_bytes: &[u8],
    companies: usize,
    structural: bool,
) -> Result<Value, String> {
    let digest = crate::attestation::sealed_pack_digest(pack_bytes);
    let planned = match seal.tier() {
        "v6_lite" => 24,
        "v6_deep" => 72,
        _ => return Err("invalid ranked tier".into()),
    };
    if digest != seal.sealed_pack_digest() || companies != planned || !structural {
        return Err("pack is not the sealed tier pack".into());
    }
    Ok(json!({"sealed_pack_sha256":digest,"companies":companies,"structural":true}))
}

/// The pinned native CLI behind a process-boundary fingerprint: the expected executable
/// digest, no adapter retries, one attempt per reservation, an empty compiled rejection
/// signature list, and the registered model and effort.
pub fn check_cli_identity(
    fingerprint: &Value,
    pinned_executable_sha256: &str,
    model: &str,
    effort: &str,
) -> Result<Value, String> {
    let ok = fingerprint["transport_class"] == PROCESS_BOUNDARY_CLASS
        && match fingerprint["cli"].as_str() {
            Some("claude_cli" | "codex_cli") => fingerprint.get("boundary_profile").is_none(),
            // The Antigravity, Cursor and Copilot CLIs rank only under their neutral profile,
            // never under the fixed-route audit boundary.
            Some(cli) => {
                crate::protocol::process_boundary::RANKED_PROFILE_CLIS.contains(&cli)
                    && fingerprint["boundary_profile"]
                        == crate::protocol::process_boundary::RANKED_PROFILE_ID
            }
            None => false,
        }
        && fingerprint["cli_version"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
        && fingerprint["executable_sha256"] == pinned_executable_sha256
        && crate::attestation::digest_valid(pinned_executable_sha256)
        && fingerprint["max_adapter_retries"] == 0
        && fingerprint["maximum_attempts_per_reservation"] == 1
        && fingerprint["pre_inference_signatures"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && fingerprint["model"] == model
        && fingerprint["effort"] == effort
        && fingerprint["ranked_admission"] == false;
    if !ok {
        return Err("native CLI is not the pinned identity".into());
    }
    let mut identity = json!({"cli":fingerprint["cli"],"cli_version":fingerprint["cli_version"],
        "executable_sha256":fingerprint["executable_sha256"],"manifest_sha256":fingerprint["manifest_sha256"],
        "setup_sha256":fingerprint["setup_sha256"],"boundary_sha256":fingerprint["boundary_sha256"]});
    if let Some(profile) = fingerprint.get("boundary_profile") {
        // Ranked-profile labels travel with the admission evidence into the bundle.
        identity["boundary_profile"] = profile.clone();
        identity["model_identity"] = fingerprint["model_identity"].clone();
    }
    Ok(identity)
}

/// The probe pin is for exactly this fingerprint, binary and specification, and passed.
pub fn check_probe_pin(
    pin: &Value,
    fingerprint: &Value,
    binary_sha256: &str,
    spec_sha256: &str,
) -> Result<Value, String> {
    let ok = pin["schema"] == crate::protocol::process_probe::PROCESS_PROBE_PIN_SCHEMA
        && pin["base_adapter_sha256"] == protocol::digest(fingerprint.to_string())
        && pin["binary_sha256"] == binary_sha256
        && pin["spec_sha256"] == spec_sha256
        && pin["transport_canaries_passed"] == true
        && pin["boundary_sha256"] == fingerprint["boundary_sha256"]
        && pin["dispatch_reservation_sha256"]
            .as_str()
            .is_some_and(crate::attestation::digest_valid);
    if !ok {
        return Err("probe pin is not for this exact boundary".into());
    }
    Ok(pin.clone())
}

/// The specification compiled into this binary is the one the seal signed.
pub fn check_spec(seal_spec_sha256: &str, compiled_spec: &[u8]) -> Result<Value, String> {
    let compiled = protocol::digest(compiled_spec);
    if !crate::attestation::digest_valid(seal_spec_sha256) || compiled != seal_spec_sha256 {
        return Err("compiled specification differs from the sealed one".into());
    }
    Ok(json!({"spec_sha256":compiled}))
}

/// A variable name that could authenticate the vendor CLI by key, point it at another endpoint
/// or provider, route it through a proxy, or cap its output.
pub fn forbidden_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY")
        || upper.ends_with("_AUTH_TOKEN")
        || upper.contains("BASE_URL")
        || upper.contains("ENDPOINT")
        || upper.ends_with("PROXY")
        || upper.contains("MAX_OUTPUT_TOKENS")
        || upper.contains("MAX_TOKENS")
        || upper.starts_with("CLAUDE_CODE_USE_")
        || upper.starts_with("ANTHROPIC_")
        || upper.starts_with("OPENAI_")
        || upper.starts_with("AWS_")
}

/// The forbidden names in `env` that the boundary itself did not pin to its compiled value.
pub fn forbidden_survivors(
    env: &std::collections::BTreeMap<String, String>,
    pinned: &[(&str, &str)],
) -> Vec<String> {
    env.iter()
        .filter(|(name, value)| {
            forbidden_env_name(name)
                && !pinned
                    .iter()
                    .any(|(pin, pinned)| pin == name && pinned == value)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// The environment the boundary hands its vendor CLI, computed from `operator_env` by the
/// adapter's own scrub: no key, base URL, proxy or output-cap variable of the operator's may
/// survive, and the output cap is the one the fingerprint records (Claude: the compiled
/// `CLAUDE_CODE_MAX_OUTPUT_TOKENS`; Codex: no setting). The evidence holds counts and a digest of
/// the passed names, never a value.
pub fn check_environment_scrub(
    fingerprint: &Value,
    operator_env: &std::collections::BTreeMap<String, String>,
) -> Result<Value, String> {
    use ib_providers::cli::{CliAdapter, CliConfig, CliProvider};
    let config = || CliConfig::new("", "", 1.0);
    let (env, pinned) = match fingerprint["cli"].as_str() {
        Some("claude_cli") => {
            use ib_providers::cli::claude::ClaudeBoundaryAdapter as A;
            (
                CliProvider::new(A, config()).child_env(Some(operator_env)),
                A.env_set(),
            )
        }
        Some("codex_cli") => {
            use ib_providers::cli::codex::CodexBoundaryAdapter as A;
            (
                CliProvider::new(A, config()).child_env(Some(operator_env)),
                A.env_set(),
            )
        }
        Some("agy_cli") => {
            use ib_providers::cli::agy::AgyBoundaryAdapter as A;
            (
                CliProvider::new(A, config()).child_env(Some(operator_env)),
                A.env_set(),
            )
        }
        Some("cursor_cli") if fingerprint.get("boundary_profile").is_some() => {
            use ib_providers::cli::cursor::CursorRankedAdapter as A;
            (
                CliProvider::new(A, config()).child_env(Some(operator_env)),
                A.env_set(),
            )
        }
        Some("copilot_cli") if fingerprint.get("boundary_profile").is_some() => {
            use ib_providers::cli::copilot::CopilotRankedAdapter as A;
            (
                CliProvider::new(A, config()).child_env(Some(operator_env)),
                A.env_set(),
            )
        }
        _ => {
            return Err(
                "environment scrub needs a claude, codex or ranked-profile boundary".into(),
            );
        }
    };
    let survivors = forbidden_survivors(&env, pinned);
    if !survivors.is_empty() {
        return Err(format!(
            "{} key, endpoint, proxy or cap variable(s) survive the scrub",
            survivors.len()
        ));
    }
    let cap = &fingerprint["output_cap"];
    let cap_ok = match cap["setting"].as_str() {
        Some(setting) => {
            cap["value"].as_str().is_some()
                && env.get(setting).map(String::as_str) == cap["value"].as_str()
                && pinned
                    .iter()
                    .any(|(name, value)| *name == setting && Some(*value) == cap["value"].as_str())
        }
        None => cap.get("setting").is_some_and(Value::is_null),
    };
    if !cap_ok {
        return Err("output cap differs from the fingerprint's compiled setting".into());
    }
    let names: Vec<&str> = env.keys().map(String::as_str).collect();
    Ok(
        json!({"cli":fingerprint["cli"],"operator_variables":operator_env.len(),
        "passed_variables":env.len(),"passed_names_sha256":protocol::digest(names.join("\n")),
        "forbidden_surviving":0,"output_cap":cap}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_wrong_content_even_when_subject_is_present() {
        let rows: Vec<Value> = serde_json::from_str(r#"[{"changed_at":"2030-03-10T01:30-06:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:00:00Z","ends_at":"2030-03-10T08:12Z","id":"forge-worker-1","sequence":1,"status":"active"},{"changed_at":"2030-03-10T01:30-06:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:20:00Z","ends_at":null,"id":"forge-worker-1-future","sequence":20,"status":"terminated"},{"changed_at":"2030-03-10T03:30-05:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:00:00Z","ends_at":null,"id":"forge-worker-2","sequence":1,"status":"active"}]"#).unwrap();
        assert!(verify_witness("forge", &rows, &[]).is_ok());
        let mut no_end = rows.clone();
        no_end[0]["ends_at"] = Value::Null;
        assert!(verify_witness("forge", &no_end, &[]).is_err());
        let mut wrong_type = rows.clone();
        wrong_type[0]["ends_at"] = json!(12);
        assert!(verify_witness("forge", &wrong_type, &[]).is_err());
        let mut wrong_case = rows.clone();
        wrong_case[0]["status"] = json!("Active");
        assert!(verify_witness("forge", &wrong_case, &[]).is_err());
        let mut wrong_order = rows.clone();
        wrong_order.swap(0, 1);
        assert!(verify_witness("forge", &wrong_order, &[]).is_err());
        // Forge has no enrolled-row pin, so a claimed enrollment is refused.
        assert!(verify_witness("forge", &rows, &["forge-worker-1".into()]).is_err());
        let mut wrong = rows;
        wrong[1]["status"] = json!("active");
        assert!(verify_witness("forge", &wrong, &[]).is_err());
    }

    #[test]
    fn enrolled_quarry_row_is_pinned_without_relaxing_the_starter_countercheck() {
        let rows: Vec<Value> = serde_json::from_str(r#"[{"changed_at":"2030-02-27T10:05-06:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:00:00Z","ends_at":null,"id":"quarry-worker-3","sequence":1,"status":"terminated"},{"changed_at":"2030-03-10T01:30-06:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:00:00Z","ends_at":"2030-03-10T08:12Z","id":"quarry-worker-1","sequence":1,"status":"active"},{"changed_at":"2030-03-10T01:30-06:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:20:00Z","ends_at":null,"id":"quarry-worker-1-future","sequence":20,"status":"terminated"},{"changed_at":"2030-03-10T03:00-05:00","effective_date":"2030-03-10","effective_timestamp":"2030-03-10T08:00:00Z","ends_at":null,"id":"quarry-worker-2","sequence":1,"status":"active"}]"#).unwrap();
        let enrolled = ["quarry-worker-3".to_owned()];
        assert_eq!(
            verify_witness("quarry", &rows, &enrolled).unwrap(),
            QUARRY_ENROLLED_SHA256
        );
        // The three starter rows alone still reproduce the retained countercheck.
        assert_eq!(
            verify_witness("quarry", &rows[1..], &[]).unwrap(),
            QUARRY_SHA256
        );
        // An unenrolled extra row, a missing enrolled row, or a misnamed enrollment is refused.
        assert!(verify_witness("quarry", &rows, &[]).is_err());
        assert!(verify_witness("quarry", &rows[1..], &enrolled).is_err());
        assert!(verify_witness("quarry", &rows, &["quarry-worker-2".into()]).is_err());
        // The enrolled row's content and its position in JDBC order are pinned.
        let mut moved = rows.clone();
        moved.rotate_left(1);
        assert!(verify_witness("quarry", &moved, &enrolled).is_err());
        let mut changed = rows.clone();
        changed[0]["status"] = json!("active");
        assert!(verify_witness("quarry", &changed, &enrolled).is_err());
        // A changed starter row fails even when the enrolled row is intact.
        let mut starter = rows;
        starter[2]["sequence"] = json!(21);
        assert!(verify_witness("quarry", &starter, &enrolled).is_err());
    }
}

#[cfg(test)]
mod decision_tests {
    use super::*;
    use crate::attestation::{
        CoverageCounts, SealExpectations, SealPayload, canonical_seal, payload_sha256,
        sealed_pack_digest, sign_seal, verify_seal,
    };

    fn passed() -> Vec<Condition> {
        RANKED_CONDITIONS
            .iter()
            .map(|id| Condition::of(id, &Ok(json!({"id":id}))))
            .collect()
    }

    #[test]
    fn every_condition_must_pass_in_order_and_bare_ranked_preflight_still_refuses() {
        ranked_process_decision(PROCESS_BOUNDARY_CLASS, &passed()).unwrap();
        assert!(ranked_process_decision("http_cpa", &passed()).is_err());
        for (index, id) in RANKED_CONDITIONS.iter().enumerate() {
            for status in ["failed", "unchecked", "not_applicable_dry_run"] {
                let mut conditions = passed();
                conditions[index] = Condition::unchecked(id, status);
                let error =
                    ranked_process_decision(PROCESS_BOUNDARY_CLASS, &conditions).unwrap_err();
                assert!(error.contains(id), "{id} {status}: {error}");
            }
            let mut conditions = passed();
            conditions[index] = Condition::of(id, &Err("x".into()));
            assert!(
                ranked_process_decision(PROCESS_BOUNDARY_CLASS, &conditions)
                    .unwrap_err()
                    .contains(id)
            );
            let mut missing = passed();
            missing.remove(index);
            assert!(ranked_process_decision(PROCESS_BOUNDARY_CLASS, &missing).is_err());
        }
        let mut swapped = passed();
        swapped.swap(0, 1);
        assert!(ranked_process_decision(PROCESS_BOUNDARY_CLASS, &swapped).is_err());
        // A dry run passes only with its vendor-process conditions marked not applicable.
        let mut dry = passed();
        assert!(ranked_process_decision(DRY_RUN_CLASS, &dry).is_err());
        for (index, id) in RANKED_CONDITIONS.iter().enumerate() {
            if DRY_RUN_EXEMPT.contains(id) {
                dry[index] = Condition::unchecked(id, "not_applicable_dry_run");
            }
        }
        ranked_process_decision(DRY_RUN_CLASS, &dry).unwrap();
        ranked_process_decision(TEST_FIXTURE_CLASS, &dry).unwrap();
        assert!(ranked_process_decision(PROCESS_BOUNDARY_CLASS, &dry).is_err());
        // The conditions built for the process boundary are part of every admission, and only
        // the vendor-process ones are exempt for a class without a vendor process.
        for id in [
            "spec_matches_seal",
            "executable_signature",
            "environment_scrub",
            "host_dependencies",
        ] {
            assert!(RANKED_CONDITIONS.contains(&id), "{id}");
            assert!(!exempt(PROCESS_BOUNDARY_CLASS, id));
        }
        assert!(!exempt(DRY_RUN_CLASS, "spec_matches_seal"));
        assert!(!exempt(TEST_FIXTURE_CLASS, "host_dependencies"));
        // The bare host preflight is unchanged.
        assert!(
            check_host(Path::new("unused"), true)
                .unwrap_err()
                .contains("ranked host preflight refused")
        );
    }

    #[cfg(unix)]
    #[test]
    fn pack_identity_and_probe_checks_flip_on_each_input() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let key = directory.path().join("seed");
        std::fs::write(&key, [7u8; 32]).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let d = |i: u8| format!("{i:02x}").repeat(32);
        let pack = b"synthetic pack bytes";
        let payload = SealPayload {
            tier: "v6_lite".into(),
            scoring_revision: "fixture".into(),
            beacon_id: "round".into(),
            beacon_sha256: d(1),
            precommit_sha256: d(2),
            precommit_receipt_sha256: d(3),
            plan_sha256: d(4),
            pack_commitment_sha256: d(5),
            materialization_sha256: sealed_pack_digest(pack),
            episode_sha256: d(7),
            oracle_sha256: d(8),
            spec_sha256: d(9),
            schema_sha256: d(10),
            public_kernel_revision: "k".into(),
            generator_revision: "g".into(),
            replay_revision: "r".into(),
            reference_tool_revision: "t".into(),
            coverage_sha256: d(11),
            counts: CoverageCounts {
                companies: 24,
                posture_counts: [8; 3],
                active_domain_counts: [9; 8],
                active_domain_cardinality_counts: [0, 0, 0, 24, 0, 0, 0, 0, 0],
                industry_pattern_cells: 24,
            },
        };
        let expected = SealExpectations {
            tier: "v6_lite".into(),
            scoring_revision: "fixture".into(),
            payload_sha256: payload_sha256(&canonical_seal(&payload).unwrap()),
            precommit_sha256: d(2),
            beacon_sha256: d(1),
        };
        let public = crate::attestation::operator_public_key(&key).unwrap();
        let seal = verify_seal(&sign_seal(payload, &key).unwrap(), &public, &expected).unwrap();
        check_sealed_pack(&seal, pack, 24, true).unwrap();
        assert!(check_sealed_pack(&seal, b"other bytes", 24, true).is_err());
        assert!(check_sealed_pack(&seal, pack, 72, true).is_err());
        assert!(check_sealed_pack(&seal, pack, 24, false).is_err());

        let fingerprint = json!({"transport_class":"process_boundary","cli":"claude_cli","cli_version":"1.0",
            "executable_sha256":d(20),"max_adapter_retries":0,"maximum_attempts_per_reservation":1,
            "pre_inference_signatures":[],"model":"m","effort":"high","ranked_admission":false,"boundary_sha256":d(21)});
        check_cli_identity(&fingerprint, &d(20), "m", "high").unwrap();
        assert!(check_cli_identity(&fingerprint, &d(22), "m", "high").is_err());
        assert!(check_cli_identity(&fingerprint, &d(20), "n", "high").is_err());
        assert!(check_cli_identity(&fingerprint, &d(20), "m", "low").is_err());
        for (field, value) in [
            ("transport_class", json!("http")),
            ("cli", json!("sh")),
            ("max_adapter_retries", json!(1)),
            ("maximum_attempts_per_reservation", json!(2)),
            ("pre_inference_signatures", json!(["guess"])),
            ("ranked_admission", json!(true)),
        ] {
            let mut changed = fingerprint.clone();
            changed[field] = value;
            assert!(
                check_cli_identity(&changed, &d(20), "m", "high").is_err(),
                "{field}"
            );
        }
        let pin = json!({"schema":crate::protocol::process_probe::PROCESS_PROBE_PIN_SCHEMA,
            "base_adapter_sha256":protocol::digest(fingerprint.to_string()),"binary_sha256":d(30),"spec_sha256":d(31),
            "transport_canaries_passed":true,"boundary_sha256":d(21),"dispatch_reservation_sha256":d(32)});
        check_probe_pin(&pin, &fingerprint, &d(30), &d(31)).unwrap();
        assert!(check_probe_pin(&pin, &fingerprint, &d(33), &d(31)).is_err());
        let mut other = fingerprint.clone();
        other["model"] = json!("n");
        assert!(check_probe_pin(&pin, &other, &d(30), &d(31)).is_err());
        let mut unreserved = pin.clone();
        unreserved
            .as_object_mut()
            .unwrap()
            .remove("dispatch_reservation_sha256");
        assert!(check_probe_pin(&unreserved, &fingerprint, &d(30), &d(31)).is_err());
        assert_ne!(
            run_digests(&d(1), "m", "high"),
            run_digests(&d(1), "m", "low")
        );
    }

    #[test]
    fn spec_must_be_the_sealed_one() {
        let spec = b"synthetic specification";
        check_spec(&protocol::digest(spec), spec).unwrap();
        assert!(check_spec(&protocol::digest(b"other"), spec).is_err());
        assert!(check_spec("not-a-digest", spec).is_err());
    }

    #[test]
    fn no_key_endpoint_proxy_or_cap_variable_survives_the_scrub() {
        use std::collections::BTreeMap;
        for name in [
            "OPENAI_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "OPENAI_BASE_URL",
            "CURSOR_API_ENDPOINT",
            "HTTPS_PROXY",
            "all_proxy",
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            "CODEX_MAX_TOKENS",
            "CLAUDE_CODE_USE_BEDROCK",
            "AWS_REGION",
        ] {
            assert!(forbidden_env_name(name), "{name}");
        }
        for name in ["HOME", "PATH", "LANG", "CLAUDE_CONFIG_DIR", "TZ"] {
            assert!(!forbidden_env_name(name), "{name}");
        }
        // A forbidden variable that reached the child is reported unless the boundary itself
        // pinned it to its compiled value.
        let mut child = BTreeMap::new();
        child.insert("PATH".to_owned(), "/usr/bin".to_owned());
        child.insert(
            "OPENAI_BASE_URL".to_owned(),
            "http://127.0.0.1:1".to_owned(),
        );
        child.insert("CLAUDE_CODE_MAX_OUTPUT_TOKENS".to_owned(), "64".to_owned());
        let pinned = [("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "1000000")];
        assert_eq!(
            forbidden_survivors(&child, &pinned),
            ["CLAUDE_CODE_MAX_OUTPUT_TOKENS", "OPENAI_BASE_URL"]
        );
        child.remove("OPENAI_BASE_URL");
        child.insert(
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS".to_owned(),
            "1000000".to_owned(),
        );
        assert!(forbidden_survivors(&child, &pinned).is_empty());

        // The operator's own keys, endpoints, proxies and cap never reach either CLI.
        let mut operator = BTreeMap::new();
        for (name, value) in [
            ("HOME", "/home/operator"),
            ("PATH", "/usr/bin"),
            ("ANTHROPIC_API_KEY", "k"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
            ("OPENAI_API_KEY", "k"),
            ("OPENAI_BASE_URL", "http://127.0.0.1:1"),
            ("HTTPS_PROXY", "http://127.0.0.1:2"),
            ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "64"),
        ] {
            operator.insert(name.to_owned(), value.to_owned());
        }
        let claude = json!({"cli":"claude_cli","output_cap":{"class":"cli_native",
            "setting":"CLAUDE_CODE_MAX_OUTPUT_TOKENS","value":"1000000"}});
        let evidence = check_environment_scrub(&claude, &operator).unwrap();
        assert_eq!(evidence["forbidden_surviving"], 0);
        assert_eq!(evidence["output_cap"]["value"], "1000000");
        assert!(!evidence.to_string().contains("127.0.0.1"));
        let codex = json!({"cli":"codex_cli","output_cap":{"class":"cli_native","setting":null}});
        check_environment_scrub(&codex, &operator).unwrap();
        // A fingerprint claiming another cap than the boundary pins is refused.
        let mut capped = claude.clone();
        capped["output_cap"]["value"] = json!("64");
        assert!(check_environment_scrub(&capped, &operator).is_err());
        let mut uncapped = codex.clone();
        uncapped["output_cap"]["setting"] = json!("CODEX_MAX_TOKENS");
        assert!(check_environment_scrub(&uncapped, &operator).is_err());
        assert!(check_environment_scrub(&json!({"cli":"sh"}), &operator).is_err());
    }
}
