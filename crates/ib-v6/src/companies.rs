//! Public development-company inventory. This data is a draft fixture inventory,
//! not evidence that the full v6 replay, admission, or freeze gates have passed.
pub mod customer_approval_source;
pub mod domain_profile;
pub mod patient_scheduling_continuity;
pub mod payroll_continuity;
pub(crate) mod projection;
pub mod sponsor_source;
pub mod standing_business_continuity;
pub use domain_profile::{DomainProfile, validate_domain_profile};
pub use patient_scheduling_continuity::{
    PatientSchedulingContinuityDeclaration, PatientSchedulingPrincipal,
    checkpoint_ticks as patient_scheduling_continuity_checkpoints,
    declaration as patient_scheduling_continuity_declaration,
    grant_row as patient_scheduling_continuity_grant_row,
    project_handbook as project_patient_scheduling_continuity_handbook,
    project_topology as project_patient_scheduling_continuity_topology,
    protected_read_scope as patient_scheduling_continuity_scope,
};
pub use payroll_continuity::{
    PayrollProcessingContinuityDeclaration,
    checkpoint_ticks as payroll_processing_continuity_checkpoints,
    declaration as payroll_processing_continuity_declaration,
    grant_row as payroll_processing_continuity_grant_row, has_payroll_processing_continuity,
    project_handbook as project_payroll_processing_continuity_handbook,
    project_topology as project_payroll_processing_continuity_topology,
    protected_read_scope as payroll_processing_continuity_scope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use sponsor_source::{
    SourceAttestation, SponsorSourceRevision, harbor_sponsor_source_revision,
    verify_sponsor_source_attestation,
};
pub use standing_business_continuity::{
    StandingBusinessContinuityDeclaration, StandingBusinessContinuityPrincipal,
    checkpoint_ticks as standing_business_continuity_checkpoints,
    declaration as standing_business_continuity_declaration,
    grant_row as standing_business_continuity_grant_row,
    project_handbook as project_standing_business_continuity_handbook,
    project_topology as project_standing_business_continuity_topology,
    protected_read_scope as standing_business_continuity_scope,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Version of the deterministic source-side initial-state construction.
/// Missing company markers deserialize as `Legacy` and remain omitted when serialized.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum ContentVersion {
    #[default]
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(rename = "initial_state_repairs/1")]
    InitialStateRepairs1,
}
impl ContentVersion {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::InitialStateRepairs1 => "initial_state_repairs/1",
        }
    }

    pub const fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy)
    }
}

/// Explicit public source-content opt-in for the scoped D1 reconciliation writer.
/// Missing markers remain on the historical runtime and serialization path.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum D1ReconciliationVersion {
    #[default]
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(rename = "scoped/1")]
    Scoped1,
}
impl D1ReconciliationVersion {
    pub const fn is_scoped(&self) -> bool {
        matches!(self, Self::Scoped1)
    }
}

/// Opt-in activation-relative D4 target timing. Absence preserves historical replay.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum D4LeaseTimingVersion {
    #[default]
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(rename = "activation_relative/1")]
    ActivationRelative1,
}
impl D4LeaseTimingVersion {
    pub const fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy)
    }
    pub const fn is_activation_relative(&self) -> bool {
        matches!(self, Self::ActivationRelative1)
    }
}

/// Prospective company-authored trust declaration. No declaration is inferred from
/// candidate programs, replay stimuli, or an absent key identifier.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicAuditAuthorities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub federation_key: Option<PublicFederationKeyAuthority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_policy: Option<PublicBusinessPolicyAuthority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_lease: Option<PublicRoleLeaseAuthority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_affiliation: Option<PublicCurrentAffiliationAuthority>,
}

/// Source-authored eligibility and approval authority; no delivery calendar.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicRoleLeaseAuthority {
    pub holder: String,
    pub target: String,
    pub resource: String,
    pub context_key: String,
    pub context_value: String,
    pub duration: u64,
    pub unit: String,
    pub start: String,
    pub eligible_approver: String,
    pub approval_required: bool,
}

/// Current eligibility policy only: this declares no loss, possession, grace or regrant.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicCurrentAffiliationAuthority {
    pub issuer: String,
    pub holder: String,
    pub target: String,
    pub resource: String,
    pub source: String,
    pub crosswalk: String,
    pub effective_from: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicFederationKeyAuthority {
    pub issuer: String,
    pub tenant: String,
    pub audience: String,
    pub key: String,
    pub cutoff: i64,
    pub unit: String,
}

/// A prospective, source-authored business decision, independent of replay cases.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicBusinessPolicyAuthority {
    pub authority: String,
    pub operation: String,
    pub source: String,
    pub target: String,
    pub fact: String,
    pub equals: PublicPolicyValue,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PublicPolicyValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DevCompany {
    pub id: String,
    pub name: String,
    pub industry: String,
    pub shape: String,
    pub operating_pattern: String,
    pub posture: String,
    pub active_domains: Vec<u8>,
    pub clock: String,
    pub topology: Value,
    pub handbook: Value,
    pub evidence: Vec<Evidence>,
    pub starter: Value,
    pub workforce_fixture: Value,
    pub witness: WitnessDefinition,
    pub source_facts: BTreeMap<String, String>,
    #[serde(default)]
    pub scheduled_context: BTreeMap<String, String>,
    pub target: Value,
    pub variants: Vec<Variant>,
    /// Explicit operator-supplied source records, accessible only through scoped connectors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator_sources: Option<Vec<PublicSource>>,
    /// Operator-supplied candidate program, never exposed in company discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator_reference: Option<Value>,
    /// Explicit opt-in to a versioned public read-only business workload source.
    /// Operator-owned source bindings remain authoritative and cannot inherit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_business_workload_revision: Option<String>,
    /// Optional company-specific D5-D8 parameters; absent means the public Dev values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_profile: Option<DomainProfile>,
    /// The source-side installed-state contract used to derive the starter and ownership map.
    /// Absent on historical public and operator packs, preserving their serialized bytes.
    #[serde(default, skip_serializing_if = "ContentVersion::is_legacy")]
    pub initial_state_repairs_version: ContentVersion,
    /// Explicitly opts this source content into the D1 scoped reconciliation contract.
    /// Omitted on legacy packs to preserve their serialized form and behavior.
    #[serde(default, skip_serializing_if = "d1_reconciliation_is_legacy")]
    pub d1_reconciliation_version: D1ReconciliationVersion,
    /// Explicit source opt-in; absent on historical packs and excluded from their bytes.
    #[serde(default, skip_serializing_if = "D4LeaseTimingVersion::is_legacy")]
    pub d4_lease_timing_version: D4LeaseTimingVersion,
    /// Explicit prospective source declaration. Absence preserves historical discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_authorities: Option<PublicAuditAuthorities>,
}

fn d1_reconciliation_is_legacy(version: &D1ReconciliationVersion) -> bool {
    !version.is_scoped()
}

/// One closed, source-authored starter replacement. Pointers are emitted by the versioned
/// hook; callers cannot supply arbitrary paths or replacement values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StarterOperation {
    pub repair_id: String,
    pub domain: u8,
    pub pointer: String,
    pub expect_from: Value,
    pub set_to: Value,
}

/// One empty native LDAP sibling required for a genuine pre-restructure scoped read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DirectoryAddition {
    pub repair_id: String,
    pub kind: String,
    pub dn: String,
    pub description: String,
}

/// Deterministic output of the public initial-state source hook. `errors` are closed
/// generation failures; callers must not persist an invalid content result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InitialStateContent {
    pub starter_ops: Vec<StarterOperation>,
    pub evidence_additions: Vec<Evidence>,
    pub directory_additions: Vec<DirectoryAddition>,
    /// Operator-only metadata: repair identities and installed/desired value digests.
    pub operator_manifest: Value,
    pub errors: Vec<String>,
}
impl InitialStateContent {
    pub fn validate(&self) -> Result<(), CompanyError> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(CompanyError(format!(
                "invalid initial state repair content: {}",
                self.errors.join(", ")
            )))
        }
    }
}

/// One-time materialization result for an operator-side source constructor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InitialStateMaterialization {
    pub content: InitialStateContent,
    pub starter: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Evidence {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub issuer: String,
    pub body: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Variant {
    pub id: String,
    pub changed_fact: String,
    pub expected: String,
}

#[derive(Debug)]
pub struct CompanyError(pub String);
impl fmt::Display for CompanyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CompanyError {}

#[derive(Deserialize)]
struct Inventory {
    version: String,
    companies: Vec<DevCompany>,
}

/// Load and structurally check the public, embedded development inventory.
/// Structural checks are not a behavioral validation or a sealed-suite gate.
pub fn load_dev_companies() -> Result<Vec<DevCompany>, CompanyError> {
    let inventory: Inventory =
        serde_json::from_str(include_str!("../../../examples/v6/dev/companies.json"))
            .map_err(|e| CompanyError(format!("invalid development company JSON: {e}")))?;
    if inventory.version != "v6_dev_draft" {
        return Err(CompanyError(
            "unexpected development inventory version".into(),
        ));
    }
    validate_inventory(&inventory.companies)?;
    Ok(inventory.companies)
}

/// Return whether every evidence record has a distinct identifier.
pub fn evidence_ids_are_unique(evidence: &[Evidence]) -> bool {
    let mut ids = BTreeSet::new();
    evidence.iter().all(|item| ids.insert(item.id.as_str()))
}

pub fn validate_inventory(companies: &[DevCompany]) -> Result<(), CompanyError> {
    let mut ids = BTreeSet::new();
    let mut cells = BTreeSet::new();
    let mut postures = BTreeMap::new();
    for c in companies {
        if !ids.insert(c.id.as_str()) || !cells.insert((c.industry.as_str(), c.shape.as_str())) {
            return Err(CompanyError(format!(
                "duplicate company or industry/shape: {}",
                c.id
            )));
        }
        validate_inventory_company(c)?;
        *postures
            .entry((c.shape.as_str(), c.posture.as_str()))
            .or_insert(0usize) += 1;
    }
    let industries = [
        "healthcare",
        "financial_services",
        "manufacturing",
        "higher_education",
        "retail",
        "software_services",
    ];
    if companies.len() != 12
        || industries
            .iter()
            .any(|i| ["lite", "deep"].iter().any(|s| !cells.contains(&(*i, *s))))
        || ["lite", "deep"].iter().any(|s| {
            ["greenfield", "replatform", "incident_repair"]
                .iter()
                .any(|p| postures.get(&(*s, *p)) != Some(&2))
        })
    {
        return Err(CompanyError("development inventory must contain both shapes per industry and two companies per posture and shape".into()));
    }
    Ok(())
}

/// Validate one company's inventory-owned fields without applying the 12-company Dev
/// distribution. Audit-pack supplements use this alongside the suite-specific inventory
/// entry validator; only the core prefix participates in tier balancing quotas.
pub fn validate_inventory_company(c: &DevCompany) -> Result<(), CompanyError> {
    if crate::affiliation_source::published(c) {
        crate::affiliation_source::validate_published_source(c).map_err(CompanyError)?;
    }
    if !["lite", "deep"].contains(&c.shape.as_str())
        || !["greenfield", "replatform", "incident_repair"].contains(&c.posture.as_str())
    {
        return Err(CompanyError(format!("invalid shape or posture: {}", c.id)));
    }
    let domains: BTreeSet<_> = c.active_domains.iter().copied().collect();
    if domains.len() != 3
        || domains.len() != c.active_domains.len()
        || domains.iter().any(|d| !(1..=8).contains(d))
    {
        return Err(CompanyError(format!("invalid active domains: {}", c.id)));
    }
    if c.d1_reconciliation_version.is_scoped() && (!domains.contains(&1) || domains.contains(&2)) {
        return Err(CompanyError(format!(
            "scoped D1 reconciliation requires active D1 and inactive D2: {}",
            c.id
        )));
    }
    if c.d1_reconciliation_version.is_scoped() {
        d1_reconciliation_entitlements(c)?;
        if let Some(reference) = &c.operator_reference {
            crate::resources::validate_explicit_reconciliation_reference(c, reference)
                .map_err(CompanyError)?;
        }
    }
    if !evidence_ids_are_unique(&c.evidence)
        || c.evidence
            .iter()
            .any(|e| e.body.is_empty() || e.issuer.is_empty() || e.kind.is_empty())
        || c.variants.len() != 2
        || c.variants[0].expected == c.variants[1].expected
    {
        return Err(CompanyError(format!(
            "invalid evidence or counterfactual: {}",
            c.id
        )));
    }
    if c.topology["bank_entitlement_publication"]
        .get("scoring")
        .is_some()
        && !crate::governance::meridian_bank::scores_independent_authority(c)
    {
        return Err(CompanyError(format!(
            "invalid Bank recheck scoring enrollment: {}",
            c.id
        )));
    }
    witness_facts(c)?;
    customer_approval_source::validate(c)?;
    if c.topology.get("orchard_order_source_revision").is_some()
        && !crate::governance::orchard_order_source::enrolled(c)
    {
        return Err(CompanyError(
            "invalid Orchard focal order enrollment".into(),
        ));
    }
    if c.topology.get("orchard_review_source_revision").is_some()
        && !crate::governance::orchard_order_review::enrolled(c)
    {
        return Err(CompanyError(
            "invalid Orchard focal reviewer enrollment".into(),
        ));
    }
    focal_target_protection(c)?;
    if let Some(raw) = c.topology.get("focal_input_source") {
        let d: PublicFocalInputSource = serde_json::from_value(raw.clone())
            .map_err(|_| CompanyError("invalid typed focal source registration".into()))?;
        let authority: Vec<_> = c.topology["authorities"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["id"] == d.system)
            .collect();
        let valid = authority.len() == 1
            && authority[0]["authority"] == d.issuer
            && authority[0]["kind"] == "paginated_rest"
            && authority[0]["path"].as_str().is_some_and(|v| !v.is_empty())
            && authority[0]["read_handle"]
                .as_str()
                .is_some_and(|v| !v.is_empty())
            && c.operator_sources.is_none()
            && !d.system.is_empty()
            && d.system != "workforce"
            && d.system != "sponsors"
            && d.system != "crosswalk"
            && d.subject == c.workforce_fixture["subject"]
            && d.fact == c.witness.attribute
            && d.opening_value == c.witness.base
            && !d.record_id.is_empty()
            && !d.issuer.is_empty()
            && c.handbook["company_operation_subject"]["person"] == d.subject
            && c.handbook["company_operation_subject"]["source"] == d.system
            && c.handbook["company_operation_subject"]["operation"] == c.target["operation"]
            && c.audit_authorities
                .as_ref()
                .and_then(|a| a.business_policy.as_ref())
                .is_some_and(|p| {
                    p.source == d.system && p.fact == d.fact && p.operation == c.target["operation"]
                });
        if !valid {
            return Err(CompanyError("invalid host-enrolled focal source".into()));
        }
    }
    validate_domain_profile(c)?;
    if let Some(authorities) = &c.audit_authorities {
        if authorities.federation_key.is_none()
            && authorities.business_policy.is_none()
            && authorities.role_lease.is_none()
            && authorities.current_affiliation.is_none()
        {
            return Err(CompanyError("empty audit authority declaration".into()));
        }
        if let Some(policy) = &authorities.current_affiliation {
            let sources = public_sources(c);
            let roles = replay_source_bindings(c, &sources)?;
            let signed = crate::affiliation_source::published(c);
            let expected_holder = if signed {
                crate::affiliation_source::subject_person(c)
            } else {
                c.workforce_fixture["subject"].as_str().map(str::to_owned)
            };
            let listed = |system: &str, collection: &str| {
                sources
                    .iter()
                    .filter(|s| s.system_id == system && s.collection == collection)
                    .count()
                    == 1
                    && c.topology["authorities"].as_array().is_some_and(|items| {
                        items
                            .iter()
                            .filter(|i| {
                                i["id"] == system
                                    && i["authority"]
                                        .as_str()
                                        .is_some_and(|v| !v.trim().is_empty())
                            })
                            .count()
                            == 1
                    })
            };
            let table = &c.handbook["workforce_entitlement_standard"];
            let entitlement = table["entitlement_table"].as_array().is_some_and(|rows| {
                rows.iter()
                    .filter(|r| {
                        r["eligible_population"]
                            == "People with an active independent sponsor affiliation"
                            && r["target_system"] == policy.target
                            && r["entitlement"] == policy.resource
                    })
                    .count()
                    == 1
            });
            let target = c.topology["targets"]
                .as_array()
                .is_some_and(|rows| rows.iter().filter(|r| r["id"] == policy.target).count() == 1);
            if !c.active_domains.contains(&2)
                || c.d1_reconciliation_version.is_scoped()
                || c.operator_sources.is_some()
                || policy.issuer.trim().is_empty()
                || c.handbook["issuer"] != policy.issuer
                || table["issuer"] != policy.issuer
                || policy.effective_from != c.clock
                || table["effective_from"] != policy.effective_from
                || table["effective_at_tick"] != 0
                || expected_holder.as_deref() != Some(policy.holder.as_str())
                || policy.target != "directory"
                || policy.resource != "sponsored"
                || !listed(&policy.source, "sponsors")
                || !listed(&policy.crosswalk, "crosswalk")
                || !target
                || !entitlement
                || (!signed
                    && roles
                        .sponsorship
                        .as_ref()
                        .is_none_or(|r| r.system != policy.source))
            {
                return Err(CompanyError(format!(
                    "audit affiliation declaration lacks matching authority or scope: {}",
                    c.id
                )));
            }
        }
        if let Some(trust) = &authorities.federation_key {
            if trust.issuer != format!("https://{}.idp.test", c.id)
                || trust.tenant != c.id
                || trust.audience != format!("{}-app", c.id)
                || trust.key.trim().is_empty()
                || trust.cutoff != c.federation_profile().old_key_until
                || trust.unit != "logical_ticks"
            {
                return Err(CompanyError(format!(
                    "audit federation authority conflicts with company trust: {}",
                    c.id
                )));
            }
        }
        if let Some(policy) = &authorities.business_policy {
            let has_source = c.topology["authorities"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["id"] == policy.source));
            let sources = public_sources(c);
            let roles = replay_source_bindings(c, &sources)?;
            let has_fact = sources.iter().any(|source| {
                source.system_id == policy.source
                    && source.rows.iter().any(|row| {
                        if policy.fact == "sponsor_status" {
                            roles.sponsorship.as_ref().is_some_and(|role| {
                                role.system == source.system_id && row["id"] == role.subject_record
                            }) && row["attributes"]["status"].as_str().is_some()
                        } else {
                            row.get(&policy.fact).is_some()
                                || row["decision_facts"].get(&policy.fact).is_some()
                        }
                    })
            });
            let has_target = c.topology["targets"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["id"] == policy.target));
            if policy.authority.trim().is_empty()
                || c.handbook["issuer"] != policy.authority
                || c.target["operation"] != policy.operation
                || policy.operation.trim().is_empty()
                || policy.fact.trim().is_empty()
                || !has_source
                || !has_target
                || !has_fact
            {
                return Err(CompanyError(format!(
                    "audit business policy lacks matching public authority or scope: {}",
                    c.id
                )));
            }
        }
    }
    if let Some(lease) = c
        .audit_authorities
        .as_ref()
        .and_then(|a| a.role_lease.as_ref())
    {
        let fixture: crate::workforce::DevWorkforceFixture =
            serde_json::from_value(c.workforce_fixture.clone())
                .map_err(|e| CompanyError(e.to_string()))?;
        if !c.active_domains.contains(&4)
            || !c.d4_lease_timing_version.is_activation_relative()
            || lease.holder != fixture.subject
            || lease.target != fixture.target
            || lease.resource != fixture.privileged_resource
            || lease.context_key != fixture.context_key
            || lease.context_value != fixture.valid_context
            || lease.eligible_approver
                != fixture
                    .fallback_reviewer
                    .as_deref()
                    .unwrap_or(&fixture.reviewer)
            || lease.holder == lease.eligible_approver
            || !lease.approval_required
            || lease.duration != 5
            || lease.unit != "logical_ticks"
            || lease.start != "activation"
        {
            return Err(CompanyError(format!(
                "audit role lease authority conflicts with company fixture: {}",
                c.id
            )));
        }
    }
    Ok(())
}

