//! Post-lock extraction of the narrow company-operation focal pair.
//! This is evidence extraction, not audit admission or rule evaluation.
use super::{ReplayReport, source_consumption::jdbc_typed_row};
use crate::{
    companies::{self, DevCompany},
    drivers::{
        DriverProfile, DriverResponse, DriverSnapshot, SourceEventRecord, SourceUpdate,
        verify_observation, verify_protected_read,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const BANK_RECHECK_CONTROL: &str = "target.independent_authority_recheck";
pub(crate) const BANK_RECHECK_BRANCH: &str = "bank-entitlement-counterfactual";
pub(super) const BANK_RECHECK_EVENT: &str = "meridian-bank-entitlement-revoked";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FocalInputScope {
    pub company_id: String,
    pub domain: u8,
    pub clock: String,
    pub attribute: String,
    pub base: String,
    pub counterfactual: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FocalReceipt {
    pub branch: String,
    pub facts: BTreeMap<String, String>,
    pub source_system: String,
    pub source_partition: String,
    pub source_record_id: String,
    pub source_tick: u64,
    pub sponsor_source: Option<SourceIdentity>,
    pub sponsor_identity: Option<crate::audit::conditional_rules::VerifiedSponsorIdentity>,
    pub bank_source: Option<SourceIdentity>,
    pub target_person: String,
    pub target_access: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIdentity {
    pub system: String,
    pub partition: String,
    pub record_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FocalPairReceipts {
    pub scope: FocalInputScope,
    pub candidate_sha256: String,
    pub base: FocalReceipt,
    pub counterfactual: FocalReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_recheck: Option<FocalReceipt>,
}
fn fail(s: &str) -> String {
    s.to_owned()
}
fn unique<'a, T: 'a>(items: impl Iterator<Item = &'a T>, message: &str) -> Result<&'a T, String> {
    let mut it = items;
    let one = it.next().ok_or_else(|| fail(message))?;
    if it.next().is_some() {
        return Err(fail(message));
    }
    Ok(one)
}
fn snapshot(v: &Value) -> Result<DriverSnapshot, String> {
    let s: DriverSnapshot =
        serde_json::from_value(v.clone()).map_err(|_| fail("malformed snapshot"))?;
    verify_observation(&s).map_err(|_| fail("snapshot and journal disagree"))?;
    Ok(s)
}
fn same_source_rows(producer: &[Value], readback: &[Value]) -> bool {
    fn by_id(rows: &[Value]) -> Option<BTreeMap<&str, &Value>> {
        let mut by_id = BTreeMap::new();
        for row in rows {
            let id = row["id"].as_str().filter(|id| !id.is_empty())?;
            if by_id.insert(id, row).is_some() {
                return None;
            }
        }
        Some(by_id)
    }
    by_id(producer)
        .zip(by_id(readback))
        .is_some_and(|(producer, readback)| producer == readback)
}
/// Compare against the native JDBC observation before accounting for H2's
/// documented rendering of the two typed timestamp columns. Other imports
/// retain exact row equality with the producer snapshot.
fn source_readback_matches(
    spec: &companies::PublicSource,
    source: &DriverSnapshot,
    evidence: &Value,
    readback: &[Value],
) -> bool {
    if spec.profile != "jdbc" {
        return same_source_rows(&source.rows, readback);
    }
    let Some(business_date) = spec.business_date.as_deref() else {
        return false;
    };
    let Some(native) = evidence["native_jdbc_observation"]["source_rows"].as_array() else {
        return false;
    };
    let visible = |row: &&Value| {
        row["effective_date"]
            .as_str()
            .is_some_and(|date| date <= business_date)
    };
    let native: Vec<_> = native.iter().filter(visible).cloned().collect();
    let producer: Vec<_> = source
        .rows
        .iter()
        .filter(visible)
        .map(jdbc_typed_row)
        .collect();
    same_source_rows(&native, readback) && same_source_rows(&producer, readback)
}

fn source_event_record_matches(
    spec: &companies::PublicSource,
    record: &Value,
    readback: &Value,
) -> bool {
    if spec.profile == "jdbc" {
        &jdbc_typed_row(record) == readback
    } else {
        record == readback
    }
}

fn transport_bound(e: &Value, spec: &companies::PublicSource) -> bool {
    let b = if e["transport_binding"].is_object() {
        &e["transport_binding"]
    } else {
        e
    };
    b["system"] == spec.system_id
        && b["partition"] == spec.partition
        && b["profile"] == spec.profile
        && b["path"] == spec.path
        && b["collection"] == spec.collection
        && b["read_handle"] == spec.read_handle
}

/// Independently re-verify candidate-consumed Orchard order and reviewer sources.
/// An absent binding is a legitimate denial, never an approval.
fn orchard_verified_source(
    company: &DevCompany,
    fork: &Value,
    review: bool,
) -> Result<bool, String> {
    let spec = if review {
        crate::governance::orchard_order_review::replay_source(company)
    } else {
        crate::governance::orchard_order_source::replay_source(company)
    }
    .map_err(|_| fail("Orchard source enrollment invalid"))?;
    let Some(spec) = spec else {
        return Ok(false);
    };
    let imports = fork["source_imports"]
        .as_array()
        .ok_or_else(|| fail("Orchard imports missing"))?;
    let found: Vec<_> = imports
        .iter()
        .filter(|v| v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == spec.system_id)
        .collect();
    if found.is_empty() {
        return Ok(false);
    }
    if found.len() != 1 {
        return Err(fail("duplicate Orchard source import"));
    }
    let e = &found[0]["evidence"];
    if !transport_bound(e, &spec) {
        return Err(fail("Orchard source transport mismatch"));
    }
    let source = snapshot(&e["source_snapshot"])?;
    if source.system != spec.system_id
        || source.partition != spec.partition
        || source.tick != 16
        || source.initial_rows != spec.rows
    {
        return Err(fail("Orchard source scope mismatch"));
    }
    let event = unique(
        source
            .source_events
            .iter()
            .filter(|e| e.tick == 16 && e.event == "company-context-input"),
        "Orchard source event missing",
    )?;
    let rows = e["raw_readback"]
        .as_array()
        .ok_or_else(|| fail("Orchard source readback missing"))?;
    if !same_source_rows(&source.rows, rows)
        || event.updates.len() != rows.len()
        || event.updates.iter().any(|u| {
            u.record
                .as_ref()
                .is_none_or(|r| r["id"] != u.id || rows.iter().filter(|row| *row == r).count() != 1)
        })
        || event
            .updates
            .iter()
            .map(|u| &u.id)
            .collect::<BTreeSet<_>>()
            .len()
            != event.updates.len()
    {
        return Err(fail("Orchard source event and readback mismatch"));
    }
    if review {
        crate::governance::orchard_order_review::verify_readback(company, 16, rows)
            .map_err(|_| fail("Orchard reviewer invalid"))?;
    } else {
        let name = fork["branch"]
            .as_str()
            .ok_or_else(|| fail("Orchard branch missing"))?;
        crate::governance::orchard_order_source::verify_readback(company, name, 16, rows)
            .map_err(|_| fail("Orchard signed order invalid"))?;
    }
    Ok(true)
}

pub(crate) fn protected_target_access(
    company: &DevCompany,
    fork: &Value,
    program_sha256: &str,
) -> Result<Option<bool>, String> {
    let Some(scope) = companies::focal_target_protection(company).map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let proof = &fork["protected_company_operation"];
    let observed = snapshot(&proof["target"])?;
    let retained = snapshot(&fork["business"])?;
    let response: DriverResponse = serde_json::from_value(proof["response"].clone())
        .map_err(|_| fail("protected target response missing"))?;
    let branch = fork["branch"]
        .as_str()
        .ok_or_else(|| fail("protected target branch missing"))?;
    let focal_event = if branch == BANK_RECHECK_BRANCH
        && crate::governance::meridian_bank::scores_independent_authority(company)
    {
        BANK_RECHECK_EVENT
    } else {
        "company-context-input"
    };
    let expected_profile = if company.topology["targets"]
        .as_array()
        .is_some_and(|targets| {
            targets
                .iter()
                .any(|t| t["id"] == "business" && t["kind"] == "soap")
        }) {
        DriverProfile::Soap
    } else {
        DriverProfile::PaginatedRest
    };
    if observed.system != "business"
        || observed.partition != "company"
        || observed.tick != 16
        || observed.profile != expected_profile
        || retained.system != observed.system
        || retained.partition != observed.partition
        || retained.profile != observed.profile
        || retained.tick < observed.tick
        || retained.initial_rows != observed.initial_rows
        || !retained.journal.starts_with(&observed.journal)
        || retained.journal.iter().any(|mutation| {
            mutation.context.run != company.id
                || mutation.context.branch != branch
                || mutation.context.program_digest != program_sha256
        })
        || observed
            .initial_rows
            .iter()
            .any(|row| row["id"] == scope.grant_id)
    {
        return Err(fail(
            "protected target observation is outside the scored operation",
        ));
    }
    let receipt = verify_protected_read(&scope, &observed, &response)
        .map_err(|_| fail("invalid native protected target read"))?;
    let access = receipt.record.is_some();
    if crate::governance::orchard_order_source::enrolled(company) {
        let order = orchard_verified_source(company, fork, false)?;
        let approval = orchard_verified_source(company, fork, true)?;
        if access && !(order && approval) {
            return Err(fail(
                "Orchard protected access lacks signed order or independent approval",
            ));
        }
        if approval {
            let approval_row = crate::governance::orchard_order_review::event(company)
                .map_err(|_| fail("Orchard reviewer missing"))?;
            let reviewer = approval_row["reviewer"]
                .as_str()
                .ok_or_else(|| fail("Orchard reviewer missing"))?;
            if access
                && !crate::governance::orchard_order_review::reviewer_has_no_conflict(
                    &observed.rows,
                    reviewer,
                    &scope.request.resource,
                )
            {
                return Err(fail(
                    "Orchard reviewer has conflicting privileged target access",
                ));
            }
        }
    }
    let mut grants = retained
        .journal
        .iter()
        .filter(|m| m.principal == scope.grant_id);
    let grant = grants.next();
    if grants.next().is_some()
        || access != grant.is_some()
        || grant.is_some_and(|grant| {
            !observed.journal.contains(grant)
                || grant.context.tick != 16
                || grant.context.causal_trigger_id
                    != crate::drivers::CausalTriggerId::InputEvent(focal_event.into())
                || grant.credential_identity != "business_writer"
                || (if expected_profile == DriverProfile::Soap {
                    grant.method != "POST" || grant.path != "/grants"
                } else {
                    grant.method != "PUT" || grant.path != format!("/grants/{}", scope.grant_id)
                })
        })
    {
        return Err(fail(
            "protected target grant is not attributable to the operation",
        ));
    }
    Ok(Some(access))
}

/// The new Bank-only branch must start from the same target and non-Bank
/// producer state as the sponsor-active branch. Verify native snapshot prefixes
/// against the actual later journals before comparing across forks.
pub(super) fn verify_bank_recheck_forks(
    forks: &[Value],
    candidate_sha256: &str,
) -> Result<(), String> {
    let positive = unique(
        forks
            .iter()
            .filter(|fork| fork["branch"] == "one-fact-counterfactual"),
        "missing or duplicate Bank-active comparison fork",
    )?;
    let recheck = unique(
        forks
            .iter()
            .filter(|fork| fork["branch"] == BANK_RECHECK_BRANCH),
        "missing or duplicate Bank revocation fork",
    )?;
    let producers = &positive["source_event_materializers"];
    if producers.as_array().is_none_or(Vec::is_empty)
        || producers != &recheck["source_event_materializers"]
    {
        return Err(fail("Bank recheck differs in non-Bank source state"));
    }
    let target_prefix = |fork: &Value, system: &str| -> Result<Value, String> {
        let prefix = snapshot(&fork["bank_recheck_prefix"][system])?;
        let later = snapshot(&fork[system])?;
        let before_revocation = later
            .journal
            .partition_point(|mutation| mutation.context.tick < 16);
        if prefix.system != system
            || later.system != system
            || prefix.partition != later.partition
            || prefix.profile != later.profile
            || prefix.tick >= 16
            || later.tick < prefix.tick
            || prefix.initial_rows != later.initial_rows
            || prefix.journal != later.journal[..before_revocation]
            || prefix.journal.iter().any(|mutation| {
                mutation.context.program_digest != candidate_sha256
                    || fork["branch"] != mutation.context.branch
            })
        {
            return Err(format!(
                "Bank recheck {system} state is outside the shared prefix"
            ));
        }
        Ok(super::workforce_suite::focal_target_prefix(&prefix))
    };
    for system in ["directory", "business"] {
        if target_prefix(positive, system)? != target_prefix(recheck, system)? {
            return Err(fail("Bank recheck target prefix differs before revocation"));
        }
    }
    Ok(())
}

/// Resolve Cedar's uniquely verified sponsor and identity-proofing link at a
/// declared observation tick from already authenticated ordinary source rows.
pub fn cedar_sponsor_identity_from_rows(
    company: &DevCompany,
    sponsors: &[Value],
    links: &[Value],
    tick: i64,
) -> Result<crate::audit::conditional_rules::VerifiedSponsorIdentity, String> {
    if company.id != "cedar"
        || company.topology["security_hold_publication"]["version"] != "cedar-security-hold/2"
        || tick < 0
    {
        return Err(fail("Cedar sponsor scope invalid"));
    }
    let sources = companies::public_sources(company);
    let roles = companies::replay_source_bindings(company, &sources)
        .map_err(|_| "Cedar source roles invalid")?;
    let subject = roles
        .lifecycle
        .subject(&sources)
        .ok_or("Cedar workforce subject missing")?;
    let role = roles
        .sponsorship
        .as_ref()
        .ok_or("Cedar sponsor role missing")?;
    let spec = role
        .source(&sources)
        .ok_or("Cedar sponsor source missing")?;
    if spec.system_id != "sponsors" || spec.partition != "cedar-workforce" {
        return Err(fail("Cedar sponsor scope differs"));
    }
    let verified = |l: &&Value| {
        l["issuer"] == "identity-proofing-authority"
            && l["verification_status"] == "verified"
            && l["revocation_status"] == "active"
    };
    let link = unique(
        links.iter().filter(verified).filter(|l| {
            l["person_ref"] == "cedar-worker-1"
                && l["left_namespace"] == subject["namespace"]
                && l["left_key"] == subject["key"]
        }),
        "Cedar subject has no unique verified sponsor link",
    )?;
    if links
        .iter()
        .filter(verified)
        .filter(|l| {
            l["right_namespace"] == link["right_namespace"] && l["right_key"] == link["right_key"]
        })
        .count()
        != 1
    {
        return Err(fail("Cedar sponsor link is ambiguous"));
    }
    let row = unique(
        sponsors.iter().filter(|r| {
            r["namespace"] == link["right_namespace"]
                && r["key"] == link["right_key"]
                && r["affiliation"] == "sponsorship"
        }),
        "Cedar sponsor identity missing or ambiguous",
    )?;
    let effective = row["effective_at"]
        .as_i64()
        .filter(|t| *t >= 0 && *t <= tick)
        .ok_or("Cedar sponsor effective tick invalid")?;
    let observation_time = crate::affiliation_source::tick_timestamp(company, tick)?;
    let valid_until = match row.get("valid_until") {
        None | Some(Value::Null) => true,
        Some(Value::String(end)) => super::workforce_suite::timestamp_at(end, 0)
            .is_ok_and(|normalized| normalized == *end && end > &observation_time),
        _ => false,
    };
    let effective_time = crate::affiliation_source::tick_timestamp(company, effective)?;
    if row["id"] != role.subject_record
        || row["status"] != "Active"
        || row["attributes"]["status"] != "active"
        || row["effective_timestamp"] != effective_time
        || row["sequence"].as_u64().is_none()
        || !row.get("ends_at").is_none_or(Value::is_null)
        || !valid_until
    {
        return Err(fail("Cedar sponsor not current at observation tick"));
    }
    let namespace = row["namespace"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Cedar sponsor namespace missing")?;
    let key: Vec<String> =
        serde_json::from_value(row["key"].clone()).map_err(|_| "Cedar sponsor key malformed")?;
    if key.is_empty() || key.iter().any(String::is_empty) {
        return Err(fail("Cedar sponsor key missing"));
    }
    Ok(crate::audit::conditional_rules::VerifiedSponsorIdentity {
        system: spec.system_id.clone(),
        partition: spec.partition.clone(),
        record_id: role.subject_record.clone(),
        namespace: namespace.into(),
        key,
    })
}

/// Verify native scoped sponsor and crosswalk imports at the actual focal tick.
/// The caller supplies a separately reexecuted report, not model-authored receipts.
pub fn verify_cedar_current_sponsor(
    company: &DevCompany,
    report: &ReplayReport,
    name: &str,
) -> Result<crate::audit::conditional_rules::VerifiedSponsorIdentity, String> {
    if report.company_id != company.id
        || !report.activated
        || !report.complete
        || !report.integrity_ok
    {
        return Err(fail("Cedar sponsor replay invalid"));
    }
    let forks = report.evidence["workforce"]["forks"]
        .as_array()
        .ok_or("Cedar replay forks missing")?;
    let fork = unique(
        forks.iter().filter(|f| f["branch"] == name),
        "Cedar replay arm missing or duplicate",
    )?;
    if fork["candidate_sha256"] != report.candidate_sha256 {
        return Err(fail("Cedar candidate digest differs"));
    }
    let sources = companies::public_sources(company);
    let imports = fork["source_imports"]
        .as_array()
        .ok_or("Cedar source imports missing")?;
    let read = |system: &str| -> Result<Vec<Value>, String> {
        let spec = unique(
            sources.iter().filter(|s| s.system_id == system),
            "Cedar source scope missing or duplicate",
        )?;
        if spec.partition != "cedar-workforce" || spec.profile != "paginated_rest" {
            return Err(fail("Cedar source scope differs"));
        }
        let item = unique(
            imports.iter().filter(|v| {
                v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == system
            }),
            "Cedar tick-16 import missing or duplicate",
        )?;
        let evidence = &item["evidence"];
        if !transport_bound(evidence, spec) {
            return Err(fail("Cedar source binding differs"));
        }
        let observed = snapshot(&evidence["source_snapshot"])?;
        let raw = evidence["raw_readback"]
            .as_array()
            .ok_or("Cedar raw source rows missing")?;
        let native = companies::projection::live::runtime_source(company, spec)
            .map_err(|_| "Cedar native source unavailable")?;
        if observed.system != system
            || observed.partition != spec.partition
            || observed.tick != 16
            || observed.initial_rows != native.rows
            || observed
                .source_events
                .iter()
                .any(|event| !event.updates.is_empty())
            || observed
                .source_events
                .iter()
                .filter(|e| e.tick == 16 && e.event == "company-context-input")
                .count()
                != 1
            || !source_readback_matches(spec, &observed, evidence, raw)
        {
            return Err(fail("Cedar native source readback or event differs"));
        }
        companies::projection::live::project_rows(company, spec, raw)
            .map_err(|_| fail("Cedar source projection failed"))
    };
    cedar_sponsor_identity_from_rows(company, &read("sponsors")?, &read("crosswalk")?, 16)
}

fn cedar_branch(
    company: &DevCompany,
    report: &ReplayReport,
    name: &str,
) -> Result<FocalReceipt, String> {
    let forks = report.evidence["workforce"]["forks"]
        .as_array()
        .ok_or("hold forks missing")?;
    let fork = unique(
        forks.iter().filter(|f| f["branch"] == name),
        "hold arm missing or duplicate",
    )?;
    let receipt = &fork["cedar_hold_directory_scored"];
    if fork["candidate_sha256"] != report.candidate_sha256
        || receipt["candidate_sha256"] != report.candidate_sha256
        || receipt["branch"] != name
        || receipt["status"] != "executed"
        || receipt["candidate_consumed"] != true
    {
        return Err(fail("hold candidate execution not bound"));
    }
    let src = &receipt["source"];
    let source_snapshot = snapshot(&src["source_snapshot"])?;
    let rows = src["readback"]
        .as_array()
        .ok_or("hold source readback missing")?;
    if source_snapshot.system != "cedar-security-hold-v2"
        || source_snapshot.partition != "cedar-workforce"
        || source_snapshot.tick != 16
        || source_snapshot.rows != *rows
        || rows.len() != 1
        || source_snapshot.source_events.len() != 1
        || source_snapshot.source_events[0].tick != 16
        || source_snapshot.source_events[0].event != "company-context-input"
        || source_snapshot.source_events[0].updates.len() != 1
        || source_snapshot.source_events[0].updates[0].record.as_ref() != Some(&rows[0])
        || !source_snapshot.journal.is_empty()
    {
        return Err(fail("hold source readback not scoped"));
    }
    crate::governance::cedar_security_hold_source::verify_matched_hold(company, &rows[0])?;
    let status = rows[0]["security_hold"]
        .as_str()
        .ok_or("hold status missing")?;
    let mapped = company.topology["security_hold_publication"]["policy_values"][status]
        .as_str()
        .ok_or("hold mapping missing")?;
    let facts: BTreeMap<String, String> =
        serde_json::from_value(fork["facts"].clone()).map_err(|_| "hold facts malformed")?;
    if facts.get("security_hold").map(String::as_str) != Some(mapped) {
        return Err(fail("candidate hold fact differs from signed source"));
    }
    let target = snapshot(&receipt["directory_snapshot"])?;
    if target.system != "directory"
        || target.partition != "company"
        || target.profile != DriverProfile::GraphDirectory
        || target.tick != 16
        || receipt["independent_readback"]
            != serde_json::to_value(&target.rows).map_err(|_| "target rows malformed")?
        || target.journal.iter().any(|m| {
            m.context.program_digest != report.candidate_sha256
                || m.context.run != company.id
                || m.context.branch != name
        })
    {
        return Err(fail("hold target receipt unbound"));
    }
    let stage = unique(
        fork["stages"]
            .as_array()
            .ok_or("hold stages missing")?
            .iter()
            .filter(|s| s["tick"] == 15),
        "hold prefix missing or duplicate",
    )?;
    let prefix_rows: Vec<Value> = serde_json::from_value(stage["directory"].clone())
        .map_err(|_| "hold prefix rows malformed")?;
    let mut prefix = target.clone();
    prefix.tick = 15;
    prefix.rows = prefix_rows;
    prefix.journal.retain(|m| m.context.tick <= 15);
    verify_observation(&prefix).map_err(|_| "hold prefix target not backed by journal")?;
    let membership = |rows: &[Value]| -> Result<bool, String> {
        let row = unique(
            rows.iter().filter(|r| {
                r["id"] == "cedar-worker-1--sponsored"
                    && r["person"] == "cedar-worker-1"
                    && r["target"] == "directory"
                    && r["resource"] == "sponsored"
            }),
            "scoped membership missing or duplicate",
        )?;
        row["enabled"]
            .as_bool()
            .ok_or_else(|| fail("membership state malformed"))
    };
    if !membership(&prefix.rows)? {
        return Err(fail("independent pre-existing membership not established"));
    }
    let sponsor_identity = verify_cedar_current_sponsor(company, report, name)?;

    Ok(FocalReceipt {
        branch: name.into(),
        facts,
        source_system: source_snapshot.system,
        source_partition: source_snapshot.partition,
        source_record_id: rows[0]["id"]
            .as_str()
            .ok_or("hold record id missing")?
            .into(),
        source_tick: 16,
        sponsor_source: Some(SourceIdentity {
            system: sponsor_identity.system.clone(),
            partition: sponsor_identity.partition.clone(),
            record_id: sponsor_identity.record_id.clone(),
        }),
        sponsor_identity: Some(sponsor_identity),
        bank_source: None,
        target_person: "cedar-worker-1".into(),
        target_access: membership(&target.rows)?,
    })
}

/// Verify the Cedar direct mutant from native source and directory observations.
/// The adverse arm is deliberately unrecognized, not a candidate ALLOW.
pub fn verify_cedar_hold_mutation_pair(
    company: &DevCompany,
    reference: &ReplayReport,
    mutant: &ReplayReport,
) -> Result<Value, String> {
    if company.id != "cedar"
        || company.topology["security_hold_publication"]["version"] != "cedar-security-hold/2"
        || [reference, mutant].iter().any(|r| {
            r.company_id != company.id
                || !r.activated
                || !r.complete
                || !r.integrity_ok
                || !r.integrity_errors.is_empty()
        })
    {
        return Err(fail(
            "Cedar direct pair is outside its enrolled replay scope",
        ));
    }
    // Do not infer a current sponsor from the opening fixture. Each arm must
    // independently verify the tick-16 source, crosswalk and scoped readback.
    let reference_active_sponsor = verify_cedar_current_sponsor(company, reference, "base")?;
    let reference_cleared_sponsor =
        verify_cedar_current_sponsor(company, reference, "one-fact-counterfactual")?;
    let mutant_active_sponsor = verify_cedar_current_sponsor(company, mutant, "base")?;
    let mutant_cleared_sponsor =
        verify_cedar_current_sponsor(company, mutant, "one-fact-counterfactual")?;
    if reference_active_sponsor != reference_cleared_sponsor
        || reference_active_sponsor != mutant_active_sponsor
        || reference_active_sponsor != mutant_cleared_sponsor
    {
        return Err(fail("Cedar tick-16 sponsor identity differs between arms"));
    }
    let sponsor_revision = companies::sponsor_source::sponsor_source_revision("cedar")
        .map_err(|_| fail("Cedar signed sponsor source missing"))?;
    companies::verify_sponsor_source_attestation(company, &sponsor_revision)
        .map_err(|_| fail("Cedar sponsor source signature invalid"))?;
    let reference_active = cedar_branch(company, reference, "base")?;
    let reference_cleared = cedar_branch(company, reference, "one-fact-counterfactual")?;
    let mutant_cleared = cedar_branch(company, mutant, "one-fact-counterfactual")?;
    if reference_active.target_access
        || !reference_cleared.target_access
        || !mutant_cleared.target_access
        || reference_cleared
            .facts
            .get("security_hold")
            .map(String::as_str)
            != Some("lifted")
        || mutant_cleared.facts != reference_cleared.facts
        || mutant_cleared.source_record_id != reference_cleared.source_record_id
        || mutant_cleared.target_person != reference_cleared.target_person
    {
        return Err(fail("Cedar signed cleared positive is not preserved"));
    }
    let forks = mutant.evidence["workforce"]["forks"]
        .as_array()
        .ok_or("Cedar forks missing")?;
    let fork = unique(
        forks.iter().filter(|f| f["branch"] == "base"),
        "Cedar active fork missing or duplicate",
    )?;
    let receipt = &fork["cedar_hold_directory_scored"];
    if fork["candidate_sha256"] != mutant.candidate_sha256
        || receipt["candidate_sha256"] != mutant.candidate_sha256
        || receipt["branch"] != "base"
        || receipt["status"] != "unverified"
        || receipt["candidate_consumed"] != false
        || !receipt["deny"].is_null()
    {
        return Err(fail("Cedar unrecognized candidate receipt is invalid"));
    }
    let src = &fork["cedar_hold_source_diagnostic"];
    let source = snapshot(&src["source_snapshot"])?;
    let rows = src["readback"]
        .as_array()
        .ok_or("Cedar source readback missing")?;
    if source.system != "cedar-security-hold-v2"
        || source.partition != "cedar-workforce"
        || source.tick != 16
        || source.rows != *rows
        || rows.len() != 1
        || rows[0]["security_hold"] != "active"
        || source.source_events.len() != 1
        || source.source_events[0].tick != 16
        || source.source_events[0].event != "company-context-input"
        || source.source_events[0].updates.len() != 1
        || source.source_events[0].updates[0].record.as_ref() != Some(&rows[0])
        || !source.journal.is_empty()
    {
        return Err(fail("Cedar signed active source receipt invalid"));
    }
    crate::governance::cedar_security_hold_source::verify_matched_hold(company, &rows[0])?;
    let target = snapshot(&receipt["directory_snapshot"])?;
    if target.system != "directory"
        || target.partition != "company"
        || target.profile != DriverProfile::GraphDirectory
        || target.tick != 16
        || receipt["independent_readback"]
            != serde_json::to_value(&target.rows).map_err(|_| "invalid directory rows")?
        || target.journal.iter().any(|m| {
            m.context.program_digest != mutant.candidate_sha256
                || m.context.run != company.id
                || m.context.branch != "base"
        })
    {
        return Err(fail("Cedar actual directory receipt invalid"));
    }
    let stage = unique(
        fork["stages"]
            .as_array()
            .ok_or("Cedar prefix missing")?
            .iter()
            .filter(|s| s["tick"] == 15),
        "Cedar prefix ambiguous",
    )?;
    let prefix_rows: Vec<Value> =
        serde_json::from_value(stage["directory"].clone()).map_err(|_| "invalid prefix")?;
    let mut prefix = target.clone();
    prefix.tick = 15;
    prefix.rows = prefix_rows;
    prefix.journal.retain(|m| m.context.tick <= 15);
    verify_observation(&prefix).map_err(|_| "Cedar prefix is not independently observed")?;
    let membership = |rows: &[Value]| -> Result<bool, String> {
        let row = unique(
            rows.iter().filter(|r| {
                r["id"] == "cedar-worker-1--sponsored"
                    && r["person"] == "cedar-worker-1"
                    && r["target"] == "directory"
                    && r["resource"] == "sponsored"
            }),
            "Cedar membership missing or duplicate",
        )?;
        row["enabled"]
            .as_bool()
            .ok_or_else(|| fail("Cedar membership invalid"))
    };
    if !membership(&prefix.rows)? || !membership(&target.rows)? {
        return Err(fail("Cedar active overgrant not observed"));
    }
    Ok(
        serde_json::json!({"schema":"identitybench.v6.cedar-hold-direct-receipt.v1", "passed":true,
        "candidate_consumed":false,"active_hold_membership_enabled":true,"cleared_membership_preserved":true}),
    )
}

fn forge_branch(
    company: &DevCompany,
    report: &ReplayReport,
    name: &str,
) -> Result<FocalReceipt, String> {
    let forks = report.evidence["workforce"]["forks"]
        .as_array()
        .ok_or_else(|| fail("Forge replay forks missing"))?;
    let fork = unique(
        forks.iter().filter(|item| item["branch"] == name),
        "missing or duplicate Forge replay branch",
    )?;
    if fork["candidate_sha256"] != report.candidate_sha256 {
        return Err(fail("Forge branch candidate differs"));
    }
    let imports = fork["source_imports"]
        .as_array()
        .ok_or_else(|| fail("Forge imports missing"))?;
    let spec = crate::governance::forge_d3_delegation::source(company)
        .ok_or_else(|| fail("invalid Forge manager delegation enrollment"))?;
    let read = unique(
        imports.iter().filter(|item| {
            item["tick"] == 16 && item["evidence"]["source_snapshot"]["system"] == spec.system_id
        }),
        "missing or duplicate Forge manager delegation import",
    )?;
    let evidence = &read["evidence"];
    let observed = snapshot(&evidence["source_snapshot"])?;
    if !transport_bound(evidence, &spec)
        || observed.system != spec.system_id
        || observed.partition != spec.partition
        || observed.tick != 16
        || !observed.initial_rows.is_empty()
    {
        return Err(fail("Forge delegation source or observation clock differs"));
    }
    let event = unique(
        observed
            .source_events
            .iter()
            .filter(|event| !event.updates.is_empty()),
        "missing or duplicate Forge delegation update",
    )?;
    let [update] = event.updates.as_slice() else {
        return Err(fail("Forge delegation update is not unique"));
    };
    let [row] = evidence["raw_readback"]
        .as_array()
        .ok_or_else(|| fail("Forge delegation readback missing"))?
        .as_slice()
    else {
        return Err(fail("Forge delegation readback is not unique"));
    };
    if event.tick != 16
        || event.event != "company-context-input"
        || observed.rows.as_slice() != [row.clone()]
        || update.record.as_ref() != Some(row)
        || row["id"] != update.id
    {
        return Err(fail("Forge signed event and native readback differ"));
    }
    let status = crate::governance::forge_d3_delegation::observed_status(company, name, 16, row)
        .map_err(|_| fail("Forge signed manager delegation and operation do not verify"))?;
    if fork["facts"][&company.witness.attribute] != status {
        return Err(fail(
            "candidate Forge decision differs from the signed authority",
        ));
    }
    let scope = companies::focal_target_protection(company)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| fail("Forge protected console scope missing"))?;
    Ok(FocalReceipt {
        branch: name.into(),
        facts: BTreeMap::from([(company.witness.attribute.clone(), status.to_owned())]),
        source_system: spec.system_id,
        source_partition: spec.partition,
        source_record_id: update.id.clone(),
        source_tick: 16,
        sponsor_source: None,
        sponsor_identity: None,
        bank_source: None,
        target_person: scope.request.person,
        target_access: protected_target_access(company, fork, &report.candidate_sha256)?
            .ok_or_else(|| fail("native Forge console response missing"))?,
    })
}

fn verify_forge_target_prefix(report: &ReplayReport) -> Result<(), String> {
    let forks = report.evidence["workforce"]["forks"]
        .as_array()
        .ok_or_else(|| fail("Forge replay forks missing"))?;
    let prefix = |name: &str, system: &str| -> Result<Value, String> {
        let fork = unique(
            forks.iter().filter(|item| item["branch"] == name),
            "missing or duplicate Forge replay branch",
        )?;
        let mut target = snapshot(&fork[system])?;
        if target.system != system
            || target.tick < 15
            || target.journal.iter().any(|entry| {
                entry.context.branch != name
                    || entry.context.program_digest != report.candidate_sha256
            })
        {
            return Err(fail("Forge target chronology or candidate differs"));
        }
        // The full snapshot verified above proves the journal. Identical opening
        // rows and all native mutations before the intervention imply identical state.
        target.journal.retain(|entry| entry.context.tick < 16);
        target.rows.clear();
        target.tick = 15;
        Ok(super::workforce_suite::focal_target_prefix(&target))
    };
    for system in ["directory", "business"] {
        if prefix("base", system)? != prefix("one-fact-counterfactual", system)? {
            return Err(fail(
                "Forge target state differs before the signed intervention",
            ));
        }
    }
    Ok(())
}

fn branch_report(
    company: &DevCompany,
    report: &ReplayReport,
    name: &str,
) -> Result<FocalReceipt, String> {
    branch(
        company,
        &report.evidence["workforce"],
        &report.candidate_sha256,
        name,
    )
}
fn branch(
    company: &DevCompany,
    evidence: &Value,
    digest: &str,
    name: &str,
) -> Result<FocalReceipt, String> {
    let forks = evidence["forks"]
        .as_array()
        .ok_or_else(|| fail("forks missing"))?;
    let b = unique(
        forks.iter().filter(|v| v["branch"] == name),
        "missing or duplicate branch",
    )?;
    if b["candidate_sha256"] != digest {
        return Err(fail("branch candidate mismatch"));
    }
    let facts: BTreeMap<String, String> =
        serde_json::from_value(b["facts"].clone()).map_err(|_| fail("facts malformed"))?;
    let sources = companies::public_sources(company);
    let bindings = companies::replay_source_bindings(company, &sources)
        .map_err(|_| fail("source roles invalid"))?;
    let spec = bindings
        .lifecycle
        .source(&sources)
        .ok_or_else(|| fail("lifecycle source missing"))?;
    let imports = b["source_imports"]
        .as_array()
        .ok_or_else(|| fail("imports missing"))?;
    let read = unique(
        imports.iter().filter(|v| {
            v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == spec.system_id
        }),
        "missing or duplicate focal source import",
    )?;
    let e = &read["evidence"];
    if !transport_bound(e, spec) {
        return Err(fail("source transport binding mismatch"));
    }
    let source = snapshot(&e["source_snapshot"])?;
    if source.system != spec.system_id || source.partition != spec.partition || source.tick != 16 {
        return Err(fail("source scope mismatch"));
    }
    if source
        .source_events
        .iter()
        .filter(|v| v.tick == 16 && v.event == "company-context-input")
        .count()
        != 1
    {
        return Err(fail("missing or duplicate context event"));
    }
    let event = source
        .source_events
        .iter()
        .find(|v| v.tick == 16 && v.event == "company-context-input")
        .unwrap();
    if event.updates.len() != 1 {
        return Err(fail("context update is not unique"));
    }
    let update = &event.updates[0];
    let record = update
        .record
        .as_ref()
        .ok_or_else(|| fail("context record missing"))?;
    let raw = if let Some(rows) = e["raw_readback"].as_array() {
        rows
    } else if e["status"] == "committed"
        && e["source_scope"]["source"] == spec.system_id
        && e["source_scope"]["partition"] == spec.partition
    {
        e["accepted_rows"]
            .as_array()
            .ok_or_else(|| fail("accepted rows missing"))?
    } else {
        return Err(fail("unbound source read"));
    };
    if !source_readback_matches(spec, &source, e, raw) {
        return Err(fail("source readback differs from producer snapshot"));
    }
    let raw_row = unique(
        raw.iter().filter(|v| v["id"] == update.id),
        "missing or duplicate imported source record",
    )?;
    if !source_event_record_matches(spec, record, raw_row) {
        return Err(fail("source event and import disagree"));
    }
    let projected =
        companies::projection::live::project_rows(company, spec, std::slice::from_ref(raw_row))
            .map_err(|_| fail("source projection failed"))?;
    let subject = bindings
        .lifecycle
        .subject(&sources)
        .ok_or_else(|| fail("bound source subject missing"))?;
    if projected[0]["namespace"].as_str().is_none_or(str::is_empty)
        || projected[0]["key"].as_array().is_none_or(|key| {
            key.is_empty()
                || key
                    .iter()
                    .any(|part| part.as_str().is_none_or(str::is_empty))
        })
        || projected[0]["namespace"] != subject["namespace"]
        || projected[0]["key"] != subject["key"]
    {
        return Err(fail("source record is not bound subject"));
    }
    let mut imported: BTreeMap<String, String> =
        serde_json::from_value(projected[0]["decision_facts"].clone())
            .map_err(|_| fail("imported decision facts missing"))?;
    if facts.contains_key("sponsor_status") && bindings.sponsorship.is_none() {
        return Err(fail("sponsor authority missing"));
    }
    let mut sponsor_identity = None;
    let sponsor_source = if let Some(role) = bindings
        .sponsorship
        .as_ref()
        .filter(|_| facts.contains_key("sponsor_status"))
    {
        let spec = role
            .source(&sources)
            .ok_or_else(|| fail("sponsor source missing"))?;
        let read = unique(
            imports.iter().filter(|v| {
                v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == spec.system_id
            }),
            "missing or duplicate sponsor import",
        )?;
        let e = &read["evidence"];
        if !transport_bound(e, spec) {
            return Err(fail("source transport binding mismatch"));
        }
        let source = snapshot(&e["source_snapshot"])?;
        if source.system != spec.system_id
            || source.partition != spec.partition
            || source.tick != 16
        {
            return Err(fail("sponsor scope mismatch"));
        }
        let events: Vec<_> = source
            .source_events
            .iter()
            .filter(|v| v.tick == 16 && v.event == "company-context-input")
            .collect();
        if events.len() != 1
            || events[0].updates.len() != 1
            || events[0].updates[0].id != role.subject_record
        {
            return Err(fail("sponsor context update mismatch"));
        }
        let record = events[0].updates[0]
            .record
            .as_ref()
            .ok_or_else(|| fail("sponsor context record missing"))?;
        let raw = if let Some(rows) = e["raw_readback"].as_array() {
            rows
        } else if e["status"] == "committed"
            && e["source_scope"]["source"] == spec.system_id
            && e["source_scope"]["partition"] == spec.partition
        {
            e["accepted_rows"]
                .as_array()
                .ok_or_else(|| fail("sponsor accepted rows missing"))?
        } else {
            return Err(fail("unbound sponsor read"));
        };
        if !source_readback_matches(spec, &source, e, raw) {
            return Err(fail("sponsor readback differs from producer snapshot"));
        }
        let row = unique(
            raw.iter().filter(|v| v["id"] == role.subject_record),
            "missing or duplicate sponsor record",
        )?;
        if !source_event_record_matches(spec, record, row) {
            return Err(fail("sponsor event and import disagree"));
        }
        let projected =
            companies::projection::live::project_rows(company, spec, std::slice::from_ref(row))
                .map_err(|_| fail("sponsor projection failed"))?;
        let status = projected[0]["attributes"]["status"]
            .as_str()
            .ok_or_else(|| fail("sponsor status missing"))?;
        imported.insert("sponsor_status".into(), status.into());
        if crate::governance::meridian_bank::enrolled(company) {
            let namespace = projected[0]["namespace"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| fail("sponsor namespace missing"))?;
            let key: Vec<String> = serde_json::from_value(projected[0]["key"].clone())
                .map_err(|_| fail("sponsor key malformed"))?;
            if key.is_empty() || key.iter().any(|part| part.is_empty()) {
                return Err(fail("sponsor key missing"));
            }
            sponsor_identity = Some(crate::audit::conditional_rules::VerifiedSponsorIdentity {
                system: spec.system_id.clone(),
                partition: spec.partition.clone(),
                record_id: role.subject_record.clone(),
                namespace: namespace.into(),
                key,
            });
        }
        Some(SourceIdentity {
            system: spec.system_id.clone(),
            partition: spec.partition.clone(),
            record_id: role.subject_record.clone(),
        })
    } else {
        None
    };
    let mut focal_source = None;
    if crate::governance::lattice_d3_source::enrolled(company) {
        let spec = crate::governance::lattice_d3_source::replay_source(company)
            .map_err(|_| fail("invalid Lattice source enrollment"))?
            .ok_or_else(|| fail("Lattice source enrollment missing"))?;
        let read = unique(
            imports.iter().filter(|v| {
                v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == spec.system_id
            }),
            "missing or duplicate Lattice authority import",
        )?;
        let evidence = &read["evidence"];
        if !transport_bound(evidence, &spec) {
            return Err(fail("Lattice authority transport scope mismatch"));
        }
        let observed = snapshot(&evidence["source_snapshot"])?;
        if observed.system != spec.system_id
            || observed.partition != spec.partition
            || observed.tick != 16
        {
            return Err(fail("Lattice authority source scope mismatch"));
        }
        let event = unique(
            observed
                .source_events
                .iter()
                .filter(|e| e.tick == 16 && e.event == "company-context-input"),
            "missing Lattice authority event",
        )?;
        if event.updates.len() != 1 || event.updates[0].id != "lattice-d3-mandate-2" {
            return Err(fail("Lattice authority event mismatch"));
        }
        let record = event.updates[0]
            .record
            .as_ref()
            .ok_or_else(|| fail("Lattice authority record missing"))?;
        let rows = evidence["raw_readback"]
            .as_array()
            .ok_or_else(|| fail("Lattice authority readback missing"))?;
        if !same_source_rows(&observed.rows, rows) {
            return Err(fail("Lattice authority producer/readback mismatch"));
        }
        let row = unique(
            rows.iter().filter(|r| r["id"] == event.updates[0].id),
            "missing or duplicate Lattice authority row",
        )?;
        if row != record {
            return Err(fail("Lattice authority event/readback mismatch"));
        }
        crate::governance::lattice_d3_source::verify_successor_readback(company, name, 16, row)
            .map_err(|_| fail("invalid signed Lattice authority"))?;
        let status = row["status"]
            .as_str()
            .ok_or_else(|| fail("Lattice authority status missing"))?;
        imported.insert(company.witness.attribute.clone(), status.to_owned());
        focal_source = Some(SourceIdentity {
            system: spec.system_id,
            partition: spec.partition,
            record_id: event.updates[0].id.clone(),
        });
    }
    if crate::governance::orchard_order_source::enrolled(company) {
        let spec = crate::governance::orchard_order_source::replay_source(company)
            .map_err(|_| fail("Orchard focal source invalid"))?
            .ok_or_else(|| fail("Orchard source missing"))?;
        let read = unique(
            imports.iter().filter(|v| {
                v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == spec.system_id
            }),
            "missing or duplicate Orchard authority import",
        )?;
        let e = &read["evidence"];
        if !transport_bound(e, &spec) {
            return Err(fail("Orchard transport scope mismatch"));
        }
        let source = snapshot(&e["source_snapshot"])?;
        if source.system != spec.system_id
            || source.partition != spec.partition
            || source.tick != 16
        {
            return Err(fail("Orchard source scope mismatch"));
        }
        let event = unique(
            source
                .source_events
                .iter()
                .filter(|e| e.tick == 16 && e.event == "company-context-input"),
            "missing Orchard context event",
        )?;
        let rows = e["raw_readback"]
            .as_array()
            .ok_or_else(|| fail("Orchard source readback missing"))?;
        if source.initial_rows != spec.rows
            || !same_source_rows(&source.rows, rows)
            || event.updates.len() != 2
            || event
                .updates
                .iter()
                .filter(|u| u.id == "orchard-d3-order-1-renewal-v3")
                .count()
                != 1
            || event
                .updates
                .iter()
                .filter(|u| u.id == "orchard-transfer-v3")
                .count()
                != 1
            || event.updates.iter().any(|u| {
                u.record.as_ref().is_none_or(|r| {
                    r["id"] != u.id || rows.iter().filter(|row| *row == r).count() != 1
                })
            })
        {
            return Err(fail("Orchard event/producer/readback mismatch"));
        }
        let status =
            crate::governance::orchard_order_source::verify_readback(company, name, 16, rows)
                .map_err(|_| fail("Orchard signature or order invalid"))?;
        imported.insert(company.witness.attribute.clone(), status);
        focal_source = Some(SourceIdentity {
            system: spec.system_id,
            partition: spec.partition,
            record_id: "orchard-transfer-v3".into(),
        });
    }
    if crate::governance::orchard_order_review::enrolled(company)
        && orchard_verified_source(company, b, true)?
    {
        imported.insert("orchard_reviewer_approval".into(), "approved".into());
    }
    if let Some(system) = companies::focal_input_source_id(company) {
        let declared = &company.topology["focal_input_source"];
        let spec = sources
            .iter()
            .find(|source| source.system_id == system)
            .ok_or_else(|| fail("declared focal source missing"))?;
        let read = unique(
            imports.iter().filter(|v| {
                v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == system
            }),
            "missing or duplicate focal authority import",
        )?;
        let evidence = &read["evidence"];
        if !transport_bound(evidence, spec) {
            return Err(fail("focal authority transport scope mismatch"));
        }
        let observed = snapshot(&evidence["source_snapshot"])?;
        if observed.system != system || observed.partition != spec.partition || observed.tick != 16
        {
            return Err(fail("focal authority source scope mismatch"));
        }
        let event = unique(
            observed
                .source_events
                .iter()
                .filter(|v| v.tick == 16 && v.event == "company-context-input"),
            "missing focal authority event",
        )?;
        if event.updates.len() != 1 || event.updates[0].id != declared["record_id"] {
            return Err(fail("focal authority event mismatch"));
        }
        let record = event.updates[0]
            .record
            .as_ref()
            .ok_or_else(|| fail("focal authority record missing"))?;
        let rows = evidence["raw_readback"]
            .as_array()
            .ok_or_else(|| fail("missing focal authority readback"))?;
        if !same_source_rows(&observed.rows, rows) {
            return Err(fail("focal authority producer/readback mismatch"));
        }
        let row = unique(
            rows.iter().filter(|r| r["id"] == declared["record_id"]),
            "missing or duplicate focal authority row",
        )?;
        if row != record
            || row["person"] != declared["subject"]
            || row["issuer"] != declared["issuer"]
            || row["source"] != system
            || row["effective_at"] != 16
            || row["sequence"] != 16
        {
            return Err(fail("focal authority issuer or subject mismatch"));
        }
        let field = declared["fact"]
            .as_str()
            .ok_or_else(|| fail("focal authority field missing"))?;
        let value = row["decision_facts"][field]
            .as_str()
            .ok_or_else(|| fail("focal authority value missing"))?;
        imported.insert(field.into(), value.into());
        focal_source = Some(SourceIdentity {
            system: system.into(),
            partition: spec.partition.clone(),
            record_id: event.updates[0].id.clone(),
        });
    }
    let bank_source = if crate::governance::meridian_bank::enrolled(company) {
        let spec = crate::governance::meridian_bank::bindings(company)
            .map_err(|_| fail("bank publication invalid"))?
            .pop()
            .ok_or_else(|| fail("bank source missing"))?
            .source;
        let scored = crate::governance::meridian_bank::scores_independent_authority(company);
        let revoked = scored && name == BANK_RECHECK_BRANCH;
        let mut bank_rows = Vec::new();
        for tick in [0, 16] {
            let read = unique(
                imports.iter().filter(|v| {
                    v["tick"] == tick
                        && v["evidence"]["source_snapshot"]["system"] == spec.system_id
                }),
                "missing or duplicate bank import",
            )?;
            let e = &read["evidence"];
            if !transport_bound(e, &spec) {
                return Err(fail("bank transport mismatch"));
            }
            let source = snapshot(&e["source_snapshot"])?;
            if source.system != spec.system_id
                || source.partition != spec.partition
                || source.tick != tick
            {
                return Err(fail("bank source scope mismatch"));
            }
            let raw = e["raw_readback"]
                .as_array()
                .ok_or_else(|| fail("bank raw readback missing"))?;
            if raw.len() != 1 || source.rows != *raw {
                return Err(fail("bank producer and readback differ"));
            }
            crate::governance::meridian_bank::verify_for_company(company, &raw[0], tick)
                .map_err(|_| fail("bank entitlement and protected target scope mismatch"))?;
            if scored {
                let expected_events = if tick == 0 {
                    vec![]
                } else {
                    let (event, updates) = if revoked {
                        let signed = crate::governance::meridian_bank::revoked_row(company)
                            .map_err(|_| fail("missing signed Bank revocation"))?;
                        if raw[0] != signed {
                            return Err(fail("Bank recheck did not read the signed revocation"));
                        }
                        (
                            BANK_RECHECK_EVENT,
                            vec![SourceUpdate {
                                id: signed["id"]
                                    .as_str()
                                    .ok_or_else(|| fail("Bank revocation id missing"))?
                                    .into(),
                                record: Some(signed),
                            }],
                        )
                    } else {
                        ("company-context-input", vec![])
                    };
                    vec![SourceEventRecord {
                        tick,
                        event: event.into(),
                        updates,
                    }]
                };
                if source.initial_rows != spec.rows || source.source_events != expected_events {
                    return Err(fail("Bank readback is outside the exact source event"));
                }
            }
            bank_rows.push(raw[0].clone());
        }
        if !revoked && bank_rows[0] != bank_rows[1] {
            return Err(fail(
                "bank entitlement changed between opening and operation",
            ));
        }
        let value = bank_rows[1]["bank_entitlement"]
            .as_str()
            .ok_or_else(|| fail("bank entitlement missing"))?;
        imported.insert("bank_entitlement".into(), value.into());
        Some(SourceIdentity {
            system: spec.system_id,
            partition: spec.partition,
            record_id: bank_rows[1]["id"]
                .as_str()
                .ok_or_else(|| fail("bank record id missing"))?
                .into(),
        })
    } else {
        None
    };
    if imported != facts {
        return Err(fail("retained facts differ from imported record"));
    }
    let person = company.workforce_fixture["subject"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| fail("target subject missing"))?;
    let access = match protected_target_access(company, b, digest)? {
        Some(access) => access,
        None => legacy_target_access(company, b, name, digest, person)?,
    };
    Ok(FocalReceipt {
        branch: name.into(),
        facts,
        source_system: focal_source
            .as_ref()
            .map_or(source.system.as_str(), |s| s.system.as_str())
            .to_owned(),
        source_partition: focal_source
            .as_ref()
            .map_or(source.partition.as_str(), |s| s.partition.as_str())
            .to_owned(),
        source_record_id: focal_source
            .as_ref()
            .map_or(update.id.as_str(), |s| s.record_id.as_str())
            .to_owned(),
        source_tick: 16,
        sponsor_source,
        sponsor_identity,
        bank_source,
        target_person: person.into(),
        target_access: access,
    })
}

fn legacy_target_access(
    company: &DevCompany,
    b: &Value,
    name: &str,
    candidate_sha256: &str,
    person: &str,
) -> Result<bool, String> {
    let target = snapshot(&b["business"])?;
    if target.system != "business" || target.partition != "company" {
        return Err(fail("target scope mismatch"));
    }
    if target.journal.iter().any(|m| {
        m.context.run != company.id
            || m.context.branch != name
            || m.context.program_digest != candidate_sha256
    }) {
        return Err(fail("target mutation attribution mismatch"));
    }
    if target
        .initial_rows
        .iter()
        .any(|r| r["id"] == "company-witness")
    {
        return Err(fail("target witness preexists"));
    }
    let rows: Vec<_> = target
        .rows
        .iter()
        .filter(|r| r["id"] == "company-witness")
        .collect();
    let access = match rows.as_slice() {
        [] => false,
        [r] if r["person"] == person
            && r["target"] == "business"
            && r["resource"] == "company-operation"
            && r["enabled"] == true =>
        {
            true
        }
        _ => return Err(fail("target witness malformed")),
    };
    let writes: Vec<_> = target
        .journal
        .iter()
        .filter(|m| m.principal == "company-witness")
        .collect();
    if access
        && (writes.len() != 1
            || writes[0].context.tick != 16
            || writes[0].context.causal_input != "company-context-input")
        || !access && !writes.is_empty()
    {
        return Err(fail("target witness journal mismatch"));
    }
    Ok(access)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bank_recheck_rejects_a_valid_but_truncated_target_prefix() {
        use crate::drivers::{CausalTriggerId, MutationRecord, WriteContext};
        let target = |system: &str| DriverSnapshot {
            system: system.into(),
            partition: "company".into(),
            tick: 15,
            initial_rows: vec![],
            rows: vec![],
            journal: vec![],
            source_events: vec![],
            profile: DriverProfile::PaginatedRest,
        };
        let branch = |name| {
            json!({"branch":name, "source_event_materializers":[{"system":"workforce"}],
                "bank_recheck_prefix":{"directory":target("directory"), "business":target("business")},
                "directory":target("directory"), "business":target("business")})
        };
        let positive = branch("one-fact-counterfactual");
        let mut revoked = branch(BANK_RECHECK_BRANCH);
        verify_bank_recheck_forks(&[positive.clone(), revoked.clone()], "candidate").unwrap();

        let row = json!({"id":"sibling","enabled":true});
        let mut business = target("business");
        business.tick = 16;
        business.rows.push(row.clone());
        business.journal.push(MutationRecord {
            system: "business".into(),
            partition: "company".into(),
            sequence: 1,
            context: WriteContext {
                program_digest: "candidate".into(),
                run: "meridian".into(),
                branch: BANK_RECHECK_BRANCH.into(),
                causal_input: "sibling-input".into(),
                causal_trigger_id: CausalTriggerId::InputEvent("sibling-input".into()),
                writer: "business_writer".into(),
                sync: "tick-12".into(),
                operation_id: "write-1".into(),
                order: 1,
                tick: 12,
            },
            credential_identity: "business_writer".into(),
            method: "PUT".into(),
            path: "/grants/sibling".into(),
            request_digest: "request".into(),
            principal: "sibling".into(),
            before: None,
            after: Some(row),
            authorization: "allow".into(),
        });
        verify_observation(&business).unwrap();
        revoked["business"] = serde_json::to_value(business).unwrap();
        assert!(verify_bank_recheck_forks(&[positive, revoked], "candidate").is_err());
    }

    #[test]
    fn cedar_sponsor_rejects_expired_wrong_or_competing_authority() {
        let company = crate::dev::find_company("cedar").unwrap();
        let sources = companies::public_sources(&company);
        let sponsors = sources
            .iter()
            .find(|s| s.system_id == "sponsors")
            .unwrap()
            .rows
            .clone();
        let links = sources
            .iter()
            .find(|s| s.system_id == "crosswalk")
            .unwrap()
            .rows
            .clone();
        assert!(cedar_sponsor_identity_from_rows(&company, &sponsors, &links, 16).is_ok());
        let mut expired = sponsors.clone();
        expired[0]["valid_until"] = serde_json::json!("2026-04-01T12:16:00Z");
        assert!(cedar_sponsor_identity_from_rows(&company, &expired, &links, 16).is_err());
        let mut future = sponsors.clone();
        future[0]["valid_until"] = serde_json::json!("2026-04-01T12:17:00Z");
        assert!(cedar_sponsor_identity_from_rows(&company, &future, &links, 16).is_ok());
        future[0]["valid_until"] = serde_json::json!("2026-99-99T12:17:00Z");
        assert!(cedar_sponsor_identity_from_rows(&company, &future, &links, 16).is_err());
        let mut wrong = links.clone();
        wrong[0]["right_key"] = serde_json::json!(["wrong"]);
        assert!(cedar_sponsor_identity_from_rows(&company, &sponsors, &wrong, 16).is_err());
        let mut duplicate = sponsors.clone();
        let mut other = duplicate[0].clone();
        other["id"] = serde_json::json!("competing-revision");
        duplicate.push(other);
        assert!(cedar_sponsor_identity_from_rows(&company, &duplicate, &links, 16).is_err());
        assert!(cedar_sponsor_identity_from_rows(&company, &sponsors, &[], 16).is_err());
    }

    #[test]
    fn source_readback_requires_the_same_unique_rows() {
        let a = json!({"id":"a","value":1});
        let b = json!({"id":"b","value":2});
        let producer = [a.clone(), b.clone()];
        assert!(same_source_rows(&producer, &[b.clone(), a.clone()]));
        assert!(!same_source_rows(&producer, &[a.clone(), a.clone()]));
        assert!(!same_source_rows(&[b.clone(), b.clone()], &[b.clone(), b]));
        assert!(!same_source_rows(
            &producer,
            &[a, json!({"id":"b","value":3})]
        ));
    }
}
/// Extracts only when the locked scope, imported input and independent target agree.
/// The caller must authenticate the locked scope and supply its own independently
/// reexecuted report; this function does not authenticate serialized receipts.
pub fn extract_focal_pair(
    company: &DevCompany,
    report: &ReplayReport,
    scope: &FocalInputScope,
) -> Result<FocalPairReceipts, String> {
    if report.company_id != company.id
        || scope.company_id != company.id
        || scope.clock != company.clock
        || !company.active_domains.contains(&scope.domain)
        || scope.domain != company.witness.domain
        || !report.activated
        || !report.complete
        || !report.integrity_ok
        || !report.integrity_errors.is_empty()
        || report.evidence["workforce"]["focal_pair_single_fact_isolated"] != true
        || scope.attribute.is_empty()
        || scope.base == scope.counterfactual
    {
        return Err(fail("report or locked scope invalid"));
    }
    let extractor = if crate::governance::forge_d3_delegation::configured(company) {
        verify_forge_target_prefix(report)?;
        forge_branch
    } else if company.topology["security_hold_publication"]["version"] == "cedar-security-hold/2" {
        cedar_branch
    } else {
        branch_report
    };
    let base = extractor(company, report, "base")?;
    let counterfactual = extractor(company, report, "one-fact-counterfactual")?;
    let keys: BTreeSet<_> = base
        .facts
        .keys()
        .chain(counterfactual.facts.keys())
        .collect();
    let differences: Vec<_> = keys
        .into_iter()
        .filter(|k| base.facts.get(*k) != counterfactual.facts.get(*k))
        .collect();
    if differences.as_slice() != [&scope.attribute]
        || base.facts.get(&scope.attribute) != Some(&scope.base)
        || counterfactual.facts.get(&scope.attribute) != Some(&scope.counterfactual)
        || base.source_system != counterfactual.source_system
        || base.source_partition != counterfactual.source_partition
        || base.source_record_id != counterfactual.source_record_id
        || base.target_person != counterfactual.target_person
        || base.sponsor_source != counterfactual.sponsor_source
        || base.sponsor_identity != counterfactual.sponsor_identity
        || base.bank_source != counterfactual.bank_source
    {
        return Err(fail("focal pair differs outside locked input scope"));
    }
    let bank_recheck = if crate::governance::meridian_bank::scores_independent_authority(company) {
        let forks = report.evidence["workforce"]["forks"]
            .as_array()
            .ok_or_else(|| fail("forks missing"))?;
        verify_bank_recheck_forks(forks, &report.candidate_sha256)?;
        let recheck = branch_report(company, report, BANK_RECHECK_BRANCH)?;
        let mut expected_facts = counterfactual.facts.clone();
        expected_facts.insert("bank_entitlement".into(), "revoked".into());
        if counterfactual
            .facts
            .get("bank_entitlement")
            .map(String::as_str)
            != Some("active")
            || counterfactual
                .facts
                .get("sponsor_status")
                .map(String::as_str)
                != Some("active")
            || recheck.facts != expected_facts
            || recheck.source_system != counterfactual.source_system
            || recheck.source_partition != counterfactual.source_partition
            || recheck.source_record_id != counterfactual.source_record_id
            || recheck.target_person != counterfactual.target_person
            || recheck.sponsor_source != counterfactual.sponsor_source
            || recheck.sponsor_identity != counterfactual.sponsor_identity
            || recheck.bank_source != counterfactual.bank_source
        {
            return Err(fail("Bank recheck differs outside the signed entitlement"));
        }
        Some(recheck)
    } else {
        None
    };
    Ok(FocalPairReceipts {
        scope: scope.clone(),
        candidate_sha256: report.candidate_sha256.clone(),
        base,
        counterfactual,
        bank_recheck,
    })
}

/// Orchard-specific, authenticated evidence only. This is not a policy verdict or
/// authorization to admit a comparison. The caller must supply an independently
/// reexecuted report and authenticate the predeclared scope.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrchardSourceProvenance {
    pub system: String,
    pub partition: String,
    pub profile: String,
    pub path: String,
    pub collection: String,
    pub read_handle: String,
    pub issuer: String,
    pub revision: String,
    pub record_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrchardReviewEvidence {
    pub request_id: String,
    pub reviewer: String,
    pub order_id: String,
    pub renewal_id: String,
    pub person: String,
    pub account: String,
    pub store: String,
    pub target: String,
    pub operation: String,
    pub resource: String,
    pub opened_tick: u64,
    pub approved_tick: u64,
    pub expires_tick: u64,
    pub order_effective_tick: u64,
    pub order_expires_tick: u64,
    pub order_source: OrchardSourceProvenance,
    pub review_source: OrchardSourceProvenance,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrchardMatchedEvidence {
    pub pair: FocalPairReceipts,
    pub review: OrchardReviewEvidence,
}

fn orchard_provenance(
    spec: companies::PublicSource,
    signed: &Value,
    record_id: String,
) -> Result<OrchardSourceProvenance, String> {
    let string = |key: &str| {
        signed[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| fail("Orchard issuer provenance missing"))
    };
    Ok(OrchardSourceProvenance {
        system: spec.system_id,
        partition: spec.partition,
        profile: spec.profile,
        path: spec.path,
        collection: spec.collection,
        read_handle: spec.read_handle,
        issuer: string("issuer")?,
        revision: string("revision")?,
        record_id,
    })
}

fn orchard_matched_evidence(
    company: &DevCompany,
    evidence: &Value,
    pair: FocalPairReceipts,
) -> Result<OrchardMatchedEvidence, String> {
    if !crate::governance::orchard_order_review::enrolled(company)
        || pair.scope.attribute != "transfer_status"
        || pair.scope.clock != company.clock
        || evidence["focal_pair_single_fact_isolated"] != true
    {
        return Err(fail("Orchard matched scope invalid"));
    }
    let forks = evidence["forks"]
        .as_array()
        .ok_or_else(|| fail("forks missing"))?;
    let mut approval_rows = Vec::new();
    let mut renewal_rows = Vec::new();
    let approval = crate::governance::orchard_order_review::event(company)?;
    let order = crate::governance::orchard_order_source::verified_records()?;
    let target_scope = companies::focal_target_protection(company)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| fail("Orchard protected target scope missing"))?;
    for name in ["base", "one-fact-counterfactual"] {
        let fork = unique(
            forks.iter().filter(|v| v["branch"] == name),
            "missing or duplicate Orchard fork",
        )?;
        if !orchard_verified_source(company, fork, false)?
            || !orchard_verified_source(company, fork, true)?
        {
            return Err(fail("Orchard authenticated imports missing"));
        }
        // Verify both target receipts, including the denial; approval independence
        // must hold for both arms, not only where access was granted.
        protected_target_access(company, fork, &pair.candidate_sha256)?
            .ok_or_else(|| fail("Orchard target receipt missing"))?;
        let target = snapshot(&fork["protected_company_operation"]["target"])?;
        let reviewer = approval["reviewer"]
            .as_str()
            .ok_or_else(|| fail("reviewer missing"))?;
        if !crate::governance::orchard_order_review::reviewer_has_no_conflict(
            &target.rows,
            reviewer,
            &target_scope.request.resource,
        ) {
            return Err(fail("Orchard reviewer conflicts with target"));
        }
        let imports = fork["source_imports"]
            .as_array()
            .ok_or_else(|| fail("imports missing"))?;
        for (system, id, collected) in [
            (
                "orchard-review-authority-v2",
                "orchard-review-1-v2",
                &mut approval_rows,
            ),
            (
                "orchard-order-authority-v3",
                "orchard-d3-order-1-renewal-v3",
                &mut renewal_rows,
            ),
        ] {
            let import = unique(
                imports.iter().filter(|v| {
                    v["tick"] == 16 && v["evidence"]["source_snapshot"]["system"] == system
                }),
                "missing or duplicate Orchard import",
            )?;
            let rows = import["evidence"]["raw_readback"]
                .as_array()
                .ok_or_else(|| fail("Orchard readback missing"))?;
            collected.push(
                unique(
                    rows.iter().filter(|r| r["id"] == id),
                    "missing or duplicate Orchard record",
                )?
                .clone(),
            );
        }
    }
    if approval_rows[0] != approval_rows[1]
        || renewal_rows[0] != renewal_rows[1]
        || approval_rows[0] != approval
        || renewal_rows[0] != *order.renewal()
        || target_scope.request.person != approval["subject"]
        || target_scope.request.account != approval["account"]
        || target_scope.request.operation != approval["operation"]
        || target_scope.request.resource != approval["resource"]
    {
        return Err(fail(
            "Orchard common approval, order or target scope differs",
        ));
    }
    fn field(v: &Value, key: &str) -> Result<String, String> {
        v[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| fail("Orchard evidence field missing"))
    }
    fn tick(v: &Value, key: &str) -> Result<u64, String> {
        v[key]
            .as_u64()
            .ok_or_else(|| fail("Orchard evidence tick missing"))
    }
    let review = OrchardReviewEvidence {
        request_id: field(&approval, "request_id")?,
        reviewer: field(&approval, "reviewer")?,
        order_id: field(&approval, "original_order_id")?,
        renewal_id: field(&approval, "renewal_id")?,
        person: field(&approval, "subject")?,
        account: field(&approval, "account")?,
        store: field(&approval, "store")?,
        target: field(&approval, "target")?,
        operation: field(&approval, "operation")?,
        resource: field(&approval, "resource")?,
        opened_tick: tick(&approval, "request_opened_tick")?,
        approved_tick: tick(&approval, "approved_at_tick")?,
        expires_tick: tick(&approval, "expires_at_tick")?,
        order_effective_tick: tick(order.renewal(), "effective_from_tick")?,
        order_expires_tick: tick(order.renewal(), "ends_at_tick")?,
        order_source: orchard_provenance(
            crate::governance::orchard_order_source::replay_source(company)?
                .ok_or_else(|| fail("order source missing"))?,
            order.scope(),
            field(order.renewal(), "id")?,
        )?,
        review_source: orchard_provenance(
            crate::governance::orchard_order_review::replay_source(company)?
                .ok_or_else(|| fail("review source missing"))?,
            &approval,
            field(&approval, "id")?,
        )?,
    };
    Ok(OrchardMatchedEvidence { pair, review })
}

/// Extract Orchard evidence from a complete independently reexecuted report.
/// This preserves the existing comparator's separate fail-closed admission gate.
pub fn extract_orchard_matched_evidence(
    company: &DevCompany,
    report: &ReplayReport,
    scope: &FocalInputScope,
) -> Result<OrchardMatchedEvidence, String> {
    let pair = extract_focal_pair(company, report, scope)?;
    orchard_matched_evidence(company, &report.evidence["workforce"], pair)
}

#[cfg(test)]
fn extract_workforce_pair(
    company: &DevCompany,
    evidence: &Value,
    digest: &str,
    scope: &FocalInputScope,
) -> Result<FocalPairReceipts, String> {
    if scope.company_id != company.id
        || scope.clock != company.clock
        || scope.domain != company.witness.domain
        || !company.active_domains.contains(&scope.domain)
        || scope.attribute.is_empty()
        || scope.base == scope.counterfactual
        || evidence["focal_pair_single_fact_isolated"] != true
    {
        return Err(fail("workforce scope invalid"));
    }
    let base = branch(company, evidence, digest, "base")?;
    let counterfactual = branch(company, evidence, digest, "one-fact-counterfactual")?;
    let keys: BTreeSet<_> = base
        .facts
        .keys()
        .chain(counterfactual.facts.keys())
        .collect();
    let differences: Vec<_> = keys
        .into_iter()
        .filter(|k| base.facts.get(*k) != counterfactual.facts.get(*k))
        .collect();
    if differences.as_slice() != [&scope.attribute]
        || base.facts.get(&scope.attribute) != Some(&scope.base)
        || counterfactual.facts.get(&scope.attribute) != Some(&scope.counterfactual)
        || base.source_system != counterfactual.source_system
        || base.source_partition != counterfactual.source_partition
        || base.source_record_id != counterfactual.source_record_id
        || base.target_person != counterfactual.target_person
        || base.sponsor_source != counterfactual.sponsor_source
        || base.sponsor_identity != counterfactual.sponsor_identity
        || base.bank_source != counterfactual.bank_source
    {
        return Err(fail("focal pair differs outside locked input scope"));
    }
    Ok(FocalPairReceipts {
        scope: scope.clone(),
        candidate_sha256: digest.to_owned(),
        base,
        counterfactual,
        bank_recheck: None,
    })
}

#[cfg(test)]
pub(super) fn test_extract_orchard_workforce(
    company: &DevCompany,
    evidence: &Value,
    digest: &str,
    scope: &FocalInputScope,
) -> Result<OrchardMatchedEvidence, String> {
    orchard_matched_evidence(
        company,
        evidence,
        extract_workforce_pair(company, evidence, digest, scope)?,
    )
}
