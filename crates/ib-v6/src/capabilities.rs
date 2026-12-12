//! Source-reviewed capability pins shared by probe and calibrated admission.
//!
//! Vendor documentation is distinct from proof of a deployed proxy's translation,
//! upstream identity, exact revision, and delivered service tier. Catalog listings
//! cannot promote a vendor-reviewed entry into the admitted set.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const REGISTRY_VERSION: &str = "v6-capabilities-2026-11-29.3";
pub const REGISTRY_JSON: &str = include_str!("capabilities-v1.json");

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub model: String,
    pub effort: String,
    pub max_output_tokens: u64,
    pub api: String,
    pub source_url: String,
    pub evidence_sha256: String,
    pub reviewed_utc: String,
    pub registry_version: String,
    pub expected_served_alias: String,
    pub output_parameter: String,
    pub wire_service_tier: String,
    pub qualification_scope: String,
    pub allowance_kind: String,
    pub route_metadata_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_mode: Option<String>,
}

/// Exact source-reviewed tuple; arbitrary caller JSON cannot add an admitted pin.
pub fn capability(model: &str, effort: &str, allowance: u64) -> Result<Capability> {
    lookup("admitted", model, effort, allowance)
}

/// Independently reviewed advertised vendor for an exact admitted tuple. Kept
/// separate from Capability serialization so historical capability pins do not change.
pub fn capability_vendor(model: &str, effort: &str, allowance: u64) -> Result<String> {
    let pin = capability(model, effort, allowance)?;
    let registry: Value = serde_json::from_str(include_str!("capability-vendors-v1.json"))?;
    ensure!(
        registry["schema"] == "identitybench.v6.admitted-vendor-identities.v1",
        "vendor identity registry schema differs"
    );
    let row = registry["entries"]
        .as_array()
        .and_then(|rows| {
            rows.iter().find(|row| {
                row["model"] == pin.model
                    && row["effort"] == pin.effort
                    && row["max_output_tokens"] == pin.max_output_tokens
                    && row["capability_evidence_sha256"] == pin.evidence_sha256
            })
        })
        .ok_or_else(|| {
            anyhow::anyhow!("exact admitted tuple lacks independently reviewed vendor identity")
        })?;
    let vendor = row["vendor"]
        .as_str()
        .filter(|vendor| !vendor.is_empty())
        .ok_or_else(|| anyhow::anyhow!("vendor identity missing"))?;
    Ok(vendor.into())
}

/// Permit bounded, unranked neutral qualification from pinned gateway metadata.
/// No prior passing probe is required. This does not establish vendor maximum,
/// effort or tier delivery, upstream identity, or calibrated admission.
pub fn neutral_capability(model: &str, effort: &str, allowance: u64) -> Result<Capability> {
    capability(model, effort, allowance)
        .or_else(|_| lookup("neutral_only", model, effort, allowance))
}

fn lookup(section: &str, model: &str, effort: &str, allowance: u64) -> Result<Capability> {
    let registry: Value = serde_json::from_str(REGISTRY_JSON)?;
    ensure!(
        registry["version"] == REGISTRY_VERSION,
        "capability registry version mismatch"
    );
    let admitted: Vec<Capability> = serde_json::from_value(registry[section].clone())?;
    admitted.into_iter().find(|pin| {
        pin.model == model && pin.effort == effort && pin.max_output_tokens == allowance
    }).ok_or_else(|| anyhow::anyhow!(
        "no source-reviewed vendor-maximum capability pin for exact model/mode/allowance; refusing before provider construction or spend"
    ))
}

/// Diagnostic vendor facts and unresolved cases, never an admission override.
pub fn vendor_capabilities() -> Value {
    serde_json::from_str::<Value>(REGISTRY_JSON)
        .expect("compiled capability registry must be valid JSON")
}

pub const NATIVE_REGISTRY_VERSION: &str = "v6-native-cli-capabilities-2026-12-09.2";
pub const NATIVE_REGISTRY_SCHEMA: &str = "identitybench.v6.native-cli-capabilities.v1";
pub const NATIVE_REGISTRY_JSON: &str = include_str!("capabilities-native-cli-v1.json");

/// Documentation evidence for one process-boundary configuration. It is not measurement:
/// the CLI has no output-token parameter, so the row records what the vendor documents and
/// which documented settings raise or lower the output ceiling. Every `Option` but
/// `output_parameter`, `retry_parameter` and `expected_served_models` is an operator field
/// filled from fetched documentation; a row with one absent is not admitted.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeCliCapability {
    pub cli: String,
    pub cli_version: Option<String>,
    pub model: String,
    pub effort: String,
    pub vendor: String,
    pub documented_model_max_output_tokens: Option<u64>,
    /// The documented setting the harness pins to raise the ceiling, if the CLI has one.
    pub output_parameter: Option<String>,
    /// The documented client-retry setting the harness pins off, if the CLI has one.
    pub retry_parameter: Option<String>,
    /// Documented settings that would lower the ceiling; none may appear in the setup.
    pub output_limiting_settings: Option<Vec<String>>,
    /// Exact served-model set the CLI reports, when it differs from the model alone.
    pub expected_served_models: Option<Vec<String>>,
    pub vendor_evidence_sha256: Option<String>,
    pub cli_settings_evidence_sha256: Option<String>,
    pub reviewed_utc: Option<String>,
}

