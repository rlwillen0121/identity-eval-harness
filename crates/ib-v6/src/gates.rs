//! Evidence-oriented v6 pre-seal checks. These checks are not a seal or an
//! assertion that private replay, calibration, or independent review occurred.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub mod beacon;
pub mod blind;
pub mod domain_design;
pub mod greenfield_preconditions;
pub mod operator;
pub mod pack;
pub mod pack_company;

pub const DISCOVERY_LIMIT: usize = 60_000;
pub const STARTER_LIMIT: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateStatus {
    Passed,
    Failed,
    Unmeasured,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResult {
    pub status: GateStatus,
    pub findings: Vec<String>,
}
impl GateResult {
    pub fn from_findings(findings: Vec<String>) -> Self {
        Self {
            status: if findings.is_empty() {
                GateStatus::Passed
            } else {
                GateStatus::Failed
            },
            findings,
        }
    }
    pub fn unmeasured(reason: impl Into<String>) -> Self {
        Self {
            status: GateStatus::Unmeasured,
            findings: vec![reason.into()],
        }
    }
}

/// Bytes exactly as visible through the workbench, after pagination is reassembled.
/// Repeated pages may use the same ID only when their full bodies match.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VisibleArtifact {
    pub id: String,
    pub content: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorldSizeReport {
    pub discovery_bytes: usize,
    pub starter_bytes: usize,
    pub gate: GateResult,
}

fn total_distinct(items: &[VisibleArtifact], label: &str, errors: &mut Vec<String>) -> usize {
    let mut ids: BTreeMap<&str, &str> = BTreeMap::new();
    for item in items {
        if item.id.is_empty() {
            errors.push(format!("{label}: empty artifact ID"));
            continue;
        }
        if let Some(previous) = ids.insert(&item.id, &item.content)
            && previous != item.content
        {
            errors.push(format!(
                "{label}: conflicting content for artifact {}",
                item.id
            ));
        }
    }
    ids.values().map(|content| content.len()).sum()
}

/// The caller supplies all discoverable company artifacts, including on-demand
/// references and aliases, and all editable starter bodies. Only the common,
/// byte-identical platform reference is excluded by the caller. Completeness
/// and projected-fact reachability require separate workbench evidence.
pub fn world_size(discovery: &[VisibleArtifact], starter: &[VisibleArtifact]) -> WorldSizeReport {
    let mut errors = Vec::new();
    let discovery_bytes = total_distinct(discovery, "discovery", &mut errors);
    let starter_bytes = total_distinct(starter, "starter", &mut errors);
    if discovery_bytes > DISCOVERY_LIMIT {
        errors.push(format!("discovery exceeds {DISCOVERY_LIMIT} bytes"));
    }
    if starter_bytes > STARTER_LIMIT {
        errors.push(format!("starter exceeds {STARTER_LIMIT} bytes"));
    }
    WorldSizeReport {
        discovery_bytes,
        starter_bytes,
        gate: GateResult::from_findings(errors),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryEntry {
    pub id: String,
    pub industry: String,
    pub pattern: String,
    pub shape: String,
    /// 1 build, 2 re-platform, 3 audit repair.
    pub posture: u8,
    pub active_domains: Vec<u8>,
}
pub const INDUSTRIES: [&str; 6] = [
    "healthcare",
    "financial_services",
    "manufacturing",
    "higher_education",
    "retail",
    "software_services",
];
pub const PATTERNS: [&str; 4] = [
    "distributed_workforce",
    "partner_collaboration",
    "customer_multi_tenancy",
    "automated_service_delivery",
];

/// Per-company inventory constraints, separated from tier-wide distribution quotas so
/// audit-only suffix rows can be checked without becoming part of the core inventory.
pub fn validate_inventory_entry(entry: &InventoryEntry, suite: &str) -> GateResult {
    let expected_shape = match suite {
        "v6_dev" => None,
        "v6_lite" => Some("lite"),
        "v6_deep" => Some("deep"),
        _ => return GateResult::from_findings(vec!["unknown suite".into()]),
    };
    let mut errors = Vec::new();
    if !INDUSTRIES.contains(&entry.industry.as_str()) || !PATTERNS.contains(&entry.pattern.as_str())
    {
        errors.push(format!("{}: invalid industry or pattern", entry.id));
    }
    if !(1..=3).contains(&entry.posture) {
        errors.push(format!("{}: invalid posture", entry.id));
    }
    if !["lite", "deep"].contains(&entry.shape.as_str())
        || expected_shape.is_some_and(|shape| entry.shape != shape)
    {
        errors.push(format!("{}: invalid suite shape", entry.id));
    }
    let unique: BTreeSet<_> = entry.active_domains.iter().copied().collect();
    if unique.len() != 3
        || unique.len() != entry.active_domains.len()
        || unique.iter().any(|d| !(1..=8).contains(d))
    {
        errors.push(format!("{}: invalid active domains", entry.id));
    }
    GateResult::from_findings(errors)
}

/// Checks declared composition only; traces, diversity, accessibility and replay
/// must be verified independently and are deliberately not reported as passed.
pub fn inventory(entries: &[InventoryEntry], suite: &str) -> GateResult {
    let mut errors = Vec::new();
    let expected = match suite {
        "v6_dev" => 12,
        "v6_lite" => 24,
        "v6_deep" => 72,
        _ => return GateResult::from_findings(vec!["unknown suite".into()]),
    };
    if entries.len() != expected {
        errors.push(format!(
            "expected {expected} companies, found {}",
            entries.len()
        ));
    }
    let mut ids = BTreeSet::new();
    let mut cells: BTreeMap<(&str, &str), Vec<&InventoryEntry>> = BTreeMap::new();
    let mut shapes: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut postures: BTreeMap<(&str, u8), usize> = BTreeMap::new();
    let mut domains = BTreeSet::new();
    for entry in entries {
        if entry.id.is_empty() || !ids.insert(entry.id.as_str()) {
            errors.push(format!("empty or duplicate company ID: {}", entry.id));
        }
        errors.extend(validate_inventory_entry(entry, suite).findings);
        let unique: BTreeSet<_> = entry.active_domains.iter().copied().collect();
        domains.extend(unique);
        cells
            .entry((&entry.industry, &entry.pattern))
            .or_default()
            .push(entry);
        *shapes.entry((&entry.industry, &entry.shape)).or_default() += 1;
        *postures.entry((&entry.shape, entry.posture)).or_default() += 1;
    }
    if suite == "v6_dev" {
        for industry in INDUSTRIES {
            for shape in ["lite", "deep"] {
                if shapes.get(&(industry, shape)) != Some(&1) {
                    errors.push(format!("{industry}/{shape}: expected one company"));
                }
            }
        }
        for shape in ["lite", "deep"] {
            for p in 1..=3 {
                if postures.get(&(shape, p)) != Some(&2) {
                    errors.push(format!("{shape}/posture {p}: expected two companies"));
                }
            }
        }
    } else {
        let per_cell = if suite == "v6_lite" { 1 } else { 3 };
        let per_posture = if suite == "v6_lite" { 8 } else { 24 };
        let shape = if suite == "v6_lite" { "lite" } else { "deep" };
        for industry in INDUSTRIES {
            for pattern in PATTERNS {
                let cell = cells.get(&(industry, pattern));
                if cell.map_or(0, Vec::len) != per_cell {
                    errors.push(format!(
                        "{industry}/{pattern}: expected {per_cell} companies"
                    ));
                }
                if suite == "v6_deep"
                    && cell.is_some_and(|c| {
                        c.iter().map(|e| e.posture).collect::<BTreeSet<_>>().len() != 3
                    })
                {
                    errors.push(format!("{industry}/{pattern}: Deep postures must differ"));
                }
            }
        }
        for p in 1..=3 {
            if postures.get(&(shape, p)) != Some(&per_posture) {
                errors.push(format!("posture {p}: expected {per_posture} companies"));
            }
        }
        if domains != (1..=8).collect() {
            errors.push("ranked tier does not cover all active domains".into());
        }
    }
    if matches!(suite, "v6_lite" | "v6_deep") {
        errors.extend(domain_design::analyze(entries).prospective_gate.findings);
    }
    GateResult::from_findings(errors)
}

/// Extract structural metadata without reading programs, outcomes or operator packs.
pub fn company_inventory(companies: &[crate::companies::DevCompany]) -> Vec<InventoryEntry> {
    companies
        .iter()
        .map(|company| InventoryEntry {
            id: company.id.clone(),
            industry: company.industry.clone(),
            pattern: company.operating_pattern.clone(),
            shape: company.shape.clone(),
            posture: match company.posture.as_str() {
                "greenfield" => 1,
                "replatform" => 2,
                "incident_repair" => 3,
                _ => 0,
            },
            active_domains: company.active_domains.clone(),
        })
        .collect()
}

/// Adapt the public company inventory to the existing Dev composition checker.
pub fn dev_inventory(companies: &[crate::companies::DevCompany]) -> GateResult {
    inventory(&company_inventory(companies), "v6_dev")
}

/// Exclusive ownership applies to entire resources. Field-level ownership can
/// be represented by separate resource keys only when that is the actual sealed
/// resource contract; otherwise callers must use a more granular ablator.
pub fn ablate_resources(
    starter: &BTreeMap<String, String>,
    reference: &BTreeMap<String, String>,
    ownership: &BTreeMap<String, u8>,
    active_domain: u8,
) -> Result<BTreeMap<String, String>, String> {
    if !(1..=8).contains(&active_domain) {
        return Err("invalid active domain".into());
    }
    if ownership.values().any(|d| !(1..=8).contains(d)) {
        return Err("invalid ownership domain".into());
    }
    if !ownership.values().any(|d| *d == active_domain) {
        return Err("domain owns no resources".into());
    }
    let mut result = reference.clone();
    for (key, owner) in ownership {
        if key.is_empty() || (!starter.contains_key(key) && !reference.contains_key(key)) {
            return Err(format!("unknown owned resource: {key}"));
        }
        if *owner == active_domain {
            if let Some(value) = starter.get(key) {
                result.insert(key.clone(), value.clone());
            } else {
                result.remove(key);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_world_limits_and_aliases() {
        let d = vec![VisibleArtifact {
            id: "a".into(),
            content: "x".repeat(60_000),
        }];
        let s = vec![VisibleArtifact {
            id: "s".into(),
            content: "é".repeat(10_000),
        }];
        assert_eq!(world_size(&d, &s).gate.status, GateStatus::Passed);
        let mut bigger = d.clone();
        bigger.push(VisibleArtifact {
            id: "alias".into(),
            content: "x".into(),
        });
        assert_eq!(world_size(&bigger, &s).gate.status, GateStatus::Failed);
        let bigger_s = vec![VisibleArtifact {
            id: "s".into(),
            content: "x".repeat(20_001),
        }];
        assert_eq!(world_size(&d, &bigger_s).gate.status, GateStatus::Failed);
        let mut repeat = d.clone();
        repeat.push(d[0].clone());
        assert_eq!(world_size(&repeat, &s).discovery_bytes, 60_000);
    }
    #[test]
    fn resource_ablation_restores_and_deletes_only_owned() {
        let starter = BTreeMap::from([("old".into(), "original".into())]);
        let reference = BTreeMap::from([
            ("old".into(), "changed".into()),
            ("new".into(), "added".into()),
            ("other".into(), "kept".into()),
        ]);
        let owner = BTreeMap::from([("old".into(), 1), ("new".into(), 1), ("other".into(), 2)]);
        let out = ablate_resources(&starter, &reference, &owner, 1).unwrap();
        assert_eq!(out.get("old").unwrap(), "original");
        assert!(!out.contains_key("new"));
        assert_eq!(out.get("other").unwrap(), "kept");
    }
    #[test]
    fn actual_dev_inventory_is_balanced() {
        let companies = crate::companies::load_dev_companies().unwrap();
        let result = dev_inventory(&companies);
        assert_eq!(result.status, GateStatus::Passed, "{:?}", result.findings);
    }
    #[test]
    fn all_tier_inventories_require_three_active_domains() {
        for (suite, shape, variants) in [("v6_lite", "lite", 1), ("v6_deep", "deep", 3)] {
            let mut entries = Vec::new();
            for (industry_index, industry) in INDUSTRIES.iter().enumerate() {
                for (pattern_index, pattern) in PATTERNS.iter().enumerate() {
                    for variant in 0..variants {
                        let index = industry_index * 4 + pattern_index;
                        entries.push(InventoryEntry {
                            id: format!("synthetic-{index}-{variant}"),
                            industry: (*industry).into(),
                            pattern: (*pattern).into(),
                            shape: shape.into(),
                            posture: ((index + variant) % 3 + 1) as u8,
                            active_domains: (0..3).map(|d| ((index + d) % 8 + 1) as u8).collect(),
                        });
                    }
                }
            }
            assert_eq!(inventory(&entries, suite).status, GateStatus::Passed);
            let mut compensating = entries.clone();
            compensating[0].active_domains = vec![1, 2];
            compensating[1].active_domains = vec![1, 2, 3, 4];
            assert_eq!(inventory(&compensating, suite).status, GateStatus::Failed);
            for count in [0, 1, 2, 4, 5, 8] {
                let mut changed = entries.clone();
                changed[0].active_domains = (1..=count).collect();
                assert_eq!(
                    inventory(&changed, suite).status,
                    GateStatus::Failed,
                    "{suite}: {count}"
                );
            }
        }
        let mut dev = crate::companies::load_dev_companies().unwrap();
        let extra = (1..=8)
            .find(|d| !dev[0].active_domains.contains(d))
            .unwrap();
        dev[0].active_domains.push(extra);
        assert!(crate::companies::validate_inventory(&dev).is_err());
        assert_eq!(dev_inventory(&dev).status, GateStatus::Failed);
        dev[0].active_domains = vec![1, 2];
        assert_eq!(dev_inventory(&dev).status, GateStatus::Failed);
    }
    #[test]
    fn missing_inventory_never_passes() {
        assert_eq!(inventory(&[], "v6_dev").status, GateStatus::Failed);
    }
}

/// A workbench query observation, recorded after executing the ordinary bounded
/// projection. Callers must derive `fields` from the returned projection, not a
/// privileged database view. These values alone do not authenticate a receipt.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectionObservation {
    pub binding_id: String,
    pub partition: String,
    pub cursor: String,
    pub fields: Vec<String>,
    pub result_bytes: usize,
}

/// Validate required projection names against recorded query pages. Missing
/// sessions are unmeasured; a measured session with a missing field fails.
pub fn projected_facts(
    required: &[String],
    pages: &[ProjectionObservation],
    result_limit: usize,
) -> GateResult {
    if pages.is_empty() {
        return GateResult::unmeasured("no bounded workbench projection observations");
    }
    let mut errors = Vec::new();
    let mut fields = BTreeSet::new();
    for page in pages {
        if page.binding_id.is_empty()
            || page.partition.is_empty()
            || page.result_bytes > result_limit
        {
            errors.push("invalid or oversized projection receipt".into());
        }
        fields.extend(page.fields.iter().map(String::as_str));
    }
    for field in required {
        if field.is_empty() || !fields.contains(field.as_str()) {
            errors.push(format!("required projected field missing: {field}"));
        }
    }
    GateResult::from_findings(errors)
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    #[test]
    fn missing_required_projection_fails_and_missing_session_is_unmeasured() {
        let required = vec!["status".to_string(), "effective_date".to_string()];
        assert_eq!(
            projected_facts(&required, &[], 100).status,
            GateStatus::Unmeasured
        );
        let page = ProjectionObservation {
            binding_id: "hr".into(),
            partition: "staff".into(),
            cursor: "".into(),
            fields: vec!["status".into()],
            result_bytes: 20,
        };
        assert_eq!(
            projected_facts(&required, &[page], 100).status,
            GateStatus::Failed
        );
    }
}

/// Independently collected replay observations for one ablation. This function
/// evaluates supplied evidence; it does not execute replay or authenticate it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AblationObservation {
    pub structurally_valid: bool,
    pub reference_passed: bool,
    pub domain_owned_assertions: BTreeMap<String, bool>,
    pub unrelated_positive_controls: BTreeMap<String, bool>,
}

pub fn ablation_evidence(observation: Option<&AblationObservation>) -> GateResult {
    let Some(observation) = observation else {
        return GateResult::unmeasured("no ablation replay evidence");
    };
    let mut errors = Vec::new();
    if !observation.reference_passed {
        errors.push("passing reference not established".into());
    }
    if !observation.structurally_valid {
        errors.push("ablation did not activate as a structurally valid program".into());
    }
    if observation.domain_owned_assertions.is_empty()
        || observation
            .domain_owned_assertions
            .keys()
            .any(String::is_empty)
        || observation
            .domain_owned_assertions
            .values()
            .all(|passed| *passed)
    {
        errors.push("no named domain-owned behavioral assertion failed".into());
    }
    if observation.unrelated_positive_controls.is_empty()
        || observation
            .unrelated_positive_controls
            .keys()
            .any(String::is_empty)
        || observation
            .unrelated_positive_controls
            .values()
            .any(|passed| !passed)
    {
        errors.push("unrelated positive control missing or failed".into());
    }
    GateResult::from_findings(errors)
}

#[cfg(test)]
mod ablation_evidence_tests {
    use super::*;
    #[test]
    fn requires_failure_and_surviving_unrelated_control() {
        assert_eq!(ablation_evidence(None).status, GateStatus::Unmeasured);
        let mut observation = AblationObservation {
            structurally_valid: true,
            reference_passed: true,
            domain_owned_assertions: BTreeMap::from([("revoke".into(), false)]),
            unrelated_positive_controls: BTreeMap::from([("login".into(), true)]),
        };
        assert_eq!(
            ablation_evidence(Some(&observation)).status,
            GateStatus::Passed
        );
        observation.unrelated_positive_controls.clear();
        assert_eq!(
            ablation_evidence(Some(&observation)).status,
            GateStatus::Failed
        );
    }
}
