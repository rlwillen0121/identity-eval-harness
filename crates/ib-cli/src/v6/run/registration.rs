//! Pre-dispatch admission for a pinned three-model Dev calibration panel.
//!
//! A successful result is a local, one-shot reservation. It is not a signature,
//! backend attestation, provider identity proof, or ranked admission.
use super::*;
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const SCHEMA: &str = "identitybench.v6.supersession-panel-registration.v1";
const SCHEMA_V2: &str = "identitybench.v6.supersession-panel-registration.v2";
const MODELS: [&str; 3] = [
    "claude-opus-5-5-high",
    "gemini-4-argon-high",
    "claude-sonnet-5-5-high",
];
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(in crate::v6) enum Phase {
    Measure,
    BlindControls,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    phase: Phase,
    panel_id: String,
    selection_tie_rule: String,
    candidate_sha256: String,
    spec_sha256: String,
    system_prompt_sha256: String,
    baseline_registry_sha256: String,
    capability_registry_version: String,
    configurations: Vec<ConfigurationPin>,
    companies: Vec<CompanyPin>,
    slots: Vec<SlotPin>,
    controls: Vec<ControlPin>,
    selection: Option<SelectionPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut_evidence: Option<ib_v6::calibration::ShortcutEvidence>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConfigurationPin {
    id: String,
    family: String,
    fingerprint: String,
    budget_digest: String,
    frontier: bool,
    historical_match_key: String,
    model: String,
    effort: String,
    max_output_tokens: u64,
    requested_service_tier: String,
    wire_service_tier: String,
    adapter: Value,
    adapter_sha256: String,
    capability: Value,
    capability_sha256: String,
    system_prompt_sha256: String,
    route_sha256: String,
    probe_plan_path: String,
    probe_plan_sha256: String,
    probe_run_dir: String,
    probe_receipt_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct CompanyPin {
    pub(in crate::v6) id: String,
    pub(in crate::v6) shape: String,
    pub(in crate::v6) posture: u8,
    pub(in crate::v6) company_sha256: String,
    pub(in crate::v6) opening_sha256: String,
    pub(in crate::v6) material_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct SlotPin {
    pub(in crate::v6) slot_id: String,
    pub(in crate::v6) config_id: String,
    pub(in crate::v6) company_id: String,
    pub(in crate::v6) trial: u8,
    pub(in crate::v6) output: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct ControlPin {
    pub(in crate::v6) slot_id: String,
    pub(in crate::v6) config_id: String,
    pub(in crate::v6) company_id: String,
    pub(in crate::v6) restriction: String,
    pub(in crate::v6) fingerprint: String,
    pub(in crate::v6) budget_digest: String,
    pub(in crate::v6) opening_sha256: String,
    pub(in crate::v6) output: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct SelectionPin {
    pub(in crate::v6) measurement_manifest_path: String,
    pub(in crate::v6) measurement_manifest_sha256: String,
    pub(in crate::v6) calibration_input_path: String,
    pub(in crate::v6) calibration_input_sha256: String,
    pub(in crate::v6) calibration_report_path: String,
    pub(in crate::v6) calibration_report_sha256: String,
    pub(in crate::v6) selected_config_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Reservation {
    schema: String,
    status: String,
    phase: Phase,
    panel_id: String,
    manifest_path: String,
    manifest_sha256: String,
    reservation_path: String,
    slot_id: String,
    config_id: String,
    company_id: String,
    control: Option<String>,
    output: String,
    adapter_sha256: String,
    system_prompt_sha256: String,
    probe_plan_sha256: String,
    probe_receipt_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration_schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut_evidence: Option<ib_v6::calibration::ShortcutEvidence>,
    /// v3: `anchored` or `local_only`, disclosed with the report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preregistration_anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor_sha256: Option<String>,
}

type Rows = BTreeMap<String, ib_v6::calibration::Configuration>;

/// What the plan-shape, selection and history checks read from either manifest generation.
trait Panel: serde::de::DeserializeOwned {
    fn schema(&self) -> &str;
    fn phase(&self) -> Phase;
    fn panel_id(&self) -> &str;
    fn candidate(&self) -> &str;
    fn baseline(&self) -> &str;
    /// Every source commitment a control-phase manifest must share with its measurement.
    fn sources(&self) -> Value;
    fn tie_rule(&self) -> &str;
    fn companies(&self) -> &[CompanyPin];
    fn slots(&self) -> &[SlotPin];
    fn controls(&self) -> &[ControlPin];
    fn selection(&self) -> Option<&SelectionPin>;
    fn shortcut_evidence(&self) -> Option<&ib_v6::calibration::ShortcutEvidence>;
    fn rows(&self) -> Vec<ib_v6::calibration::Configuration>;
    fn configurations_value(&self) -> Result<Value>;
    /// A configuration with no matched historical receipts leaves token parity unverified
    /// (SPEC-v6 token target: the ratios do not block freeze) instead of refusing selection.
    fn history_optional(&self) -> bool;
}

fn row_map<P: Panel>(panel: &P) -> Rows {
    panel
        .rows()
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect()
}

impl Panel for Manifest {
    fn schema(&self) -> &str {
        &self.schema
    }
    fn phase(&self) -> Phase {
        self.phase
    }
    fn panel_id(&self) -> &str {
        &self.panel_id
    }
    fn candidate(&self) -> &str {
        &self.candidate_sha256
    }
    fn baseline(&self) -> &str {
        &self.baseline_registry_sha256
    }
    fn sources(&self) -> Value {
        json!([
            self.candidate_sha256,
            self.spec_sha256,
            self.system_prompt_sha256,
            self.baseline_registry_sha256,
            self.capability_registry_version
        ])
    }
    fn tie_rule(&self) -> &str {
        &self.selection_tie_rule
    }
    fn companies(&self) -> &[CompanyPin] {
        &self.companies
    }
    fn slots(&self) -> &[SlotPin] {
        &self.slots
    }
    fn controls(&self) -> &[ControlPin] {
        &self.controls
    }
    fn selection(&self) -> Option<&SelectionPin> {
        self.selection.as_ref()
    }
    fn shortcut_evidence(&self) -> Option<&ib_v6::calibration::ShortcutEvidence> {
        self.shortcut_evidence.as_ref()
    }
    fn rows(&self) -> Vec<ib_v6::calibration::Configuration> {
        self.configurations
            .iter()
            .map(|c| ib_v6::calibration::Configuration {
                id: c.id.clone(),
                family: c.family.clone(),
                fingerprint: c.fingerprint.clone(),
                budget_digest: c.budget_digest.clone(),
                frontier: c.frontier,
                historical_match_key: c.historical_match_key.clone(),
            })
            .collect()
    }
    fn configurations_value(&self) -> Result<Value> {
        Ok(serde_json::to_value(&self.configurations)?)
    }
    fn history_optional(&self) -> bool {
        false
    }
}

fn verify_vendor_layout(manifest: &Manifest) -> Result<()> {
    ensure!(
        manifest.configurations.len() == 3,
        "registration requires exactly three configurations"
    );
    if manifest.schema == SCHEMA {
        ensure!(
            manifest.shortcut_evidence.is_none(),
            "legacy v1 cannot carry prospective v2 evidence"
        );
        ensure!(
            manifest
                .configurations
                .iter()
                .map(|c| c.model.as_str())
                .collect::<Vec<_>>()
                == MODELS,
            "v1 configuration order must remain Opus, Argon, Sonnet"
        );
    } else {
        ensure!(
            manifest.schema == SCHEMA_V2,
            "unknown prospective registration schema"
        );
        ensure!(
            manifest.shortcut_evidence.is_some(),
            "v2 requires measured same-driver shortcut evidence"
        );
        verify_v2_roles(&manifest.configurations, |config| {
            ib_v6::capabilities::capability_vendor(
                &config.model,
                &config.effort,
                config.max_output_tokens,
            )
        })?;
    }
    ensure!(
        manifest.configurations[0].frontier
            && manifest.configurations[1].frontier
            && !manifest.configurations[2].frontier
            && manifest.configurations[0].family != manifest.configurations[1].family,
        "two independently verified frontier vendors and one comparator are required"
    );
    Ok(())
}

fn verify_v2_roles(
    configs: &[ConfigurationPin],
    vendor: impl Fn(&ConfigurationPin) -> Result<String>,
) -> Result<()> {
    ensure!(configs.len() == 3, "v2 requires three exact configurations");
    for config in configs {
        ensure!(
            config.family == vendor(config)?,
            "advertised vendor differs from independently reviewed tuple identity"
        );
    }
    let tuples = configs
        .iter()
        .map(|c| (&c.model, &c.effort, c.max_output_tokens))
        .collect::<BTreeSet<_>>();
    ensure!(
        tuples.len() == 3,
        "v2 requires three distinct exact tuples; no aliases or pooling"
    );
    ensure!(
        configs[0].frontier
            && configs[1].frontier
            && !configs[2].frontier
            && configs[0].family != configs[1].family,
        "v2 requires two independently verified frontier vendors and one comparator"
    );
    Ok(())
}

fn verify_shortcut_pin(manifest: &Manifest) -> Result<()> {
    if let Some(evidence) = &manifest.shortcut_evidence {
        ib_v6::calibration::verified_shortcuts(evidence, &manifest.candidate_sha256)
            .map_err(anyhow::Error::msg)?;
    } else {
        ensure!(manifest.schema == SCHEMA, "v2 shortcut evidence is absent");
    }
    Ok(())
}

pub(in crate::v6) fn regular_json(path: &Path) -> Result<Value> {
    let metadata = fs::symlink_metadata(path).with_context(|| {
        format!(
            "required registration artifact is unavailable: {}",
            path.display()
        )
    })?;
    ensure!(
        metadata.file_type().is_file() && metadata.len() <= MAX_MANIFEST_BYTES,
        "registration artifact must be a bounded regular file"
    );
    serde_json::from_slice(&fs::read(path)?).context("registration artifact is malformed JSON")
}

pub(in crate::v6) fn digest_file(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("required digest input is unavailable: {}", path.display()))?;
    ensure!(
        metadata.file_type().is_file(),
        "digest input must be a regular file"
    );
    Ok(protocol::digest(fs::read(path)?))
}

fn valid_sha(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn require_sha(value: &str, label: &str) -> Result<()> {
    ensure!(valid_sha(value), "invalid {label} SHA-256");
    Ok(())
}

pub(in crate::v6) fn digest_json<T: Serialize>(value: &T) -> Result<String> {
    Ok(protocol::digest(serde_json::to_vec(value)?))
}

fn vendor_capability_pin(model: &str, effort: &str, allowance: u64) -> Result<Value> {
    super::super::probe::calibrated_capability(model, effort, allowance)
}

fn capability_blockers(configs: &[(&str, &str, u64)]) -> Vec<String> {
    configs
        .iter()
        .filter_map(|(model, effort, allowance)| {
            if vendor_capability_pin(model, effort, *allowance).is_ok() {
                return None;
            }
            let status = match ib_v6::capabilities::neutral_capability(model, effort, *allowance) {
                Ok(pin) if pin.qualification_scope == "neutral_route_qualification_only" => {
                    "neutral_route_only"
                }
                _ => "no_exact_source_reviewed_capability",
            };
            Some(format!("{model}={status}"))
        })
        .collect()
}

fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolved(root: &Path, path: &str) -> PathBuf {
    normalized(&resolve(root, Path::new(path)))
}

fn verify_company_pins(companies: &[CompanyPin], executable: &Path) -> Result<()> {
    let actual = ib_v6::companies::load_dev_companies().map_err(|e| anyhow::anyhow!(e))?;
    ensure!(
        companies.len() == 12,
        "registration must pin all 12 public Dev companies"
    );
    let pins: BTreeMap<_, _> = companies.iter().map(|c| (c.id.as_str(), c)).collect();
    ensure!(pins.len() == 12, "duplicate company pin");
    for company in actual {
        let pin = pins
            .get(company.id.as_str())
            .context("registration omits a current public Dev company")?;
        ensure!(
            pin.shape == company.shape
                && pin.posture
                    == match company.posture.as_str() {
                        "greenfield" => 1,
                        "replatform" => 2,
                        "incident_repair" => 3,
                        _ => 0,
                    }
                && pin.company_sha256 == digest_json(&company)?,
            "company inventory pin differs from the current public Dev fixture"
        );
        require_sha(&pin.opening_sha256, "opening")?;
        require_sha(&pin.material_sha256, "material")?;
        let opening = dev::PublicWorkbench::new(executable, &company).opening();
        ensure!(
            pin.opening_sha256 == digest_json(&opening)?,
            "company opening digest differs from current Dev prompt"
        );
    }
    Ok(())
}

fn verify_configurations(
    root: &Path,
    executable: &Path,
    manifest: &Manifest,
) -> Result<BTreeMap<String, ConfigurationPin>> {
    verify_vendor_layout(manifest)?;
    let match_keys: BTreeSet<_> = manifest
        .configurations
        .iter()
        .map(|c| c.historical_match_key.as_str())
        .collect();
    ensure!(
        match_keys.len() == 3 && match_keys.iter().all(|key| !key.is_empty()),
        "historical match keys must be present and distinct per exact configuration"
    );
    let capability_blockers = capability_blockers(
        &manifest
            .configurations
            .iter()
            .map(|cfg| {
                (
                    cfg.model.as_str(),
                    cfg.effort.as_str(),
                    cfg.max_output_tokens,
                )
            })
            .collect::<Vec<_>>(),
    );
    ensure!(
        capability_blockers.is_empty(),
        "vendor-maximum admission blocked for [{}]; no local registration or dispatch is authorized",
        capability_blockers.join(", ")
    );
    let mut result = BTreeMap::new();
    for cfg in &manifest.configurations {
        ensure!(
            cfg.requested_service_tier == "fast" && cfg.wire_service_tier == "priority",
            "panel must pin fast requested tier and priority wire tier"
        );
        ensure!(
            cfg.system_prompt_sha256 == manifest.system_prompt_sha256,
            "configuration prompt digest differs from panel prompt digest"
        );
        for (value, label) in [
            (&cfg.fingerprint, "configuration fingerprint"),
            (&cfg.budget_digest, "budget"),
            (&cfg.adapter_sha256, "adapter"),
            (&cfg.capability_sha256, "capability"),
            (&cfg.system_prompt_sha256, "system prompt"),
            (&cfg.route_sha256, "route"),
            (&cfg.probe_plan_sha256, "probe plan"),
            (&cfg.probe_receipt_sha256, "probe receipt"),
        ] {
            require_sha(value, label)?;
        }
        ensure!(
            (manifest.schema == SCHEMA_V2 || cfg.effort == "high")
                && cfg.adapter["model"] == cfg.model
                && cfg.adapter["effort"] == cfg.effort
                && cfg.adapter["requested_output_tokens"] == cfg.max_output_tokens
                && cfg.adapter["requested_service_tier"] == "fast"
                && cfg.adapter["wire_service_tier"] == "priority"
                && cfg.adapter["provider"] == "global_cpa"
                && cfg.adapter["ranked_admission"] == false
                && cfg.adapter["vendor_maximum_verified"] == false,
            "configuration is not the exact unranked global CPA Dev adapter request"
        );
        ensure!(
            cfg.adapter_sha256 == digest_json(&cfg.adapter)?
                && cfg.fingerprint == cfg.adapter_sha256,
            "adapter fingerprint digest mismatch"
        );
        let budget = json!({
            "model":cfg.model,
            "effort":cfg.effort,
            "max_output_tokens":cfg.max_output_tokens,
            "requested_service_tier":cfg.requested_service_tier,
            "wire_service_tier":cfg.wire_service_tier
        });
        ensure!(
            cfg.budget_digest == digest_json(&budget)?,
            "budget digest mismatch"
        );

        // Refuse neutral-only source pins. A CPA catalog alias or transport probe is not
        // evidence of vendor maximum, upstream identity, revision, or tier delivery.
        let capability = vendor_capability_pin(&cfg.model, &cfg.effort, cfg.max_output_tokens)?;
        ensure!(
            cfg.capability == capability && cfg.capability_sha256 == digest_json(&capability)?,
            "source-reviewed capability pin differs from the exact request"
        );
        let plan_path = resolved(root, &cfg.probe_plan_path);
        ensure!(
            digest_file(&plan_path)? == cfg.probe_plan_sha256,
            "v5 probe plan digest mismatch"
        );
        let probe_dir = resolved(root, &cfg.probe_run_dir);
        let probe = super::super::probe::verify_calibrated_probe(
            root,
            executable,
            &probe_dir,
            &cfg.adapter,
        )?;
        ensure!(
            probe["probe_plan_sha256"] == cfg.probe_plan_sha256
                && probe["probe_receipt_sha256"] == cfg.probe_receipt_sha256
                && probe["route_sha256"] == cfg.route_sha256
                && probe["base_adapter_sha256"] == cfg.adapter_sha256
                && probe["transport_canaries_passed"] == true
                && probe["token_capacity_passed"] == true,
            "v5 probe does not match the preregistered exact configuration"
        );
        ensure!(
            result.insert(cfg.id.clone(), cfg.clone()).is_none(),
            "duplicate configuration identifier"
        );
    }
    Ok(result)
}

fn verify_history<P: Panel>(
    input: &ib_v6::calibration::CalibrationInput,
    manifest: &P,
) -> Result<()> {
    ensure!(
        manifest.history_optional() || input.historical.len() == 108,
        "selection input must contain exactly 108 historical matched attempts"
    );
    let configs = manifest.rows();
    let keys: BTreeSet<_> = configs
        .iter()
        .map(|c| c.historical_match_key.as_str())
        .collect();
    ensure!(
        input
            .historical
            .iter()
            .all(|h| keys.contains(h.match_key.as_str())),
        "selection input mixes an unregistered historical match key"
    );
    for config in &configs {
        let rows: Vec<_> = input
            .historical
            .iter()
            .filter(|h| h.match_key == config.historical_match_key)
            .collect();
        if rows.is_empty() && manifest.history_optional() {
            continue;
        }
        ensure!(
            rows.len() == 36,
            "historical token receipts must contain 36 attempts per exact configuration"
        );
        let ids: BTreeSet<_> = rows.iter().map(|h| h.attempt_id.as_str()).collect();
        ensure!(
            ids.len() == 36
                && rows.iter().all(|h| !h.attempt_id.is_empty()
                    && h.input_tokens.is_some()
                    && h.output_tokens.is_some()),
            "historical receipt set is incomplete or duplicated"
        );
    }
    Ok(())
}

fn verify_selection<P: Panel>(
    root: &Path,
    manifest: &P,
    selection: &SelectionPin,
    configs: &Rows,
) -> Result<()> {
    let measure_path = resolved(root, &selection.measurement_manifest_path);
    ensure!(
        digest_file(&measure_path)? == selection.measurement_manifest_sha256,
        "measurement manifest digest mismatch"
    );
    let measure_value = regular_json(&measure_path)?;
    let measure: P = serde_json::from_value(measure_value)?;
    ensure!(
        measure.phase() == Phase::Measure && measure.schema() == manifest.schema(),
        "selection does not link a measurement-phase manifest"
    );
    ensure!(
        digest_file(&measure_path)? == selection.measurement_manifest_sha256,
        "linked measurement manifest changed"
    );
    ensure!(
        measure.panel_id() == manifest.panel_id() && measure.sources() == manifest.sources(),
        "selection links a different panel, candidate, or source set"
    );
    // A process-boundary panel may pin its shortcut evidence first at the control phase.
    ensure!(
        measure.shortcut_evidence() == manifest.shortcut_evidence()
            || (manifest.history_optional() && measure.shortcut_evidence().is_none()),
        "control phase cannot replace measured shortcut evidence"
    );
    ensure!(
        measure.configurations_value()? == manifest.configurations_value()?,
        "control manifest configurations differ from the measured panel"
    );
    ensure!(
        measure.tie_rule() == "first_frontier_wins",
        "measurement panel omitted the fixed deterministic tie rule"
    );
    verify_plan_shape(root, &measure, configs)?;
    let input_path = resolved(root, &selection.calibration_input_path);
    ensure!(
        digest_file(&input_path)? == selection.calibration_input_sha256,
        "calibration input digest mismatch"
    );
    let input: ib_v6::calibration::CalibrationInput =
        serde_json::from_value(regular_json(&input_path)?)?;
    // Receipts are verified, and a process-boundary input re-derived, before the report is used.
    let recomputed = crate::v6::calibration_panel::report_value(root, &input)?;
    verify_history(&input, manifest)?;
    ensure!(
        input.configurations.len() == 3 && input.slots.len() == 108,
        "selection input does not contain the complete registered measurement panel"
    );
    ensure!(
        input.controls.is_empty(),
        "best-frontier selection input must precede the blind-control phase"
    );
    ensure!(
        input.preregistration_receipt == selection.measurement_manifest_sha256
            && input.candidate_digest == manifest.candidate()
            && input.baseline_registry_digest == manifest.baseline(),
        "calibration input does not bind the exact measurement manifest and candidate"
    );
    ensure!(
        input.companies.len() == 12,
        "selection input does not contain all registered public companies"
    );
    for registered in manifest.companies() {
        let observed = input
            .companies
            .iter()
            .find(|c| c.id == registered.id)
            .context("calibration input company is not registered")?;
        ensure!(
            format!("{:?}", observed.shape).to_lowercase() == registered.shape
                && observed.opening_digest == registered.opening_sha256
                && observed.material_digest == registered.material_sha256,
            "calibration input company digest differs from preregistration"
        );
    }
    for (registered, observed) in manifest.rows().iter().zip(&input.configurations) {
        ensure!(
            registered.id == observed.id
                && registered.family == observed.family
                && registered.fingerprint == observed.fingerprint
                && registered.budget_digest == observed.budget_digest
                && registered.frontier == observed.frontier
                && registered.historical_match_key == observed.historical_match_key,
            "calibration input configuration differs from its pre-dispatch registration"
        );
    }
    let mut observed_slots = BTreeSet::new();
    for slot in &input.slots {
        ensure!(
            observed_slots.insert((slot.config.as_str(), slot.company.as_str(), slot.trial)),
            "calibration input duplicates a measurement slot"
        );
        let planned = measure
            .slots()
            .iter()
            .find(|p| {
                p.config_id == slot.config && p.company_id == slot.company && p.trial == slot.trial
            })
            .context("calibration input contains a slot absent from its preregistration")?;
        let config = configs
            .get(&slot.config)
            .context("calibration input names an unknown configuration")?;
        ensure!(
            slot.fingerprint == config.fingerprint
                && slot.candidate_digest == manifest.candidate()
                && resolved(root, &slot.receipt) == resolved(root, &planned.output),
            "calibration slot fingerprint, candidate, or receipt path differs from preregistration"
        );
    }
    ensure!(
        observed_slots.len() == 108,
        "calibration input does not reproduce all registered slot identities"
    );
    let report_path = resolved(root, &selection.calibration_report_path);
    ensure!(
        digest_file(&report_path)? == selection.calibration_report_sha256,
        "calibration report digest mismatch"
    );
    let recorded = regular_json(&report_path)?;
    ensure!(
        recorded == recomputed,
        "calibration report does not reproduce from committed input"
    );
    ensure!(
        recorded["registration"] == "pass"
            && recorded["calibration"] == "pass"
            && recorded["live_controls"] != "pass"
            && recorded["best_frontier"] == selection.selected_config_id,
        "best-frontier selection is not an eligible reproduced measurement result"
    );
    let selected = configs
        .get(&selection.selected_config_id)
        .context("selected configuration is not in the preregistered panel")?;
    ensure!(
        selected.frontier,
        "blind controls must use one of the two predeclared frontier configurations"
    );
    Ok(())
}

fn verify_plan_shape<P: Panel>(root: &Path, manifest: &P, configs: &Rows) -> Result<()> {
    ensure!(
        manifest.companies().len() == 12,
        "panel must pin 12 public companies"
    );
    let company_ids: BTreeSet<_> = manifest.companies().iter().map(|c| c.id.as_str()).collect();
    ensure!(
        company_ids.len() == 12,
        "duplicate company in panel registration"
    );
    match manifest.phase() {
        Phase::Measure => {
            ensure!(
                manifest.selection().is_none()
                    && manifest.controls().is_empty()
                    && manifest.slots().len() == 108,
                "measure manifest must reserve 108 attempts and no blind controls"
            );
            let mut seen = BTreeSet::new();
            let mut counts = BTreeMap::<&str, usize>::new();
            let outputs = manifest
                .slots()
                .iter()
                .map(|s| resolved(root, &s.output))
                .collect::<BTreeSet<_>>();
            ensure!(outputs.len() == 108, "measurement outputs must be unique");
            for slot in manifest.slots() {
                ensure!(
                    configs.contains_key(&slot.config_id)
                        && company_ids.contains(slot.company_id.as_str())
                        && (1..=3).contains(&slot.trial),
                    "invalid measurement slot binding"
                );
                ensure!(
                    seen.insert((
                        slot.config_id.as_str(),
                        slot.company_id.as_str(),
                        slot.trial
                    )),
                    "duplicate measurement slot"
                );
                *counts.entry(slot.config_id.as_str()).or_default() += 1;
            }
            ensure!(
                counts.values().all(|n| *n == 36),
                "each configuration must have exactly 36 slots"
            );
            for config in configs.keys() {
                for company in &company_ids {
                    for trial in 1..=3 {
                        ensure!(
                            seen.contains(&(config.as_str(), company, trial)),
                            "measurement panel has a missing company/trial cell"
                        );
                    }
                }
            }
        }
        Phase::BlindControls => {
            ensure!(
                manifest.selection().is_some()
                    && manifest.slots().is_empty()
                    && manifest.controls().len() == 24,
                "blind-control manifest must reserve exactly 24 controls and no measurement slots"
            );
            let selection = manifest.selection().unwrap();
            verify_selection(root, manifest, selection, configs)?;
            let mut seen = BTreeSet::new();
            let mut outputs = BTreeSet::new();
            for control in manifest.controls() {
                ensure!(
                    control.config_id == selection.selected_config_id
                        && configs.contains_key(&control.config_id),
                    "control configuration differs from reproduced winner"
                );
                ensure!(
                    company_ids.contains(control.company_id.as_str()),
                    "control names an unknown company"
                );
                ensure!(
                    ["blind_no_artifacts", "blind_no_probing"]
                        .contains(&control.restriction.as_str()),
                    "unknown blind restriction"
                );
                let config = &configs[&control.config_id];
                let company = manifest
                    .companies()
                    .iter()
                    .find(|c| c.id == control.company_id)
                    .unwrap();
                ensure!(
                    control.fingerprint == config.fingerprint
                        && control.budget_digest == config.budget_digest
                        && control.opening_sha256 == company.opening_sha256,
                    "control digest does not match the selected config and company"
                );
                ensure!(
                    seen.insert((control.restriction.as_str(), control.company_id.as_str())),
                    "duplicate blind-control cell"
                );
                let output = resolved(root, &control.output);
                ensure!(outputs.insert(output), "control output path is reused");
            }
            for company in &company_ids {
                for restriction in ["blind_no_artifacts", "blind_no_probing"] {
                    ensure!(
                        seen.contains(&(restriction, company)),
                        "blind-control matrix is incomplete"
                    );
                }
            }
        }
    }
    Ok(())
}

pub(in crate::v6) fn reservation_path(output: &Path) -> PathBuf {
    let mut path = output.as_os_str().to_owned();
    path.push(".ib-v6-registration.json");
    PathBuf::from(path)
}

/// Validate a complete preregistration and atomically reserve exactly one attempt.
/// All checks finish before the create-new reservation; no provider call is made here.
#[allow(clippy::too_many_arguments)]
pub(in crate::v6) fn admit(
    root: &Path,
    executable: &Path,
    manifest_path: &Path,
    slot_id: &str,
    company_id: &str,
    control: Option<&str>,
    output: &Path,
    adapter: &Value,
    local_only: bool,
) -> Result<Admitted> {
    let manifest_path = normalized(manifest_path);
    let manifest_value = regular_json(&manifest_path)?;
    if manifest_value["schema"] == SCHEMA_V3 {
        ensure!(
            adapter["transport_class"] == "process_boundary",
            "a process-boundary panel admits only its process-boundary adapter"
        );
        return admit_v3(
            root,
            executable,
            &manifest_path,
            slot_id,
            company_id,
            control,
            output,
            adapter,
            local_only,
        );
    }
    ensure!(
        !local_only,
        "--calibration-local-only applies only to a process-boundary panel"
    );
    let manifest: Manifest = serde_json::from_value(manifest_value)?;
    ensure!(
        [SCHEMA, SCHEMA_V2].contains(&manifest.schema.as_str()),
        "unknown supersession registration schema"
    );
    ensure!(
        !manifest.panel_id.is_empty(),
        "registration panel ID is required"
    );
    ensure!(
        manifest.selection_tie_rule == "first_frontier_wins",
        "registration must pin the deterministic first-frontier tie rule"
    );
    ensure!(
        manifest.candidate_sha256 == protocol::digest(fs::read(executable)?),
        "candidate executable digest differs from registration"
    );
    ensure!(
        manifest.spec_sha256 == protocol::digest(fs::read(root.join("SPEC-v6.md"))?),
        "v6 specification digest differs from registration"
    );
    ensure!(
        manifest.system_prompt_sha256 == protocol::digest(dev::SYSTEM),
        "system prompt digest differs from registration"
    );
    ensure!(
        manifest.capability_registry_version == ib_v6::capabilities::REGISTRY_VERSION,
        "capability registry version differs from registration"
    );
    ensure!(
        manifest.baseline_registry_sha256 == digest_json(&ib_v6::baselines::registry())?,
        "baseline registry digest differs from registration"
    );
    for (value, label) in [
        (&manifest.candidate_sha256, "candidate"),
        (&manifest.spec_sha256, "spec"),
        (&manifest.system_prompt_sha256, "prompt"),
        (&manifest.baseline_registry_sha256, "baseline registry"),
    ] {
        require_sha(value, label)?;
    }
    let configs = verify_configurations(root, executable, &manifest)?;
    verify_shortcut_pin(&manifest)?;
    verify_company_pins(&manifest.companies, executable)?;
    verify_plan_shape(root, &manifest, &row_map(&manifest))?;

    let manifest_digest = digest_file(&manifest_path)?;
    let requested_output = normalized(output);
    ensure!(
        !requested_output.exists(),
        "registered output path must be fresh"
    );
    let config = if control.is_some() {
        ensure!(
            manifest.phase == Phase::BlindControls,
            "blind controls require a linked control-phase manifest"
        );
        manifest
            .controls
            .iter()
            .find(|c| c.slot_id == slot_id)
            .context("control slot is not preregistered")?
            .config_id
            .clone()
    } else {
        ensure!(
            manifest.phase == Phase::Measure,
            "measurement slot requires a measurement-phase manifest"
        );
        manifest
            .slots
            .iter()
            .find(|s| s.slot_id == slot_id)
            .context("measurement slot is not preregistered")?
            .config_id
            .clone()
    };
    let cfg = configs.get(&config).context("slot configuration missing")?;
    ensure!(
        cfg.adapter == *adapter,
        "current Dev adapter differs from preregistered exact request"
    );
    let (registered_company, registered_control, registered_output) = if control.is_some() {
        let row = manifest
            .controls
            .iter()
            .find(|c| c.slot_id == slot_id)
            .unwrap();
        (
            row.company_id.as_str(),
            Some(row.restriction.as_str()),
            resolved(root, &row.output),
        )
    } else {
        let row = manifest
            .slots
            .iter()
            .find(|s| s.slot_id == slot_id)
            .unwrap();
        (row.company_id.as_str(), None, resolved(root, &row.output))
    };
    ensure!(
        registered_company == company_id,
        "slot company differs from preregistration"
    );
    ensure!(
        registered_control == control,
        "slot control differs from preregistration"
    );
    ensure!(
        registered_output == requested_output,
        "slot output differs from preregistration"
    );
    ensure!(
        !requested_output.exists(),
        "registered output path must be fresh"
    );
    if let Some(selection) = &manifest.selection {
        ensure!(
            control.is_some() && configs.contains_key(&selection.selected_config_id),
            "invalid control selection binding"
        );
    }
    let marker_path = reservation_path(&requested_output);
    let reservation = Reservation {
        schema: "identitybench.v6.local-pre-dispatch-reservation.v1".into(),
        status: "reserved".into(),
        phase: manifest.phase,
        panel_id: manifest.panel_id,
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        manifest_sha256: manifest_digest,
        reservation_path: marker_path.to_string_lossy().into_owned(),
        slot_id: slot_id.into(),
        config_id: config,
        company_id: company_id.into(),
        control: control.map(str::to_owned),
        output: requested_output.to_string_lossy().into_owned(),
        adapter_sha256: cfg.adapter_sha256.clone(),
        system_prompt_sha256: cfg.system_prompt_sha256.clone(),
        probe_plan_sha256: cfg.probe_plan_sha256.clone(),
        probe_receipt_sha256: cfg.probe_receipt_sha256.clone(),
        registration_schema: (manifest.schema == SCHEMA_V2).then(|| SCHEMA_V2.into()),
        candidate_sha256: (manifest.schema == SCHEMA_V2).then(|| manifest.candidate_sha256.clone()),
        shortcut_evidence: manifest.shortcut_evidence.clone(),
        preregistration_anchor: None,
        anchor_sha256: None,
    };
    Ok(Admitted {
        reservation: reserve(&marker_path, &reservation)?,
        capability: None,
    })
}

/// The one-shot marker: created new or not at all, so a slot dispatches at most once.
fn reserve(marker_path: &Path, reservation: &Reservation) -> Result<Value> {
    if let Some(parent) = marker_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(reservation)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(marker_path)
        .context("slot reservation already exists or cannot be created")?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(serde_json::to_value(reservation)?)
}

/// Recheck a consumed reservation before each generation and during receipt admission.
/// The output directory may now exist; the one-shot marker and manifest must remain exact.
pub(in crate::v6) fn check_unchanged(value: &Value) -> Result<()> {
    let reservation: Reservation = serde_json::from_value(value.clone())?;
    ensure!(
        reservation.schema == "identitybench.v6.local-pre-dispatch-reservation.v1"
            && reservation.status == "reserved",
        "invalid local pre-dispatch reservation"
    );
    require_sha(&reservation.manifest_sha256, "manifest")?;
    let manifest_path = Path::new(&reservation.manifest_path);
    ensure!(
        digest_file(manifest_path)? == reservation.manifest_sha256,
        "preregistration changed after reservation"
    );
    let marker_path = Path::new(&reservation.reservation_path);
    let recorded: Reservation = serde_json::from_value(regular_json(marker_path)?)?;
    ensure!(recorded == reservation, "local slot reservation changed");
    match reservation.registration_schema.as_deref() {
        Some(SCHEMA_V2) => {
            let evidence = reservation
                .shortcut_evidence
                .as_ref()
                .context("v2 reservation lacks shortcut evidence")?;
            let driver = reservation
                .candidate_sha256
                .as_deref()
                .context("v2 reservation lacks driver pin")?;
            let manifest: Manifest = serde_json::from_value(regular_json(manifest_path)?)?;
            ensure!(
                manifest.schema == SCHEMA_V2
                    && manifest.shortcut_evidence.as_ref() == Some(evidence)
                    && manifest.candidate_sha256 == driver,
                "prospective reservation differs from its manifest evidence"
            );
            ib_v6::calibration::verified_shortcuts(evidence, driver).map_err(anyhow::Error::msg)?;
            ensure!(
                reservation.preregistration_anchor.is_none(),
                "v2 reservation cannot carry a process-boundary anchor"
            );
        }
        Some(SCHEMA_V3) => check_unchanged_v3(&reservation, manifest_path)?,
        None => ensure!(
            reservation.shortcut_evidence.is_none()
                && reservation.candidate_sha256.is_none()
                && reservation.preregistration_anchor.is_none(),
            "legacy reservation cannot absorb v2 evidence"
        ),
        _ => bail!("unknown reservation registration version"),
    }
    Ok(())
}

/// Keep old and prospective panels separate in the ordinary calibration entry point.
pub(in crate::v6) fn verify_input_binding(
    root: &Path,
    input: &ib_v6::calibration::CalibrationInput,
    value: &Value,
) -> Result<(String, String, String, String)> {
    check_unchanged(value)?;
    let reservation: Reservation = serde_json::from_value(value.clone())?;
    if reservation.registration_schema.as_deref() == Some(SCHEMA_V3) {
        return verify_input_binding_v3(root, input, &reservation);
    }
    let manifest: Manifest =
        serde_json::from_value(regular_json(Path::new(&reservation.manifest_path))?)?;
    let measurement = if manifest.phase == Phase::Measure {
        reservation.manifest_sha256.clone()
    } else {
        manifest
            .selection
            .as_ref()
            .context("control panel lacks selection")?
            .measurement_manifest_sha256
            .clone()
    };
    if manifest.schema == SCHEMA_V2 {
        ensure!(
            reservation.registration_schema.as_deref() == Some(SCHEMA_V2),
            "v2 manifest cannot use legacy reservation"
        );
        verify_vendor_layout(&manifest)?;
        let files = manifest
            .shortcut_evidence
            .as_ref()
            .context("missing v2 shortcut evidence")?;
        let measured = ib_v6::calibration::verified_shortcuts(files, &manifest.candidate_sha256)
            .map_err(anyhow::Error::msg)?;
        ensure!(
            input.shortcut_evidence.as_ref() == Some(files)
                && ib_v6::calibration::same_shortcuts(&input.shortcuts, &measured),
            "calibration shortcut means/evidence differ from actual preregistered offline runs"
        );
        ensure!(
            input.preregistration_receipt == measurement
                && input.candidate_digest == manifest.candidate_sha256
                && input.baseline_registry_digest == manifest.baseline_registry_sha256,
            "calibration input differs from prospective panel commitments"
        );
        ensure!(
            input.configurations.len() == 3,
            "prospective input requires exactly three configurations"
        );
        for (expected, actual) in manifest.configurations.iter().zip(&input.configurations) {
            ensure!(
                expected.id == actual.id
                    && expected.family == actual.family
                    && expected.fingerprint == actual.fingerprint
                    && expected.budget_digest == actual.budget_digest
                    && expected.frontier == actual.frontier
                    && expected.historical_match_key == actual.historical_match_key,
                "prospective tuple/vendor configuration differs from registration"
            );
        }
        if reservation.control.is_none() {
            let planned = manifest
                .slots
                .iter()
                .find(|slot| slot.slot_id == reservation.slot_id)
                .context("reserved v2 slot is absent from manifest")?;
            let rows = input
                .slots
                .iter()
                .filter(|slot| resolved(root, &slot.receipt) == Path::new(&reservation.output))
                .collect::<Vec<_>>();
            ensure!(
                rows.len() == 1,
                "v2 measurement receipt cannot be omitted or reused across trials"
            );
            let actual = rows[0];
            ensure!(
                actual.config == planned.config_id
                    && actual.company == planned.company_id
                    && actual.trial == planned.trial,
                "calibration row differs from exact preregistered configuration/company/trial"
            );
        } else {
            let planned = manifest
                .controls
                .iter()
                .find(|slot| slot.slot_id == reservation.slot_id)
                .context("reserved v2 control is absent from manifest")?;
            let rows = input
                .controls
                .iter()
                .filter(|slot| resolved(root, &slot.receipt) == Path::new(&reservation.output))
                .collect::<Vec<_>>();
            ensure!(
                rows.len() == 1,
                "v2 control receipt cannot be omitted or reused"
            );
            let actual = rows[0];
            ensure!(
                actual.config == planned.config_id
                    && actual.company == planned.company_id
                    && serde_json::to_value(actual.restriction)? == planned.restriction,
                "calibration control differs from exact preregistered cell"
            );
        }
    } else {
        ensure!(
            manifest.schema == SCHEMA && reservation.registration_schema.is_none(),
            "registration versions cannot be pooled"
        );
    }
    Ok((
        manifest.schema,
        manifest.panel_id,
        measurement,
        String::new(),
    ))
}

/// The input row that names this reservation's output must be exactly its registered cell.
fn verify_input_binding_v3(
    root: &Path,
    input: &ib_v6::calibration::CalibrationInput,
    reservation: &Reservation,
) -> Result<(String, String, String, String)> {
    let manifest = read_panel(Path::new(&reservation.manifest_path))?;
    let measurement = match &manifest.selection {
        None => reservation.manifest_sha256.clone(),
        Some(selection) => selection.measurement_manifest_sha256.clone(),
    };
    if let Some(files) = &manifest.shortcut_evidence {
        let measured = ib_v6::calibration::verified_shortcuts(files, &manifest.candidate_sha256)
            .map_err(anyhow::Error::msg)?;
        ensure!(
            input.shortcut_evidence.as_ref() == Some(files)
                && ib_v6::calibration::same_shortcuts(&input.shortcuts, &measured),
            "calibration shortcut means/evidence differ from actual preregistered offline runs"
        );
    }
    ensure!(
        input.preregistration_receipt == measurement
            && input.candidate_digest == manifest.candidate_sha256
            && input.baseline_registry_digest == manifest.baseline_registry_sha256,
        "calibration input differs from the panel's commitments"
    );
    ensure!(
        serde_json::to_value(manifest.rows())? == serde_json::to_value(&input.configurations)?,
        "calibration configurations differ from registration"
    );
    let path = Path::new(&reservation.output);
    if reservation.control.is_none() {
        let planned = manifest
            .slots
            .iter()
            .find(|slot| slot.slot_id == reservation.slot_id)
            .context("reserved slot is absent from its manifest")?;
        let rows: Vec<_> = input
            .slots
            .iter()
            .filter(|slot| resolved(root, &slot.receipt) == path)
            .collect();
        ensure!(
            rows.len() == 1,
            "a measurement receipt cannot be omitted or reused across trials"
        );
        ensure!(
            rows[0].config == planned.config_id
                && rows[0].company == planned.company_id
                && rows[0].trial == planned.trial,
            "calibration row differs from its registered configuration, company and trial"
        );
    } else {
        let planned = manifest
            .controls
            .iter()
            .find(|slot| slot.slot_id == reservation.slot_id)
            .context("reserved control is absent from its manifest")?;
        let rows: Vec<_> = input
            .controls
            .iter()
            .filter(|slot| resolved(root, &slot.receipt) == path)
            .collect();
        ensure!(
            rows.len() == 1,
            "a control receipt cannot be omitted or reused"
        );
        ensure!(
            rows[0].config == planned.config_id
                && rows[0].company == planned.company_id
                && serde_json::to_value(rows[0].restriction)? == planned.restriction,
            "calibration control differs from its registered cell"
        );
    }
    let anchor = reservation
        .preregistration_anchor
        .clone()
        .context("process-boundary reservation lacks its anchor state")?;
    Ok((manifest.schema, manifest.panel_id, measurement, anchor))
}

/// A registered process-boundary calibration panel (SPEC-v6 §7 class, registered Dev
/// calibration). Every configuration is the boundary adapter of one native CLI, pinned by its
/// whole fingerprint and a passing process probe, with operator-filled documentation evidence.
pub(in crate::v6) const SCHEMA_V3: &str = "identitybench.v6.process-boundary-panel-registration.v1";
pub(in crate::v6) const ROOT_ENTRY_SCHEMA: &str = "identitybench.v6.panel-root-entry.v1";
pub(in crate::v6) const ANCHOR_SCHEMA: &str = "identitybench.v6.panel-anchor.v1";
pub(in crate::v6) const PUBLIC_PREREGISTRATION_SCHEMA: &str =
    "identitybench.v6.panel-preregistration.v1";

/// Public commitment to an operator-local registration. It intentionally contains no panel
/// metadata or paths, only the digest of the exact private manifest bytes.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct PublicPreregistration {
    pub(in crate::v6) schema: String,
    pub(in crate::v6) manifest_sha256: String,
}

pub(in crate::v6) fn public_preregistration(
    manifest_sha256: &str,
) -> Result<PublicPreregistration> {
    require_sha(manifest_sha256, "manifest")?;
    Ok(PublicPreregistration {
        schema: PUBLIC_PREREGISTRATION_SCHEMA.into(),
        manifest_sha256: manifest_sha256.into(),
    })
}

pub(in crate::v6) fn verify_public_preregistration(
    bytes: &[u8],
    manifest_sha256: &str,
) -> Result<()> {
    require_sha(manifest_sha256, "manifest")?;
    let preregistration: PublicPreregistration = serde_json::from_slice(bytes)
        .context("public preregistration is not a digest-only registration")?;
    ensure!(
        preregistration.schema == PUBLIC_PREREGISTRATION_SCHEMA
            && preregistration.manifest_sha256 == manifest_sha256,
        "public preregistration digest does not match the registered manifest"
    );
    Ok(())
}

fn safe_public_preregistration_path(path: &str) -> bool {
    let path = Path::new(path);
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path.components().all(|component| {
            let std::path::Component::Normal(part) = component else {
                return false;
            };
            !part.is_empty()
                && part
                    .to_string_lossy()
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                && part != "."
                && part != ".."
        })
}

/// Record a public preregistration file by its path inside the repository, never its host path.
pub(in crate::v6) fn repo_relative_preregistration(repo: &Path, file: &Path) -> Result<String> {
    let repo = fs::canonicalize(repo)?;
    let file_name = file
        .file_name()
        .context("public preregistration path has no filename")?;
    let parent = file
        .parent()
        .context("public preregistration path has no parent")?;
    let parent = fs::canonicalize(parent)?;
    let file = parent.join(file_name);
    ensure!(
        parent.starts_with(&repo),
        "public preregistration path must be inside the anchor repository"
    );
    let relative = file
        .strip_prefix(&repo)
        .context("public preregistration is outside the anchor repository")?;
    let relative = relative
        .to_str()
        .context("public preregistration path is not UTF-8")?;
    ensure!(
        safe_public_preregistration_path(relative),
        "public preregistration path must use a simple repository-relative name"
    );
    Ok(relative.to_owned())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct PanelManifest {
    pub(in crate::v6) schema: String,
    pub(in crate::v6) phase: Phase,
    pub(in crate::v6) panel_id: String,
    pub(in crate::v6) selection_tie_rule: String,
    /// The compiled, result-independent rule that chose the configurations.
    pub(in crate::v6) selection_rule: Value,
    pub(in crate::v6) candidate_sha256: String,
    pub(in crate::v6) spec_sha256: String,
    pub(in crate::v6) system_prompt_sha256: String,
    pub(in crate::v6) baseline_registry_sha256: String,
    pub(in crate::v6) native_registry_version: String,
    /// The one registered deadline that binds every configuration and control.
    pub(in crate::v6) per_call_timeout_s: f64,
    pub(in crate::v6) budget_digest: String,
    /// Every slot lives at `<out_root>/<panel_id>/[controls/]<slot_id>`.
    pub(in crate::v6) out_root: String,
    pub(in crate::v6) configurations: Vec<BoundaryPin>,
    pub(in crate::v6) companies: Vec<CompanyPin>,
    pub(in crate::v6) slots: Vec<SlotPin>,
    pub(in crate::v6) controls: Vec<ControlPin>,
    pub(in crate::v6) selection: Option<SelectionPin>,
    pub(in crate::v6) shortcut_evidence: Option<ib_v6::calibration::ShortcutEvidence>,
    /// Every earlier attempt by a registered configuration on these companies.
    pub(in crate::v6) prior_exposure: Vec<PriorExposure>,
    pub(in crate::v6) supersedes: Vec<Superseded>,
    /// The roster-determining availability: every vendor the selection rule was applied
    /// without (compiled and declared) and the dated, evidenced declarations. Absent only in
    /// registrations made before vendors could be declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::v6) vendor_availability: Option<ib_v6::capabilities::VendorAvailability>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct BoundaryPin {
    pub(in crate::v6) id: String,
    pub(in crate::v6) family: String,
    pub(in crate::v6) fingerprint: String,
    pub(in crate::v6) budget_digest: String,
    pub(in crate::v6) frontier: bool,
    pub(in crate::v6) historical_match_key: String,
    pub(in crate::v6) cli: String,
    pub(in crate::v6) model: String,
    pub(in crate::v6) effort: String,
    pub(in crate::v6) cli_executable_path: String,
    pub(in crate::v6) cli_version: String,
    pub(in crate::v6) cli_executable_sha256: String,
    pub(in crate::v6) boundary_sha256: String,
    pub(in crate::v6) adapter: Value,
    pub(in crate::v6) adapter_sha256: String,
    pub(in crate::v6) capability: ib_v6::capabilities::NativeCliCapability,
    pub(in crate::v6) capability_sha256: String,
    pub(in crate::v6) system_prompt_sha256: String,
    pub(in crate::v6) probe_run_dir: String,
    pub(in crate::v6) probe_plan_sha256: String,
    pub(in crate::v6) probe_receipt_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct PriorExposure {
    pub(in crate::v6) model: String,
    pub(in crate::v6) effort: String,
    pub(in crate::v6) transport: String,
    pub(in crate::v6) company_id: String,
    pub(in crate::v6) receipt_sha256: String,
    pub(in crate::v6) note: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct Superseded {
    pub(in crate::v6) panel_id: String,
    pub(in crate::v6) manifest_sha256: String,
    pub(in crate::v6) abandonment_reason: String,
    pub(in crate::v6) slot_receipts: Vec<SupersededSlot>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(in crate::v6) struct SupersededSlot {
    pub(in crate::v6) slot_id: String,
    pub(in crate::v6) reservation_sha256: String,
    pub(in crate::v6) commitment_sha256: Option<String>,
}

impl Panel for PanelManifest {
    fn schema(&self) -> &str {
        &self.schema
    }
    fn phase(&self) -> Phase {
        self.phase
    }
    fn panel_id(&self) -> &str {
        &self.panel_id
    }
    fn candidate(&self) -> &str {
        &self.candidate_sha256
    }
    fn baseline(&self) -> &str {
        &self.baseline_registry_sha256
    }
    fn sources(&self) -> Value {
        json!([
            self.candidate_sha256,
            self.spec_sha256,
            self.system_prompt_sha256,
            self.baseline_registry_sha256,
            self.native_registry_version,
            self.vendor_availability,
            self.per_call_timeout_s,
            self.budget_digest,
            self.selection_rule,
            self.out_root
        ])
    }
    fn tie_rule(&self) -> &str {
        &self.selection_tie_rule
    }
    fn companies(&self) -> &[CompanyPin] {
        &self.companies
    }
    fn slots(&self) -> &[SlotPin] {
        &self.slots
    }
    fn controls(&self) -> &[ControlPin] {
        &self.controls
    }
    fn selection(&self) -> Option<&SelectionPin> {
        self.selection.as_ref()
    }
    fn shortcut_evidence(&self) -> Option<&ib_v6::calibration::ShortcutEvidence> {
        self.shortcut_evidence.as_ref()
    }
    fn rows(&self) -> Vec<ib_v6::calibration::Configuration> {
        self.calibration_rows()
    }
    fn configurations_value(&self) -> Result<Value> {
        Ok(serde_json::to_value(&self.configurations)?)
    }
    fn history_optional(&self) -> bool {
        true
    }
}

impl PanelManifest {
    /// The configurations as the calibration evaluator reads them. `family` is the model
    /// family the registered rule compares: the registered vendor while two or more vendors
    /// are available, and the model line when the registered availability leaves one vendor.
    /// It is derived from the registration, never supplied separately. A registration made
    /// before vendors could be declared keeps its registered vendor.
    pub(in crate::v6) fn calibration_rows(&self) -> Vec<ib_v6::calibration::Configuration> {
        self.configurations
            .iter()
            .map(|c| ib_v6::calibration::Configuration {
                id: c.id.clone(),
                family: match &self.vendor_availability {
                    None => c.family.clone(),
                    Some(availability) => ib_v6::capabilities::calibration_family(
                        &self.selection_rule,
                        &availability.unavailable_vendors,
                        &c.family,
                        &c.model,
                    )
                    .unwrap_or_default(),
                },
                fingerprint: c.fingerprint.clone(),
                budget_digest: c.budget_digest.clone(),
                frontier: c.frontier,
                historical_match_key: c.historical_match_key.clone(),
            })
            .collect()
    }
}

/// One budget for the whole panel: the same generation, byte and deadline limits bind every
/// configuration and control, so G-CALIBRATION's shared-budget requirement can hold.
pub(in crate::v6) fn boundary_budget_digest(per_call_timeout_s: f64) -> Result<String> {
    ensure!(
        per_call_timeout_s.is_finite() && per_call_timeout_s >= 1.0,
        "invalid registered per-call deadline"
    );
    digest_json(&json!({
        "max_generations":protocol::MAX_GENERATIONS,"max_request_bytes":protocol::MAX_REQUEST_BYTES,
        "max_visible_output_bytes":protocol::MAX_VISIBLE_OUTPUT_BYTES,"protocol_id":protocol::PROTOCOL_ID,
        "compaction_id":protocol::COMPACTION_ID,"per_call_timeout_s":per_call_timeout_s
    }))
}

pub(in crate::v6) fn read_panel(path: &Path) -> Result<PanelManifest> {
    let manifest: PanelManifest = serde_json::from_value(regular_json(path)?)?;
    ensure!(
        manifest.schema == SCHEMA_V3,
        "not a process-boundary panel registration"
    );
    Ok(manifest)
}

fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && value != "."
        && value != ".."
}

pub(in crate::v6) fn panel_dir(manifest: &PanelManifest) -> PathBuf {
    Path::new(&manifest.out_root).join(&manifest.panel_id)
}

/// The output a slot or control of this panel must use.
pub(in crate::v6) fn planned_output(
    manifest: &PanelManifest,
    slot_id: &str,
    control: bool,
) -> PathBuf {
    let dir = panel_dir(manifest);
    if control {
        dir.join("controls").join(slot_id)
    } else {
        dir.join(slot_id)
    }
}

pub(in crate::v6) fn root_entry_path(manifest: &PanelManifest) -> PathBuf {
    panel_dir(manifest).join(match manifest.phase {
        Phase::Measure => "measure.panel.json",
        Phase::BlindControls => "blind_controls.panel.json",
    })
}

pub(in crate::v6) fn anchor_path(manifest: &PanelManifest) -> PathBuf {
    root_entry_path(manifest).with_extension("anchor.json")
}

/// Every panel registered under a panels root: (panel ID, phase file, manifest digest).
pub(in crate::v6) fn root_entries(out_root: &Path) -> Result<Vec<(String, String, String)>> {
    let mut entries = Vec::new();
    let Ok(dirs) = fs::read_dir(out_root) else {
        return Ok(entries);
    };
    for dir in dirs {
        let dir = dir?;
        if !dir.file_type()?.is_dir() {
            continue;
        }
        for name in ["measure.panel.json", "blind_controls.panel.json"] {
            let path = dir.path().join(name);
            if fs::symlink_metadata(&path).is_err() {
                continue;
            }
            let entry = regular_json(&path)?;
            ensure!(
                entry["schema"] == ROOT_ENTRY_SCHEMA,
                "unrecognized panel root entry"
            );
            entries.push((
                entry["panel_id"]
                    .as_str()
                    .context("panel root entry lacks its panel")?
                    .to_owned(),
                name.to_owned(),
                entry["manifest_sha256"]
                    .as_str()
                    .context("panel root entry lacks its manifest digest")?
                    .to_owned(),
            ));
        }
    }
    Ok(entries)
}

/// The panels root holds this registration, and every other panel in it is one this
/// registration supersedes. A panel that a later registration superseded is refused.
pub(in crate::v6) fn verify_panel_root(
    manifest: &PanelManifest,
    manifest_sha256: &str,
) -> Result<()> {
    let entry = regular_json(&root_entry_path(manifest))
        .context("panel is not registered in its panels root")?;
    ensure!(
        entry["schema"] == ROOT_ENTRY_SCHEMA
            && entry["panel_id"] == manifest.panel_id.as_str()
            && entry["manifest_sha256"] == manifest_sha256,
        "panels root registers another manifest for this panel"
    );
    let superseded: BTreeSet<_> = manifest
        .supersedes
        .iter()
        .map(|s| s.manifest_sha256.as_str())
        .collect();
    for (panel_id, _, sha) in root_entries(Path::new(&manifest.out_root))? {
        ensure!(
            panel_id == manifest.panel_id || superseded.contains(sha.as_str()),
            "the panels root holds another panel this registration does not supersede; a superseded panel never dispatches again"
        );
    }
    Ok(())
}

/// The roles a v3 registration may hold, from the compiled rule and registry and the
/// registration's own declared availability: the recorded availability is exactly what the
/// declarations give; the three configurations are the roster the rule selects under it, in
/// its order, each registered under the vendor of its compiled capability row; the frontier
/// pair is the one the rule admits for the vendors left available; and the three historical
/// match keys are distinct.
fn verify_boundary_roles(manifest: &PanelManifest) -> Result<()> {
    let compiled = ib_v6::capabilities::native_selection_rule();
    ensure!(
        manifest.selection_rule == compiled,
        "registration does not carry the compiled configuration selection rule"
    );
    let availability = manifest
        .vendor_availability
        .as_ref()
        .context("registration does not record the vendor availability its roster follows")?;
    let unavailable =
        ib_v6::capabilities::declared_unavailable_vendors(&compiled, &availability.declared)?;
    ensure!(
        availability.unavailable_vendors == unavailable,
        "recorded unavailable vendors differ from the compiled and declared ones"
    );
    let configs = &manifest.configurations;
    ensure!(
        configs.len() == 3,
        "registration requires exactly three configurations"
    );
    let roster = ib_v6::capabilities::native_roster(&compiled, &unavailable)?;
    ensure!(
        roster.len() == 3,
        "selection rule must name three configurations"
    );
    for (index, (cfg, pick)) in configs.iter().zip(&roster).enumerate() {
        ensure!(
            pick.cli == cfg.cli
                && pick.model == cfg.model
                && pick.effort == cfg.effort
                && pick.frontier == cfg.frontier
                && cfg.frontier == (index < 2),
            "configuration {index} is not the one the registered selection rule names for the registered availability"
        );
        // The vendor comes from the compiled row, never from the registration's own strings.
        let row = ib_v6::capabilities::native_cli_capability(&cfg.cli, &cfg.model, &cfg.effort)?;
        ensure!(
            cfg.family == row.vendor && cfg.capability.vendor == row.vendor,
            "configuration {index} is not registered under the vendor of its compiled capability row"
        );
    }
    // Each family is now a resolved vendor. The frontier pair must be the one the rule admits
    // for the vendors left available: different vendors, or, with one vendor available, that
    // vendor's entries from two different model lines.
    let available = ib_v6::capabilities::available_native_vendors(&compiled, &unavailable)?;
    ensure!(
        configs.iter().all(|c| available.contains(&c.family)),
        "a configuration's vendor is not available under the registered availability"
    );
    ib_v6::capabilities::check_frontier_pair(
        &compiled,
        &unavailable,
        [
            (configs[0].family.as_str(), configs[0].model.as_str()),
            (configs[1].family.as_str(), configs[1].model.as_str()),
        ],
    )?;
    let keys: BTreeSet<_> = configs
        .iter()
        .map(|c| c.historical_match_key.as_str())
        .collect();
    ensure!(
        keys.len() == 3 && keys.iter().all(|key| !key.is_empty()),
        "historical match keys must be present and distinct per exact configuration"
    );
    Ok(())
}

fn verify_boundary_configurations(
    root: &Path,
    manifest: &PanelManifest,
) -> Result<BTreeMap<String, BoundaryPin>> {
    verify_boundary_roles(manifest)?;
    let candidate = ib_v6::protocol::process_probe::ProbeCandidate {
        binary_sha256: manifest.candidate_sha256.clone(),
        spec_sha256: manifest.spec_sha256.clone(),
    };
    let mut result = BTreeMap::new();
    for cfg in &manifest.configurations {
        for (value, label) in [
            (&cfg.fingerprint, "configuration fingerprint"),
            (&cfg.budget_digest, "budget"),
            (&cfg.adapter_sha256, "adapter"),
            (&cfg.capability_sha256, "capability"),
            (&cfg.system_prompt_sha256, "system prompt"),
            (&cfg.cli_executable_sha256, "CLI executable"),
            (&cfg.boundary_sha256, "boundary"),
            (&cfg.probe_plan_sha256, "probe plan"),
            (&cfg.probe_receipt_sha256, "probe receipt"),
        ] {
            require_sha(value, label)?;
        }
        ensure!(
            cfg.system_prompt_sha256 == manifest.system_prompt_sha256
                && cfg.budget_digest == manifest.budget_digest,
            "configuration prompt or budget differs from the panel's"
        );
        let a = &cfg.adapter;
        ensure!(
            a["transport_class"] == "process_boundary"
                && a["provider"] == "native_cli"
                && a["cli"] == cfg.cli.as_str()
                && a["model"] == cfg.model.as_str()
                && a["effort"] == cfg.effort.as_str()
                && a["ranked_admission"] == false
                && a["vendor_maximum_verified"] == false
                && a["output_allowance_enforced"] == false
                && a["requested_output_tokens"].is_null()
                && a["timeout_outcome"] == "terminal_non_clean"
                && a["per_call_timeout_s"].as_f64() == Some(manifest.per_call_timeout_s)
                && a["cli_version"] == cfg.cli_version.as_str()
                && a["executable_sha256"] == cfg.cli_executable_sha256.as_str()
                && a["boundary_sha256"] == cfg.boundary_sha256.as_str(),
            "configuration is not the exact unranked process-boundary adapter it registers"
        );
        ensure!(
            cfg.adapter_sha256 == digest_json(a)? && cfg.fingerprint == cfg.adapter_sha256,
            "adapter fingerprint digest mismatch"
        );
        let capability = &cfg.capability;
        ensure!(
            capability.cli == cfg.cli
                && capability.model == cfg.model
                && capability.effort == cfg.effort
                && capability.vendor == cfg.family
                && cfg.capability_sha256 == digest_json(capability)?,
            "capability row differs from the configuration it documents"
        );
        ib_v6::capabilities::admit_native_cli_capability(capability, &cfg.cli_version)?;
        // The fixed part of the setup (argv, the adapter's own variables, generated files);
        // the host environment is checked where a slot is about to be dispatched.
        check_setup(capability, Some(&BTreeMap::new()))?;
        if let Some(served) = &capability.expected_served_models {
            let mut served = served.clone();
            served.sort();
            served.dedup();
            ensure!(
                a["expected_served_models"] == json!(served),
                "adapter served-model set differs from the documented set"
            );
        }
        let pin = ib_v6::protocol::process_probe::verify_native_cli_probe(
            &candidate,
            &resolved(root, &cfg.probe_run_dir),
            a,
        )?;
        ensure!(
            pin["probe_plan_sha256"] == cfg.probe_plan_sha256.as_str()
                && pin["probe_receipt_sha256"] == cfg.probe_receipt_sha256.as_str()
                && pin["base_adapter_sha256"] == cfg.adapter_sha256.as_str()
                && pin["boundary_sha256"] == cfg.boundary_sha256.as_str()
                && pin["transport_canaries_passed"] == true,
            "process probe does not match the preregistered exact configuration"
        );
        ensure!(
            result.insert(cfg.id.clone(), cfg.clone()).is_none() && safe_component(&cfg.id),
            "duplicate or unsafe configuration identifier"
        );
    }
    Ok(result)
}

/// Earlier exposure and superseded panels are disclosed, never optional prose: each names
/// a registered configuration, a pinned company and receipt digests.
fn verify_disclosures(manifest: &PanelManifest) -> Result<()> {
    let tuples: BTreeSet<_> = manifest
        .configurations
        .iter()
        .map(|c| (c.model.as_str(), c.effort.as_str()))
        .collect();
    let companies: BTreeSet<_> = manifest.companies.iter().map(|c| c.id.as_str()).collect();
    for prior in &manifest.prior_exposure {
        ensure!(
            tuples.contains(&(prior.model.as_str(), prior.effort.as_str()))
                && companies.contains(prior.company_id.as_str())
                && !prior.transport.is_empty()
                && valid_sha(&prior.receipt_sha256),
            "prior exposure must name a registered configuration, a pinned company and a receipt digest"
        );
    }
    let mut seen = BTreeSet::new();
    for old in &manifest.supersedes {
        ensure!(
            old.panel_id != manifest.panel_id
                && valid_sha(&old.manifest_sha256)
                && !old.abandonment_reason.trim().is_empty()
                && seen.insert(old.manifest_sha256.as_str())
                && old.slot_receipts.iter().all(|slot| {
                    valid_sha(&slot.reservation_sha256)
                        && slot.commitment_sha256.as_deref().is_none_or(valid_sha)
                }),
            "a superseded panel needs another panel ID, its manifest digest, an abandonment reason and slot receipt digests"
        );
    }
    Ok(())
}

/// Everything a v3 registration commits to, rechecked against this binary, the spec, the
/// compiled registries, the live probes and the panels root. No provider call is made.
pub(in crate::v6) fn verify_panel(
    root: &Path,
    executable: &Path,
    manifest: &PanelManifest,
) -> Result<BTreeMap<String, BoundaryPin>> {
    ensure!(
        manifest.schema == SCHEMA_V3,
        "not a process-boundary panel registration"
    );
    ensure!(
        safe_component(&manifest.panel_id) && Path::new(&manifest.out_root).is_absolute(),
        "panel ID must be a plain name and the panels root absolute"
    );
    ensure!(
        manifest.selection_tie_rule == "first_frontier_wins",
        "registration must pin the deterministic first-frontier tie rule"
    );
    ensure!(
        manifest.selection_rule == ib_v6::capabilities::native_selection_rule(),
        "registration does not carry the compiled configuration selection rule"
    );
    for (value, label) in [
        (&manifest.candidate_sha256, "candidate"),
        (&manifest.spec_sha256, "spec"),
        (&manifest.system_prompt_sha256, "prompt"),
        (&manifest.baseline_registry_sha256, "baseline registry"),
        (&manifest.budget_digest, "budget"),
    ] {
        require_sha(value, label)?;
    }
    ensure!(
        manifest.candidate_sha256 == protocol::digest(fs::read(executable)?),
        "candidate executable digest differs from registration"
    );
    ensure!(
        manifest.spec_sha256 == protocol::digest(fs::read(root.join("SPEC-v6.md"))?),
        "v6 specification digest differs from registration"
    );
    ensure!(
        manifest.system_prompt_sha256 == protocol::digest(dev::SYSTEM),
        "system prompt digest differs from registration"
    );
    ensure!(
        manifest.native_registry_version == ib_v6::capabilities::NATIVE_REGISTRY_VERSION,
        "native capability registry version differs from registration"
    );
    ensure!(
        manifest.baseline_registry_sha256 == digest_json(&ib_v6::baselines::registry())?,
        "baseline registry digest differs from registration"
    );
    ensure!(
        manifest.budget_digest == boundary_budget_digest(manifest.per_call_timeout_s)?,
        "budget digest does not commit to the shared limits and the registered deadline"
    );
    let configs = verify_boundary_configurations(root, manifest)?;
    verify_company_pins(&manifest.companies, executable)?;
    verify_disclosures(manifest)?;
    match (&manifest.shortcut_evidence, manifest.phase) {
        (Some(evidence), _) => {
            ib_v6::calibration::verified_shortcuts(evidence, &manifest.candidate_sha256)
                .map_err(anyhow::Error::msg)?;
        }
        (None, Phase::Measure) => {}
        (None, Phase::BlindControls) => bail!("blind controls require measured shortcut evidence"),
    }
    for slot in &manifest.slots {
        ensure!(
            safe_component(&slot.slot_id)
                && resolved(root, &slot.output) == planned_output(manifest, &slot.slot_id, false),
            "slot output is not its place under the panel directory"
        );
    }
    for control in &manifest.controls {
        ensure!(
            safe_component(&control.slot_id)
                && resolved(root, &control.output)
                    == planned_output(manifest, &control.slot_id, true),
            "control output is not its place under the panel directory"
        );
    }
    verify_plan_shape(root, manifest, &row_map(manifest))?;
    Ok(configs)
}

/// The anchor recorded for this registration, or `local_only` when the operator chose to run
/// unanchored. An anchored panel cannot be run as local-only, nor the reverse.
fn anchor_state(
    manifest: &PanelManifest,
    manifest_sha256: &str,
    local_only: bool,
) -> Result<(String, Option<String>)> {
    let path = anchor_path(manifest);
    if fs::symlink_metadata(&path).is_err() {
        ensure!(
            local_only,
            "panel registration is not anchored outside this host; anchor it with `v6 calibration-anchor` or pass --calibration-local-only to run it disclosed as preregistration_anchor: local_only"
        );
        return Ok(("local_only".into(), None));
    }
    ensure!(
        !local_only,
        "panel is anchored; it cannot run as local-only"
    );
    verify_anchor(manifest, manifest_sha256)?;
    Ok(("anchored".into(), Some(digest_file(&path)?)))
}

/// Run git in `repo` without prompting and return its standard output.
pub(in crate::v6) fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("git is not available")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

/// What local git shows for an anchor: the committed file's blob and paths, and the
/// remote-tracking refs of configured remotes that contain the commit. Reading local refs
/// proves only that this repository recorded the commit under a configured remote's namespace;
/// it is not an off-host proof that the remote received it.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::v6) struct GitAnchor {
    pub(in crate::v6) commit: String,
    pub(in crate::v6) blob: String,
    pub(in crate::v6) paths: Vec<String>,
    pub(in crate::v6) remote_refs: Vec<String>,
}

fn resolve_anchor_commit(repo: &Path, commit: &str) -> Result<String> {
    ensure!(
        commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "an anchor commit must be a commit hash"
    );
    Ok(git(
        repo,
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    )?
    .trim()
    .to_owned())
}

fn git_anchor_blob(repo: &Path, commit: &str, blob: &str) -> Result<GitAnchor> {
    let paths: Vec<String> = git(repo, &["ls-tree", "-r", commit])?
        .lines()
        .filter_map(|line| {
            let (meta, path) = line.split_once('\t')?;
            (meta.split_whitespace().nth(2) == Some(blob)).then(|| path.to_owned())
        })
        .collect();
    ensure!(
        !paths.is_empty(),
        "the commit does not hold these anchor bytes"
    );
    let remotes: BTreeSet<String> = git(repo, &["remote"])?.lines().map(str::to_owned).collect();
    let remote_refs: Vec<String> = git(
        repo,
        &[
            "for-each-ref",
            "--contains",
            commit,
            "--format=%(refname)",
            "refs/remotes",
        ],
    )?
    .lines()
    .filter(|name| {
        name.strip_prefix("refs/remotes/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(remote, _)| remotes.contains(remote))
    })
    .map(str::to_owned)
    .collect();
    ensure!(
        !remote_refs.is_empty(),
        "no remote-tracking ref of a configured remote contains the commit; push it (with the owner's approval) and fetch, or run the panel as --calibration-local-only"
    );
    Ok(GitAnchor {
        commit: commit.to_owned(),
        blob: blob.to_owned(),
        paths,
        remote_refs,
    })
}

pub(in crate::v6) fn git_anchor(
    repo: &Path,
    commit: &str,
    committed_file: &Path,
) -> Result<GitAnchor> {
    let commit = resolve_anchor_commit(repo, commit)?;
    let blob = git(
        repo,
        &["hash-object", "--", &committed_file.to_string_lossy()],
    )?
    .trim()
    .to_owned();
    git_anchor_blob(repo, &commit, &blob)
}

/// Read a regular file from the pinned commit tree and verify that the configured remote's
/// tracking ref contains that commit. Returned bytes come from the immutable tree object.
pub(in crate::v6) fn git_anchor_committed_path(
    repo: &Path,
    commit: &str,
    relative_path: &str,
) -> Result<(GitAnchor, Vec<u8>)> {
    ensure!(
        safe_public_preregistration_path(relative_path),
        "public preregistration path must use a simple repository-relative name"
    );
    let commit = resolve_anchor_commit(repo, commit)?;
    let entries = git(repo, &["ls-tree", "-r", &commit, "--", relative_path])?;
    let mut rows = entries.lines();
    let row = rows
        .next()
        .context("anchor commit does not contain the named public preregistration file")?;
    ensure!(
        rows.next().is_none(),
        "anchor commit has an ambiguous public preregistration path"
    );
    let (metadata, path) = row
        .split_once('\t')
        .context("anchor commit has a malformed file entry")?;
    ensure!(
        path == relative_path,
        "anchor commit does not contain the named public preregistration file"
    );
    let fields: Vec<_> = metadata.split_whitespace().collect();
    ensure!(
        fields.len() == 3 && matches!(fields[0], "100644" | "100755") && fields[1] == "blob",
        "public preregistration must be a regular file in the anchor commit"
    );
    let blob = fields[2];
    let bytes = git(repo, &["cat-file", "blob", blob])?.into_bytes();
    let anchor = git_anchor_blob(repo, &commit, blob)?;
    ensure!(
        anchor.paths.iter().any(|path| path == relative_path),
        "anchor commit does not contain the named public preregistration file"
    );
    Ok((anchor, bytes))
}

/// Re-verify an anchor sidecar against git wherever it is trusted. Its own fields are never
/// taken as evidence: legacy anchors require the committed manifest bytes, while digest-only
/// anchors require a public preregistration file binding the current private manifest digest.
pub(in crate::v6) fn verify_anchor(
    manifest: &PanelManifest,
    manifest_sha256: &str,
) -> Result<Value> {
    let anchor = regular_json(&anchor_path(manifest))?;
    ensure!(
        anchor["schema"] == ANCHOR_SCHEMA
            && anchor["manifest_sha256"] == manifest_sha256
            && anchor["panel_id"] == manifest.panel_id.as_str()
            && anchor["phase"] == serde_json::to_value(manifest.phase)?,
        "anchor sidecar does not name this registration"
    );
    let repo = anchor["repo"]
        .as_str()
        .context("anchor sidecar lacks its repository")?;
    let manifest_path = root_entry_manifest(manifest)?;
    ensure!(
        digest_file(&manifest_path)? == manifest_sha256,
        "the panels root registers other manifest bytes"
    );
    // The repository is recorded relative to the registered manifest's directory.
    let repo = manifest_path
        .parent()
        .context("registered manifest has no directory")?
        .join(repo);
    let commit = anchor["git_commit"]
        .as_str()
        .context("anchor sidecar lacks its commit")?;
    let repo = fs::canonicalize(repo)?;
    let observed = if let Some(public_path) = anchor.get("public_preregistration_path") {
        let public_path = public_path
            .as_str()
            .context("anchor sidecar has an invalid public preregistration path")?;
        let (observed, public_bytes) = git_anchor_committed_path(&repo, commit, public_path)
            .context("the anchor no longer verifies against git")?;
        verify_public_preregistration(&public_bytes, manifest_sha256)?;
        observed
    } else {
        git_anchor(&repo, commit, &manifest_path)
            .context("the anchor no longer verifies against git")?
    };
    ensure!(
        anchor["git_commit"] == observed.commit.as_str()
            && anchor["git_blob"] == observed.blob.as_str()
            && anchor["paths"] == json!(observed.paths),
        "anchor sidecar differs from what git shows for its commit"
    );
    Ok(anchor)
}

/// The manifest path the panels root registers for this panel and phase.
pub(in crate::v6) fn root_entry_manifest(manifest: &PanelManifest) -> Result<PathBuf> {
    let entry = regular_json(&root_entry_path(manifest))?;
    Ok(PathBuf::from(
        entry["manifest_path"]
            .as_str()
            .context("panel root entry lacks its manifest path")?,
    ))
}

/// Refuse a capability row whose documented output-limiting settings reach the child, or
/// whose named raising/retry setting the adapter does not pin. `host` is the environment the
/// adapter filters; `None` is this process's own, the one a dispatch from here passes on.
pub(in crate::v6) fn check_setup(
    capability: &ib_v6::capabilities::NativeCliCapability,
    host: Option<&BTreeMap<String, String>>,
) -> Result<()> {
    let exposure = ib_v6::capabilities::boundary_exposure(
        &capability.cli,
        &capability.model,
        &capability.effort,
        host,
    )?;
    ib_v6::capabilities::check_native_cli_setup(capability, &exposure)
}

/// What a calibrated process-boundary slot is admitted with.
pub(in crate::v6) struct Admitted {
    pub(in crate::v6) reservation: Value,
    pub(in crate::v6) capability: Option<Value>,
}

#[allow(clippy::too_many_arguments)]
fn admit_v3(
    root: &Path,
    executable: &Path,
    manifest_path: &Path,
    slot_id: &str,
    company_id: &str,
    control: Option<&str>,
    output: &Path,
    adapter: &Value,
    local_only: bool,
) -> Result<Admitted> {
    let manifest = read_panel(manifest_path)?;
    let configs = verify_panel(root, executable, &manifest)?;
    let manifest_digest = digest_file(manifest_path)?;
    verify_panel_root(&manifest, &manifest_digest)?;
    let (anchor, anchor_sha256) = anchor_state(&manifest, &manifest_digest, local_only)?;
    let requested_output = normalized(output);
    let (config_id, registered_company, registered_control) = if control.is_some() {
        ensure!(
            manifest.phase == Phase::BlindControls,
            "blind controls require a linked control-phase manifest"
        );
        let row = manifest
            .controls
            .iter()
            .find(|c| c.slot_id == slot_id)
            .context("control slot is not preregistered")?;
        (
            row.config_id.clone(),
            row.company_id.clone(),
            Some(row.restriction.as_str()),
        )
    } else {
        ensure!(
            manifest.phase == Phase::Measure,
            "measurement slot requires a measurement-phase manifest"
        );
        let row = manifest
            .slots
            .iter()
            .find(|s| s.slot_id == slot_id)
            .context("measurement slot is not preregistered")?;
        (row.config_id.clone(), row.company_id.clone(), None)
    };
    ensure!(
        registered_company == company_id && registered_control == control,
        "slot company or control differs from preregistration"
    );
    ensure!(
        planned_output(&manifest, slot_id, control.is_some()) == requested_output,
        "slot output differs from preregistration"
    );
    ensure!(
        !requested_output.exists(),
        "registered output path must be fresh"
    );
    let cfg = configs
        .get(&config_id)
        .context("slot configuration missing")?;
    ensure!(
        cfg.adapter == *adapter,
        "live process-boundary adapter differs from the preregistered exact configuration"
    );
    check_setup(&cfg.capability, None)?;
    let marker_path = reservation_path(&requested_output);
    let reservation = Reservation {
        schema: "identitybench.v6.local-pre-dispatch-reservation.v1".into(),
        status: "reserved".into(),
        phase: manifest.phase,
        panel_id: manifest.panel_id.clone(),
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        manifest_sha256: manifest_digest,
        reservation_path: marker_path.to_string_lossy().into_owned(),
        slot_id: slot_id.into(),
        config_id,
        company_id: company_id.into(),
        control: control.map(str::to_owned),
        output: requested_output.to_string_lossy().into_owned(),
        adapter_sha256: cfg.adapter_sha256.clone(),
        system_prompt_sha256: cfg.system_prompt_sha256.clone(),
        probe_plan_sha256: cfg.probe_plan_sha256.clone(),
        probe_receipt_sha256: cfg.probe_receipt_sha256.clone(),
        registration_schema: Some(SCHEMA_V3.into()),
        candidate_sha256: Some(manifest.candidate_sha256.clone()),
        shortcut_evidence: manifest.shortcut_evidence.clone(),
        preregistration_anchor: Some(anchor),
        anchor_sha256,
    };
    Ok(Admitted {
        reservation: reserve(&marker_path, &reservation)?,
        capability: Some(serde_json::to_value(&cfg.capability)?),
    })
}

fn check_unchanged_v3(reservation: &Reservation, manifest_path: &Path) -> Result<()> {
    let manifest = read_panel(manifest_path)?;
    ensure!(
        reservation.candidate_sha256.as_deref() == Some(manifest.candidate_sha256.as_str())
            && reservation.shortcut_evidence == manifest.shortcut_evidence,
        "process-boundary reservation differs from its manifest"
    );
    match (
        reservation.preregistration_anchor.as_deref(),
        &reservation.anchor_sha256,
    ) {
        (Some("local_only"), None) => ensure!(
            fs::symlink_metadata(anchor_path(&manifest)).is_err(),
            "a local-only panel was anchored after its first slot"
        ),
        (Some("anchored"), Some(sha)) => {
            ensure!(
                digest_file(&anchor_path(&manifest))? == *sha,
                "panel anchor changed after reservation"
            );
            verify_anchor(&manifest, &reservation.manifest_sha256)?;
        }
        _ => bail!("process-boundary reservation lacks its preregistration anchor state"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest(schema: &str, models: [&str; 3], families: [&str; 3]) -> Manifest {
        let configurations=models.iter().enumerate().map(|(i,model)|json!({
            "id":format!("config-{i}"),"family":families[i],"fingerprint":"0".repeat(64),"budget_digest":"0".repeat(64),
            "frontier":i<2,"historical_match_key":format!("exact-tuple-{i}"),"model":model,"effort":if schema==SCHEMA {"high"}else{"medium"},
            "max_output_tokens":128000,"requested_service_tier":"fast","wire_service_tier":"priority","adapter":{},
            "adapter_sha256":"0".repeat(64),"capability":{},"capability_sha256":"0".repeat(64),"system_prompt_sha256":"0".repeat(64),
            "route_sha256":"0".repeat(64),"probe_plan_path":"plan.json","probe_plan_sha256":"0".repeat(64),"probe_run_dir":"probe",
            "probe_receipt_sha256":"0".repeat(64)})).collect::<Vec<_>>();
        serde_json::from_value(json!({"schema":schema,"phase":"measure","panel_id":"offline-fixture","selection_tie_rule":"first_frontier_wins",
            "candidate_sha256":"0".repeat(64),"spec_sha256":"0".repeat(64),"system_prompt_sha256":"0".repeat(64),"baseline_registry_sha256":"0".repeat(64),
            "capability_registry_version":ib_v6::capabilities::REGISTRY_VERSION,"configurations":configurations,"companies":[],"slots":[],"controls":[],"selection":null,
            "shortcut_evidence":if schema==SCHEMA_V2 {json!({"summary_path":"/offline/summary.json","summary_sha256":"0".repeat(64),
                "preregistration_path":"/offline/prereg.json","preregistration_sha256":"0".repeat(64),"source_manifest_path":"/offline/source-manifest.json","source_manifest_sha256":"0".repeat(64)})}else{Value::Null}})).unwrap()
    }

    #[test]
    fn v1_layout_and_serialization_are_preserved_without_alias_mapping() {
        let original = manifest(SCHEMA, MODELS, ["anthropic", "google", "anthropic"]);
        verify_vendor_layout(&original).unwrap();
        assert!(
            serde_json::to_value(&original)
                .unwrap()
                .get("shortcut_evidence")
                .is_none()
        );
        let mut changed = original;
        changed.configurations[0].model = "gpt-6.2-astra".into();
        assert!(verify_vendor_layout(&changed).is_err());
    }

    #[test]
    fn historical_v1_reservation_bytes_need_no_new_fields_or_shortcut_admission() {
        let temporary = tempfile::tempdir().unwrap();
        let manifest_path = temporary.path().join("legacy.json");
        fs::write(
            &manifest_path,
            b"{\"schema\":\"identitybench.v6.supersession-panel-registration.v1\"}\n",
        )
        .unwrap();
        let marker_path = temporary.path().join("old-marker.json");
        let original = json!({"schema":"identitybench.v6.local-pre-dispatch-reservation.v1","status":"reserved","phase":"measure",
            "panel_id":"historical-v1","manifest_path":manifest_path,"manifest_sha256":digest_file(&manifest_path).unwrap(),
            "reservation_path":marker_path,"slot_id":"slot-1","config_id":"legacy","company_id":"cedar","control":null,
            "output":"/unused/historical","adapter_sha256":"0".repeat(64),"system_prompt_sha256":"0".repeat(64),
            "probe_plan_sha256":"0".repeat(64),"probe_receipt_sha256":"0".repeat(64)});
        let bytes = serde_json::to_vec_pretty(&original).unwrap();
        fs::write(&marker_path, &bytes).unwrap();
        check_unchanged(&original).unwrap();
        assert_eq!(
            serde_json::to_value(serde_json::from_value::<Reservation>(original.clone()).unwrap())
                .unwrap(),
            original
        );
        assert_eq!(fs::read(marker_path).unwrap(), bytes);
    }

    #[test]
    fn prospective_layout_resolves_vendors_instead_of_believing_family_strings() {
        let mut prospective = manifest(
            SCHEMA_V2,
            [
                "gpt-6.2-astra",
                "independently-reviewed-second",
                "gpt-6.2-sol",
            ],
            ["openai", "anthropic", "openai"],
        );
        // Only role/layout logic is injected here; production always uses the admitted
        // registry resolver, whose unavailable second vendor is tested below.
        let vendors = |config: &ConfigurationPin| {
            Ok(if config.model == "independently-reviewed-second" {
                "anthropic"
            } else {
                "openai"
            }
            .to_string())
        };
        verify_v2_roles(&prospective.configurations, vendors).unwrap();
        assert!(verify_vendor_layout(&prospective).is_err());
        prospective.configurations[1].family = "google".into();
        assert!(verify_v2_roles(&prospective.configurations, vendors).is_err());
        prospective.configurations[1] = prospective.configurations[0].clone();
        assert!(verify_v2_roles(&prospective.configurations, vendors).is_err());
    }

    #[test]
    fn v2_refuses_unadmitted_second_vendor_and_missing_shortcut_files_before_reservation() {
        let mut prospective = manifest(
            SCHEMA_V2,
            ["gpt-6.2-astra", "claude-opus-5-5-high", "gpt-6.2-sol"],
            ["openai", "anthropic", "openai"],
        );
        prospective.configurations[1].effort = "high".into();
        assert!(verify_vendor_layout(&prospective).is_err());
        assert!(verify_shortcut_pin(&prospective).is_err());
        prospective.shortcut_evidence = None;
        assert!(verify_vendor_layout(&prospective).is_err());
    }

    #[test]
    fn source_capability_positive_fixture_is_exact_and_negative_aliases_are_not_admitted() {
        let accepted = vendor_capability_pin("gpt-6.2-sol", "medium", 128000).unwrap();
        assert_eq!(accepted["model"], "gpt-6.2-sol");
        let target = [
            (MODELS[0], "high", 128000),
            (MODELS[1], "high", 32768),
            (MODELS[2], "high", 128000),
        ];
        assert_eq!(
            capability_blockers(&target),
            vec![
                "claude-opus-5-5-high=neutral_route_only",
                "gemini-4-argon-high=neutral_route_only",
                "claude-sonnet-5-5-high=neutral_route_only",
            ]
        );
    }

    fn panel_v3() -> PanelManifest {
        panel_declaring(&[])
    }

    fn openai_unavailable() -> ib_v6::capabilities::VendorDeclaration {
        ib_v6::capabilities::VendorDeclaration {
            vendor: "openai".into(),
            observed_utc: "2026-12-09T15:00:00Z".into(),
            reason: "codex_cli reports its subscription usage limit on every operator account"
                .into(),
            evidence_sha256: "b".repeat(64),
        }
    }

    /// A v3 panel registering the roster the compiled rule selects under `declared`.
    fn panel_declaring(declared: &[ib_v6::capabilities::VendorDeclaration]) -> PanelManifest {
        let rule = ib_v6::capabilities::native_selection_rule();
        let availability = ib_v6::capabilities::vendor_availability(&rule, declared).unwrap();
        let roster =
            ib_v6::capabilities::native_roster(&rule, &availability.unavailable_vendors).unwrap();
        let configurations = roster.iter().enumerate().map(|(i, pick)| {
            let capability = ib_v6::capabilities::native_cli_capability(&pick.cli, &pick.model, &pick.effort).unwrap();
            json!({"id":format!("config-{i}"),"family":capability.vendor,"fingerprint":"0".repeat(64),
                "budget_digest":boundary_budget_digest(1800.0).unwrap(),"frontier":i<2,"historical_match_key":format!("key-{i}"),
                "cli":pick.cli,"model":pick.model,"effort":pick.effort,"cli_executable_path":"/offline/cli",
                "cli_version":"1.0.0","cli_executable_sha256":"0".repeat(64),"boundary_sha256":"0".repeat(64),"adapter":{},
                "adapter_sha256":"0".repeat(64),"capability":capability,"capability_sha256":"0".repeat(64),
                "system_prompt_sha256":"0".repeat(64),"probe_run_dir":"/offline/probe","probe_plan_sha256":"0".repeat(64),
                "probe_receipt_sha256":"0".repeat(64)})
        }).collect::<Vec<_>>();
        serde_json::from_value(json!({"schema":SCHEMA_V3,"phase":"measure","panel_id":"offline-fixture",
            "selection_tie_rule":"first_frontier_wins","selection_rule":rule,"candidate_sha256":"0".repeat(64),
            "spec_sha256":"0".repeat(64),"system_prompt_sha256":"0".repeat(64),"baseline_registry_sha256":"0".repeat(64),
            "native_registry_version":ib_v6::capabilities::NATIVE_REGISTRY_VERSION,"per_call_timeout_s":1800.0,
            "budget_digest":boundary_budget_digest(1800.0).unwrap(),"out_root":"/offline/panels","configurations":configurations,
            "companies":[],"slots":[],"controls":[],"selection":null,"shortcut_evidence":null,"prior_exposure":[],"supersedes":[],
            "vendor_availability":availability}))
            .unwrap()
    }

    fn roster_of(panel: &PanelManifest) -> Vec<(&str, &str, &str, bool)> {
        panel
            .configurations
            .iter()
            .map(|c| {
                (
                    c.cli.as_str(),
                    c.model.as_str(),
                    c.effort.as_str(),
                    c.frontier,
                )
            })
            .collect()
    }

    const TWO_VENDOR: [(&str, &str, &str, bool); 3] = [
        ("claude_cli", "claude-fable-5-2", "high", true),
        ("codex_cli", "gpt-6.2-astra", "high", true),
        ("codex_cli", "gpt-6.2-sol", "high", false),
    ];
    const ANTHROPIC_ONLY: [(&str, &str, &str, bool); 3] = [
        ("claude_cli", "claude-fable-5-2", "high", true),
        ("claude_cli", "claude-opus-5-5", "high", true),
        ("claude_cli", "claude-fable-5-1", "high", false),
    ];

    fn families(panel: &PanelManifest) -> Vec<String> {
        panel
            .calibration_rows()
            .into_iter()
            .map(|c| c.family)
            .collect()
    }

    /// `panel` with its configurations replaced by those of `other` (the same fixture shape).
    fn with_configurations(mut panel: PanelManifest, other: &PanelManifest) -> PanelManifest {
        panel.configurations = other.configurations.clone();
        panel
    }

    #[test]
    fn an_empty_declaration_registers_only_the_two_vendor_roster() {
        let two = panel_v3();
        verify_boundary_roles(&two).unwrap();
        assert_eq!(roster_of(&two), TWO_VENDOR);
        let availability = two.vendor_availability.as_ref().unwrap();
        assert_eq!(availability.unavailable_vendors, ["google"]);
        assert!(availability.declared.is_empty());
        assert_eq!(families(&two), ["anthropic", "openai", "openai"]);
        // The Claude-only roster is refused without a declaration.
        let claude_only =
            with_configurations(panel_v3(), &panel_declaring(&[openai_unavailable()]));
        let error = verify_boundary_roles(&claude_only).unwrap_err().to_string();
        assert!(error.contains("configuration 1 is not the one"), "{error}");
        // Historical match keys stay distinct per exact configuration.
        let mut shared = panel_v3();
        shared.configurations[2].historical_match_key = "key-0".into();
        assert!(verify_boundary_roles(&shared).is_err());
        // A registration that records no availability is refused.
        let mut silent = panel_v3();
        silent.vendor_availability = None;
        assert!(
            verify_boundary_roles(&silent)
                .unwrap_err()
                .to_string()
                .contains("vendor availability")
        );
    }

    #[test]
    fn a_declared_openai_outage_registers_only_the_anthropic_roster() {
        let one = panel_declaring(&[openai_unavailable()]);
        verify_boundary_roles(&one).unwrap();
        assert_eq!(roster_of(&one), ANTHROPIC_ONLY);
        assert!(one.configurations.iter().all(|c| c.family == "anthropic"));
        assert_eq!(
            one.vendor_availability
                .as_ref()
                .unwrap()
                .unavailable_vendors,
            ["google", "openai"]
        );
        // The evaluator compares model lines, so the two frontiers are distinct families.
        assert_eq!(
            families(&one),
            ["claude-fable", "claude-opus", "claude-fable"]
        );
        // The two-vendor roster is refused under the declaration.
        let two_vendor = with_configurations(panel_declaring(&[openai_unavailable()]), &panel_v3());
        let error = verify_boundary_roles(&two_vendor).unwrap_err().to_string();
        assert!(error.contains("configuration 1 is not the one"), "{error}");
        // The availability is a source commitment a control phase cannot change.
        assert_ne!(one.sources(), panel_v3().sources());
    }

    #[test]
    fn declarations_must_be_complete_and_limited_to_openai() {
        for broken in [
            ib_v6::capabilities::VendorDeclaration {
                observed_utc: String::new(),
                ..openai_unavailable()
            },
            ib_v6::capabilities::VendorDeclaration {
                reason: " ".into(),
                ..openai_unavailable()
            },
            ib_v6::capabilities::VendorDeclaration {
                evidence_sha256: String::new(),
                ..openai_unavailable()
            },
            ib_v6::capabilities::VendorDeclaration {
                vendor: "anthropic".into(),
                ..openai_unavailable()
            },
            ib_v6::capabilities::VendorDeclaration {
                vendor: "acme".into(),
                ..openai_unavailable()
            },
        ] {
            // Recorded as if the operator had written it into the manifest by hand.
            let mut panel = panel_declaring(&[openai_unavailable()]);
            panel.vendor_availability.as_mut().unwrap().declared = vec![broken.clone()];
            assert!(verify_boundary_roles(&panel).is_err(), "{broken:?}");
        }
        // A recorded set that is not what the declarations give is refused, either way.
        let mut understated = panel_declaring(&[openai_unavailable()]);
        understated
            .vendor_availability
            .as_mut()
            .unwrap()
            .unavailable_vendors = vec!["google".into()];
        assert!(
            verify_boundary_roles(&understated)
                .unwrap_err()
                .to_string()
                .contains("differ from the compiled and declared")
        );
        let mut overstated = panel_v3();
        overstated
            .vendor_availability
            .as_mut()
            .unwrap()
            .unavailable_vendors = vec!["google".into(), "openai".into()];
        assert!(verify_boundary_roles(&overstated).is_err());
    }

    #[test]
    fn spoofed_families_and_same_line_frontiers_are_refused() {
        for declared in [vec![], vec![openai_unavailable()]] {
            for family in ["openai", "anthropic", "google", "claude-opus"] {
                let mut spoofed = panel_declaring(&declared);
                if spoofed.configurations[1].family == family {
                    continue;
                }
                spoofed.configurations[1].family = family.into();
                let error = verify_boundary_roles(&spoofed).unwrap_err().to_string();
                assert!(error.contains("compiled capability row"), "{error}");
                spoofed.configurations[1].capability.vendor = family.into();
                assert!(verify_boundary_roles(&spoofed).is_err());
            }
        }
        // Two frontiers from one model line are neither the rule's roster nor an admitted pair.
        let mut same_line = panel_declaring(&[openai_unavailable()]);
        same_line.configurations.swap(1, 2);
        same_line.configurations[1].frontier = true;
        same_line.configurations[2].frontier = false;
        assert!(verify_boundary_roles(&same_line).is_err());
        let rule = ib_v6::capabilities::native_selection_rule();
        let error = ib_v6::capabilities::check_frontier_pair(
            &rule,
            &["google".to_owned(), "openai".to_owned()],
            [
                ("anthropic", "claude-fable-5-2"),
                ("anthropic", "claude-fable-5-1"),
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("different model lines"), "{error}");
    }

    fn history(keys: &[(&str, usize)]) -> ib_v6::calibration::CalibrationInput {
        let historical = keys
            .iter()
            .flat_map(|(key, n)| {
                (0..*n).map(move |i| ib_v6::calibration::HistoricalAttempt {
                    attempt_id: format!("{key}-{i}"),
                    match_key: (*key).into(),
                    input_tokens: Some(1),
                    output_tokens: Some(1),
                })
            })
            .collect();
        serde_json::from_value::<ib_v6::calibration::CalibrationInput>(json!({
            "preregistration_receipt":"","candidate_digest":"","baseline_registry_digest":"","configurations":[],
            "companies":[],"slots":[],"artifacts":[],"reachability":[],"discrimination":[],"registered_baselines":[],
            "controls":[],"shortcuts":[],"control_allowlist":[],"restricted_adapter_positive":false,
            "unrestricted_reference_solves":false,"control_setup_receipt":"","historical":[]}))
        .map(|mut input| {
            input.historical = historical;
            input
        })
        .unwrap()
    }

    #[test]
    fn history_zero_rows_leave_parity_unverified_and_partial_rows_are_refused() {
        let panel = panel_v3();
        verify_history(&history(&[]), &panel).unwrap();
        verify_history(&history(&[("key-0", 36)]), &panel).unwrap();
        assert!(verify_history(&history(&[("key-0", 35)]), &panel).is_err());
        assert!(verify_history(&history(&[("other", 36)]), &panel).is_err());
        // The HTTP panels keep their full 108-row requirement.
        let legacy = manifest(SCHEMA, MODELS, ["anthropic", "google", "anthropic"]);
        assert!(verify_history(&history(&[]), &legacy).is_err());
    }

    /// Anchor evidence comes from git, never from a sidecar: the commit must hold the manifest
    /// bytes and a tracking ref of a configured remote must contain it.
    #[test]
    fn an_anchor_needs_a_configured_remote_ref_holding_the_manifest() {
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let run = |dir: &Path, args: &[&str]| -> String {
            let output = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        run(&repo, &["init", "-q", "-b", "main"]);
        let manifest = repo.join("measure.json");
        fs::write(&manifest, b"{\"panel\":\"fixture\"}\n").unwrap();
        run(&repo, &["add", "measure.json"]);
        run(&repo, &["commit", "-q", "-m", "register"]);
        let commit = run(&repo, &["rev-parse", "HEAD"]);
        // A tracking ref planted for a remote that is not configured is not an anchor.
        run(&repo, &["update-ref", "refs/remotes/ghost/main", &commit]);
        let error = git_anchor(&repo, &commit, &manifest)
            .unwrap_err()
            .to_string();
        assert!(error.contains("configured remote"), "{error}");
        let remote = base.path().join("remote.git");
        run(
            base.path(),
            &["init", "-q", "--bare", remote.to_str().unwrap()],
        );
        run(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        run(&repo, &["push", "-q", "origin", "main"]);
        let anchor = git_anchor(&repo, &commit, &manifest).unwrap();
        assert_eq!(anchor.commit, commit);
        assert_eq!(anchor.paths, ["measure.json"]);
        assert_eq!(anchor.remote_refs, ["refs/remotes/origin/main"]);
        // Other manifest bytes are not what the commit holds.
        let other = base.path().join("other.json");
        fs::write(&other, b"{\"panel\":\"other\"}\n").unwrap();
        assert!(git_anchor(&repo, &commit, &other).is_err());
        // A later local commit that never reached the remote is not anchored.
        fs::write(repo.join("note"), b"local").unwrap();
        run(&repo, &["add", "note"]);
        run(&repo, &["commit", "-q", "-m", "local"]);
        let local = run(&repo, &["rev-parse", "HEAD"]);
        assert!(git_anchor(&repo, &local, &manifest).is_err());
        assert!(git_anchor(&repo, "not-a-hash", &manifest).is_err());
    }

    #[test]
    fn public_digest_preregistration_anchors_the_exact_private_manifest() {
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let run = |dir: &Path, args: &[&str]| -> String {
            let output = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        run(&repo, &["init", "-q", "-b", "main"]);
        let manifest = base.path().join("private-measure.json");
        fs::write(
            &manifest,
            b"{\"company_id\":\"synthetic-company\",\"output\":\"/private/path\"}\n",
        )
        .unwrap();
        let preregistration = repo.join("measure.preregistration.json");
        let public = public_preregistration(&digest_file(&manifest).unwrap()).unwrap();
        fs::write(&preregistration, serde_json::to_vec(&public).unwrap()).unwrap();
        run(&repo, &["add", "measure.preregistration.json"]);
        run(
            &repo,
            &["commit", "-q", "-m", "public digest-only preregistration"],
        );
        let commit = run(&repo, &["rev-parse", "HEAD"]);
        let remote = base.path().join("remote.git");
        run(
            base.path(),
            &["init", "-q", "--bare", remote.to_str().unwrap()],
        );
        run(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        run(&repo, &["push", "-q", "origin", "main"]);

        let expected_digest = digest_file(&manifest).unwrap();
        let (anchor, committed_bytes) =
            git_anchor_committed_path(&repo, &commit, "measure.preregistration.json").unwrap();
        verify_public_preregistration(&committed_bytes, &expected_digest).unwrap();
        assert_eq!(anchor.paths, ["measure.preregistration.json"]);
        assert_eq!(anchor.remote_refs, ["refs/remotes/origin/main"]);

        let wrong_digest = "0".repeat(64);
        assert!(verify_public_preregistration(&committed_bytes, &wrong_digest).is_err());
        fs::write(&preregistration, b"tampered local working copy").unwrap();
        let (_, committed_after_edit) =
            git_anchor_committed_path(&repo, &commit, "measure.preregistration.json").unwrap();
        verify_public_preregistration(&committed_after_edit, &expected_digest).unwrap();
        fs::remove_file(&preregistration).unwrap();
        let (_, committed_after_removal) =
            git_anchor_committed_path(&repo, &commit, "measure.preregistration.json").unwrap();
        verify_public_preregistration(&committed_after_removal, &expected_digest).unwrap();
    }

    #[test]
    fn one_budget_binds_the_whole_process_boundary_panel() {
        // The HTTP panels hash per-model fields, so three distinct models can never share the
        // budget digest the evaluator requires. A v3 budget depends only on shared limits.
        let legacy = |model: &str| {
            digest_json(
                &json!({"model":model,"effort":"high","max_output_tokens":128000,
                "requested_service_tier":"fast","wire_service_tier":"priority"}),
            )
            .unwrap()
        };
        assert_ne!(legacy(MODELS[0]), legacy(MODELS[2]));
        let panel = panel_v3();
        assert!(
            panel
                .configurations
                .iter()
                .all(|c| c.budget_digest == panel.budget_digest)
        );
        assert_ne!(
            boundary_budget_digest(1800.0).unwrap(),
            boundary_budget_digest(1799.0).unwrap()
        );
        assert!(boundary_budget_digest(0.5).is_err());
        assert!(boundary_budget_digest(f64::NAN).is_err());
    }
}