fn native_registry(json: &str) -> Result<Value> {
    let registry: Value = serde_json::from_str(json)?;
    ensure!(
        registry["schema"] == NATIVE_REGISTRY_SCHEMA
            && registry["version"] == NATIVE_REGISTRY_VERSION,
        "native CLI capability registry version mismatch"
    );
    Ok(registry)
}

fn native_row(json: &str, cli: &str, model: &str, effort: &str) -> Result<NativeCliCapability> {
    let rows: Vec<NativeCliCapability> =
        serde_json::from_value(native_registry(json)?["entries"].clone())?;
    rows.into_iter()
        .find(|row| row.cli == cli && row.model == model && row.effort == effort)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no native CLI capability row for exact cli/model/effort; refusing before spend"
            )
        })
}

/// The registered row for an exact tuple, whether or not the operator has filled it.
pub fn native_cli_capability(cli: &str, model: &str, effort: &str) -> Result<NativeCliCapability> {
    native_row(NATIVE_REGISTRY_JSON, cli, model, effort)
}

/// Admit an operator-filled row for the CLI version actually pinned. Every field the compiled
/// row fixes must be unchanged, and every operator field must be present: a documentation
/// digest the operator has not fetched fails closed, it is never assumed.
pub fn admit_native_cli_capability(
    supplied: &NativeCliCapability,
    cli_version: &str,
) -> Result<()> {
    admit_native(NATIVE_REGISTRY_JSON, supplied, cli_version)
}