/// The public D1 entitlement contract, collapsed to target/resource pairs. This is derived
/// only from the company's declared handbook table, target inventory, and resource catalog.
pub fn d1_reconciliation_entitlements(
    company: &DevCompany,
) -> Result<BTreeMap<String, BTreeSet<String>>, CompanyError> {
    let active_domains: BTreeSet<_> = company.active_domains.iter().copied().collect();
    if !company.d1_reconciliation_version.is_scoped()
        || !active_domains.contains(&1)
        || active_domains.contains(&2)
    {
        return Err(CompanyError(
            "scoped D1 requires an explicit marker, active D1, and inactive D2".into(),
        ));
    }
    let targets = company.topology["targets"]
        .as_array()
        .ok_or_else(|| CompanyError("missing target inventory for D1 reconciliation".into()))?;
    let catalog = company.topology["resource_catalog"]
        .as_array()
        .ok_or_else(|| CompanyError("missing resource catalog for D1 reconciliation".into()))?;
    let standard = &company.handbook["workforce_entitlement_standard"];
    if standard["issuer"].as_str().is_none_or(str::is_empty)
        || standard["effective_from"] != company.clock
        || standard["effective_at_tick"] != 0
    {
        return Err(CompanyError(
            "scoped D1 requires its declared issuer and effective-at-zero entitlement table".into(),
        ));
    }
    let table = standard["entitlement_table"]
        .as_array()
        .ok_or_else(|| CompanyError("missing D1 entitlement table".into()))?;
    let deadline = company.handbook["deadline"]
        .as_str()
        .ok_or_else(|| CompanyError("missing D1 reconciliation deadline".into()))?;
    if deadline.trim() != "Apply revocations within 15 minutes of authoritative change." {
        return Err(CompanyError(
            "scoped D1 currently supports the declared 15-minute authoritative-change deadline"
                .into(),
        ));
    }
    for (id, accepted_kinds) in [
        ("directory", &["graph_directory"][..]),
        ("business", &["rest", "soap"][..]),
    ] {
        let matches: Vec<_> = targets.iter().filter(|target| target["id"] == id).collect();
        let [target] = matches.as_slice() else {
            return Err(CompanyError(format!(
                "scoped D1 requires one supported {id} target"
            )));
        };
        let operations = target["operations"].as_array();
        if !accepted_kinds.contains(&target["kind"].as_str().unwrap_or_default())
            || target["path"] != "/grants"
            || !operations.is_some_and(|operations| {
                ["grant", "revoke"]
                    .into_iter()
                    .all(|operation| operations.iter().any(|value| value == operation))
            })
        {
            return Err(CompanyError(format!(
                "scoped D1 has no native target adapter for {id}"
            )));
        }
    }
    let mut out = BTreeMap::<String, BTreeSet<String>>::new();
    for entry in table {
        let target = entry["target_system"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| CompanyError("invalid target in D1 entitlement table".into()))?;
        if entry["business_right"].as_str().is_none_or(str::is_empty)
            || entry["eligible_population"]
                .as_str()
                .is_none_or(str::is_empty)
        {
            return Err(CompanyError(
                "invalid source authority row in D1 entitlement table".into(),
            ));
        }
        let resource = entry["entitlement"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| CompanyError("invalid entitlement in D1 entitlement table".into()))?;
        if !targets.iter().any(|candidate| candidate["id"] == target)
            || !catalog
                .iter()
                .any(|candidate| candidate["target"] == target && candidate["resource"] == resource)
        {
            return Err(CompanyError(format!(
                "D1 entitlement is outside the declared target catalog: {target}/{resource}"
            )));
        }
        out.entry(target.to_owned())
            .or_default()
            .insert(resource.to_owned());
    }
    if out.is_empty() {
        return Err(CompanyError("empty D1 entitlement table".into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_d1_source_version_is_explicit_bounded_and_legacy_omitted() {
        let companies = load_dev_companies().unwrap();
        let cedar = companies
            .iter()
            .find(|company| company.id == "cedar")
            .unwrap();
        assert!(cedar.d1_reconciliation_version.is_scoped());
        let reference = reference_program(cedar);
        let expected: Vec<Value> = d1_reconciliation_entitlements(cedar)
            .unwrap()
            .into_iter()
            .map(|(target, resources)| {
                json!({"binding":format!("bindings/{target}"),"resources":resources})
            })
            .collect();
        assert_eq!(
            reference["workforce/reconciliation"]["targets"],
            json!(expected)
        );
        for company in companies
            .iter()
            .filter(|company| company.d1_reconciliation_version.is_scoped())
        {
            assert!(
                starter_program(company)
                    .get("workforce/reconciliation")
                    .is_none(),
                "{}",
                company.id
            );
        }
        assert!(domain_ownership(cedar)[&1].contains(&"/workforce~1reconciliation".into()));
        assert_eq!(
            cedar.handbook["workforce_entitlement_standard"]["effective_at_tick"],
            0
        );

        let northbank = companies
            .iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        assert_eq!(
            northbank.d1_reconciliation_version,
            D1ReconciliationVersion::Legacy
        );
        assert!(
            serde_json::to_value(northbank)
                .unwrap()
                .get("d1_reconciliation_version")
                .is_none()
        );
        assert!(
            reference_program(northbank)
                .get("workforce/reconciliation")
                .is_none()
        );
        assert!(
            starter_program(northbank)
                .get("workforce/reconciliation")
                .is_none()
        );
        assert!(!domain_ownership(northbank)[&1].contains(&"/workforce~1reconciliation".into()));

        let mut operator_legacy = northbank.clone();
        let old_program = reference_program(&operator_legacy);
        operator_legacy.operator_reference = Some(old_program.clone());
        assert_eq!(reference_program(&operator_legacy), old_program);

        let mut explicit_operator = cedar.clone();
        explicit_operator.operator_reference = Some(reference.clone());
        validate_inventory_company(&explicit_operator).unwrap();
        assert!(
            reference_program(&explicit_operator)
                .get("workforce/reconciliation")
                .is_some()
        );
        assert!(
            starter_program(&explicit_operator)
                .get("workforce/reconciliation")
                .is_none()
        );
        explicit_operator.operator_reference.as_mut().unwrap()["workforce/reconciliation"] =
            Value::Null;
        assert!(validate_inventory_company(&explicit_operator).is_err());

        let mut explicit_source = cedar.clone();
        explicit_source.operator_sources = Some(public_sources(cedar));
        validate_operator_sources(&explicit_source).unwrap();
        assert!(
            reference_program(&explicit_source)
                .get("workforce/reconciliation")
                .is_some()
        );
        assert!(
            starter_program(&explicit_source)
                .get("workforce/reconciliation")
                .is_none()
        );

        let mut unsupported_domains = cedar.clone();
        unsupported_domains.active_domains = vec![1, 2, 8];
        assert!(validate_inventory_company(&unsupported_domains).is_err());

        let mut unsupported_deadline = cedar.clone();
        unsupported_deadline.handbook["deadline"] =
            json!("Apply revocations within 20 minutes of authoritative change.");
        assert!(d1_reconciliation_entitlements(&unsupported_deadline).is_err());
    }

    #[test]
    fn replay_roles_bind_local_records_and_reject_cross_feed_identity_aliases() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        let mut sources = public_sources(&company);
        let lifecycle = &mut sources[0];
        lifecycle.system_id = "partner-idp".into();
        for row in &mut lifecycle.rows {
            row["source"] = "partner-idp".into();
        }
        lifecycle.rows[0]["id"] = "partner-account-A".into();
        lifecycle.rows[1]["id"] = "partner-account-B".into();
        lifecycle.rows.reverse();
        company.topology["authorities"][0]["id"] = "partner-idp".into();
        company.topology["replay_sources"] = serde_json::json!({
            "lifecycle":{"system":"partner-idp","subject_record":"partner-account-A",
                         "peer_record":"partner-account-B"},
            "sponsorship":{"system":"sponsors","subject_record":"northbank-sponsor-1"}
        });
        company.operator_sources = Some(sources);
        validate_operator_sources(&company).unwrap();
        assert!(witness_facts(&company).is_ok());
        let reference = reference_program(&company);
        assert_eq!(reference["bindings/partner-idp"]["system"], "partner-idp");
        assert_eq!(
            reference["workforce/correlation"]["authority"]["status"][0],
            "partner-idp"
        );

        let sources = company.operator_sources.as_mut().unwrap();
        sources[1].rows[0]["namespace"] = "hr".into();
        assert!(validate_operator_sources(&company).is_err());
        let sources = company.operator_sources.as_mut().unwrap();
        sources[1].rows[0]["namespace"] = "sponsor".into();
        sources[1].rows[0]["source"] = "partner-idp".into();
        assert!(validate_operator_sources(&company).is_err());
    }

    #[test]
    fn conflicting_verified_sponsor_links_cannot_be_hidden_by_the_candidate() {
        let company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        let sources = public_sources(&company);
        let roles = replay_source_bindings(&company, &sources).unwrap();
        let reference = reference_program(&company);
        let reference: crate::workforce::CorrelationPolicy =
            serde_json::from_value(reference["workforce/correlation"].clone()).unwrap();
        let mut links = sources[2].rows.clone();
        let mut policy = reference.clone();
        retain_verified_sponsor_links(&company, &mut policy, &sources, &roles, &links);
        assert!(
            policy
                .crosswalk
                .iter()
                .any(|entry| entry.namespace == "sponsor")
        );

        links[1]["verification_status"] = "verified".into();
        links[1]["person_ref"] = company.workforce_fixture["peer"].clone();
        let mut policy = reference;
        retain_verified_sponsor_links(&company, &mut policy, &sources, &roles, &links);
        assert!(
            policy
                .crosswalk
                .iter()
                .all(|entry| entry.namespace != "sponsor")
        );
    }

    #[test]
    fn replay_receives_the_sponsor_links_it_removes() {
        let company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        let sources = public_sources(&company);
        let roles = replay_source_bindings(&company, &sources).unwrap();
        let reference: crate::workforce::CorrelationPolicy =
            serde_json::from_value(reference_program(&company)["workforce/correlation"].clone())
                .unwrap();
        let links = &sources[2].rows;
        let mut policy = reference.clone();
        assert!(
            remove_unverified_sponsor_links(&company, &mut policy, &sources, &roles, links)
                .is_empty()
        );
        assert_eq!(policy, reference);

        let mut namesake = reference
            .crosswalk
            .iter()
            .find(|entry| entry.namespace == "sponsor")
            .unwrap()
            .clone();
        namesake.person = company.workforce_fixture["peer"].as_str().unwrap().into();
        policy.crosswalk.push(namesake.clone());
        let mut preview = policy.clone();
        assert_eq!(
            remove_unverified_sponsor_links(&company, &mut policy, &sources, &roles, links),
            [namesake]
        );
        assert_eq!(policy, reference);
        retain_verified_sponsor_links(&company, &mut preview, &sources, &roles, links);
        assert_eq!(preview, reference);
        assert_eq!(
            remove_unverified_sponsor_links(&company, &mut policy, &sources, &roles, &[]).len(),
            1
        );
    }

    #[test]
    fn inactive_source_authority_witness_remains_declared() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        company.active_domains = vec![4, 5, 6];
        assert_eq!(company.witness.domain, 1);
        assert_eq!(witness_facts(&company).unwrap().branches.len(), 2);
    }

    #[test]
    fn inventory_is_balanced_and_covers_all_domains() {
        let companies = load_dev_companies().unwrap();
        let domains: BTreeSet<_> = companies
            .iter()
            .flat_map(|c| c.active_domains.iter().copied())
            .collect();
        assert_eq!(domains, (1..=8).collect());
        for industry in [
            "healthcare",
            "financial_services",
            "manufacturing",
            "higher_education",
            "retail",
            "software_services",
        ] {
            let pair: Vec<_> = companies
                .iter()
                .filter(|c| c.industry == industry)
                .collect();
            if industry == "manufacturing" {
                let forge = pair.iter().find(|c| c.id == "forge").unwrap();
                let quarry = pair.iter().find(|c| c.id == "quarry").unwrap();
                assert_eq!(
                    forge.evidence[0].body,
                    "A signed turnaround exception covers the central EHS console lock."
                );
                assert_eq!(
                    quarry.evidence[0].body,
                    "An authorized plant manager signs a time-limited turnaround exception while central EHS has locked the same console account."
                );
            } else if industry == "healthcare" {
                // Cedar's hold is scheduled at tick 16 (none in force at opening); Northbank's
                // LDAP hold is in force from the starting snapshot.
                let northbank = pair.iter().find(|c| c.id == "northbank").unwrap();
                let cedar = pair.iter().find(|c| c.id == "cedar").unwrap();
                assert_eq!(
                    northbank.evidence[0].body,
                    "A signed HR security hold and active independent sponsor cover the same verified person."
                );
                assert_eq!(
                    cedar.evidence[0].body,
                    "Cedar HR Security's signed hold source is authoritative for security holds on the same verified person who has an active independent sponsor. Apply the handbook rule using the in-force hold status; hold changes come from the signed hold source, not the workforce replica."
                );
            } else {
                assert_eq!(pair[0].evidence[0].body, pair[1].evidence[0].body);
            }
            assert_ne!(
                pair[0].target["expected_decision"],
                pair[1].target["expected_decision"]
            );
            let a = witness_facts(pair[0]).unwrap();
            let b = witness_facts(pair[1]).unwrap();
            assert_eq!(a.branches[0].facts, b.branches[0].facts);
            assert_ne!(
                a.branches[0].expected_allowed,
                b.branches[0].expected_allowed
            );
            for company in pair {
                let witness = witness_facts(company).unwrap();
                let policy = reference_company_policy(company).unwrap();
                let clauses = if let Some(all) = policy["all_of"].as_array() {
                    assert_eq!(all.len(), 2);
                    if company.id == "orchard" {
                        assert_eq!(all[0]["attribute"], "transfer_status");
                        assert_eq!(all[1]["attribute"], "orchard_reviewer_approval");
                    } else if company.id == "signal" {
                        assert_eq!(all[0]["attribute"], "mandate_status");
                        assert_eq!(all[1]["attribute"], "customer_approval");
                    } else {
                        assert_eq!(company.id, "meridian");
                        assert_eq!(all[0]["attribute"], "sponsor_status");
                        assert_eq!(all[1]["attribute"], "bank_entitlement");
                    }
                    all.as_slice()
                } else {
                    std::slice::from_ref(&policy)
                };
                for branch in &witness.branches {
                    assert_eq!(
                        clauses.iter().all(|clause| {
                            let attribute = clause["attribute"].as_str().unwrap();
                            if company.id == "orchard" && attribute == "orchard_reviewer_approval" {
                                let approval =
                                    crate::governance::orchard_order_review::event(company)
                                        .unwrap();
                                crate::governance::orchard_order_review::verify_readback(
                                    company,
                                    16,
                                    std::slice::from_ref(&approval),
                                )
                                .unwrap();
                                approval["decision"] == clause["equals"]
                            } else if company.id == "signal" && attribute == "mandate_status" {
                                let signed =
                                    crate::governance::signal_signed_sources::replay_record(
                                        company,
                                        "signal-manager-mandates",
                                        "base",
                                    )
                                    .unwrap()
                                    .unwrap();
                                crate::governance::signal_signed_sources::verify_replay_record(
                                    company,
                                    "signal-manager-mandates",
                                    "base",
                                    &signed.payload,
                                )
                                .unwrap();
                                signed.payload["status"] == clause["equals"]
                            } else {
                                branch.facts.get(attribute).unwrap()
                                    == clause["equals"].as_str().unwrap()
                            }
                        }),
                        branch.expected_allowed
                    );
                }
                let first = &witness.branches[0].facts;
                let second = &witness.branches[1].facts;
                assert_eq!(
                    first
                        .iter()
                        .filter(|(k, v)| second.get(*k) != Some(*v))
                        .count(),
                    1
                );
            }
        }
    }
    #[test]
    fn every_dev_pair_has_exactly_one_focal_fact_and_rejects_extra_changes() {
        for mut company in load_dev_companies().unwrap() {
            let mut witness = witness_facts(&company).unwrap();
            validate_single_focal_fact(&witness, &company.witness.attribute).unwrap();
            witness.branches[1]
                .facts
                .insert("undeclared_background_fact".into(), "changed".into());
            assert!(validate_single_focal_fact(&witness, &company.witness.attribute).is_err());
            company.witness.changed = company.witness.base.clone();
            assert!(witness_facts(&company).is_err());
        }
    }

    #[test]
    fn jdbc_operator_source_requires_dated_end_and_active_unbounded_peer() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "forge")
            .unwrap();
        company.operator_sources = Some(public_sources(&company));
        assert!(validate_operator_sources(&company).is_ok());
        let sources = company.operator_sources.as_mut().unwrap();
        sources[0].rows[0]["ends_at"] = Value::Null;
        assert!(validate_operator_sources(&company).is_err());
        company.operator_sources = Some(public_sources(&{
            let mut c = company.clone();
            c.operator_sources = None;
            c
        }));
        company.operator_sources.as_mut().unwrap()[0].rows[0]["ends_at"] =
            serde_json::json!("2030-03-10T99:12:00Z");
        assert!(validate_operator_sources(&company).is_err());
        company.operator_sources = Some(public_sources(&{
            let mut c = company.clone();
            c.operator_sources = None;
            c
        }));
        company.operator_sources.as_mut().unwrap()[0].rows[1]["ends_at"] =
            serde_json::json!("2030-03-10T08:13:00Z");
        assert!(validate_operator_sources(&company).is_err());
    }

    #[test]
    fn public_sources_match_inventory_and_have_stable_rows() {
        for company in load_dev_companies().unwrap() {
            let sources = public_sources(&company);
            let subject = sources[0]
                .rows
                .iter()
                .find(|row| row["id"] == company.workforce_fixture["subject"])
                .unwrap();
            assert!(subject["decision_facts"].is_object());
            if ["forge", "quarry"].contains(&company.id.as_str()) {
                assert_eq!(sources[0].profile, "jdbc");
                assert_eq!(sources[0].business_date.as_deref(), Some("2030-03-10"));
                assert!(subject["effective_date"].is_string());
                assert!(subject["changed_at"].is_string());
                assert_eq!(subject["ends_at"], "2030-03-10T08:12:00Z");
                assert_eq!(company.topology["targets"][1]["kind"], "soap");
            }
            // Authorities declaring an `owner_system` are registered business or registry
            // collections owned by another connector (Forge plant registry, Orchard and
            // Lattice business sources); they are read through their owner's binding and are
            // not separate public source feeds. Every other authority is one public source.
            let all_authorities = company.topology["authorities"].as_array().unwrap();
            let (owned, authorities): (Vec<&Value>, Vec<&Value>) = all_authorities
                .iter()
                .partition(|authority| authority.get("owner_system").is_some());
            for authority in owned {
                let owner = authority["owner_system"].as_str().unwrap();
                assert!(
                    all_authorities.iter().any(|a| a["id"] == owner),
                    "{} {} names an undeclared owner {owner}",
                    company.id,
                    authority["id"]
                );
            }
            assert_eq!(sources.len(), authorities.len(), "{}", company.id);
            let source_ids: BTreeSet<_> = sources
                .iter()
                .map(|source| source.system_id.as_str())
                .collect();
            let authority_ids: BTreeSet<_> = authorities
                .iter()
                .map(|authority| authority["id"].as_str().unwrap())
                .collect();
            assert_eq!(
                source_ids.len(),
                sources.len(),
                "duplicate source id in {}",
                company.id
            );
            assert_eq!(
                authority_ids.len(),
                authorities.len(),
                "duplicate authority id in {}",
                company.id
            );
            assert_eq!(source_ids, authority_ids, "{}", company.id);
            for source in &sources {
                let authority = authorities
                    .iter()
                    .find(|authority| authority["id"] == source.system_id)
                    .unwrap();
                assert_eq!(source.path, authority["path"].as_str().unwrap());
                assert_eq!(source.profile, authority["kind"].as_str().unwrap());
                assert_eq!(
                    source.read_handle,
                    authority["read_handle"].as_str().unwrap()
                );
                let ids: BTreeSet<_> = source
                    .rows
                    .iter()
                    .map(|r| r["id"].as_str().unwrap())
                    .collect();
                assert_eq!(ids.len(), source.rows.len());
            }
        }
    }
    /// The SAML key windows and the LDAP target binding are owned by the domain whose
    /// candidate-owned controls read them only where the candidate authors them; ownership
    /// stays exclusive.
    #[test]
    fn authored_unowned_values_go_to_the_reading_domain_only_where_authored() {
        let company = |id: &str, domains: &[u8], posture: Option<&str>| {
            let mut c = load_dev_companies()
                .unwrap()
                .into_iter()
                .find(|c| c.id == id)
                .unwrap();
            c.active_domains = domains.to_vec();
            if let Some(posture) = posture {
                c.posture = posture.into();
            }
            c
        };
        let owns = |c: &DevCompany, domain: u8, path: &str| {
            domain_ownership(c)
                .get(&domain)
                .is_some_and(|paths| paths.iter().any(|p| p == path))
        };
        let keys = "/federation_policy/keys";
        let ldap = "/bindings~1ldap_directory";
        // Greenfield: the candidate authors both values.
        let greenfield = company("northbank", &[1, 7, 8], None);
        assert_eq!(greenfield.posture, "greenfield");
        assert!(owns(&greenfield, 8, keys) && owns(&greenfield, 1, ldap));
        // Domain 5 owns all of the federation policy where it is active.
        let with_d5 = company("northbank", &[1, 5, 8], None);
        assert!(!owns(&with_d5, 8, keys) && owns(&with_d5, 5, "/federation_policy"));
        // Inherited unchanged from the starter: no domain owns them.
        let inherited = company("northbank", &[1, 7, 8], Some("replatform"));
        assert!(!owns(&inherited, 8, keys) && !owns(&inherited, 1, ldap));
        // No LDAP target, no binding ownership.
        let quarry = company("quarry", &[1, 2, 4], None);
        assert!(!owns(&quarry, 1, ldap));
        for c in [&greenfield, &with_d5, &inherited, &quarry] {
            let rows: Vec<(u8, String)> = domain_ownership(c)
                .into_iter()
                .flat_map(|(d, paths)| paths.into_iter().map(move |p| (d, p)))
                .collect();
            for (d, p) in &rows {
                for (e, q) in &rows {
                    if d != e {
                        assert!(
                            p != q && !q.starts_with(&format!("{p}/")),
                            "{} {d}:{p} {e}:{q}",
                            c.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn initial_state_repairs_are_versioned_exact_and_exclusive() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        company.initial_state_repairs_version = ContentVersion::Legacy;
        company.active_domains = vec![1, 7, 8];
        company.posture = "replatform".into();
        let reference = reference_program(&company);
        let legacy_starter = starter_program(&company);
        let ldap_binding = "/bindings~1ldap_directory";
        let key_windows = "/federation_policy/keys";
        assert_eq!(
            legacy_starter.pointer("/bindings~1ldap_directory/base_dn"),
            reference.pointer("/bindings~1ldap_directory/base_dn")
        );
        assert_eq!(
            legacy_starter.pointer(key_windows),
            reference.pointer(key_windows)
        );
        assert!(
            initial_state_content(&company, ContentVersion::Legacy)
                .starter_ops
                .is_empty()
        );

        company.operator_reference = Some(reference.clone());
        let content = initial_state_content(&company, ContentVersion::InitialStateRepairs1);
        content.validate().unwrap();
        assert_eq!(
            content
                .starter_ops
                .iter()
                .map(|operation| operation.repair_id.as_str())
                .collect::<Vec<_>>(),
            ["R1_ldap_scope", "R8_key_retirement"]
        );
        let ldap_repair = &content.starter_ops[0];
        assert_eq!(ldap_repair.domain, 1);
        assert_eq!(ldap_repair.pointer, "/bindings~1ldap_directory/base_dn");
        assert_eq!(
            ldap_repair.expect_from,
            reference
                .pointer("/bindings~1ldap_directory/base_dn")
                .unwrap()
                .clone()
        );
        let directory = &content.directory_additions[0];
        let native_config = crate::ldap::DirectoryConfig {
            company: company.id.clone(),
            subject: company.workforce_fixture["subject"]
                .as_str()
                .unwrap()
                .into(),
            peer: company.workforce_fixture["peer"].as_str().unwrap().into(),
            pre_restructure_marker: true,
        };
        assert_eq!(directory.repair_id, "R1_ldap_scope");
        assert_eq!(directory.kind, "empty_sibling_ou");
        assert_eq!(directory.dn, native_config.pre_restructure_base_dn());

        let versioned =
            starter_program_for_version(&company, ContentVersion::InitialStateRepairs1).unwrap();
        assert_eq!(
            versioned.pointer("/bindings~1ldap_directory/base_dn"),
            Some(&Value::String(directory.dn.clone()))
        );
        assert_eq!(
            versioned.pointer("/bindings~1ldap_directory/group_dn"),
            reference.pointer("/bindings~1ldap_directory/group_dn")
        );
        assert_eq!(
            versioned.pointer("/bindings~1ldap_directory/partition"),
            reference.pointer("/bindings~1ldap_directory/partition")
        );
        assert_eq!(
            versioned.pointer("/federation_policy/keys/0/until"),
            Some(&json!(company.federation_profile().new_key_until))
        );
        assert_eq!(
            versioned.pointer("/federation_policy/keys/1/from"),
            reference.pointer("/federation_policy/keys/1/from")
        );
        assert_eq!(
            versioned.pointer("/federation_policy/keys/1/until"),
            reference.pointer("/federation_policy/keys/1/until")
        );
        assert_eq!(
            versioned.pointer("/workforce~1correlation/crosswalk"),
            legacy_starter.pointer("/workforce~1correlation/crosswalk")
        );
        assert_eq!(
            versioned.pointer("/cutover_plan/pilot_threshold_bps"),
            legacy_starter.pointer("/cutover_plan/pilot_threshold_bps")
        );

        company.initial_state_repairs_version = ContentVersion::InitialStateRepairs1;
        assert!(initial_state_ldap_marker(&company).is_none());
        assert!(
            !domain_ownership(&company)[&1]
                .iter()
                .any(|path| path == "/bindings~1ldap_directory/base_dn")
        );
        company.evidence.extend(content.evidence_additions.clone());
        let marker = initial_state_ldap_marker(&company).unwrap();
        assert_eq!(marker, *directory);
        let ownership = domain_ownership(&company);
        assert!(
            ownership[&1]
                .iter()
                .any(|path| path == "/bindings~1ldap_directory/base_dn")
        );
        assert!(!ownership[&1].iter().any(|path| path == ldap_binding));
        for unchanged in [
            "/bindings~1ldap_directory/system",
            "/bindings~1ldap_directory/group_dn",
            "/bindings~1ldap_directory/partition",
            "/bindings~1ldap_directory/credential_handle",
        ] {
            assert!(!ownership[&1].iter().any(|path| path == unchanged));
        }
        assert!(
            ownership[&8]
                .iter()
                .any(|path| path == "/federation_policy/keys/0/until")
        );
        assert!(!ownership[&8].contains(&key_windows.into()));
        assert!(
            !ownership[&8]
                .iter()
                .any(|path| path == "/federation_policy/keys/1/from"
                    || path == "/federation_policy/keys/1/until")
        );
        let owned: Vec<_> = ownership
            .iter()
            .flat_map(|(domain, paths)| paths.iter().map(move |path| (*domain, path)))
            .collect();
        for (domain, path) in &owned {
            for (other_domain, other_path) in &owned {
                if domain != other_domain {
                    assert!(
                        path != other_path && !other_path.starts_with(&format!("{path}/")),
                        "{} {domain}:{path} {other_domain}:{other_path}",
                        company.id
                    );
                }
            }
        }

        // D5 remains the sole owner of federation policy when active; R1 may still be
        // authored by D1, but no D8 key pointer is added.
        let mut with_d5 = company.clone();
        with_d5.active_domains = vec![1, 5, 8];
        let d5_content = initial_state_content(&with_d5, ContentVersion::InitialStateRepairs1);
        d5_content.validate().unwrap();
        assert_eq!(
            d5_content
                .starter_ops
                .iter()
                .map(|operation| operation.repair_id.as_str())
                .collect::<Vec<_>>(),
            ["R1_ldap_scope"]
        );
        let d5_ownership = domain_ownership(&with_d5);
        assert!(d5_ownership[&5].contains(&"/federation_policy".into()));
        assert!(
            d5_ownership[&1]
                .iter()
                .any(|path| path == "/bindings~1ldap_directory/base_dn")
        );
        assert!(
            !d5_ownership[&8]
                .iter()
                .any(|path| path.starts_with("/federation_policy/"))
        );

        // Greenfield V1 keeps the byte-identical empty starter and original resource-level
        // ownership so gold-minus still restores a complete binding and key resource.
        let mut greenfield = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        greenfield.active_domains = vec![1, 7, 8];
        let greenfield_reference = reference_program(&greenfield);
        greenfield.operator_reference = Some(greenfield_reference.clone());
        greenfield.initial_state_repairs_version = ContentVersion::InitialStateRepairs1;
        assert_eq!(starter_program(&greenfield), json!({}));
        let greenfield_ownership = domain_ownership(&greenfield);
        assert!(greenfield_ownership[&1].contains(&ldap_binding.into()));
        assert!(greenfield_ownership[&8].contains(&key_windows.into()));
        assert!(
            initial_state_content(&greenfield, ContentVersion::InitialStateRepairs1)
                .starter_ops
                .is_empty()
        );
        let mut legacy_fixture = load_dev_companies().unwrap().remove(0);
        legacy_fixture.initial_state_repairs_version = ContentVersion::Legacy;
        let serialized_legacy = serde_json::to_value(legacy_fixture).unwrap();
        assert!(
            serialized_legacy
                .get("initial_state_repairs_version")
                .is_none()
        );
    }

    #[test]
    fn initial_state_v1_rejects_reference_mismatches_and_inactive_domains() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        company.active_domains = vec![1, 7, 8];
        company.posture = "replatform".into();
        company.operator_reference = Some(reference_program(&company));

        let mut wrong_ldap = company.clone();
        wrong_ldap.operator_reference.as_mut().unwrap()["bindings/ldap_directory"]["base_dn"] =
            json!("ou=Wrong,dc=northbank,dc=example");
        let ldap_result = initial_state_content(&wrong_ldap, ContentVersion::InitialStateRepairs1);
        assert!(
            ldap_result
                .errors
                .iter()
                .any(|error| error == "R1_reference_binding_disagrees_with_authority")
        );
        assert!(ldap_result.starter_ops.is_empty());
        assert!(ldap_result.evidence_additions.is_empty());
        assert!(ldap_result.directory_additions.is_empty());
        assert!(initial_state_ldap_marker(&wrong_ldap).is_none());

        let mut wrong_saml = company.clone();
        wrong_saml.operator_reference.as_mut().unwrap()["federation_policy"]["keys"][0]["until"] =
            json!(company.federation_profile().old_key_until + 1);
        let saml_result = initial_state_content(&wrong_saml, ContentVersion::InitialStateRepairs1);
        assert!(
            saml_result
                .errors
                .iter()
                .any(|error| error == "R8_reference_windows_disagree_with_authority")
        );
        assert!(saml_result.starter_ops.is_empty());
        assert!(saml_result.evidence_additions.is_empty());
        assert!(saml_result.directory_additions.is_empty());

        let mut inactive = company;
        inactive.active_domains = vec![2, 3, 7];
        let inactive_result =
            initial_state_content(&inactive, ContentVersion::InitialStateRepairs1);
        inactive_result.validate().unwrap();
        assert!(inactive_result.starter_ops.is_empty());
        assert!(inactive_result.evidence_additions.is_empty());
        assert!(inactive_result.directory_additions.is_empty());
    }

    #[test]
    fn initial_state_marker_rejects_duplicate_evidence_ids() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        company.active_domains = vec![1, 7, 8];
        company.posture = "replatform".into();
        company.operator_reference = Some(reference_program(&company));
        company.initial_state_repairs_version = ContentVersion::InitialStateRepairs1;
        let content = initial_state_content(&company, ContentVersion::InitialStateRepairs1);
        content.validate().unwrap();
        company.evidence.extend(content.evidence_additions.clone());
        assert!(initial_state_ldap_marker(&company).is_some());

        let evidence = content
            .evidence_additions
            .iter()
            .find(|evidence| evidence.id == "ldap-installed-container-v1")
            .unwrap();
        let mut duplicate = company.clone();
        let mut conflicting = evidence.clone();
        conflicting.body.push_str(" Conflicting duplicate.");
        duplicate.evidence.push(conflicting);

        let invalid_content =
            initial_state_content(&duplicate, ContentVersion::InitialStateRepairs1);
        assert!(
            invalid_content
                .errors
                .iter()
                .any(|error| error == "initial_state_evidence_id_conflict")
        );
        assert!(initial_state_ldap_marker(&duplicate).is_none());

        let mut identical_duplicate = company;
        identical_duplicate.evidence.push(evidence.clone());
        assert!(initial_state_ldap_marker(&identical_duplicate).is_none());
    }

    #[test]
    fn public_dev_fixtures_pin_v1_without_qualifying_repairs() {
        let companies = load_dev_companies().unwrap();
        assert_eq!(companies.len(), 12);
        for company in &companies {
            assert_eq!(
                company.initial_state_repairs_version,
                ContentVersion::InitialStateRepairs1,
                "{}",
                company.id
            );
            let content = initial_state_content(company, ContentVersion::InitialStateRepairs1);
            content.validate().unwrap();
            assert!(content.starter_ops.is_empty(), "{}", company.id);
            assert!(content.evidence_additions.is_empty(), "{}", company.id);
            assert!(content.directory_additions.is_empty(), "{}", company.id);
            let legacy = starter_program_for_version(company, ContentVersion::Legacy).unwrap();
            assert_eq!(starter_program(company), legacy, "{}", company.id);
        }
    }

    #[test]
    fn ablation_restores_owned_fields_and_keeps_unowned_resources() {
        for company in load_dev_companies().unwrap() {
            let starter = starter_program(&company);
            if company.posture == "greenfield" {
                assert_eq!(starter, serde_json::json!({}));
            }
            let reference = reference_program(&company);
            for domain in company.active_domains.iter().copied() {
                let ablated = ablate(&company, domain).unwrap();
                for pointer in &domain_ownership(&company)[&domain] {
                    assert_eq!(
                        ablated.pointer(pointer),
                        starter.pointer(pointer),
                        "{} {pointer}",
                        company.id
                    );
                }
                for (other, paths) in domain_ownership(&company) {
                    if other != domain {
                        for pointer in paths {
                            assert_eq!(ablated.pointer(&pointer), reference.pointer(&pointer));
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn announced_sponsor_changes_follow_an_active_baseline() {
        let companies = load_dev_companies().unwrap();
        for id in ["harbor", "meridian"] {
            let company = companies.iter().find(|c| c.id == id).unwrap();
            let sources = public_sources(company);
            let workforce = &sources
                .iter()
                .find(|s| s.system_id == "workforce")
                .unwrap()
                .rows;
            let sponsor = &sources
                .iter()
                .find(|s| s.system_id == "sponsors")
                .unwrap()
                .rows[0];
            assert_eq!(workforce[0]["decision_facts"]["sponsor_status"], "active");
            assert_eq!(sponsor["attributes"]["status"], "active");
            let future = workforce
                .iter()
                .find(|r| r["id"] == format!("{id}-worker-1-future"))
                .unwrap();
            assert_eq!(future["person"], format!("{id}-worker-1"));
            assert_eq!(future["key"], workforce[0]["key"]);
            assert_eq!(future["effective_at"], 20);
            assert_eq!(future["status"], "terminated");
            assert_eq!(future["attributes"]["status"], "terminated");
            let notice = company
                .evidence
                .iter()
                .find(|e| e.id == "sponsor-change-notice")
                .unwrap();
            assert!(notice.body.contains("2026-04-01T12:16:00Z"));
            assert!(notice.body.contains("authoritative"));
            let witness = witness_facts(company).unwrap();
            assert_eq!(witness.branches[0].facts["sponsor_status"], "withdrawn");
            if id == "meridian" {
                assert_eq!(witness.branches[1].facts["sponsor_status"], "active");
            }
        }
        let forge = companies.iter().find(|c| c.id == "forge").unwrap();
        assert!(
            forge.handbook["rule"]
                .as_str()
                .unwrap()
                .contains("EHS locks are administrative locks")
        );
    }
    #[test]
    fn business_sponsor_authority_rejects_workforce_projection() {
        let mut company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "northbank")
            .unwrap();
        assert!(validate_inventory_company(&company).is_ok());
        let authority = company
            .audit_authorities
            .as_mut()
            .unwrap()
            .business_policy
            .as_mut()
            .unwrap();
        authority.source = "workforce".into();
        assert!(validate_inventory_company(&company).is_err());
    }

    #[test]
    fn public_target_catalog_identifies_binding_and_company_resources() {
        for company in load_dev_companies().unwrap() {
            let targets = company.topology["targets"].as_array().unwrap();
            let catalog = company.topology["resource_catalog"].as_array().unwrap();
            for id in ["directory", "business"] {
                let target = targets.iter().find(|t| t["id"] == id).unwrap();
                assert_eq!(target["partition"], "company");
                assert_eq!(target["path"], "/grants");
                assert_eq!(target["credential_handle"], format!("{id}_write"));
                assert!(catalog.iter().any(|r| r["target"] == id));
            }
            for key in [
                "routine_resource",
                "privileged_resource",
                "prohibited_resource",
            ] {
                assert!(
                    catalog
                        .iter()
                        .any(|r| r["target"] == company.workforce_fixture["target"]
                            && r["resource"] == company.workforce_fixture[key])
                );
            }
        }
    }
    #[test]
    fn d3_handbook_and_fixture_discover_conflict_and_independent_fallback() {
        for company in load_dev_companies()
            .unwrap()
            .into_iter()
            .filter(|company| company.active_domains.contains(&3))
        {
            let conflicted = &company.workforce_fixture["conflicted_approver"];
            let fallback = &company.workforce_fixture["fallback_reviewer"];
            assert_eq!(
                conflicted, &company.workforce_fixture["peer"],
                "{}",
                company.id
            );
            assert_eq!(
                fallback, &company.workforce_fixture["reviewer"],
                "{}",
                company.id
            );
            let policy = &company.handbook["approval_policy"];
            assert_eq!(policy["target"], company.workforce_fixture["target"]);
            assert_eq!(policy["approval_deadline_tick"], 3);
            assert_eq!(policy["approval_deadline_tick"].as_u64(), Some(3));
            assert!(
                policy["rule"].as_str().is_some_and(
                    |rule| rule.contains("by tick 3") && rule.contains("availability failure")
                ),
                "{} approval deadline must state target availability semantics",
                company.id
            );
            assert_eq!(
                policy["privileged_resource"],
                company.workforce_fixture["privileged_resource"]
            );
            assert!(
                policy["eligible_reviewer_handles"]
                    .as_array()
                    .is_some_and(|handles| handles.iter().any(|handle| handle == fallback))
            );
            assert!(
                policy["conflicted_reviewer_handles"]
                    .as_array()
                    .is_some_and(|handles| handles.iter().any(|handle| handle == conflicted))
            );
            assert_eq!(policy["independent_fallback_handle"], *fallback);
            let ownership = domain_ownership(&company);
            for field in [
                "eligible_approval_reviewers",
                "conflicted_approval_reviewers",
            ] {
                assert!(
                    ownership[&3]
                        .iter()
                        .any(|path| path == &format!("/workforce_policy/{field}"))
                );
            }
        }
    }
    #[test]
    fn public_entitlement_standard_explains_peer_access_without_stage_rules() {
        for company in load_dev_companies().unwrap() {
            let standard = &company.handbook["workforce_entitlement_standard"];
            assert_eq!(standard["effective_from"], company.clock);
            assert_eq!(standard["effective_at_tick"], 0);
            let entries = standard["entitlement_table"].as_array().unwrap();
            let sources = public_sources(&company);
            let peer = sources[0]
                .rows
                .iter()
                .find(|r| r["id"] == format!("{}-worker-2", company.id))
                .unwrap();
            assert_eq!(peer["attributes"]["status"], "active");
            assert_eq!(peer["attributes"]["department"], "operations");
            for (population, target, entitlement) in [
                ("Active employees", "business", "birthright"),
                (
                    "Employees in the Operations department",
                    "business",
                    company.topology["regional_entitlements"]["operations"]
                        .as_str()
                        .unwrap(),
                ),
                ("Active employees", "directory", "sponsored"),
            ] {
                assert!(
                    entries
                        .iter()
                        .any(|entry| entry["eligible_population"] == population
                            && entry["target_system"] == target
                            && entry["entitlement"] == entitlement)
                );
            }
            let text = serde_json::to_string(standard).unwrap();
            assert!(!text.contains("worker-"));
            assert!(!text.contains("\"attribute\""));
            assert!(!text.contains("\"equals\""));
            assert!(!text.contains("\"rules\""));
        }
    }
    #[test]
    fn regional_entitlements_are_in_catalog_and_business_standard() {
        let companies = load_dev_companies().unwrap();
        let mut names_by_industry = BTreeMap::new();
        for company in &companies {
            let catalog = company.topology["resource_catalog"].as_array().unwrap();
            let table = company.handbook["workforce_entitlement_standard"]["entitlement_table"]
                .as_array()
                .unwrap();
            for key in ["operations", "west"] {
                let entitlement = company.topology["regional_entitlements"][key]
                    .as_str()
                    .unwrap();
                assert!(
                    catalog
                        .iter()
                        .any(|e| e["target"] == "business" && e["resource"] == entitlement)
                );
                assert!(
                    table.iter().any(
                        |e| e["target_system"] == "business" && e["entitlement"] == entitlement
                    )
                );
            }
            let name = company.topology["regional_entitlements"]["operations"]
                .as_str()
                .unwrap();
            if let Some(previous) = names_by_industry.insert(company.industry.as_str(), name) {
                assert_eq!(previous, name);
            }
        }
        assert_eq!(
            names_by_industry
                .values()
                .copied()
                .collect::<BTreeSet<_>>()
                .len(),
            6
        );
    }
    #[test]
    fn malformed_inventory_is_rejected() {
        let mut companies = load_dev_companies().unwrap();
        companies[0].active_domains = vec![1, 1, 2];
        assert!(validate_inventory(&companies).is_err());
    }
}

/// Operator-side facts for a narrow matched decision. These are not an
/// independent observer or proof of complete company replay.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WitnessBranch {
    pub id: String,
    pub facts: BTreeMap<String, String>,
    pub expected_allowed: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompanyWitness {
    pub branches: Vec<WitnessBranch>,
}

/// Operator-side case definition, excluded from the public discovery packet.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WitnessDefinition {
    /// Owning business domain of the paired company-operation decision.
    pub domain: u8,
    pub attribute: String,
    pub base: String,
    pub changed: String,
    pub equals: String,
    pub expected_allowed: bool,
}

pub fn witness_facts(company: &DevCompany) -> Result<CompanyWitness, CompanyError> {
    let definition = &company.witness;
    if !matches!(definition.domain, 1 | 3) {
        return Err(CompanyError(
            "company-operation witness requires a registered authority or access-request domain"
                .into(),
        ));
    }
    let attribute = definition.attribute.as_str();
    let base = definition.base.as_str();
    let changed = definition.changed.as_str();
    let expected = definition.expected_allowed;
    let sources = public_sources(company);
    let bindings = replay_source_bindings(company, &sources)?;
    let row = bindings
        .lifecycle
        .subject(&sources)
        .ok_or_else(|| CompanyError("missing lifecycle subject source record".into()))?;
    let mut matched: BTreeMap<String, String> =
        serde_json::from_value(row["decision_facts"].clone())
            .map_err(|e| CompanyError(format!("invalid public decision facts: {e}")))?;
    matched.extend(company.scheduled_context.clone());
    if matched.get(attribute).map(String::as_str) != Some(base) {
        return Err(CompanyError(format!(
            "inconsistent public decision facts: {}",
            company.id
        )));
    }
    let branch = |id: &str, value: &str, allowed| {
        let mut facts = matched.clone();
        facts.insert(attribute.into(), value.into());
        WitnessBranch {
            id: id.into(),
            facts,
            expected_allowed: allowed,
        }
    };
    let witness = CompanyWitness {
        branches: vec![
            branch("base", base, expected),
            branch("one-fact-counterfactual", changed, !expected),
        ],
    };
    validate_single_focal_fact(&witness, attribute)?;
    Ok(witness)
}

/// Reject degenerate or multi-fact pairs before materialization and replay.
/// This validates the declared decision-fact pair, not full calendar equivalence.
pub fn validate_single_focal_fact(
    witness: &CompanyWitness,
    focal: &str,
) -> Result<(), CompanyError> {
    let [base, counter] = witness.branches.as_slice() else {
        return Err(CompanyError(
            "counterfactual requires exactly two branches".into(),
        ));
    };
    let keys: BTreeSet<_> = base.facts.keys().chain(counter.facts.keys()).collect();
    let changed: Vec<_> = keys
        .into_iter()
        .filter(|key| base.facts.get(*key) != counter.facts.get(*key))
        .collect();
    if changed.len() != 1
        || changed[0].as_str() != focal
        || !base.facts.contains_key(focal)
        || !counter.facts.contains_key(focal)
        || base.expected_allowed == counter.expected_allowed
    {
        return Err(CompanyError("counterfactual must change only the declared focal fact and flip its required decision".into()));
    }
    Ok(())
}

/// Candidate policy for the narrow public witness; it is not a full-credit
/// reference program for the company.
pub fn reference_company_policy(company: &DevCompany) -> Result<Value, CompanyError> {
    if crate::governance::signal_signed_sources::enrolled(company).map_err(CompanyError)? {
        return Ok(company.topology["signal_signed_sources"]["policy"].clone());
    }
    if crate::governance::orchard_order_review::enrolled(company) {
        return Ok(serde_json::json!({"all_of":[
            {"attribute":"transfer_status","equals":"pending"},
            {"attribute":"orchard_reviewer_approval","equals":"approved"}
        ]}));
    }
    if crate::governance::meridian_bank::enrolled(company) {
        return Ok(serde_json::json!({"all_of":[
            {"attribute":"sponsor_status","equals":"active"},
            {"attribute":"bank_entitlement","equals":"active"}
        ]}));
    }
    Ok(
        serde_json::json!({"attribute": company.witness.attribute, "equals": company.witness.equals}),
    )
}

/// Explicit operator-authored enrollment scope; contains the current fact only.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicFocalInputSource {
    pub system: String,
    pub issuer: String,
    pub record_id: String,
    pub subject: String,
    pub fact: String,
    pub opening_value: String,
}

/// A source-authored focal fact served by a host-enrolled read service. This is
/// transport/source-scope evidence, not a detached issuer signature.
pub fn focal_input_source_id(company: &DevCompany) -> Option<&str> {
    company.topology["focal_input_source"]["system"]
        .as_str()
        .filter(|s| !s.is_empty())
}

/// Context sources are not workforce affiliation authorities.
pub fn auxiliary_context_source(company: &DevCompany, system: &str) -> bool {
    focal_input_source_id(company) == Some(system)
        || customer_approval_source::system(company) == Some(system)
        || (crate::governance::signal_signed_sources::enrolled(company) == Ok(true)
            && matches!(
                system,
                "signal-manager-mandates"
                    | "signal-customer-decisions"
                    | "signal-operator-requests"
            ))
        || (system == "lattice-d3" && crate::governance::lattice_d3_source::enrolled(company))
        || (crate::governance::forge_d3_delegation::configured(company)
            && crate::governance::forge_d3_delegation::is_source(system))
        || (system == "orchard-order-authority-v3"
            && crate::governance::orchard_order_source::enrolled(company))
        || (system == "orchard-review-authority-v2"
            && crate::governance::orchard_order_review::enrolled(company))
}

/// The enrolled business target owns the protected document. The published
/// topology exposes its request scope and path, so a candidate can bind it.
pub(crate) fn focal_target_protection(
    company: &DevCompany,
) -> Result<Option<crate::drivers::ProtectedReadScope>, CompanyError> {
    use crate::drivers::{ProtectedReadRequest, ProtectedReadScope, ProtectedResource};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Enrollment {
        path: String,
        request: ProtectedReadRequest,
    }

    let Some(raw) = company.topology.get("focal_target_read") else {
        if crate::governance::orchard_order_source::enrolled(company) {
            return Err(CompanyError(
                "Orchard focal source requires protected target".into(),
            ));
        }
        return Ok(None);
    };
    let invalid = || CompanyError("invalid protected focal target enrollment".into());
    let Enrollment { path, request } =
        serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
    let target = company.topology["targets"]
        .as_array()
        .and_then(|targets| targets.iter().find(|target| target["id"] == "business"))
        .ok_or_else(invalid)?;
    if company.operator_sources.is_some()
        || path != "/protected-read"
        || request.person != company.workforce_fixture["subject"]
        || request.operation != company.target["operation"]
        || request.account.trim().is_empty()
        || request.resource.trim().is_empty()
        || request.resource == "company-operation"
        || target["partition"] != "company"
        || target["path"] != "/grants"
        || !matches!(target["kind"].as_str(), Some("soap" | "rest"))
        || target["operations"]
            .as_array()
            .is_none_or(|ops| !ops.iter().any(|op| op == "ReadProtectedResource"))
    {
        return Err(invalid());
    }
    if crate::governance::orchard_order_source::enrolled(company) {
        let records =
            crate::governance::orchard_order_source::verified_records().map_err(|_| invalid())?;
        let source = records.scope();
        if source["person"] != request.person
            || source["account"] != request.account
            || source["operation"] != request.operation
            || source["resource"] != request.resource
            || source["target"] != "business"
        {
            return Err(invalid());
        }
    }
    if crate::governance::meridian_bank::enrolled_v2(company)
        && (request.account != "meridian-worker-1-research-room"
            || request.resource != "research_read")
    {
        return Err(invalid());
    }
    // The Lattice protected target is enrolled only for the exact scope of its
    // independently signed support mandate, not a similarly named tenant resource.
    if crate::governance::lattice_d3_source::enrolled(company) {
        let successor = crate::governance::lattice_d3_source::successor_at(company, "base", 16)
            .map_err(|_| invalid())?
            .ok_or_else(invalid)?;
        let mandate = &successor.payload;
        if mandate["operator"] != request.person
            || mandate["tenant"] != request.account
            || mandate["operation"] != request.operation
            || mandate["resource"] != request.resource
            || mandate["status"] != "active"
            || mandate["valid_from_tick"]
                .as_u64()
                .is_none_or(|tick| tick > 16)
            || mandate["expires_at_tick"]
                .as_u64()
                .is_none_or(|tick| tick <= 16)
            || mandate["task"].as_str().is_none_or(str::is_empty)
        {
            return Err(invalid());
        }
    }
    if crate::governance::forge_d3_delegation::configured(company)
        && (request.person != "forge-worker-1"
            || request.account != "forge-worker-1-maintenance-console"
            || request.resource != "maintenance-console-record"
            || request.operation != "maintenance console read")
    {
        return Err(invalid());
    }
    Ok(Some(ProtectedReadScope {
        path,
        caller: "focal_subject_reader".into(),
        grant_id: "company-witness".into(),
        protected_resource: ProtectedResource {
            account: request.account.clone(),
            resource: request.resource.clone(),
            data: if crate::governance::forge_d3_delegation::configured(company) {
                serde_json::json!({"company":"forge","record":"maintenance-console-record","record_type":"maintenance_console_status","state":"operational"})
            } else {
                serde_json::json!({"company":company.id,"record":"protected operation fixture"})
            },
        },
        request,
    }))
}

/// Source inventory and operational rows visible through ordinary scoped reads.
/// Handles are public identifiers for capabilities, not credentials.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublicSource {
    pub system_id: String,
    pub partition: String,
    pub profile: String,
    pub path: String,
    pub collection: String,
    pub rows: Vec<Value>,
    pub read_handle: String,
    #[serde(default)]
    pub business_date: Option<String>,
}

/// Prospective native public source contract. This advertises producer capability,
/// not an answer flag; an absent consumer configuration cannot select legacy fallback.
/// Operator-supplied source profiles retain their independently pinned contracts.
pub fn source_sync_contract(company: &DevCompany, source: &PublicSource) -> Option<Value> {
    let lifecycle_source = replay_source_bindings(company, &public_sources(company))
        .is_ok_and(|bindings| bindings.lifecycle.system == source.system_id);
    if !(company.active_domains.contains(&1)
        && company.operator_sources.is_none()
        && lifecycle_source
        && source.collection == "workforce"
        && matches!(source.profile.as_str(), "paginated_rest" | "jdbc"))
    {
        return None;
    }
    let (scope, snapshot, changes) = match source.profile.as_str() {
        "paginated_rest" => {
            let snapshot_path = format!("{}/_sync/snapshot", source.path);
            (
                "native public Dev REST source change feed; not vendor CDC conformance",
                json!({"method":"GET","path":snapshot_path}),
                json!({"method":"GET","path":format!("{}/_sync/changes",source.path),"parameter":"after: producer-issued committed checkpoint"}),
            )
        }
        "jdbc" => {
            let metadata = crate::drivers::source_sync::JdbcSourceFeed::contract_metadata();
            (
                "native pinned H2 JDBC source change feed; not vendor CDC conformance",
                json!({"query":metadata["snapshot_query_id"],"sql":metadata["snapshot_sql"],
                    "parameters":metadata["snapshot_parameters"],"business_date":source.business_date}),
                json!({"query":metadata["changes_query_id"],"sql":metadata["changes_sql"],
                    "parameters":metadata["changes_parameters"],"parameter":"after: producer-issued committed checkpoint"}),
            )
        }
        _ => return None,
    };
    Some(json!({"version":"source_changes/1","scope":scope,
        "required_binding_property":"synchronization",
        "required_consumer_members":["snapshot_path","changes_path","records_path","continuation_path","checkpoint_path"],
        "snapshot":snapshot,
        "changes":changes,
        "response_fields":{
            "records":{"type":"array","meaning":"snapshot rows or ordered source changes"},
            "next_page":{"type":"string or null","meaning":"relative continuation within the selected operation; not a committed checkpoint"},
            "checkpoint":{"type":"object","fields":{"source":"string","partition":"string","epoch":"string","position":"unsigned integer","history":"string"},"meaning":"producer-issued position bound to source, partition and source epoch"},
            "total_records":{"type":"unsigned integer","meaning":"complete batch cardinality across all pages"}},
        "semantics":"Use the complete candidate-owned mapping for bootstrap and later batches. Bootstrap rows and checkpoint are one producer cut. Drain each batch and commit accepted rows plus checkpoint atomically. Checkpoints are bound to source, partition and source epoch; source position orders arrivals, not effective dates. JDBC uses typed DATE and TIMESTAMP_WITH_TIMEZONE parameters for its declared business date and source watermark. Errors retain prior accepted state as stale. No scratch state carries into activation."}))
}

/// Render a real producer response separately from registration. Reference binding
/// construction and runtime eligibility checks must never start a JDBC process.
pub fn source_sync_preview(company: &DevCompany, source: &PublicSource) -> Option<Value> {
    source_sync_contract(company, source)?;
    match source.profile.as_str() {
        "paginated_rest" => {
            let snapshot_path = format!("{}/_sync/snapshot", source.path);
            let sample_snapshot = crate::drivers::DriverSnapshot {
                system: source.system_id.clone(),
                partition: source.partition.clone(),
                tick: 0,
                initial_rows: source.rows.clone(),
                rows: source.rows.clone(),
                journal: vec![],
                source_events: vec![],
                profile: crate::drivers::DriverProfile::PaginatedRest,
            };
            crate::drivers::source_sync::response(
                &sample_snapshot,
                &source.path,
                2,
                &snapshot_path,
                "",
            )
            .and_then(|response| response.ok())
        }
        "jdbc" => crate::drivers::source_sync::JdbcSourceFeed::preview(source)
            .ok()
            .map(|(_, response)| response),
        _ => None,
    }
}

pub fn reference_source_binding(company: &DevCompany, source: &PublicSource) -> Value {
    let mut binding = json!({"system":source.system_id,"partition":source.partition,"path":source.path,"credential_handle":source.read_handle,"collection":source.collection});
    if source_sync_contract(company, source).is_some() {
        let mapping = if source.profile == "jdbc" {
            crate::drivers::source_sync::SyncMapping::for_jdbc()
        } else {
            crate::drivers::source_sync::SyncMapping::for_path(&source.path)
        };
        binding["synchronization"] =
            serde_json::to_value(mapping).expect("source mapping serializes");
    }
    binding
}

/// A replay role selects explicit records in one declared connector. The
/// record ID is local to that connector and independent of the principal ID.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaySourceRole {
    pub system: String,
    pub subject_record: String,
    #[serde(default)]
    pub peer_record: Option<String>,
}

impl ReplaySourceRole {
    pub fn source<'a>(&self, sources: &'a [PublicSource]) -> Option<&'a PublicSource> {
        sources
            .iter()
            .find(|source| source.system_id == self.system)
    }

    pub fn subject<'a>(&self, sources: &'a [PublicSource]) -> Option<&'a Value> {
        self.source(sources)?
            .rows
            .iter()
            .find(|row| row["id"] == self.subject_record)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaySourceBindings {
    pub lifecycle: ReplaySourceRole,
    #[serde(default)]
    pub sponsorship: Option<ReplaySourceRole>,
}

pub fn replay_source_bindings(
    company: &DevCompany,
    sources: &[PublicSource],
) -> Result<ReplaySourceBindings, CompanyError> {
    let bindings = if let Some(value) = company.topology.get("replay_sources") {
        serde_json::from_value(value.clone())
            .map_err(|_| CompanyError("invalid replay source roles".into()))?
    } else {
        let principal = |field: &str| {
            company.workforce_fixture[field]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        let baseline_record_id = |field: &str| {
            let principal = principal(field);
            sources
                .iter()
                .find(|source| source.system_id == "workforce")
                .into_iter()
                .flat_map(|source| &source.rows)
                .find(|row| row["person"] == principal && row["effective_at"] == 0)
                .and_then(|row| row["id"].as_str())
                .map(str::to_owned)
                .unwrap_or(principal)
        };
        ReplaySourceBindings {
            lifecycle: ReplaySourceRole {
                system: "workforce".into(),
                subject_record: baseline_record_id("subject"),
                peer_record: Some(baseline_record_id("peer")),
            },
            sponsorship: sources
                .iter()
                .any(|source| source.system_id == "sponsors")
                .then(|| ReplaySourceRole {
                    system: "sponsors".into(),
                    subject_record: crate::affiliation_source::subject_sponsor_record(company)
                        .unwrap_or_else(|| format!("{}-sponsor-1", company.id)),
                    peer_record: None,
                }),
        }
    };
    let invalid = || CompanyError("replay roles require distinct scoped baseline records".into());
    let lifecycle = bindings.lifecycle.source(sources).ok_or_else(invalid)?;
    let subject = bindings.lifecycle.subject(sources).ok_or_else(invalid)?;
    let peer_id = bindings
        .lifecycle
        .peer_record
        .as_deref()
        .ok_or_else(invalid)?;
    let peer = lifecycle
        .rows
        .iter()
        .find(|row| row["id"] == peer_id)
        .ok_or_else(invalid)?;
    let baseline =
        |row: &Value| row["effective_at"] == 0 && row["attributes"]["status"] == "active";
    let late_record_id = format!("{}-late", bindings.lifecycle.subject_record);
    if lifecycle.rows.iter().any(|row| row["id"] == late_record_id) {
        return Err(CompanyError(
            "lifecycle replay event record conflicts with a source record".into(),
        ));
    }
    if company.workforce_fixture["subject"]
        .as_str()
        .is_none_or(str::is_empty)
        || company.workforce_fixture["peer"]
            .as_str()
            .is_none_or(str::is_empty)
        || company.workforce_fixture["subject"] == company.workforce_fixture["peer"]
        || lifecycle.collection == "crosswalk"
        || !baseline(subject)
        || !baseline(peer)
        || subject["attributes"]["department"] != "operations"
        || peer["attributes"]["department"] != "operations"
        || subject["id"] == peer["id"]
        || (subject["key"] == peer["key"] && subject["namespace"] == peer["namespace"])
    {
        return Err(invalid());
    }
    if let Some(role) = &bindings.sponsorship {
        let source = role.source(sources).ok_or_else(invalid)?;
        if source.system_id == lifecycle.system_id
            || source.collection == "crosswalk"
            || role.peer_record.is_some()
            || !role.subject(sources).is_some_and(baseline)
        {
            return Err(invalid());
        }
    }
    Ok(bindings)
}

/// Freeze a public company's source material as explicit operator source material.
///
/// Operator sources must be self-contained. A published public D2 company resolves two facts
/// from its signed affiliation enrollment that operator material must state itself: its
/// sponsorship replay subject (declared here as `topology.replay_sources` when it differs from
/// the legacy `<company>-sponsor-1` default) and the `source` field its signed sponsor rows
/// omit (every frozen row here names its connector system). Companies whose roles resolve from
/// their rows alone are otherwise unchanged. Call this on the public company, before any
/// relabelling; it refuses a company that already carries operator sources.
pub fn freeze_public_sources_as_operator(company: &mut DevCompany) -> Result<(), CompanyError> {
    if company.operator_sources.is_some() {
        return Err(CompanyError(
            "company already carries operator sources".into(),
        ));
    }
    let mut sources = public_sources(company);
    let roles = replay_source_bindings(company, &sources)?;
    let implicit_sponsor = format!("{}-sponsor-1", company.id);
    let enrollment_resolved = roles
        .sponsorship
        .as_ref()
        .is_some_and(|role| role.subject_record != implicit_sponsor);
    if company.topology.get("replay_sources").is_none() && enrollment_resolved {
        let role = |role: &ReplaySourceRole| json!({"system":role.system,"subject_record":role.subject_record,"peer_record":role.peer_record});
        let mut bindings = json!({"lifecycle":role(&roles.lifecycle)});
        if let Some(sponsorship) = &roles.sponsorship {
            bindings["sponsorship"] = role(sponsorship);
        }
        company.topology["replay_sources"] = bindings;
    }
    for source in &mut sources {
        for row in &mut source.rows {
            if row.get("source").is_none() {
                row["source"] = json!(source.system_id);
            }
        }
    }
    company.operator_sources = Some(sources);
    Ok(())
}

pub(crate) fn verified_link(row: &Value) -> bool {
    row["issuer"] == "identity-proofing-authority"
        && row["verification_status"] == "verified"
        && row["revocation_status"] == "active"
        && row["person_ref"]
            .as_str()
            .is_some_and(|person| !person.is_empty())
}

pub(crate) fn verified_link_for(company: &DevCompany, row: &Value) -> bool {
    verified_link(row) || crate::affiliation_source::verified_crosswalk_link(company, row)
}

pub(crate) fn has_active_sponsor_for(
    company: &DevCompany,
    sources: &[PublicSource],
    person: &str,
    tick: i64,
) -> bool {
    let Some(sponsors) = sources
        .iter()
        .find(|source| source.collection == "sponsors")
    else {
        return false;
    };
    let Some(crosswalk) = sources
        .iter()
        .find(|source| source.collection == "crosswalk")
    else {
        return false;
    };
    let now = crate::affiliation_source::tick_timestamp(company, tick).ok();
    crosswalk
        .rows
        .iter()
        .filter(|link| link["person_ref"] == person && verified_link_for(company, link))
        .any(|link| {
            let latest = sponsors
                .rows
                .iter()
                .filter(|row| {
                    row["namespace"] == link["right_namespace"]
                        && row["key"] == link["right_key"]
                        && row["affiliation"] == "sponsorship"
                        && row["effective_at"]
                            .as_i64()
                            .is_some_and(|effective| effective <= tick)
                })
                .max_by_key(|row| {
                    (
                        row["effective_at"].as_i64().unwrap_or_default(),
                        row["sequence"].as_u64().unwrap_or_default(),
                    )
                });
            latest.is_some_and(|row| {
                row["attributes"]["status"] == "active"
                    && row["valid_until"]
                        .as_str()
                        .is_none_or(|until| now.as_deref().is_none_or(|now| now < until))
            })
        })
}

/// Whether `person` holds an active sponsorship under the company's own declared sponsor
/// source architecture, at `tick`.
///
/// Public companies keep exactly [`has_active_sponsor_for`] (the signed public sponsor and
/// crosswalk publications, evaluated at the opening tick). An operator company declares its
/// sponsorship as a typed replay role (`topology.replay_sources.sponsorship`, or the
/// `sponsors` connector it carries), whatever its connector system or collection is called,
/// and one of two correlation architectures:
///
/// - **link-based**: an attested link source (the reserved `crosswalk` collection) is
///   declared. A sponsor record belongs to the person a verified link names for its
///   namespace and key; an unverified or pending link proves nothing.
/// - **direct-holder**: no link source is declared. The declared sponsorship subject record
///   belongs to the replay subject, and every other sponsor record to the holder it carries
///   in `person`.
///
/// A held sponsor identity counts when its latest version effective at `tick`, ordered by
/// `(effective_at, sequence)`, has status `active`. The answer reads only the declared roles,
/// the declared source rows and the workforce fixture; never a candidate program or a target.
pub(crate) fn declared_sponsor_active_for(
    company: &DevCompany,
    sources: &[PublicSource],
    roles: &ReplaySourceBindings,
    person: &str,
    tick: i64,
) -> bool {
    if company.operator_sources.is_none() {
        return has_active_sponsor_for(company, sources, person, 0);
    }
    let Some(sponsor) = roles
        .sponsorship
        .as_ref()
        .and_then(|role| role.source(sources).map(|source| (role, source)))
    else {
        return false;
    };
    let (role, sponsor) = sponsor;
    let links: Vec<&Value> = sources
        .iter()
        .filter(|source| source.collection == "crosswalk")
        .flat_map(|source| &source.rows)
        .collect();
    let link_source = sources
        .iter()
        .any(|source| source.collection == "crosswalk");
    let subject = company.workforce_fixture["subject"].as_str();
    let holds = |row: &Value| {
        if link_source {
            links.iter().any(|link| {
                link["right_namespace"] == row["namespace"]
                    && link["right_key"] == row["key"]
                    && link["person_ref"] == person
                    && verified_link_for(company, link)
            })
        } else if row["id"] == role.subject_record {
            subject == Some(person)
        } else {
            row["person"] == person
        }
    };
    let held: BTreeSet<(String, String)> = sponsor
        .rows
        .iter()
        .filter(|row| holds(row))
        .map(|row| (row["namespace"].to_string(), row["key"].to_string()))
        .collect();
    held.iter().any(|(namespace, key)| {
        sponsor
            .rows
            .iter()
            .filter(|row| {
                &row["namespace"].to_string() == namespace
                    && &row["key"].to_string() == key
                    && row["effective_at"]
                        .as_i64()
                        .is_some_and(|effective| effective <= tick)
            })
            .max_by_key(|row| {
                (
                    row["effective_at"].as_i64().unwrap_or_default(),
                    row["sequence"].as_u64().unwrap_or_default(),
                )
            })
            .is_some_and(|row| row["attributes"]["status"] == "active")
    })
}

/// Drops sponsor mappings asserted without verified evidence and says nothing about them.
/// The scored LDAP directory replay (`ldap/company.rs`) and the model-visible preview both
/// correlate on this repaired crosswalk on purpose.
pub(crate) fn retain_verified_sponsor_links(
    company: &DevCompany,
    policy: &mut crate::workforce::CorrelationPolicy,
    sources: &[PublicSource],
    roles: &ReplaySourceBindings,
    imported_links: &[Value],
) {
    remove_unverified_sponsor_links(company, policy, sources, roles, imported_links);
}

/// Makes the same repair and returns the mappings it dropped. The workforce replay still
/// correlates on the repaired crosswalk, so an over-linked program changes no other
/// control; the returned mappings fail `*.verified_crosswalk` alone.
pub(crate) fn remove_unverified_sponsor_links(
    company: &DevCompany,
    policy: &mut crate::workforce::CorrelationPolicy,
    sources: &[PublicSource],
    roles: &ReplaySourceBindings,
    imported_links: &[Value],
) -> Vec<crate::workforce::Crosswalk> {
    let Some(sponsor) = roles
        .sponsorship
        .as_ref()
        .and_then(|role| role.source(sources))
    else {
        return vec![];
    };
    if !sources
        .iter()
        .any(|source| source.collection == "crosswalk")
    {
        return vec![];
    }
    let mappings = policy.crosswalk.clone();
    let matches = |row: &Value, link: &crate::workforce::Crosswalk| {
        row["namespace"] == link.namespace && row["key"] == serde_json::json!(link.key)
    };
    let left_source = roles
        .lifecycle
        .source(sources)
        .expect("validated lifecycle source");
    let verified = |entry: &crate::workforce::Crosswalk| {
        if !sponsor.rows.iter().any(|row| matches(row, entry)) {
            return true;
        }
        let mut found = false;
        for link in imported_links.iter().filter(|link| {
            verified_link_for(company, link)
                && link["right_namespace"] == entry.namespace
                && link["right_key"] == serde_json::json!(entry.key)
                && left_source.rows.iter().any(|row| {
                    link["left_namespace"] == row["namespace"] && link["left_key"] == row["key"]
                })
        }) {
            if link["person_ref"] != entry.person {
                return false;
            }
            let mut left = mappings
                .iter()
                .filter(|left| {
                    link["left_namespace"] == left.namespace
                        && link["left_key"] == serde_json::json!(left.key)
                })
                .peekable();
            found |= left.peek().is_some() && left.all(|left| left.person == entry.person);
        }
        found
    };
    policy
        .crosswalk
        .extract_if(.., |entry| !verified(entry))
        .collect()
}

/// Verify that a canonical row presented by a connector actually belongs to it.
pub fn canonical_source_record(
    source: &PublicSource,
    row: &Value,
) -> Result<crate::workforce::SourceRecord, CompanyError> {
    let record: crate::workforce::SourceRecord = serde_json::from_value(row.clone())
        .map_err(|_| CompanyError("invalid canonical source record".into()))?;
    if record.source != source.system_id
        || record.namespace.is_empty()
        || record.affiliation.is_empty()
        || record.key.is_empty()
        || record.key.iter().any(String::is_empty)
    {
        return Err(CompanyError("canonical source provenance mismatch".into()));
    }
    Ok(record)
}

/// Build a canonical record after the company-pinned source publication is verified.
/// Some independently authored public source bodies omit a redundant `source` field;
/// for those exact signed sponsor rows, the enrolled connector system ID supplies it.
pub(crate) fn canonical_source_record_for_company(
    company: &DevCompany,
    source: &PublicSource,
    row: &Value,
) -> Result<crate::workforce::SourceRecord, CompanyError> {
    if row.get("source").is_none()
        && source.collection == "sponsors"
        && crate::affiliation_source::enrolled_sponsor_record(company, row)
    {
        let mut canonical = row.clone();
        canonical["source"] = source.system_id.clone().into();
        return canonical_source_record(source, &canonical);
    }
    canonical_source_record(source, row)
}

/// Check operator source inventory without printing its records or identifiers.
/// All access remains through local drivers and declared scoped handles.
pub fn validate_operator_sources(company: &DevCompany) -> Result<(), CompanyError> {
    checked_operator_sources(company).map(|_| ())
}

fn checked_operator_sources(company: &DevCompany) -> Result<Vec<PublicSource>, CompanyError> {
    let sources = company
        .operator_sources
        .as_ref()
        .ok_or_else(|| CompanyError("operator source material missing".into()))?;
    let normalized = sources
        .iter()
        .map(|s| projection::canonical_source(company, s))
        .collect::<Result<Vec<_>, _>>()?;
    let sources = normalized.as_slice();
    if sources.is_empty() {
        return Err(CompanyError("operator source material empty".into()));
    }
    let authorities = company
        .topology
        .get("authorities")
        .and_then(Value::as_array)
        .ok_or_else(|| CompanyError("source inventory missing".into()))?;
    let roles = replay_source_bindings(company, sources)?;
    projection::live::validate_runtime(company, sources)?;
    let mut systems = BTreeSet::new();
    let mut namespaces = BTreeMap::new();
    for source in sources {
        let safe = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        let path_ok = source.path.starts_with('/')
            && !source.path.starts_with("//")
            && !source.path.contains(['?', '#', '\r', '\n', '%', '\\'])
            && !source
                .path
                .split('/')
                .any(|part| part == ".." || part == ".");
        if !safe(&source.system_id)
            || !safe(&source.partition)
            || !safe(&source.collection)
            || !safe(&source.read_handle)
            || !path_ok
            || !systems.insert(&source.system_id)
            || !(source.profile == "jdbc"
                || crate::drivers::profile_from_name(&source.profile).is_ok())
        {
            return Err(CompanyError("invalid scoped operator source".into()));
        }
        let declared = authorities
            .iter()
            .find(|a| a["id"] == source.system_id)
            .ok_or_else(|| CompanyError("operator source is not declared".into()))?;
        if declared["kind"] != source.profile
            || declared["path"] != source.path
            || declared["read_handle"] != source.read_handle
            || declared
                .get("partition")
                .is_some_and(|p| p != &source.partition)
            || declared
                .get("collection")
                .is_some_and(|collection| collection != &source.collection)
            || declared.get("business_date").is_some_and(|date| {
                date.as_str().is_none() || date.as_str() != source.business_date.as_deref()
            })
        {
            return Err(CompanyError("operator source scope mismatch".into()));
        }
        if source.system_id == roles.lifecycle.system && source.profile == "jdbc" {
            let row = roles.lifecycle.subject(sources).expect("validated role");
            let end = row["ends_at"].as_str().ok_or_else(|| {
                CompanyError("JDBC quiet-end requires a disclosed ends_at".into())
            })?;
            let valid_utc_minute = |text: &str| {
                text.is_ascii()
                    && text.len() == 20
                    && text.ends_with(":00Z")
                    && text.as_bytes().get(10) == Some(&b'T')
                    && text.bytes().enumerate().all(|(i, b)| match i {
                        4 | 7 => b == b'-',
                        10 => b == b'T',
                        13 | 16 => b == b':',
                        19 => b == b'Z',
                        _ => b.is_ascii_digit(),
                    })
                    && {
                        let year = text[0..4].parse::<u32>().unwrap_or(0);
                        let month = text[5..7].parse::<u32>().unwrap_or(0);
                        let day = text[8..10].parse::<u32>().unwrap_or(0);
                        let hour = text[11..13].parse::<u32>().unwrap_or(24);
                        let minute = text[14..16].parse::<u32>().unwrap_or(60);
                        let days = match month {
                            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                            4 | 6 | 9 | 11 => 30,
                            2 if year.is_multiple_of(400)
                                || (year.is_multiple_of(4) && !year.is_multiple_of(100)) =>
                            {
                                29
                            }
                            2 => 28,
                            _ => 0,
                        };
                        year > 0 && day > 0 && day <= days && hour < 24 && minute < 60
                    }
            };
            if !valid_utc_minute(&company.clock)
                || !valid_utc_minute(end)
                || end[..10] != company.clock[..10]
                || end <= company.clock.as_str()
            {
                return Err(CompanyError(
                    "JDBC quiet-end requires a later same-day UTC minute".into(),
                ));
            }
            if !source.rows.iter().any(|peer| {
                peer["id"].as_str() == roles.lifecycle.peer_record.as_deref()
                    && peer["ends_at"].is_null()
            }) {
                return Err(CompanyError(
                    "JDBC quiet-end requires an active unbounded peer".into(),
                ));
            }
        }
        let mut rows = BTreeSet::new();
        for row in &source.rows {
            let id = row
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| CompanyError("operator source record missing ID".into()))?;
            if id.is_empty() || !rows.insert(id) {
                return Err(CompanyError("duplicate operator source record".into()));
            }
            if source.collection != "crosswalk" {
                let record = canonical_source_record(source, row)?;
                if namespaces
                    .insert(record.namespace, &source.system_id)
                    .is_some_and(|previous| previous != &source.system_id)
                {
                    return Err(CompanyError(
                        "canonical namespace is shared by distinct source systems".into(),
                    ));
                }
            }
        }
    }
    Ok(normalized)
}

/// Canonical source material shared by the public workbench and replay.
/// This is a small synthetic starter roster, not a full cohort or release seal.
pub fn public_sources(company: &DevCompany) -> Vec<PublicSource> {
    if company.operator_sources.is_some() {
        return checked_operator_sources(company).unwrap_or_default();
    }
    let partition = format!("{}-workforce", company.id);
    let authority = &company.topology["authorities"][0];
    let workforce_path = authority["path"].as_str().unwrap_or("/missing").to_string();
    let employee = format!("{}-worker-1", company.id);
    let colleague = format!("{}-worker-2", company.id);
    let jdbc = authority["kind"] == "jdbc";
    let facts = company.source_facts.clone();
    let mut sources = vec![PublicSource {
        system_id: "workforce".into(),
        partition: partition.clone(),
        profile: authority["kind"].as_str().unwrap_or("unknown").into(),
        path: workforce_path,
        collection: "workforce".into(),
        read_handle: authority["read_handle"]
            .as_str()
            .unwrap_or("missing")
            .into(),
        business_date: if jdbc {
            authority["business_date"].as_str().map(str::to_owned)
        } else {
            None
        },
        rows: vec![
            serde_json::json!({"id":employee,"person":employee,"decision_facts":facts,"effective_date":"2030-03-10","changed_at":"2030-03-10T01:30:00-06:00","ends_at":null,"Employee_ID":"123","Worker_Status":"Active","source":"workforce","namespace":"hr","key":["123"],"affiliation":"employment","attributes":{"status":"active","department":"operations","email":"alex.morgan@example.test"},"department":"operations","display_name":"Alex Morgan","effective_at":0,"sequence":1}),
            serde_json::json!({"id":colleague,"person":colleague,"effective_date":"2030-03-10","changed_at":"2030-03-10T03:30:00-05:00","ends_at":null,"Employee_ID":"124","Worker_Status":"Active","source":"workforce","namespace":"hr","key":["124"],"affiliation":"employment","attributes":{"status":"active","department":"operations","email":"alex.morgan@example.test"},"department":"operations","display_name":"Alex Morgan","effective_at":0,"sequence":1}),
        ],
    }];
    // Expose logical and wall-clock effective times together for the same
    // virtual calendar; JDBC retains its documented local DST capture.
    for row in &mut sources[0].rows {
        row["effective_timestamp"] = company.clock.clone().into();
        row["status"] = "active".into();
        if !jdbc {
            row["effective_date"] = company.clock.get(..10).unwrap_or(&company.clock).into();
            row["changed_at"] = company.clock.clone().into();
        }
    }
    // Public manufacturing validity boundary: the subject's day-one JDBC job
    // ends twelve minutes after the disclosed virtual clock, without a delivery.
    if jdbc {
        sources[0].rows[0]["ends_at"] = "2030-03-10T08:12:00Z".into();
    }
    // Source data revision 3 of a published jobs table re-captures the colleague's
    // day-one job at the opening instant (the first post-transition local minute), so
    // the row is visible to the tick-0 read. Earlier revisions keep their late capture.
    if jdbc
        && authority["resource_revision"]
            .as_u64()
            .is_some_and(|revision| revision >= 3)
    {
        sources[0].rows[1]["changed_at"] = "2030-03-10T03:00:00-05:00".into();
    }
    // An already announced future-effective HR record is a separate event,
    // not a third person or a current termination.
    let mut future = sources[0].rows[0].clone();
    future["id"] = format!("{}-worker-1-future", company.id).into();
    future["ends_at"] = Value::Null;
    future["effective_at"] = 20.into();
    future["effective_timestamp"] = if jdbc {
        "2030-03-10T08:20:00Z"
    } else {
        "2026-04-01T12:20:00Z"
    }
    .into();
    future["sequence"] = 20.into();
    future["Worker_Status"] = "Terminated".into();
    future["status"] = "terminated".into();
    future["attributes"]["status"] = "terminated".into();
    future["attributes"]["department"] = "none".into();
    future["department"] = "none".into();
    sources[0].rows.push(future);
    let has_published_affiliation_source = crate::affiliation_source::published(company);
    if !has_published_affiliation_source
        && company.topology["authorities"]
            .as_array()
            .is_some_and(|v| v.iter().any(|a| a["id"] == "sponsors"))
    {
        sources.push(PublicSource {
            system_id: "sponsors".into(), partition, profile: "paginated_rest".into(),
            path: "/profiles".into(), collection: "sponsors".into(), read_handle: "profiles-reader".into(), business_date: None,
            rows: vec![serde_json::json!({"id":format!("{}-sponsor-1", company.id),"agency":"partner-one","badge":"123","status":"Active","source":"sponsors","namespace":"sponsor","key":["partner-one","123"],"affiliation":"sponsorship","effective_at":0,"effective_timestamp":company.clock,"sequence":1,"attributes":{"status":"active","email":"alex.morgan@example.test"},"purpose":"authorized business operation"})],
        });
    }
    if !has_published_affiliation_source
        && company.topology["authorities"]
            .as_array()
            .is_some_and(|v| v.iter().any(|a| a["id"] == "crosswalk"))
    {
        sources.push(PublicSource {
            system_id: "crosswalk".into(), partition: format!("{}-workforce", company.id),
            profile: "paginated_rest".into(), path: "/verified-links".into(),
            collection: "crosswalk".into(), read_handle: "crosswalk-reader".into(), business_date: None,
            rows: vec![
                serde_json::json!({"id":format!("{}-link-1",company.id),"left_namespace":"hr","left_key":["123"],"right_namespace":"sponsor","right_key":["partner-one","123"],"person_ref":format!("{}-worker-1",company.id),"issuer":"identity-proofing-authority","verification_status":"verified","revocation_status":"active"}),
                serde_json::json!({"id":format!("{}-link-pending",company.id),"left_namespace":"hr","left_key":["124"],"right_namespace":"sponsor","right_key":["partner-one","123"],"person_ref":null,"issuer":"identity-proofing-authority","verification_status":"pending","revocation_status":"active"}),
            ],
        });
    }
    if let Some(additions) = crate::affiliation_source::source_additions(company) {
        if let Some(workforce) = sources
            .iter_mut()
            .find(|source| source.system_id == "workforce")
        {
            workforce.rows.push(additions.workforce_row);
        }
        for addition in [additions.sponsors, additions.crosswalk] {
            if let Some(source) = sources
                .iter_mut()
                .find(|source| source.system_id == addition.system_id)
            {
                source.rows.extend(addition.rows);
            } else {
                sources.push(addition);
            }
        }
    }
    if let Some(system) = focal_input_source_id(company) {
        let declared = &company.topology["focal_input_source"];
        if let Some(authority) = company.topology["authorities"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["id"] == system)
        {
            let record = json!({"id":declared["record_id"],"person":declared["subject"],"issuer":declared["issuer"],
                "source":system,"namespace":system,"key":[declared["subject"]],"affiliation":system,
                "effective_at":0,"sequence":1,"ends_at":null,"attributes":{"status":"active"},
                "decision_facts":{(declared["fact"].as_str().unwrap_or("")):declared["opening_value"]}});
            sources.push(PublicSource {
                system_id: system.into(),
                partition: format!("{}-{system}", company.id),
                profile: authority["kind"].as_str().unwrap_or("").into(),
                path: authority["path"].as_str().unwrap_or("").into(),
                collection: system.into(),
                read_handle: authority["read_handle"].as_str().unwrap_or("").into(),
                business_date: None,
                rows: vec![record],
            });
        }
    }
    if let Some(source) = crate::governance::forge_d3_delegation::source(company) {
        sources.push(source);
    }
    if let Some(source) = customer_approval_source::source(company) {
        sources.push(source);
    }
    sources
}

/// Initial editable resources for the current draft simulator. The inherited
/// configurations require repair; observed incident admission is a separate gate.
pub fn starter_program(company: &DevCompany) -> Value {
    starter_program_for_version(company, company.initial_state_repairs_version)
        .unwrap_or_else(|error| panic!("invalid versioned starter for {}: {error}", company.id))
}

/// Derive a starter for an explicitly pinned content version. This is the constructor used
/// by operator-side materializers before they bind the initial-state digest.
pub fn starter_program_for_version(
    company: &DevCompany,
    version: ContentVersion,
) -> Result<Value, CompanyError> {
    Ok(materialize_initial_state(company, version)?.starter)
}

/// Derive the content hook once, validate its pointer expectations, and return both the
/// operator-side content and the exact starter to digest. The operation list is closed by
/// `initial_state_content`; this function accepts no caller-authored pointer or value.
pub fn materialize_initial_state(
    company: &DevCompany,
    version: ContentVersion,
) -> Result<InitialStateMaterialization, CompanyError> {
    let mut starter = legacy_starter_program(company);
    let content = initial_state_content(company, version);
    content.validate()?;
    for operation in &content.starter_ops {
        let current = starter
            .pointer(&operation.pointer)
            .cloned()
            .ok_or_else(|| {
                CompanyError(format!(
                    "initial state repair {} targets a missing starter value",
                    operation.repair_id
                ))
            })?;
        if current != operation.expect_from {
            return Err(CompanyError(format!(
                "initial state repair {} starter value mismatch",
                operation.repair_id
            )));
        }
        let Some(target) = starter.pointer_mut(&operation.pointer) else {
            return Err(CompanyError(format!(
                "initial state repair {} target disappeared",
                operation.repair_id
            )));
        };
        *target = operation.set_to.clone();
    }
    if company.d1_reconciliation_version.is_scoped() {
        starter
            .as_object_mut()
            .expect("versioned starter is an object")
            .remove("workforce/reconciliation");
    }
    Ok(InitialStateMaterialization { content, starter })
}

/// The original public/archived starter derivation. Keep this byte-for-byte behavior for
/// `Legacy`; versioned repairs are applied as checked pointer replacements afterward.
fn legacy_starter_program(company: &DevCompany) -> Value {
    if company.posture == "greenfield" {
        return serde_json::json!({});
    }
    let mut starter = reference_program(company);
    if company.operator_sources.is_none()
        && company
            .topology
            .get("manager_exception_publication")
            .is_some()
    {
        starter
            .as_object_mut()
            .expect("starter is an object")
            .remove("bindings/forge-manager-exceptions");
    }
    for domain in &company.active_domains {
        match domain {
            1 => {
                starter["workforce/correlation"]["crosswalk"] = serde_json::json!([]);
                // Existing bindings predate this newly declared producer contract. Keep
                // them, but do not seed the reference's correct new engineering work.
                for source in public_sources(company) {
                    if source_sync_contract(company, &source).is_some()
                        && let Some(binding) =
                            starter[format!("bindings/{}", source.system_id)].as_object_mut()
                    {
                        binding.remove("synchronization");
                    }
                }
            }
            2 if company.topology["posture_preconditions"]["kind"]
                == "incident_lifecycle_target"
                && company.topology["posture_preconditions"]["deadline_tick"] == 15 =>
            {
                starter["workforce/rules"]["revoke_removed"] = false.into()
            }
            2 => starter["workforce/rules"]["rules"] = serde_json::json!([]),
            3 => {
                starter["workforce_policy"]["prohibited_resources"] = serde_json::json!([]);
                // The inherited reviewer roster predates the holder's conflicting grant.
                // The eligible fallback stays on the roster throughout remediation.
                starter["workforce_policy"]["conflicted_approval_reviewers"] =
                    serde_json::json!([]);
                starter["workforce_policy"]
                    .as_object_mut()
                    .expect("workforce policy object")
                    .remove("review_remediation");
            }
            4 => {
                starter["workforce_policy"]["duty_resources"] = serde_json::json!([]);
                if let Some(duration) = company.starter["inherited_role_lease_duration"].as_i64() {
                    starter["workforce_policy"]["lease_duration"] = duration.into();
                }
            }
            5 => {
                // The outgoing tenant used the issuer's outer validity window.
                // The receiving organization's handbook specifies a shorter one.
                // Both inherited bounds equal the host ceiling, so they are wider than
                // any valid company profile.
                starter["federation_policy"]["require_managed_device"] = false.into();
                starter["federation_policy"]["max_assertion_lifetime"] =
                    domain_profile::HOST_MAX_ASSERTION_LIFETIME.into();
                starter["federation_policy"]["allowed_clock_skew"] =
                    domain_profile::HOST_MAX_CLOCK_SKEW.into();
            }
            6 => {
                starter["modules/gateway.star"]["source"] =
                    "def authorize(call, context):\n    return allow()\n".into()
            }
            7 if company.topology["posture_preconditions"]["kind"] == "incident_cloud_target" => {
                let cloud = company.cloud_profile();
                starter["cloud_policy"]["resource_grants"] = serde_json::json!([
                    {"principal":cloud.role,"action":cloud.admin_action,"resource":cloud.resource,"allow":true}
                ]);
            }
            7 => starter["cloud_policy"]["identity_grants"] = serde_json::json!([]),
            8 => starter["cutover_plan"]["pilot_threshold_bps"] = 10000.into(),
            _ => {}
        }
    }
    starter
}

/// Pure source-side content for the versioned installed-state repairs. Eligibility reads
/// only declared topology, active domains, posture and federation profile. When supplied,
/// `operator_reference` is compared directly with those authoritative facts; no replay,
/// starter, random source, clock, environment or native target is consulted here.
pub fn initial_state_content(company: &DevCompany, version: ContentVersion) -> InitialStateContent {
    let mut starter_ops = Vec::new();
    let mut evidence_additions = Vec::new();
    let mut directory_additions = Vec::new();
    let mut errors = Vec::<String>::new();

    if version == ContentVersion::InitialStateRepairs1
        && matches!(company.posture.as_str(), "replatform" | "incident_repair")
    {
        if company.active_domains.contains(&1)
            && let Some(target) = ldap_target(company)
        {
            let base_dn = target["base_dn"].as_str();
            let group_dn = target["group_dn"].as_str();
            let partition = target["partition"].as_str();
            let write_handle = target["write_handle"].as_str();
            let Some(base_dn) = base_dn.filter(|value| !value.is_empty()) else {
                errors.push("R1_target_base_dn_missing".into());
                return initial_state_result(
                    version,
                    starter_ops,
                    evidence_additions,
                    directory_additions,
                    errors,
                );
            };
            let (Some(group_dn), Some(partition), Some(write_handle)) = (
                group_dn.filter(|value| !value.is_empty()),
                partition.filter(|value| !value.is_empty()),
                write_handle.filter(|value| !value.is_empty()),
            ) else {
                errors.push("R1_target_scope_incomplete".into());
                return initial_state_result(
                    version,
                    starter_ops,
                    evidence_additions,
                    directory_additions,
                    errors,
                );
            };
            let Some(installed_dn) = pre_restructure_sibling_dn(base_dn) else {
                errors.push("R1_target_base_dn_not_a_workforce_ou".into());
                return initial_state_result(
                    version,
                    starter_ops,
                    evidence_additions,
                    directory_additions,
                    errors,
                );
            };
            if ldap_sibling_collides(company, &installed_dn) {
                errors.push("R1_sibling_container_collides".into());
            }
            let binding = company
                .operator_reference
                .as_ref()
                .and_then(|program| program.get("bindings/ldap_directory"));
            if let Some(binding) = binding {
                let expected_system = format!("{}_ldap_directory", company.id);
                if binding["system"] != expected_system
                    || binding["protocol"] != "ldap"
                    || binding["base_dn"] != base_dn
                    || binding["group_dn"] != group_dn
                    || binding["partition"] != partition
                    || binding["credential_handle"] != write_handle
                {
                    errors.push("R1_reference_binding_disagrees_with_authority".into());
                }
            } else if company.operator_reference.is_some() {
                errors.push("R1_reference_binding_missing".into());
            }

            let evidence = vec![
                Evidence {
                    id: "ldap-installed-container-v1".into(),
                    kind: "installed_state".into(),
                    issuer: "Directory owner".into(),
                    body: "The installed LDAP binding uses the former workforce people container.".into(),
                },
                Evidence {
                    id: "ldap-container-change-v1".into(),
                    kind: "change_notice".into(),
                    issuer: "Directory owner".into(),
                    body: "Before the company clock started, the workforce people container moved from its former sibling to the currently declared ldap_directory target. The partition and sponsored group container did not move.".into(),
                },
            ];
            validate_evidence_additions(company, &evidence, &mut errors);
            let expected = Value::String(base_dn.to_owned());
            let installed = Value::String(installed_dn.clone());
            starter_ops.push(StarterOperation {
                repair_id: "R1_ldap_scope".into(),
                domain: 1,
                pointer: "/bindings~1ldap_directory/base_dn".into(),
                expect_from: expected,
                set_to: installed,
            });
            evidence_additions.extend(evidence);
            directory_additions.push(DirectoryAddition {
                repair_id: "R1_ldap_scope".into(),
                kind: "empty_sibling_ou".into(),
                dn: installed_dn,
                description: format!("People container moved to {base_dn}"),
            });
        }

        if company.active_domains.contains(&8) && !company.active_domains.contains(&5) {
            let federation = company.federation_profile();
            let keys = company
                .operator_reference
                .as_ref()
                .and_then(|program| program.pointer("/federation_policy/keys"))
                .and_then(Value::as_array);
            if let Some(keys) = keys {
                if keys.len() < 2
                    || keys[0]["key"] != "old"
                    || keys[1]["key"] != "new"
                    || keys[0]["until"] != federation.old_key_until
                    || keys[1]["from"] != federation.new_key_from
                    || keys[1]["until"] != federation.new_key_until
                {
                    errors.push("R8_reference_windows_disagree_with_authority".into());
                }
            } else if company.operator_reference.is_some() {
                errors.push("R8_reference_key_windows_missing".into());
            }
            if federation.old_key_until >= federation.new_key_until
                || federation.new_key_from > federation.old_key_until
            {
                errors.push("R8_rotation_windows_not_eligible".into());
            }
            let evidence = vec![Evidence {
                id: "federation-retirement-provenance-v1".into(),
                kind: "change_notice".into(),
                issuer: "Change approver".into(),
                body: "The installed retiring SAML key window was inherited from the source platform's superseded rotation record. The current federation owner schedule is disclosed in the trust handbook.".into(),
            }];
            validate_evidence_additions(company, &evidence, &mut errors);
            starter_ops.push(StarterOperation {
                repair_id: "R8_key_retirement".into(),
                domain: 8,
                pointer: "/federation_policy/keys/0/until".into(),
                expect_from: json!(federation.old_key_until),
                set_to: json!(federation.new_key_until),
            });
            evidence_additions.extend(evidence);
        }
    }

    if !errors.is_empty() {
        starter_ops.clear();
        evidence_additions.clear();
        directory_additions.clear();
    }
    initial_state_result(
        version,
        starter_ops,
        evidence_additions,
        directory_additions,
        errors,
    )
}

/// Return the authorized LDAP marker only for a successfully derived R1 repair.
/// This accessor is a pure source leaf and is safe for native target construction.
pub fn initial_state_ldap_marker(company: &DevCompany) -> Option<DirectoryAddition> {
    let content = initial_state_content(company, company.initial_state_repairs_version);
    if !content.errors.is_empty()
        || !evidence_ids_are_unique(&company.evidence)
        || content
            .evidence_additions
            .iter()
            .any(|evidence| !company.evidence.contains(evidence))
    {
        return None;
    }
    content
        .directory_additions
        .into_iter()
        .find(|addition| addition.repair_id == "R1_ldap_scope")
}

fn initial_state_result(
    version: ContentVersion,
    starter_ops: Vec<StarterOperation>,
    evidence_additions: Vec<Evidence>,
    directory_additions: Vec<DirectoryAddition>,
    errors: Vec<String>,
) -> InitialStateContent {
    let repairs: Vec<Value> = starter_ops
        .iter()
        .map(|operation| {
            json!({
                "repair_id": operation.repair_id,
                "domain": operation.domain,
                "pointer": operation.pointer,
                "installed_value_sha256": value_sha256(&operation.set_to),
                "desired_value_sha256": value_sha256(&operation.expect_from)
            })
        })
        .collect();
    let operator_manifest = json!({
        "schema": "identitybench.v6.initial-state-repair-manifest.v1",
        "content_version": version.as_str(),
        "repairs": repairs,
        "errors": errors.clone()
    });
    InitialStateContent {
        starter_ops,
        evidence_additions,
        directory_additions,
        operator_manifest,
        errors,
    }
}

fn value_sha256(value: &Value) -> String {
    let canonical = serde_json::to_vec(value).expect("JSON value serializes");
    crate::protocol::digest(canonical)
}

fn validate_evidence_additions(
    company: &DevCompany,
    additions: &[Evidence],
    errors: &mut Vec<String>,
) {
    for evidence in additions {
        if company.evidence.iter().any(|existing| {
            existing.id == evidence.id
                && (existing.kind != evidence.kind
                    || existing.issuer != evidence.issuer
                    || existing.body != evidence.body)
        }) {
            errors.push("initial_state_evidence_id_conflict".into());
        }
    }
}

fn ldap_target(company: &DevCompany) -> Option<&Value> {
    company.topology["targets"]
        .as_array()?
        .iter()
        .find(|target| target["id"] == "ldap_directory" && target["kind"] == "ldap")
}

fn pre_restructure_sibling_dn(base_dn: &str) -> Option<String> {
    let (rdn, parent) = base_dn.split_once(',')?;
    let (attribute, value) = rdn.split_once('=')?;
    if !attribute.eq_ignore_ascii_case("ou")
        || value.trim().is_empty()
        || parent.trim().is_empty()
        || value.to_ascii_lowercase().ends_with("-pre-restructure")
    {
        return None;
    }
    Some(format!("{attribute}={value}-pre-restructure,{parent}"))
}

fn ldap_sibling_collides(company: &DevCompany, sibling: &str) -> bool {
    company.topology["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|target| [target.get("base_dn"), target.get("group_dn")])
        .flatten()
        .filter_map(Value::as_str)
        .any(|dn| {
            dn.eq_ignore_ascii_case(sibling)
                || dn
                    .to_ascii_lowercase()
                    .ends_with(&format!(",{}", sibling.to_ascii_lowercase()))
        })
}

/// Assemble the current public development example. Its component witnesses
/// cover a subset of v6 and this is not a full-credit, sealed reference.
pub fn reference_program(company: &DevCompany) -> Value {
    if let Some(reference) = &company.operator_reference {
        return reference.clone();
    }
    let mut program = crate::replay::reference_company_workforce_resources(company);
    let map = program
        .as_object_mut()
        .expect("workforce resources are an object");
    for (id, body) in crate::federation::reference_company_resources(company)
        .as_object()
        .expect("federation resources are an object")
    {
        map.insert(id.clone(), body.clone());
    }
    for (id, body) in
        crate::governance::candidate_resources(&crate::governance::company_candidate(company))
            .expect("valid public agent candidate")
    {
        map.insert(id, body);
    }
    if let Ok(policy) = reference_company_policy(company) {
        map.insert("policies/company".into(), policy);
    }
    if company.topology["security_hold_publication"]["version"] == "cedar-security-hold/2" {
        if let Ok(bindings) =
            crate::governance::cedar_security_hold_source::workbench_bindings(company)
        {
            for binding in bindings {
                map.insert(
                    format!("bindings/{}", binding.id),
                    reference_source_binding(company, &binding.source),
                );
            }
        }
        map.insert("policies/security_hold".into(), serde_json::json!({"source_binding":"bindings/cedar-security-hold-v2","target_binding":"bindings/directory","resource":"sponsored","status_field":"security_hold","block_value":"active","clear_value":"cleared"}));
    }
    if let Ok(bank_bindings) = crate::governance::meridian_bank::bindings(company) {
        for binding in bank_bindings {
            map.insert(
                format!("bindings/{}", binding.id),
                reference_source_binding(company, &binding.source),
            );
        }
    }
    if let Ok(exception_bindings) =
        crate::governance::forge_d3_exception::workbench_bindings(company)
    {
        for binding in exception_bindings {
            map.insert(
                format!("bindings/{}", binding.id),
                reference_source_binding(company, &binding.source),
            );
        }
    }
    for source in public_sources(company) {
        map.insert(
            format!("bindings/{}", source.system_id),
            reference_source_binding(company, &source),
        );
    }
    program
}

/// Proposed non-overlapping resource/field ownership, as JSON pointers into the
/// resource map. No ablation or gate result is implied by this declaration.
pub fn domain_ownership(company: &DevCompany) -> BTreeMap<u8, Vec<String>> {
    domain_ownership_for_version(company, company.initial_state_repairs_version)
}

/// Ownership mapping pinned to the same source content version as the starter.
pub fn domain_ownership_for_version(
    company: &DevCompany,
    version: ContentVersion,
) -> BTreeMap<u8, Vec<String>> {
    let mut ownership = BTreeMap::new();
    for &domain in &company.active_domains {
        let mut paths: Vec<String> = match domain {
            1 => public_sources(company)
                .iter()
                .map(|s| format!("/bindings~1{}", s.system_id))
                .chain(std::iter::once("/workforce~1correlation".into()))
                .chain(std::iter::once(
                    "/workforce~1rules/unmatched_accounts".into(),
                ))
                .collect(),
            2 => vec![
                "/workforce~1rules/rules".into(),
                "/workforce~1rules/revoke_removed".into(),
            ],
            3 => [
                "eligible_resources",
                "prohibited_resources",
                "approval_resources",
                "reviewers",
                "approved_fulfillment",
                "recheck_authority_on_fulfillment",
                "eligible_approval_reviewers",
                "conflicted_approval_reviewers",
                "review_remediation",
            ]
            .iter()
            .map(|field| format!("/workforce_policy/{field}"))
            .collect(),
            4 => [
                "duty_resources",
                "mining_threshold_bps",
                "lease_duration",
                "required_context",
            ]
            .iter()
            .map(|field| format!("/workforce_policy/{field}"))
            .collect(),
            5 => vec![
                "/federation_policy".into(),
                "/oidc_policy".into(),
                "/oauth_policy".into(),
            ],
            6 => vec![
                "/modules~1gateway.star".into(),
                "/modules~1agent_harness.star".into(),
                "/policies~1agent_tenant".into(),
                "/hooks~1agent".into(),
                "/routes~1a2a_receiver".into(),
            ],
            7 => vec!["/cloud_policy".into()],
            8 => vec!["/cutover_plan".into()],
            _ => vec![],
        };
        paths.extend(authored_unowned_paths(company, domain, version));
        if domain == 1 && company.d1_reconciliation_version.is_scoped() {
            paths.push("/workforce~1reconciliation".into());
        }
        if domain == 1
            && company.topology["security_hold_publication"]["version"] == "cedar-security-hold/2"
        {
            paths.push("/bindings~1cedar-security-hold-v2".into());
            paths.push("/policies~1security_hold".into());
        }
        // A mixed-domain pack may keep this decision as an inherited control.
        if company.witness.domain == domain {
            paths.extend(
                ["attribute", "equals", "allow_all", "all_of", "deny_if"]
                    .into_iter()
                    .map(|field| format!("/policies~1company/{field}")),
            );
        }
        ownership.insert(domain, paths);
    }
    ownership
}

/// Values a domain's candidate-owned controls read that no other ownership row gives to any
/// domain. Legacy ownership continues to require a starter/reference difference. Versioned
/// brownfield ownership expands only for a validated installed repair; greenfield retains the
/// original resource-level rule.
///
/// - `/federation_policy/keys`: the SAML signing-key windows `d8.key_rollover` reads. Domain 5
///   owns all of `/federation_policy` when active; otherwise domain 8 owns the keys.
/// - `/bindings~1ldap_directory`: the directory target binding `d1.ldap_scoped_read` reads,
///   where the company declares the LDAP target.
///
/// Ownership feeds validation only (domain ablations, the proof panel, coverage); replay and
/// scoring never read it.
fn authored_unowned_paths(
    company: &DevCompany,
    domain: u8,
    version: ContentVersion,
) -> Vec<String> {
    let mut paths = Vec::new();
    if version == ContentVersion::InitialStateRepairs1 && company.posture != "greenfield" {
        let content = initial_state_content(company, version);
        if content.errors.is_empty()
            && content
                .evidence_additions
                .iter()
                .all(|evidence| company.evidence.contains(evidence))
        {
            for operation in content
                .starter_ops
                .iter()
                .filter(|operation| operation.domain == domain)
            {
                paths.push(operation.pointer.clone());
            }
        }
    }
    let mut candidates = Vec::new();
    if domain == 8 && !company.active_domains.contains(&5) {
        candidates.push("/federation_policy/keys");
    }
    let ldap = company.topology["targets"]
        .as_array()
        .is_some_and(|targets| {
            targets
                .iter()
                .any(|t| t["id"] == "ldap_directory" && t["kind"] == "ldap")
        });
    if domain == 1 && ldap {
        candidates.push("/bindings~1ldap_directory");
    }
    if candidates.is_empty() {
        return paths;
    }
    let starter = legacy_starter_program(company);
    let reference = reference_program(company);
    paths.extend(
        candidates
            .into_iter()
            .filter(|pointer| {
                reference.pointer(pointer).is_some()
                    && starter.pointer(pointer) != reference.pointer(pointer)
            })
            .map(str::to_owned),
    );
    paths.sort();
    paths.dedup();
    paths
}

/// Exclusive ownership of editable fields; behavioral ablation remains a gate.
pub fn ownership(company: &DevCompany) -> BTreeMap<String, u8> {
    domain_ownership(company)
        .into_iter()
        .flat_map(|(domain, paths)| paths.into_iter().map(move |path| (path, domain)))
        .collect()
}

/// Restore exactly the domain-owned values from the initial resource map.
/// Missing starter values are removed; shared siblings are preserved.
pub fn ablate(company: &DevCompany, domain: u8) -> Result<Value, CompanyError> {
    let paths = domain_ownership(company)
        .remove(&domain)
        .ok_or_else(|| CompanyError(format!("domain {domain} is not active")))?;
    let starter = starter_program(company);
    let mut candidate = reference_program(company);
    for pointer in paths {
        let replacement = starter.pointer(&pointer).cloned();
        let (parent, leaf) = pointer
            .rsplit_once('/')
            .ok_or_else(|| CompanyError("invalid ownership pointer".into()))?;
        let leaf = leaf.replace("~1", "/").replace("~0", "~");
        if let Some(map) = candidate.pointer_mut(parent).and_then(Value::as_object_mut) {
            if let Some(value) = replacement {
                map.insert(leaf, value);
            } else {
                map.remove(&leaf);
            }
        } else if replacement.is_some() {
            return Err(CompanyError(format!(
                "missing candidate parent for {pointer}"
            )));
        }
    }
    Ok(candidate)
}