fn admit_native(json: &str, supplied: &NativeCliCapability, cli_version: &str) -> Result<()> {
    let compiled = native_row(json, &supplied.cli, &supplied.model, &supplied.effort)?;
    let fixed = |compiled: &Value, supplied: &Value| {
        compiled
            .as_object()
            .into_iter()
            .flatten()
            .all(|(field, value)| value.is_null() || supplied[field] == *value)
    };
    ensure!(
        fixed(
            &serde_json::to_value(&compiled)?,
            &serde_json::to_value(supplied)?
        ),
        "native CLI capability differs from the compiled registry row"
    );
    let sha = |value: &Option<String>| {
        value
            .as_deref()
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let missing: Vec<&str> = [
        ("cli_version", supplied.cli_version.is_some()),
        (
            "documented_model_max_output_tokens",
            supplied
                .documented_model_max_output_tokens
                .is_some_and(|n| n > 0),
        ),
        (
            "output_limiting_settings",
            supplied.output_limiting_settings.is_some(),
        ),
        (
            "vendor_evidence_sha256",
            sha(&supplied.vendor_evidence_sha256),
        ),
        (
            "cli_settings_evidence_sha256",
            sha(&supplied.cli_settings_evidence_sha256),
        ),
        (
            "reviewed_utc",
            supplied
                .reviewed_utc
                .as_deref()
                .is_some_and(|v| !v.is_empty()),
        ),
    ]
    .into_iter()
    .filter(|(_, present)| !present)
    .map(|(field, _)| field)
    .collect();
    ensure!(
        missing.is_empty(),
        "native CLI capability for {} {} {} lacks operator evidence [{}]; fill it from the fetched documentation",
        supplied.cli,
        supplied.model,
        supplied.effort,
        missing.join(", ")
    );
    ensure!(
        supplied.cli_version.as_deref() == Some(cli_version),
        "native CLI capability documents another CLI version than the pinned executable"
    );
    Ok(())
}

/// What one process-boundary adapter actually hands its child for an exact configuration:
/// the environment variable names after the adapter's own keep/drop/set rules, the argv
/// tokens of every invocation shape, and the text of every file the invocation generates.
#[derive(Clone, Debug, Default)]
pub struct BoundaryExposure {
    pub env: std::collections::BTreeSet<String>,
    pub argv: Vec<String>,
    pub files: Vec<String>,
}

impl BoundaryExposure {
    /// Whether a documented setting name reaches the child: an exact environment name, or
    /// any argv token or generated file text that contains it.
    #[must_use]
    pub fn mentions(&self, setting: &str) -> bool {
        !setting.is_empty()
            && (self.env.contains(setting)
                || self.argv.iter().any(|token| token.contains(setting))
                || self.files.iter().any(|text| text.contains(setting)))
    }
}

/// Build the boundary adapter for `cli` offline (nothing is spawned) and record what it would
/// expose. `host_env` is the environment the adapter filters: `None` reads this process's
/// environment, which is the one a dispatch from this process passes on.
pub fn boundary_exposure(
    cli: &str,
    model: &str,
    effort: &str,
    host_env: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<BoundaryExposure> {
    use ib_providers::cli::{
        CliAdapter, CliConfig, CliProvider, claude::ClaudeBoundaryAdapter,
        codex::CodexBoundaryAdapter,
    };
    fn collect<A: CliAdapter>(
        adapter: A,
        model: &str,
        effort: &str,
        host_env: Option<&std::collections::BTreeMap<String, String>>,
    ) -> Result<BoundaryExposure> {
        let mut config = CliConfig::new(model, "<binary>", 60.0);
        config.effort = Some(effort.to_owned());
        config.max_retries = 0;
        let provider = CliProvider::new(adapter, config);
        let mut exposure = BoundaryExposure {
            env: provider.child_env(host_env).into_keys().collect(),
            ..BoundaryExposure::default()
        };
        let scratch = tempfile::tempdir()?;
        let transcript = vec![
            ib_providers::base::Message::user("<prompt>"),
            ib_providers::base::Message::assistant("<reply>"),
            ib_providers::base::Message::user("<follow-up>"),
        ];
        let shapes = [
            ib_providers::base::ModelRequest::new(
                "",
                vec![ib_providers::base::Message::user("<prompt>")],
            ),
            ib_providers::base::ModelRequest::new("<system>", transcript),
        ];
        for (number, request) in shapes.iter().enumerate() {
            let io_dir = scratch.path().join(format!("t{number}/io"));
            let work_dir = scratch.path().join(format!("t{number}/work"));
            std::fs::create_dir_all(&io_dir)?;
            std::fs::create_dir_all(&work_dir)?;
            let invocation = provider.adapter().build(
                provider.config(),
                request,
                Some(effort),
                &io_dir,
                &work_dir,
            );
            // argv[0] is the executable path, not a setting.
            exposure.argv.extend(invocation.argv.into_iter().skip(1));
            exposure.files.extend(invocation.home_files.into_values());
            exposure.files.extend(invocation.stdin);
            for entry in std::fs::read_dir(&io_dir)? {
                let path = entry?.path();
                if path.is_file() {
                    exposure
                        .files
                        .push(String::from_utf8_lossy(&std::fs::read(path)?).into_owned());
                }
            }
        }
        Ok(exposure)
    }
    match cli {
        "claude_cli" => collect(ClaudeBoundaryAdapter, model, effort, host_env),
        "codex_cli" => collect(CodexBoundaryAdapter, model, effort, host_env),
        _ => anyhow::bail!("no process-boundary adapter for this CLI"),
    }
}

/// Bind a capability row to the setup it documents. No setting the row lists as lowering the
/// output ceiling may reach the child; a raising or retry setting the row names must be one
/// the adapter actually pins. Evidence digests stay operator-attested: they are recorded, not
/// fetched.
pub fn check_native_cli_setup(
    row: &NativeCliCapability,
    exposure: &BoundaryExposure,
) -> Result<()> {
    let limiting = row.output_limiting_settings.as_deref().unwrap_or_default();
    let present: Vec<&str> = limiting
        .iter()
        .map(String::as_str)
        .filter(|setting| exposure.mentions(setting))
        .collect();
    ensure!(
        present.is_empty(),
        "the {} setup exposes documented output-limiting settings [{}]; none may reach the child",
        row.cli,
        present.join(", ")
    );
    ensure!(
        limiting.iter().all(|setting| !setting.trim().is_empty()),
        "an output-limiting setting must be named"
    );
    for (label, setting) in [
        ("output_parameter", &row.output_parameter),
        ("retry_parameter", &row.retry_parameter),
    ] {
        if let Some(setting) = setting {
            ensure!(
                exposure.mentions(setting),
                "the capability row names {label} {setting}, which the {} setup does not pin",
                row.cli
            );
            ensure!(
                !limiting.contains(setting),
                "a setting cannot both be pinned as {label} and listed as output-limiting"
            );
        }
    }
    Ok(())
}

/// The compiled, result-independent rule that chose the three calibration configurations,
/// A v3 panel registration must carry exactly this value.
pub fn native_selection_rule() -> Value {
    native_registry(NATIVE_REGISTRY_JSON).expect("compiled native CLI registry must be valid")
        ["selection_rule"]
        .clone()
}

/// The pinned v5.3 Full snapshot the selection rule ranks (its digest is the rule's
/// `source_sha256`).
const V53_FULL_SNAPSHOT: &str =
    include_str!("../tests/fixtures/v53-full-origin-main-9f0cc2cd.json");

/// One vendor a registration declares unavailable beyond the compiled ones. The evidence file
/// (for example the CLI's refusal output with account identifiers removed) is retained by the
/// operator; only its digest is registered.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VendorDeclaration {
    pub vendor: String,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub observed_utc: String,
    pub reason: String,
    pub evidence_sha256: String,
}

/// The roster-determining availability a registration records: the full set of unavailable
/// vendors (compiled and declared) and the declarations behind the declared ones.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VendorAvailability {
    pub unavailable_vendors: Vec<String>,
    pub declared: Vec<VendorDeclaration>,
}

/// One configuration the rule selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeRosterEntry {
    pub cli: String,
    pub model: String,
    pub effort: String,
    pub vendor: String,
    pub v53_rank: u64,
    pub frontier: bool,
}

fn strings(value: &Value, field: &str) -> Result<Vec<String>> {
    value[field]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("selection rule lacks {field}"))?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| anyhow::anyhow!("selection rule {field} must hold names"))
        })
        .collect()
}

/// The native CLIs the selection rule supports under the process boundary, with the vendor
/// each one reaches, as the compiled rule lists them.
pub fn native_cli_vendors(rule: &Value) -> Result<Vec<(String, String)>> {
    rule["native_transports"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("selection rule lacks its native transports"))?
        .iter()
        .map(|row| match (row["cli"].as_str(), row["vendor"].as_str()) {
            (Some(cli), Some(vendor)) if !cli.is_empty() && !vendor.is_empty() => {
                Ok((cli.to_owned(), vendor.to_owned()))
            }
            _ => anyhow::bail!("a native transport needs a CLI and a vendor"),
        })
        .collect()
}

/// A model line is the model name without its version: every hyphen-separated part that
/// begins with a digit is dropped (`claude-fable-5-2` and `claude-fable-5-1` are both
/// `claude-fable`; `gpt-6.2-astra` is `gpt-astra`).
pub fn model_line(model: &str) -> String {
    model
        .split('-')
        .filter(|part| !part.starts_with(|c: char| c.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join("-")
}

fn utc_second(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 20
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
}

/// The full set of unavailable vendors for a registration: the rule's compiled ones plus the
/// declared ones. A declaration names a vendor the rule lets a registration declare, once,
/// with its observation time, a reason and an evidence digest; anything else is refused.
pub fn declared_unavailable_vendors(
    rule: &Value,
    declared: &[VendorDeclaration],
) -> Result<Vec<String>> {
    let compiled = strings(rule, "unavailable_vendors")?;
    let declarable = strings(rule, "declarable_unavailable_vendors")?;
    let known: Vec<String> = native_cli_vendors(rule)?
        .into_iter()
        .map(|(_, vendor)| vendor)
        .collect();
    let mut unavailable = compiled.clone();
    for declaration in declared {
        let vendor = declaration.vendor.as_str();
        ensure!(
            !compiled.iter().any(|v| v == vendor),
            "{vendor} is already unavailable in the compiled rule; it is not declared"
        );
        ensure!(
            declarable.iter().any(|v| v == vendor),
            "{}",
            if known.iter().any(|v| v == vendor) {
                format!(
                    "{vendor} cannot be declared unavailable: no calibration roster without it has been reviewed"
                )
            } else {
                format!("{vendor} is not a vendor the selection rule knows")
            }
        );
        ensure!(
            !unavailable.iter().any(|v| v == vendor),
            "{vendor} is declared unavailable twice"
        );
        ensure!(
            utc_second(&declaration.observed_utc),
            "the declaration for {vendor} needs observed_utc as YYYY-MM-DDTHH:MM:SSZ"
        );
        ensure!(
            !declaration.reason.trim().is_empty(),
            "the declaration for {vendor} needs a reason"
        );
        ensure!(
            declaration.evidence_sha256.len() == 64
                && declaration
                    .evidence_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "the declaration for {vendor} needs the SHA-256 of its retained evidence file"
        );
        unavailable.push(vendor.to_owned());
    }
    unavailable.sort();
    Ok(unavailable)
}

/// The availability a registration records for its declarations.
pub fn vendor_availability(
    rule: &Value,
    declared: &[VendorDeclaration],
) -> Result<VendorAvailability> {
    Ok(VendorAvailability {
        unavailable_vendors: declared_unavailable_vendors(rule, declared)?,
        declared: declared.to_vec(),
    })
}

/// The vendors left available by a set of unavailable vendors, in the rule's transport order.
pub fn available_native_vendors(rule: &Value, unavailable: &[String]) -> Result<Vec<String>> {
    let mut available: Vec<String> = Vec::new();
    for (_, vendor) in native_cli_vendors(rule)? {
        if !unavailable.contains(&vendor) && !available.contains(&vendor) {
            available.push(vendor);
        }
    }
    Ok(available)
}

/// The rule applied to the pinned snapshot with these vendors unavailable: two frontiers and
/// a comparator, in order. With two or more vendors available, each vendor's highest-ranked
/// entry is a frontier (the first two by rank); with one, its two highest-ranked entries from
/// different model lines. The comparator is the highest-ranked available entry below both.
pub fn native_roster(rule: &Value, unavailable: &[String]) -> Result<Vec<NativeRosterEntry>> {
    ensure!(
        crate::protocol::digest(V53_FULL_SNAPSHOT.as_bytes())
            == rule["source_sha256"].as_str().unwrap_or_default(),
        "the compiled v5.3 Full snapshot differs from the rule's source digest"
    );
    let transports = native_cli_vendors(rule)?;
    let available = available_native_vendors(rule, unavailable)?;
    ensure!(
        !available.is_empty(),
        "the selection rule leaves no vendor available"
    );
    let excluded: Vec<String> = rule["excluded"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("selection rule lacks its exclusions"))?
        .iter()
        .filter_map(|row| row["model"].as_str().map(str::to_owned))
        .collect();
    let board: Value = serde_json::from_str(V53_FULL_SNAPSHOT)?;
    ensure!(board["suite_id"] == "v53_full", "snapshot is not v53_full");
    let mut rows = Vec::new();
    for row in board["entries"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("snapshot lacks entries"))?
    {
        let field = |name: &str| {
            row[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| anyhow::anyhow!("snapshot entry lacks {name}"))
        };
        let cli = field("transport_id")?;
        let Some(vendor) = transports
            .iter()
            .find(|(native, _)| *native == cli)
            .map(|(_, vendor)| vendor.clone())
        else {
            continue;
        };
        let model = field("model_id")?;
        if !available.contains(&vendor) || excluded.contains(&model) {
            continue;
        }
        rows.push(NativeRosterEntry {
            cli,
            model,
            effort: field("reasoning_effort")?,
            vendor,
            v53_rank: row["rank"]
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("snapshot entry lacks its rank"))?,
            frontier: true,
        });
    }
    rows.sort_by_key(|row| row.v53_rank);
    let mut roster: Vec<NativeRosterEntry> = Vec::new();
    for row in &rows {
        let distinct = if available.len() >= 2 {
            !roster.iter().any(|f| f.vendor == row.vendor)
        } else {
            !roster
                .iter()
                .any(|f| model_line(&f.model) == model_line(&row.model))
        };
        if distinct && roster.len() < 2 {
            roster.push(row.clone());
        }
    }
    ensure!(roster.len() == 2, "the rule finds no two frontiers");
    let last = roster[1].v53_rank;
    let mut comparator = rows
        .iter()
        .find(|row| row.v53_rank > last)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("the rule finds no comparator"))?;
    comparator.frontier = false;
    roster.push(comparator);
    Ok(roster)
}

/// The frontier pair the selection rule admits for these unavailable vendors, given each
/// frontier's resolved vendor and model. With two or more vendors available the frontiers come
/// from different vendors. With exactly one, both are that vendor's and come from different
/// model lines. Nothing else is admitted.
pub fn check_frontier_pair(
    rule: &Value,
    unavailable: &[String],
    frontiers: [(&str, &str); 2],
) -> Result<()> {
    let available = available_native_vendors(rule, unavailable)?;
    let [(vendor_0, model_0), (vendor_1, model_1)] = frontiers;
    ensure!(
        available.iter().any(|v| v == vendor_0) && available.iter().any(|v| v == vendor_1),
        "a frontier's vendor is not available under the registered selection rule"
    );
    match available.len() {
        0 => anyhow::bail!("the registered selection rule leaves no vendor available"),
        1 => ensure!(
            vendor_0 == vendor_1 && model_line(model_0) != model_line(model_1),
            "with one available vendor the two frontiers must be that vendor's entries from different model lines"
        ),
        _ => ensure!(
            vendor_0 != vendor_1,
            "two frontier vendors and one comparator are required"
        ),
    }
    Ok(())
}

/// The model family the calibration evaluator compares between the two frontiers: the vendor
/// while two or more vendors are available, and the model line when only one is.
pub fn calibration_family(
    rule: &Value,
    unavailable: &[String],
    vendor: &str,
    model: &str,
) -> Result<String> {
    Ok(if available_native_vendors(rule, unavailable)?.len() == 1 {
        model_line(model)
    } else {
        vendor.to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_reviewed_tuples_and_aliases_only() {
        for model in ["gpt-6.2-astra", "gpt-6.2-sol"] {
            let pin = capability(model, "medium", 128000).unwrap();
            assert_eq!(pin.expected_served_alias, model);
            assert_eq!(pin.wire_service_tier, "priority");
            assert!(capability(model, "high", 128000).is_err());
            assert!(capability(model, "medium", 128001).is_err());
            assert_eq!(
                capability_vendor(model, "medium", 128000).unwrap(),
                "openai"
            );
        }
        for model in ["claude-opus-5-5-high", "claude-sonnet-5-5-high"] {
            assert!(capability(model, "high", 128000).is_err());
            assert!(capability_vendor(model, "high", 128000).is_err());
        }
        for limit in [32768, 65536, 1048576] {
            assert!(capability("gemini-4-argon-high", "high", limit).is_err());
        }
    }

    #[test]
    fn native_rows_are_exact_and_unfilled_rows_fail_closed() {
        let selection = native_selection_rule();
        assert!(selection["excluded"].as_array().unwrap().is_empty());
        // Every configuration either admissible roster selects, and Sonnet, has a row.
        let mut chosen: Vec<(String, String, String)> = Vec::new();
        for unavailable in [vec!["google"], vec!["google", "openai"]] {
            let unavailable: Vec<String> = unavailable.into_iter().map(str::to_owned).collect();
            for entry in native_roster(&selection, &unavailable).unwrap() {
                chosen.push((entry.cli, entry.model, entry.effort));
            }
        }
        chosen.push((
            "claude_cli".into(),
            "claude-sonnet-5-5".into(),
            "high".into(),
        ));
        assert_eq!(chosen.len(), 7);
        for (cli, model, effort) in &chosen {
            let row = native_cli_capability(cli, model, effort).unwrap();
            assert!(row.vendor_evidence_sha256.is_none());
            let error = admit_native_cli_capability(&row, "1.0.0")
                .unwrap_err()
                .to_string();
            assert!(error.contains("vendor_evidence_sha256") && error.contains("cli_version"));
            assert!(native_cli_capability(cli, model, "medium").is_err());
        }
        assert!(native_cli_capability("codex_cli", "claude-opus-5-5", "high").is_err());
        assert!(native_cli_capability("codex_cli", "claude-fable-5-2", "high").is_err());
        // A filled row admits only its own documented CLI version.
        let mut row = native_cli_capability("codex_cli", "gpt-6.2-astra", "high").unwrap();
        row.cli_version = Some("codex-cli 1.0.0".into());
        row.documented_model_max_output_tokens = Some(128000);
        row.output_limiting_settings = Some(vec![]);
        row.vendor_evidence_sha256 = Some("a".repeat(64));
        row.cli_settings_evidence_sha256 = Some("b".repeat(64));
        row.reviewed_utc = Some("2026-12-03T00:00:00Z".into());
        admit_native_cli_capability(&row, "codex-cli 1.0.0").unwrap();
        assert!(admit_native_cli_capability(&row, "codex-cli 1.0.1").is_err());
        let mut short = row.clone();
        short.vendor_evidence_sha256 = Some("a".repeat(63));
        assert!(admit_native_cli_capability(&short, "codex-cli 1.0.0").is_err());
        let mut other_vendor = row.clone();
        other_vendor.vendor = "anthropic".into();
        assert!(admit_native_cli_capability(&other_vendor, "codex-cli 1.0.0").is_err());
        // A field the compiled registry fixes cannot be replaced by the operator.
        let mut registry: Value = serde_json::from_str(NATIVE_REGISTRY_JSON).unwrap();
        registry["entries"][0]["documented_model_max_output_tokens"] = 64000.into();
        assert!(admit_native(&registry.to_string(), &row, "codex-cli 1.0.0").is_err());
        registry["entries"][0]["documented_model_max_output_tokens"] = 128000.into();
        admit_native(&registry.to_string(), &row, "codex-cli 1.0.0").unwrap();
        // The HTTP registry and its pins are untouched.
        assert_eq!(
            capability("gpt-6.2-astra", "medium", 128000).unwrap(),
            serde_json::from_value::<Capability>(vendor_capabilities()["admitted"][0].clone())
                .unwrap()
        );
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn declaration(vendor: &str) -> VendorDeclaration {
        VendorDeclaration {
            vendor: vendor.into(),
            observed_utc: "2026-12-09T15:00:00Z".into(),
            reason: "codex_cli reports its subscription usage limit on every operator account"
                .into(),
            evidence_sha256: "a".repeat(64),
        }
    }

    /// The anchored rule text, applied literally to the published v5.3 leaderboard for each
    /// admissible availability, reproduces the registered configurations without consulting
    /// v6 results or cost.
    #[test]
    fn the_selection_rule_as_written_reproduces_its_own_configurations() {
        let rule = native_selection_rule();
        let text = rule["rule"].as_str().unwrap();
        for phrase in [
            "v53_full",
            "never v6 outcomes or cost",
            "fewer than two vendors are available",
            "different model lines",
            "model name without its version",
        ] {
            assert!(text.contains(phrase), "{phrase}");
        }
        assert!(rule["excluded"].as_array().unwrap().is_empty());
        assert_eq!(
            crate::protocol::digest(V53_FULL_SNAPSHOT.as_bytes()),
            rule["source_sha256"].as_str().unwrap()
        );
        assert_eq!(
            rule["source_revision"],
            "9f0cc2cd70d1c0b925153b6b55e86941c5d9cdc4"
        );
        assert_eq!(rule["source"], "reports/v53/confirmatory.json");
        assert_eq!(
            native_cli_vendors(&rule).unwrap(),
            [
                ("claude_cli".to_owned(), "anthropic".to_owned()),
                ("codex_cli".to_owned(), "openai".to_owned())
            ]
        );
        // Compiled: Google unavailable with a dated reason; OpenAI only declarable.
        assert_eq!(strings(&rule, "unavailable_vendors").unwrap(), ["google"]);
        assert_eq!(
            strings(&rule, "declarable_unavailable_vendors").unwrap(),
            ["openai"]
        );
        let reasons = rule["unavailable_vendor_reasons"].as_array().unwrap();
        assert_eq!(reasons.len(), 1);
        assert_eq!(reasons[0]["vendor"], "google");
        assert_eq!(reasons[0]["observed_on"].as_str().unwrap().len(), 10);
        let shape = |roster: Vec<NativeRosterEntry>| {
            roster
                .into_iter()
                .map(|e| (e.v53_rank, e.cli, e.model, e.effort, e.frontier))
                .collect::<Vec<_>>()
        };
        let row = |rank: u64, cli: &str, model: &str, frontier: bool| {
            (
                rank,
                cli.to_owned(),
                model.to_owned(),
                "high".to_owned(),
                frontier,
            )
        };
        let two = declared_unavailable_vendors(&rule, &[]).unwrap();
        assert_eq!(two, ["google"]);
        assert_eq!(
            available_native_vendors(&rule, &two).unwrap(),
            ["anthropic", "openai"]
        );
        assert_eq!(
            shape(native_roster(&rule, &two).unwrap()),
            [
                row(2, "claude_cli", "claude-fable-5-2", true),
                row(4, "codex_cli", "gpt-6.2-astra", true),
                row(6, "codex_cli", "gpt-6.2-sol", false),
            ]
        );
        let one = declared_unavailable_vendors(&rule, &[declaration("openai")]).unwrap();
        assert_eq!(one, ["google", "openai"]);
        assert_eq!(
            available_native_vendors(&rule, &one).unwrap(),
            ["anthropic"]
        );
        assert_eq!(
            shape(native_roster(&rule, &one).unwrap()),
            [
                row(2, "claude_cli", "claude-fable-5-2", true),
                row(3, "claude_cli", "claude-opus-5-5", true),
                row(7, "claude_cli", "claude-fable-5-1", false),
            ]
        );
        // No admissible availability leaves Anthropic out.
        assert!(native_roster(&rule, &names(&["anthropic", "google", "openai"])).is_err());
    }

    #[test]
    fn availability_declarations_are_dated_evidenced_and_limited_to_openai() {
        let rule = native_selection_rule();
        let complete = declaration("openai");
        let availability = vendor_availability(&rule, std::slice::from_ref(&complete)).unwrap();
        assert_eq!(availability.unavailable_vendors, ["google", "openai"]);
        assert_eq!(availability.declared, std::slice::from_ref(&complete));
        let refused = |declared: Vec<VendorDeclaration>| {
            declared_unavailable_vendors(&rule, &declared)
                .unwrap_err()
                .to_string()
        };
        for (field, value) in [
            ("observed_utc", ""),
            ("observed_utc", "2026-12-09"),
            ("observed_utc", "2026-12-09 15:00:00Z"),
            ("reason", "  "),
            ("evidence_sha256", ""),
            ("evidence_sha256", &"A".repeat(64)),
            ("evidence_sha256", &"a".repeat(63)),
        ] {
            let mut incomplete = complete.clone();
            match field {
                "observed_utc" => incomplete.observed_utc = value.into(),
                "reason" => incomplete.reason = value.into(),
                _ => incomplete.evidence_sha256 = value.into(),
            }
            assert!(refused(vec![incomplete]).contains(field.split('_').next().unwrap()));
        }
        assert!(
            refused(vec![declaration("anthropic")]).contains("no calibration roster without it")
        );
        assert!(refused(vec![declaration("google")]).contains("already unavailable"));
        assert!(refused(vec![declaration("mistral")]).contains("not a vendor"));
        assert!(refused(vec![complete.clone(), complete.clone()]).contains("twice"));
    }

    #[test]
    fn frontier_pairs_follow_the_rule_for_the_vendors_it_leaves_available() {
        assert_eq!(model_line("claude-fable-5-2"), "claude-fable");
        assert_eq!(model_line("claude-fable-5-1"), "claude-fable");
        assert_eq!(model_line("claude-opus-5-5"), "claude-opus");
        assert_eq!(model_line("claude-haiku-4-5-20251001"), "claude-haiku");
        assert_eq!(model_line("gpt-6.2-astra"), "gpt-astra");
        let rule = native_selection_rule();
        let single = names(&["google", "openai"]);
        let both = names(&["google"]);
        // One vendor available: its entries from two different model lines, nothing else.
        check_frontier_pair(
            &rule,
            &single,
            [
                ("anthropic", "claude-fable-5-2"),
                ("anthropic", "claude-opus-5-5"),
            ],
        )
        .unwrap();
        for pair in [
            [
                ("anthropic", "claude-fable-5-2"),
                ("anthropic", "claude-fable-5-1"),
            ],
            [
                ("anthropic", "claude-fable-5-2"),
                ("openai", "gpt-6.2-astra"),
            ],
            [("openai", "gpt-6.2-astra"), ("openai", "gpt-6.2-sol")],
            [
                ("google", "gemini-4-neon"),
                ("anthropic", "claude-opus-5-5"),
            ],
        ] {
            assert!(
                check_frontier_pair(&rule, &single, pair).is_err(),
                "{pair:?}"
            );
        }
        assert_eq!(
            calibration_family(&rule, &single, "anthropic", "claude-fable-5-2").unwrap(),
            "claude-fable"
        );
        // Two vendors available: different vendors only, whatever the model lines.
        check_frontier_pair(
            &rule,
            &both,
            [
                ("anthropic", "claude-fable-5-2"),
                ("openai", "gpt-6.2-astra"),
            ],
        )
        .unwrap();
        assert!(
            check_frontier_pair(
                &rule,
                &both,
                [
                    ("anthropic", "claude-fable-5-2"),
                    ("anthropic", "claude-opus-5-5")
                ]
            )
            .is_err()
        );
        assert_eq!(
            calibration_family(&rule, &both, "anthropic", "claude-fable-5-2").unwrap(),
            "anthropic"
        );
        // No vendor available admits nothing.
        assert!(
            check_frontier_pair(
                &rule,
                &names(&["anthropic", "google", "openai"]),
                [
                    ("anthropic", "claude-fable-5-2"),
                    ("anthropic", "claude-opus-5-5")
                ]
            )
            .is_err()
        );
    }

    fn filled(cli: &str, model: &str) -> NativeCliCapability {
        let mut row = native_cli_capability(cli, model, "high").unwrap();
        row.output_limiting_settings = Some(vec![]);
        row
    }

    #[test]
    fn output_limiting_settings_are_checked_against_the_real_setup() {
        let host = std::collections::BTreeMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]);
        let claude =
            boundary_exposure("claude_cli", "claude-opus-5-5", "high", Some(&host)).unwrap();
        // The boundary adapter pins the Claude CLI's output setting and turns its retries off.
        assert!(claude.env.contains("CLAUDE_CODE_MAX_OUTPUT_TOKENS"));
        assert!(claude.env.contains("PATH"));
        assert!(claude.argv.iter().any(|token| token == "claude-opus-5-5"));
        let mut row = filled("claude_cli", "claude-opus-5-5");
        check_native_cli_setup(&row, &claude).unwrap();
        // A row that documents the pinned setting as output-limiting is refused.
        row.output_limiting_settings = Some(vec!["CLAUDE_CODE_MAX_OUTPUT_TOKENS".into()]);
        let error = check_native_cli_setup(&row, &claude)
            .unwrap_err()
            .to_string();
        assert!(error.contains("CLAUDE_CODE_MAX_OUTPUT_TOKENS"), "{error}");
        // Named as the raising parameter it is pinned, and admitted.
        row.output_limiting_settings = Some(vec!["MAX_THINKING_TOKENS".into()]);
        row.output_parameter = Some("CLAUDE_CODE_MAX_OUTPUT_TOKENS".into());
        row.retry_parameter = Some("CLAUDE_CODE_MAX_RETRIES".into());
        check_native_cli_setup(&row, &claude).unwrap();
        // A raising parameter the adapter does not pin is not believed.
        row.output_parameter = Some("CLAUDE_CODE_UNPINNED_SETTING".into());
        assert!(check_native_cli_setup(&row, &claude).is_err());
        // A limiting setting that only the host environment would pass on is refused too,
        // when the adapter keeps it.
        let codex_row = filled("codex_cli", "gpt-6.2-astra");
        let codex = boundary_exposure("codex_cli", "gpt-6.2-astra", "high", Some(&host)).unwrap();
        check_native_cli_setup(&codex_row, &codex).unwrap();
        let mut limited = codex_row.clone();
        limited.output_limiting_settings = Some(vec!["model_reasoning_effort".into()]);
        assert!(check_native_cli_setup(&limited, &codex).is_err());
        let mut lang = codex_row;
        lang.output_limiting_settings = Some(vec!["LANG".into()]);
        check_native_cli_setup(&lang, &codex).unwrap();
        let with_lang = std::collections::BTreeMap::from([("LANG".to_owned(), "C".to_owned())]);
        let codex =
            boundary_exposure("codex_cli", "gpt-6.2-astra", "high", Some(&with_lang)).unwrap();
        assert!(check_native_cli_setup(&lang, &codex).is_err());
    }

    #[test]
    fn argon_hop_limits_do_not_become_universal_maximum() {
        let registry = vendor_capabilities();
        let argon = &registry["vendor_reviewed_unadmitted"][2];
        assert!(argon["vendor_max_output_tokens"].is_null());
        assert_eq!(argon["vendor_nonstreaming_hop_tokens"], 32768);
        assert_eq!(argon["vendor_streaming_or_background_hop_tokens"], 65536);
        assert_eq!(argon["admission"], "blocked");
    }

    #[test]
    fn neutral_qualification_does_not_promote_calibrated_admission() {
        for (model, limit) in [
            ("claude-opus-5-5-high", 128000),
            ("claude-sonnet-5-5-high", 128000),
            ("gemini-4-argon-high", 32768),
        ] {
            let neutral = neutral_capability(model, "high", limit).unwrap();
            assert_eq!(
                neutral.qualification_scope,
                "neutral_route_qualification_only"
            );
            assert_eq!(neutral.expected_served_alias, model);
            assert_eq!(neutral.route_metadata_sha256.as_ref().unwrap().len(), 64);
            assert!(capability(model, "high", limit).is_err());
            assert!(neutral_capability(model, "medium", limit).is_err());
        }
        // This is a provisional streaming-hop diagnostic, not vendor-max admission.
        let stream = neutral_capability("gemini-4-argon-high", "high", 65536).unwrap();
        assert_eq!(
            stream.transport_mode.as_deref(),
            Some("responses_sse_provisional")
        );
        assert_eq!(
            stream.allowance_kind,
            "provisional_streaming_single_hop_not_vendor_maximum"
        );
        assert!(capability("gemini-4-argon-high", "high", 65536).is_err());
        assert!(neutral_capability("gemini-4-argon", "high", 32768).is_err());
    }
}
