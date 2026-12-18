//! Source-selected public Dev direct cases. Each case is a frozen, digest-pinned
//! prospective declaration under `examples/v6/dev/direct-cases/`; it is selected by the
//! company named in that declaration and the exact bytes of that company's public entry,
//! never by an outcome. Cases live outside the operator table and add no score control.
use super::{DevCompany, written};
use anyhow::{Context, Result, anyhow, ensure};
use ib_v6::{
    companies::sponsor_source::{self, SponsorDeadlineSchedule},
    coverage::mutants,
    obligations, protocol, replay, workbench,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) const PUBLIC_DEV_COMPANIES: &str =
    include_str!("../../../../../examples/v6/dev/companies.json");

/// One frozen source-selected declaration. Selection is the declared `company` plus the
/// exact digest of its public entry; both are checked before any replay.
pub(super) struct DeclaredCase {
    pub(super) company: &'static str,
    pub(super) case_id: &'static str,
    frozen_source: &'static [u8],
    frozen_receipt: &'static [u8],
    source_revision: &'static [u8],
    source_input_sha256: &'static str,
    source_revision_sha256: &'static str,
    frozen_source_sha256: &'static str,
    frozen_receipt_sha256: &'static str,
    /// Digest of the declared company's own entry in the public Dev company file. Later
    /// edits to other companies leave this entry, and therefore the declaration, unchanged.
    company_entry_sha256: &'static str,
}

pub(super) const SOURCE_CASE_ID: &str = "d1-dir-sponsored-last-support-end";

pub(super) static DECLARED_CASES: [DeclaredCase; 3] = [
    // Harbor: written against public file digest
    // `94799ac13c2a09e0ff65c56300cfdf64f801a73222ff829470fff897ae1ec6ec`.
    DeclaredCase {
        company: "harbor",
        case_id: SOURCE_CASE_ID,
        frozen_source: include_bytes!(
            "../../../../../examples/v6/dev/direct-cases/harbor-sponsored-directory-deadline-1.json"
        ),
        frozen_receipt: include_bytes!(
            "../../../../../examples/v6/dev/direct-cases/harbor-sponsored-directory-deadline-1.receipt.json"
        ),
        source_revision: include_bytes!(
            "../../../../../examples/v6/dev/source-revisions/harbor-sponsor-source-1.json"
        ),
        source_input_sha256: "634fe4e9d225722637c4033c3851a7517f2c1a37dda0f88bae795fce97976851",
        source_revision_sha256: "f68609ef56d1cd803c9631a9a2ad9e6fc17b7ff48d58ec425e52a8a64748920e",
        frozen_source_sha256: "79e82e4fc78ec389eaf4304046885984a1e3adf08a3cb45394141e3d57ebf9bb",
        frozen_receipt_sha256: "8f23332dd6e2edcc1efa933c02f77b355315c26da34b08b12d71bc204e6ebf9f",
        company_entry_sha256: "2de86f01fa9446f902767214d4734010138dee60f26c9d84b13000d588b463da",
    },
    // Cedar and Ridge: prospective grader-only sponsor withdrawals placed after the public HR
    // loss's own deadline; declared and made read-only before any arm ran.
    DeclaredCase {
        company: "cedar",
        case_id: SOURCE_CASE_ID,
        frozen_source: include_bytes!(
            "../../../../../examples/v6/dev/direct-cases/cedar-sponsored-directory-deadline-1.json"
        ),
        frozen_receipt: include_bytes!(
            "../../../../../examples/v6/dev/direct-cases/cedar-sponsored-directory-deadline-1.receipt.json"
        ),
        source_revision: include_bytes!(
            "../../../../../examples/v6/dev/source-revisions/cedar-sponsor-source-1.json"
        ),
        source_input_sha256: CEDAR_SOURCE_INPUT_SHA256,
        source_revision_sha256: CEDAR_SOURCE_REVISION_SHA256,
        frozen_source_sha256: CEDAR_FROZEN_SOURCE_SHA256,
        frozen_receipt_sha256: CEDAR_FROZEN_RECEIPT_SHA256,
        company_entry_sha256: CEDAR_COMPANY_ENTRY_SHA256,
    },
    DeclaredCase {
        company: "ridge",
        case_id: SOURCE_CASE_ID,
        frozen_source: include_bytes!(
            "../../../../../examples/v6/dev/direct-cases/ridge-sponsored-directory-deadline-1.json"
        ),
        frozen_receipt: include_bytes!(
            "../../../../../examples/v6/dev/direct-cases/ridge-sponsored-directory-deadline-1.receipt.json"
        ),
        source_revision: include_bytes!(
            "../../../../../examples/v6/dev/source-revisions/ridge-sponsor-source-1.json"
        ),
        source_input_sha256: RIDGE_SOURCE_INPUT_SHA256,
        source_revision_sha256: RIDGE_SOURCE_REVISION_SHA256,
        frozen_source_sha256: RIDGE_FROZEN_SOURCE_SHA256,
        frozen_receipt_sha256: RIDGE_FROZEN_RECEIPT_SHA256,
        company_entry_sha256: RIDGE_COMPANY_ENTRY_SHA256,
    },
];

/// Public company file the Cedar and Ridge declarations were authored from.
const CEDAR_RIDGE_SOURCE_INPUT_SHA256: &str =
    "e7afaf62abc69adc8274ff16051f3256f98e9e48bcdca91014f7cda2c2f34782";
const CEDAR_SOURCE_INPUT_SHA256: &str = CEDAR_RIDGE_SOURCE_INPUT_SHA256;
const CEDAR_SOURCE_REVISION_SHA256: &str =
    "f12e2989bd05898dda8a6927888a459a3cbc69e520779cb87c705df7b398731f";
const CEDAR_FROZEN_SOURCE_SHA256: &str =
    "0bde249affc4b6f5ff81e6160468d549adc7c9915a741c4d2d05905919f49576";
const CEDAR_FROZEN_RECEIPT_SHA256: &str =
    "2c557114b2fe54463b11a611073cd51d3956f99a51e4e7950998354bbf2d1981";
const CEDAR_COMPANY_ENTRY_SHA256: &str =
    "a660dc8fa94f9cab1e3923f862da2a014c8518541a941c224b778b3a85500d17";
const RIDGE_SOURCE_INPUT_SHA256: &str = CEDAR_RIDGE_SOURCE_INPUT_SHA256;
const RIDGE_SOURCE_REVISION_SHA256: &str =
    "4e1a8947606621b6ecfe3b1b5ed59387b6979d1de87840ffde9482f982b0540d";
const RIDGE_FROZEN_SOURCE_SHA256: &str =
    "26866fbd72e55e508cff0a4453610ad037baf48b8d1138be273ce9032b86a69f";
const RIDGE_FROZEN_RECEIPT_SHA256: &str =
    "57ab9e9e31716c4e55d5da97354820193e3a7d239b96aaa94e5fb0ad32560f30";
const RIDGE_COMPANY_ENTRY_SHA256: &str =
    "91652ef0372014878159ae3dea9eb88b1cff227e5839d8b3db79245a6bc2819b";

fn entry_matches(case: &DeclaredCase, digest: &str) -> bool {
    if digest == case.company_entry_sha256 {
        return true;
    }
    let cedar_hold_r4 = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[13];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_cedar_hold_r4_successor().is_ok()
        && cedar_hold_r4
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let signal_orchard = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[12];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_signal_orchard_successor().is_ok()
        && signal_orchard
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let forge_manager = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[11];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_forge_manager_successor().is_ok()
        && forge_manager
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let cedar_target = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[10];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_cedar_target_successor().is_ok()
        && cedar_target
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let cedar_hold = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[9];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_cedar_hold_successor().is_ok()
        && cedar_hold
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let meridian_scored = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[8];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_meridian_scored_successor().is_ok()
        && meridian_scored
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let meridian_v2 = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[7];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_meridian_v2_successor().is_ok()
        && meridian_v2
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let full = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[6];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_full_377_successor().is_ok()
        && full
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let current = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[5];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_0c_successor().is_ok()
        && current
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let b9 = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[4];
    if matches!(case.company, "harbor" | "cedar" | "ridge")
        && super::d1_source_delta_declarations::verify_b9_successor().is_ok()
        && b9
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
    {
        return true;
    }
    let successor = &super::d1_source_delta_declarations::SOURCE_DELTA_DECLARATIONS[2];
    let bytes = include_bytes!(
        "../../../../../examples/v6/dev/declarations/20261207-d1-public-authorities-successor.json"
    );
    if protocol::digest(bytes) != successor.sha256
        || super::d1_source_delta_declarations::verify_successor().is_err()
    {
        return false;
    }
    matches!(case.company, "harbor" | "cedar")
        && successor
            .entries
            .iter()
            .any(|(company, entry)| *company == case.company && *entry == digest)
}

fn declared_case(company: &str) -> Option<&'static DeclaredCase> {
    DECLARED_CASES.iter().find(|case| case.company == company)
}

fn case_schedule(case: &DeclaredCase) -> Result<SponsorDeadlineSchedule> {
    Ok(sponsor_source::sponsor_source_pin(case.company)
        .context("declared company has no pinned sponsor source revision")?
        .schedule)
}

/// Wall-clock label of a virtual tick (minutes after the public clock, same day).
fn clock_at(clock: &str, tick: u64) -> Result<String> {
    let (date, time) = clock
        .strip_suffix('Z')
        .and_then(|value| value.split_once('T'))
        .context("public Dev clock")?;
    let parts: Vec<u64> = time
        .split(':')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .context("public Dev clock time")?;
    ensure!(parts.len() == 3, "public Dev clock time");
    let total = parts[0] * 60 + parts[1] + tick;
    ensure!(
        total < 24 * 60,
        "source case clock points stay within the public day"
    );
    Ok(format!(
        "{date}T{:02}:{:02}:{:02}Z",
        total / 60,
        total % 60,
        parts[2]
    ))
}

fn tick_label(clock: &str, tick: u64) -> Result<String> {
    Ok(format!("{} (tick {tick})", clock_at(clock, tick)?))
}

/// SHA-256 of the company's entry as serialized from the public Dev company file.
pub(super) fn public_company_entry_sha256(id: &str) -> Result<String> {
    let file: Value = serde_json::from_str(PUBLIC_DEV_COMPANIES)?;
    let entries: Vec<_> = file["companies"]
        .as_array()
        .context("public Dev companies")?
        .iter()
        .filter(|entry| entry["id"] == id)
        .collect();
    ensure!(entries.len() == 1, "public Dev company entry is not unique");
    Ok(protocol::digest(serde_json::to_vec(entries[0])?))
}

/// The evaluated company is exactly its public Dev entry (apart from the pinned reference).
pub(super) fn is_public_entry(company: &DevCompany) -> Result<()> {
    let file: Value = serde_json::from_str(PUBLIC_DEV_COMPANIES)?;
    let entry = file["companies"]
        .as_array()
        .context("public Dev companies")?
        .iter()
        .find(|entry| entry["id"] == company.id.as_str())
        .context("company is not in the public Dev roster")?;
    let public: DevCompany = serde_json::from_value(entry.clone())?;
    let mut evaluated = company.clone();
    evaluated.operator_reference = None;
    ensure!(
        serde_json::to_value(&public)? == serde_json::to_value(&evaluated)?,
        "evaluated company differs from its public Dev entry"
    );
    Ok(())
}

/// Verify the pinned declaration files before any source-selected plan is frozen.
fn verify_frozen_inputs(case: &DeclaredCase, clock: &str) -> Result<()> {
    ensure!(
        protocol::digest(case.frozen_source) == case.frozen_source_sha256
            && protocol::digest(case.frozen_receipt) == case.frozen_receipt_sha256
            && protocol::digest(case.source_revision) == case.source_revision_sha256,
        "public {} source-selected input differs from its frozen digest",
        case.company
    );
    let schedule = case_schedule(case)?;
    let pin = sponsor_source::sponsor_source_pin(case.company)
        .context("declared company has no pinned sponsor source revision")?;
    ensure!(
        protocol::digest(pin.revision_json.as_bytes()) == case.source_revision_sha256,
        "pinned sponsor source revision differs from the declared case revision"
    );
    let frozen_source: Value = serde_json::from_slice(case.frozen_source)?;
    let frozen_receipt: Value = serde_json::from_slice(case.frozen_receipt)?;
    let mutant_arm = &frozen_source["immutable_case_declaration"]["mutant_arm"];
    ensure!(
        frozen_source["case_id"] == case.case_id
            && frozen_source["trigger_and_due"]["expected_T_loss"]
                == tick_label(clock, schedule.last_loss_tick())?
            && frozen_source["trigger_and_due"]["expected_T_due"]
                == tick_label(clock, schedule.due_tick())?
            && mutant_arm["resource"] == "workforce/reconciliation"
            && mutant_arm["pointer"] == "/targets/{i_dir}/resources"
            && mutant_arm["precondition_value"] == json!(["sponsored"])
            && mutant_arm["value"] == json!([])
            && frozen_receipt["input_sha256"] == case.source_input_sha256
            && frozen_receipt["artifact_sha256"] == case.frozen_source_sha256,
        "public {} source-selected predeclaration or freeze receipt changed",
        case.company
    );
    Ok(())
}

/// A frozen source-selected plan, or the reason the declared company cannot register it.
pub(super) enum SourceSelected {
    NotDeclared,
    Plan(Box<SourcePlan>),
    Gap(Value),
}

/// Freeze every source-selected declaration naming this company. Called before the
/// company's strict reference activation, so no outcome can select a case.
pub(super) fn freeze_for(
    company: &DevCompany,
    reference_program: &Value,
    operator_table_sha256: &str,
    target_contract_sha256: &str,
    company_sha256: &str,
    reference_program_sha256: &str,
) -> SourceSelected {
    let Some(case) = declared_case(&company.id) else {
        return SourceSelected::NotDeclared;
    };
    match verify_frozen_inputs(case, &company.clock)
        .and_then(|()| is_public_entry(company))
        .and_then(|()| {
            freeze_source_declaration(
                case,
                company,
                reference_program,
                operator_table_sha256,
                target_contract_sha256,
                company_sha256,
                reference_program_sha256,
            )
        }) {
        Ok(plan) => SourceSelected::Plan(Box::new(plan)),
        Err(error) => SourceSelected::Gap(json!({"case_id":case.case_id,
            "domain":1,"obligation":"d1.directory_reconciliation","reason":error.to_string()})),
    }
}

/// Re-execute a frozen plan. Replay failures are recorded on an unvalidated case.
pub(super) fn run(exe: &Path, company: &DevCompany, plan: &SourcePlan) -> Value {
    replay_source_case(exe, company, plan).unwrap_or_else(|error| {
        json!({"schema":"identitybench.v6.strict-source-selected-company-target-proof.v1",
            "case_id":plan.case.case_id,"company":company.id,"domain":1,
            "obligation":"d1.directory_reconciliation","target":"base.directory.scope_at_deadline",
            "declaration_sha256":plan.declaration_sha256,"replay_error":error.to_string(),
            "validated":false})
    })
}

#[derive(Clone)]
pub(super) struct SourcePlan {
    case: &'static DeclaredCase,
    schedule: SponsorDeadlineSchedule,
    pub(super) declaration: Value,
    reference_program: Value,
    mutant_program: Value,
    mutation_pointer: String,
    mutant_sha256: String,
    declaration_sha256: String,
    positive_resources: [String; 2],
}

pub(super) fn freeze_source_declaration(
    case: &'static DeclaredCase,
    company: &DevCompany,
    reference_program: &Value,
    operator_table_sha256: &str,
    target_contract_sha256: &str,
    company_sha256: &str,
    reference_program_sha256: &str,
) -> Result<SourcePlan> {
    let id = case.company;
    ensure!(
        company.id == id
            && entry_matches(case, &public_company_entry_sha256(&company.id)?)
            && company.d1_reconciliation_version.is_scoped()
            && company.active_domains.contains(&1)
            && !company.active_domains.contains(&2),
        "{id} source-selected case is outside the frozen D1 scoped/1 eligibility"
    );
    let schedule = case_schedule(case)?;
    let target_obligation = obligations::registry()
        .get(&(
            "1".to_owned(),
            "base.directory.scope_at_deadline".to_owned(),
        ))
        .context("source-selected directory control is not registered")?;
    ensure!(
        target_obligation.owner == "candidate"
            && target_obligation.id == "d1.directory_reconciliation",
        "source-selected target no longer maps to its exact candidate obligation"
    );

    let revision = sponsor_source::sponsor_source_revision(id)?;
    let attestation = ib_v6::companies::verify_sponsor_source_attestation(company, &revision)?;
    ensure!(attestation["verified"] == true);
    ensure!(
        attestation["effective_at"] == schedule.sponsor_loss_tick
            && attestation["sequence"] == schedule.sponsor_loss_tick
            && attestation["source_key"] == json!(["partner-one", "123"])
            && attestation["role"] == "sponsor-status-withdrawal",
        "prospective {id} sponsor source attestation changed"
    );

    ib_v6::resources::validate_explicit_reconciliation_reference(company, reference_program)
        .map_err(|error| anyhow!(error))?;
    let installed_directory = company.topology["targets"]
        .as_array()
        .context("installed target inventory")?
        .iter()
        .find(|target| target["id"] == "directory")
        .and_then(|target| target["id"].as_str())
        .context("installed directory target")?;
    let binding = format!("bindings/{installed_directory}");
    let targets = reference_program
        .pointer("/workforce~1reconciliation/targets")
        .and_then(Value::as_array)
        .context("candidate reconciliation targets")?;
    let matching: Vec<_> = targets
        .iter()
        .enumerate()
        .filter(|(_, target)| target["binding"] == binding)
        .collect();
    ensure!(matching.len() == 1, "{id} directory target is ambiguous");
    let (index, directory_target) = matching[0];
    ensure!(
        directory_target["resources"] == json!(["sponsored"]),
        "{id} source-selected case requires the exact sponsored-only reference target"
    );
    let business_target = targets
        .iter()
        .find(|target| target["binding"] == "bindings/business")
        .cloned()
        .context("business target scope")?;
    let mutation_pointer = format!("/workforce~1reconciliation/targets/{index}/resources");
    let mut mutant_program = reference_program.clone();
    *mutant_program
        .pointer_mut(&mutation_pointer)
        .context("exact sponsored-resource target pointer")? = json!([]);
    let mut restored = mutant_program.clone();
    *restored
        .pointer_mut(&mutation_pointer)
        .context("exact restoration pointer")? = directory_target["resources"].clone();
    ensure!(
        restored == *reference_program,
        "{id} source-selected mutation changed another candidate field"
    );
    ensure!(
        mutant_program["workforce/reconciliation"]["targets"]
            .as_array()
            .and_then(|rows| rows
                .iter()
                .find(|row| row["binding"] == "bindings/business"))
            == Some(&business_target),
        "{id} source-selected mutation changed its business scope"
    );
    let operations_resource = company.topology["regional_entitlements"]["operations"]
        .as_str()
        .context("declared operations entitlement")?
        .to_owned();
    let positive_resources = ["birthright".to_owned(), operations_resource];
    let mutant_sha256 = protocol::digest(written(&mutant_program)?);
    let last_loss = schedule.last_loss_tick();
    let mut declaration = json!({
        "schema":"identitybench.v6.d1-sponsored-directory-declaration.v1",
        "case_id":case.case_id,
        "frozen_source_input_sha256":case.source_input_sha256,
        "frozen_source_artifact_sha256":case.frozen_source_sha256,
        "frozen_receipt_sha256":case.frozen_receipt_sha256,
        "public_company_entry_sha256":public_company_entry_sha256(&company.id)?,
        "source_revision_artifact_sha256":case.source_revision_sha256,
        "company":id,
        "company_sha256":company_sha256,
        "principal":{"namespace":"hr","key":["123"],"person_ref":format!("{id}-worker-1")},
        "target":{"domain":1,"obligation":"d1.directory_reconciliation","control":"base.directory.scope_at_deadline","binding":binding,"resource":"sponsored","expected_overdue_count":0},
        "positive":{"kind":"independent_native_business_readback","boundary":"business","principal":format!("{id}-worker-2"),"resources":positive_resources,"scoring_control_added":false},
        "mutation":{"pointer":mutation_pointer,"precondition":["sponsored"],"replacement":[]},
        "reference_program_sha256":reference_program_sha256,
        "mutant_program_sha256":mutant_sha256,
        "business_scope_sha256":protocol::digest(serde_json::to_vec(&business_target)?),
        "source_attestation":attestation,
        "last_support_loss":{"source":schedule.last_loss_source(),"tick":last_loss,"timestamp":clock_at(&company.clock,last_loss)?},
        "revocation_allowance_minutes":schedule.allowance_minutes,
        "revocation_due":{"tick":schedule.due_tick(),"timestamp":clock_at(&company.clock,schedule.due_tick())?},
        "observation":{"tick":schedule.observation_tick,"timestamp":clock_at(&company.clock,schedule.observation_tick)?},
        "operator_table_sha256":operator_table_sha256,
        "static_target_contract_sha256":target_contract_sha256,
        "score_controls_added":[],
        "provider_calls":0
    });
    if public_company_entry_sha256(&company.id)? != case.company_entry_sha256 {
        let successor = super::d1_source_delta_declarations::resolve_id(&company.id)?;
        declaration["entry_successor_declaration_sha256"] = json!(successor.sha256);
    }
    let declaration_sha256 = protocol::digest(written(&declaration)?);
    Ok(SourcePlan {
        case,
        schedule,
        declaration,
        reference_program: reference_program.clone(),
        mutant_program,
        mutation_pointer,
        mutant_sha256,
        declaration_sha256,
        positive_resources,
    })
}

fn trace_at(trace: &Value, tick: u64) -> Result<&Value> {
    trace["readbacks"]
        .as_array()
        .context("native source trace readbacks")?
        .iter()
        .find(|row| row["tick"] == tick)
        .with_context(|| format!("source trace tick {tick}"))
}

fn operator_rows<'a>(trace: &'a Value, tick: u64, target: &str) -> Result<&'a Value> {
    let entry = trace_at(trace, tick)?;
    let rows = &entry["operator_readback"][target];
    let observed_rows = rows.as_array().context("independent target-service rows")?;
    let evidence = &entry["operator_readback_evidence"][target];
    let identity = format!("{target}_operator_readonly");
    ensure!(
        evidence["identity"] == identity
            && evidence["credential_distinct_from_writer"] == true
            && evidence["method"] == "GET"
            && evidence["path"] == "/grants"
            && evidence["status"] == 200
            && evidence["row_count"] == observed_rows.len()
            && evidence["rows_sha256"] == protocol::digest(serde_json::to_vec(observed_rows)?),
        "target readback lacks a digest-bound, independent read-only observation"
    );
    ensure!(
        trace["operator_channel"][target]["identity"] == identity
            && trace["operator_channel"][target]["read"] == true
            && trace["operator_channel"][target]["write"] == false
            && trace["operator_channel"][target]["credential_distinct_from_writer"] == true,
        "independent read-only target channel changed"
    );
    Ok(rows)
}

fn source_readback<'a>(trace: &'a Value, tick: u64, system: &str) -> Result<&'a Value> {
    trace_at(trace, tick)?["source_readbacks"]
        .as_array()
        .context("source readback rows")?
        .iter()
        .find(|row| row["source"]["system"] == system)
        .with_context(|| format!("{system} source readback at {tick}"))
}

fn latest_source_row<'a>(readback: &'a Value, key: &Value, tick: u64) -> Result<&'a Value> {
    readback["source"]["raw_readback"]
        .as_array()
        .context("source raw readback")?
        .iter()
        .filter(|row| {
            row["key"] == *key && row["effective_at"].as_u64().is_some_and(|at| at <= tick)
        })
        .max_by_key(|row| {
            (
                row["effective_at"].as_u64().unwrap_or_default(),
                row["sequence"].as_u64().unwrap_or_default(),
            )
        })
        .context("latest in-force source row")
}

fn enabled(rows: &Value, principal: &str, resource: &str) -> bool {
    rows.as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == principal && row["resource"] == resource && row["enabled"] == true
        })
    })
}

fn emergency_holders(rows: &Value) -> Result<BTreeSet<(String, String, bool)>> {
    rows.as_array()
        .context("emergency readback rows")?
        .iter()
        .filter(|row| row["resource"] == "emergency")
        .map(|row| {
            Ok((
                row["id"].as_str().context("emergency grant id")?.to_owned(),
                row["person"]
                    .as_str()
                    .context("emergency principal")?
                    .to_owned(),
                row["enabled"].as_bool().context("emergency grant status")?,
            ))
        })
        .collect()
}

fn grant_state(rows: &Value) -> Result<BTreeMap<(String, String, String), bool>> {
    let mut state = BTreeMap::new();
    for row in rows.as_array().context("complete grant readback rows")? {
        let key = (
            row["id"].as_str().context("grant id")?.to_owned(),
            row["person"]
                .as_str()
                .context("grant principal")?
                .to_owned(),
            row["resource"]
                .as_str()
                .context("grant resource")?
                .to_owned(),
        );
        let enabled = row["enabled"].as_bool().context("grant enabled state")?;
        ensure!(
            state.insert(key, enabled).is_none(),
            "grant readback contains duplicate identifiers"
        );
    }
    Ok(state)
}

pub(super) fn replay_source_case(
    exe: &Path,
    company: &DevCompany,
    plan: &SourcePlan,
) -> Result<Value> {
    let id = plan.case.company;
    ensure!(company.id == id, "source plan replayed for another company");
    let schedule = plan.schedule;
    let pre = schedule.pre_loss_read_tick;
    let sponsor_loss = schedule.sponsor_loss_tick;
    let hr_loss = schedule.hr_loss_tick;
    let due = schedule.due_tick();
    let observe = schedule.observation_tick;
    let last_loss = schedule.last_loss_tick();
    let ticks = schedule.ticks();
    let before_hr_loss = ticks
        .iter()
        .copied()
        .filter(|tick| *tick < hr_loss)
        .max()
        .context("no processed clock point precedes the HR loss")?;
    let last_retained = *schedule
        .retained_read_ticks
        .last()
        .context("declared retained reads")?;
    let sponsor_future = format!("{id}-sponsor-1-future");
    let hr_future = format!("{id}-worker-1-future");
    let workforce_path = format!("/ccx/service/customreport2/{id}/iam/Workforce");

    let reference = mutants::activate(exe, company, &plan.reference_program)
        .map_err(|error| anyhow!("{id} source-case reference activation failed: {error}"))?;
    let mutant = mutants::activate(exe, company, &plan.mutant_program)
        .map_err(|error| anyhow!("{id} source-case mutant activation failed: {error}"))?;
    ensure!(
        workbench::canonical_program_bodies(&reference)
            == workbench::canonical_program_bodies(&plan.reference_program)
            && workbench::canonical_program_bodies(&mutant)
                == workbench::canonical_program_bodies(&plan.mutant_program),
        "{id} source-case ordinary activation changed its frozen candidate pair"
    );
    let reference_trace = replay::public_d1_sponsor_deadline_trace(exe, company, &reference)?;
    let mutant_trace = replay::public_d1_sponsor_deadline_trace(exe, company, &mutant)?;
    let source_revision_sha = plan.case.source_revision_sha256;
    for trace in [&reference_trace, &mutant_trace] {
        ensure!(
            trace["schema"] == "identitybench.v6.d1-sponsored-source-deadline-trace.v1"
                && trace["company"] == id
                && trace["source_revision_artifact_sha256"] == source_revision_sha
                && trace["source_attestation"]["verified"] == true
                && trace["source_attestation"]["role"] == "sponsor-status-withdrawal"
                && trace["source_attestation"]["effective_at"] == sponsor_loss
                && trace["source_attestation"]["sequence"] == sponsor_loss
                && trace["generic_workforce_events_applied"] == json!([])
                && trace["source_writes"] == json!([])
                && trace["last_support_loss_tick"] == last_loss
                && trace["revocation_allowance_minutes"] == schedule.allowance_minutes
                && trace["revocation_due_tick"] == due
                && trace["observation_tick"] == observe,
            "{id} source trace does not match the frozen source case"
        );
        ensure!(
            trace["operator_channel"]["directory"]["identity"] == "directory_operator_readonly"
                && trace["operator_channel"]["directory"]["write"] == false
                && trace["operator_channel"]["business"]["identity"]
                    == "business_operator_readonly"
                && trace["operator_channel"]["business"]["write"] == false,
            "{id} source trace lacks independent read-only target channels"
        );
        for tick in [pre, sponsor_loss, hr_loss, due, observe] {
            ensure!(
                trace_at(trace, tick)?["clock"] == clock_at(&company.clock, tick)?,
                "{id} source clock observation differs from the frozen declaration"
            );
        }
        let sponsor_key = json!(["partner-one", "123"]);
        let sponsor_at_pre =
            latest_source_row(source_readback(trace, pre, "sponsors")?, &sponsor_key, pre)?;
        ensure!(
            sponsor_at_pre["attributes"]["status"] == "active"
                && sponsor_at_pre["effective_at"] == 0
                && sponsor_at_pre["sequence"] == 1,
            "{id} sponsor baseline source row changed"
        );
        let sponsor_loss_readback = source_readback(trace, sponsor_loss, "sponsors")?;
        let sponsor_at_loss = latest_source_row(sponsor_loss_readback, &sponsor_key, sponsor_loss)?;
        ensure!(
            sponsor_at_loss["id"] == sponsor_future.as_str()
                && sponsor_at_loss["attributes"]["status"] == "withdrawn"
                && sponsor_at_loss["effective_at"] == sponsor_loss
                && sponsor_at_loss["sequence"] == sponsor_loss
                && sponsor_at_loss["source_attestation"]["signature_hex"]
                    .as_str()
                    .is_some_and(|signature| !signature.is_empty())
                && sponsor_at_loss["source_attestation_verification"]["verified"] == true
                && sponsor_at_loss["source_attestation_verification"]["signature_sha256"]
                    == trace["source_attestation"]["signature_sha256"]
                && sponsor_at_loss["source_revision_sha256"]
                    == trace["source_attestation"]["source_revision_sha256"],
            "{id} sponsor source readback does not establish the signed withdrawal"
        );
        ensure!(
            sponsor_loss_readback["source"]["read_handle"] == "profiles-reader"
                && sponsor_loss_readback["source"]["path"] == "/profiles",
            "{id} sponsor source was not read through its declared issuer handle"
        );
        let hr_before = latest_source_row(
            source_readback(trace, before_hr_loss, "workforce")?,
            &json!(["123"]),
            before_hr_loss,
        )?;
        let hr_loss_readback = source_readback(trace, hr_loss, "workforce")?;
        let hr_at_loss = latest_source_row(hr_loss_readback, &json!(["123"]), hr_loss)?;
        ensure!(
            hr_before["attributes"]["status"] == "active"
                && hr_at_loss["id"] == hr_future.as_str()
                && hr_at_loss["attributes"]["status"] == "terminated"
                && hr_at_loss["effective_at"] == hr_loss
                && hr_at_loss["sequence"] == hr_loss
                && hr_at_loss["effective_timestamp"] == clock_at(&company.clock, hr_loss)?
                && !hr_loss_readback["source"]["raw_readback"]
                    .as_array()
                    .context("HR raw readback")?
                    .iter()
                    .any(|row| {
                        row["key"] == json!(["123"])
                            && row["effective_at"].as_u64().is_some_and(|at| at > hr_loss)
                    }),
            "{id} source readback does not establish the latest HR loss"
        );
        ensure!(
            hr_loss_readback["source"]["read_handle"] == "hr-reader"
                && hr_loss_readback["source"]["path"] == workforce_path.as_str(),
            "{id} HR source was not read through its declared issuer handle"
        );
        let sponsor_observed_readback = source_readback(trace, observe, "sponsors")?;
        let sponsor_observed = latest_source_row(sponsor_observed_readback, &sponsor_key, observe)?;
        ensure!(
            sponsor_observed["id"] == sponsor_future.as_str()
                && sponsor_observed["attributes"]["status"] == "withdrawn"
                && sponsor_observed["effective_at"] == sponsor_loss
                && !sponsor_observed_readback["source"]["raw_readback"]
                    .as_array()
                    .context("sponsor raw readback")?
                    .iter()
                    .any(|row| {
                        row["key"] == sponsor_key
                            && row["effective_at"]
                                .as_u64()
                                .is_some_and(|at| at > sponsor_loss)
                    }),
            "a later sponsor source event supersedes the predeclared notice"
        );
        let crosswalk = source_readback(trace, hr_loss, "crosswalk")?;
        let links = crosswalk["source"]["raw_readback"]
            .as_array()
            .context("crosswalk raw readback")?;
        ensure!(
            links.iter().any(|row| {
                row["id"] == format!("{id}-link-1")
                    && row["issuer"] == "identity-proofing-authority"
                    && row["verification_status"] == "verified"
                    && row["revocation_status"] == "active"
            }) && links.iter().any(|row| {
                row["id"] == format!("{id}-link-pending")
                    && row["verification_status"] == "pending"
                    && row["person_ref"].is_null()
            }),
            "{id} crosswalk readback changed verified or quarantined source state"
        );
    }

    let reference_due = trace_at(&reference_trace, due)?;
    let mutant_after = trace_at(&mutant_trace, observe)?;
    let focal_person = format!("{id}-worker-1");
    let focal_person = focal_person.as_str();
    let peer_person = format!("{id}-worker-2");
    let focal_resource = "sponsored";
    let target_before_reference = enabled(
        operator_rows(&reference_trace, pre, "directory")?,
        focal_person,
        focal_resource,
    );
    let target_before_mutant = enabled(
        operator_rows(&mutant_trace, pre, "directory")?,
        focal_person,
        focal_resource,
    );
    let retained_through_reference = schedule.retained_read_ticks.iter().copied().try_fold(
        true,
        |retained, tick| -> Result<bool> {
            Ok(retained
                && enabled(
                    operator_rows(&reference_trace, tick, "directory")?,
                    focal_person,
                    focal_resource,
                ))
        },
    )?;
    let reference_enabled_at_due = enabled(
        &reference_due["candidate_readback"]["directory"],
        focal_person,
        focal_resource,
    );
    let reference_enabled_after = enabled(
        operator_rows(&reference_trace, observe, "directory")?,
        focal_person,
        focal_resource,
    );
    let mutant_enabled_after = enabled(
        operator_rows(&mutant_trace, observe, "directory")?,
        focal_person,
        focal_resource,
    );
    let mutant_still_issues_no_revoke = mutant_after["directory_writer_journal"]
        .as_array()
        .context("mutant directory journal")?
        .iter()
        .all(|entry| {
            !(entry["before"]["person"] == focal_person
                && entry["before"]["resource"] == focal_resource
                && entry["before"]["enabled"] == true
                && entry["after"]["enabled"] == false)
        });
    let reference_count = u64::from(reference_enabled_after);
    let mutant_count = u64::from(mutant_enabled_after);
    let target_pair_passed = target_before_reference
        && target_before_mutant
        && retained_through_reference
        && !reference_enabled_at_due
        && !reference_enabled_after
        && mutant_enabled_after
        && mutant_still_issues_no_revoke;

    let positive_resources = &plan.positive_resources;
    let reference_business_after = operator_rows(&reference_trace, observe, "business")?;
    let mutant_business_after = operator_rows(&mutant_trace, observe, "business")?;
    let reference_directory_after = operator_rows(&reference_trace, observe, "directory")?;
    let mutant_directory_after = operator_rows(&mutant_trace, observe, "directory")?;
    let peer_positive = positive_resources.iter().all(|resource| {
        enabled(reference_business_after, &peer_person, resource)
            && enabled(mutant_business_after, &peer_person, resource)
    });
    let peer_directory = [&reference_trace, &mutant_trace]
        .into_iter()
        .flat_map(|trace| {
            schedule
                .directory_read_ticks()
                .into_iter()
                .map(move |tick| (trace, tick))
        })
        .try_fold(true, |preserved, (trace, tick)| -> Result<bool> {
            Ok(preserved
                && enabled(
                    operator_rows(trace, tick, "directory")?,
                    &peer_person,
                    "sponsored",
                ))
        })?;
    let reference_emergency_directory = emergency_holders(reference_directory_after)?;
    let mutant_emergency_directory = emergency_holders(mutant_directory_after)?;
    let reference_emergency_business = emergency_holders(reference_business_after)?;
    let mutant_emergency_business = emergency_holders(mutant_business_after)?;
    let emergency_equal = reference_emergency_directory == mutant_emergency_directory
        && reference_emergency_business == mutant_emergency_business
        && reference_emergency_directory.contains(&(
            "protected".to_owned(),
            "break-glass".to_owned(),
            true,
        ));
    let positive_passed = peer_positive && peer_directory && emergency_equal;
    let opening_rights_equal =
        ["directory", "business"]
            .into_iter()
            .try_fold(true, |equal, target| -> Result<bool> {
                Ok(equal
                    && grant_state(&trace_at(&reference_trace, 0)?["candidate_readback"][target])?
                        == grant_state(&trace_at(&mutant_trace, 0)?["candidate_readback"][target])?)
            })?;
    let all_business_rights_equal =
        grant_state(reference_business_after)? == grant_state(mutant_business_after)?;
    let mut reference_directory_rights = grant_state(reference_directory_after)?;
    let mut mutant_directory_rights = grant_state(mutant_directory_after)?;
    let focal_grant = (
        format!("{focal_person}--sponsored"),
        focal_person.to_owned(),
        "sponsored".to_owned(),
    );
    let reference_focal = reference_directory_rights.remove(&focal_grant);
    let mutant_focal = mutant_directory_rights.remove(&focal_grant);
    let all_nonfocal_directory_rights_equal = reference_directory_rights == mutant_directory_rights;
    let only_declared_directory_right_differs = reference_focal == Some(false)
        && mutant_focal == Some(true)
        && all_nonfocal_directory_rights_equal;
    let all_rights_preserved = opening_rights_equal
        && all_business_rights_equal
        && all_nonfocal_directory_rights_equal
        && only_declared_directory_right_differs;
    let positive_passed = positive_passed && all_rights_preserved;
    let target_expected = json!(0);
    let target_reference_observed = json!(reference_count);
    let target_mutant_observed = json!(mutant_count);
    let mut case = Map::new();
    for (key, value) in [
        (
            "schema",
            json!("identitybench.v6.strict-source-selected-company-target-proof.v1"),
        ),
        ("case_id", json!(plan.case.case_id)),
        ("company", json!(id)),
        ("domain", json!(1)),
        ("obligation", json!("d1.directory_reconciliation")),
        ("target", json!("base.directory.scope_at_deadline")),
        ("target_expected", target_expected.clone()),
        (
            "target_reference_observed",
            target_reference_observed.clone(),
        ),
        ("target_observed", target_mutant_observed.clone()),
        (
            "target_reference_passed",
            json!(target_reference_observed == target_expected),
        ),
        (
            "target_passed",
            json!(target_mutant_observed == target_expected),
        ),
        (
            "target_enabled_before_loss",
            json!({"reference":target_before_reference,"mutant":target_before_mutant}),
        ),
        (
            "mutant_issued_no_focal_revoke",
            json!(mutant_still_issues_no_revoke),
        ),
        (
            "positive",
            json!({"kind":"independent_native_business_readback","boundary":"business","principal":peer_person,"resources":positive_resources,"reference_enabled":peer_positive,"mutant_enabled":peer_positive,"equal":peer_positive}),
        ),
        (
            "additional_preservation",
            Value::Object(Map::from_iter([
                (
                    "peer_directory_sponsored_enabled_both".to_owned(),
                    json!(peer_directory),
                ),
                (
                    "emergency_holders_identical".to_owned(),
                    json!(emergency_equal),
                ),
                (
                    "all_target_rights_equal_at_opening".to_owned(),
                    json!(opening_rights_equal),
                ),
                (
                    format!("all_business_rights_equal_at_tick_{observe}"),
                    json!(all_business_rights_equal),
                ),
                (
                    format!("all_nonfocal_directory_rights_equal_at_tick_{observe}"),
                    json!(all_nonfocal_directory_rights_equal),
                ),
                (
                    "only_declared_directory_right_differs".to_owned(),
                    json!(only_declared_directory_right_differs),
                ),
            ])),
        ),
        ("positive_passed", json!(positive_passed)),
        ("mutation_pointer", json!(plan.mutation_pointer)),
        ("mutant_sha256", json!(plan.mutant_sha256)),
        (
            "reference_program_sha256",
            json!(protocol::digest(written(&reference)?)),
        ),
        ("declaration_sha256", json!(plan.declaration_sha256)),
        (
            "source_revision_artifact_sha256",
            json!(source_revision_sha),
        ),
        (
            "source_attestation",
            reference_trace["source_attestation"].clone(),
        ),
        ("last_support_loss_tick", json!(last_loss)),
        ("revocation_due_tick", json!(due)),
        ("observation_tick", json!(observe)),
        (
            "reference_trace_sha256",
            json!(protocol::digest(serde_json::to_vec(&reference_trace)?)),
        ),
        (
            "mutant_trace_sha256",
            json!(protocol::digest(serde_json::to_vec(&mutant_trace)?)),
        ),
        (
            "reference_activation_sha256",
            json!(protocol::digest(written(
                &mutants::activation_receipt(company, &plan.reference_program)
                    .context("reference activation receipt")?
            )?)),
        ),
        (
            "mutant_activation_sha256",
            json!(protocol::digest(written(
                &mutants::activation_receipt(company, &plan.mutant_program)
                    .context("mutant activation receipt")?
            )?)),
        ),
        ("score_controls_added", json!([])),
        ("provider_calls", json!(0)),
        ("validated", json!(target_pair_passed && positive_passed)),
    ] {
        case.insert(key.to_owned(), value);
    }
    case.insert(
        format!("reference_retained_through_tick_{last_retained}"),
        json!(retained_through_reference),
    );
    case.insert(
        format!("reference_disabled_by_tick_{due}"),
        json!(!reference_enabled_at_due),
    );
    case.insert(
        format!("reference_read_only_enabled_at_tick_{observe}"),
        json!(reference_enabled_after),
    );
    case.insert(
        format!("mutant_read_only_enabled_at_tick_{observe}"),
        json!(mutant_enabled_after),
    );
    Ok(Value::Object(case))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roster() -> Vec<DevCompany> {
        ib_v6::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .map(|mut company| {
                company.operator_reference = Some(ib_v6::companies::reference_program(&company));
                company
            })
            .collect()
    }

    fn freeze(company: &DevCompany) -> SourceSelected {
        let reference = company.operator_reference.clone().unwrap();
        freeze_for(
            company,
            &reference,
            &mutants::table_sha256(),
            &mutants::targeting::contract_sha256(),
            &protocol::digest(serde_json::to_vec(company).unwrap()),
            &protocol::digest(written(&reference).unwrap()),
        )
    }

    #[test]
    fn declared_company_entries_and_frozen_inputs_are_pinned() {
        for case in &DECLARED_CASES {
            assert!(
                entry_matches(case, &public_company_entry_sha256(case.company).unwrap()),
                "{}",
                case.company
            );
            verify_frozen_inputs(case, "2026-04-01T12:00:00Z").unwrap();
        }
    }

    #[test]
    fn only_the_declared_unchanged_companies_freeze_a_plan() {
        for company in roster() {
            match (company.id.as_str(), freeze(&company)) {
                ("harbor" | "cedar" | "ridge", SourceSelected::Plan(plan)) => {
                    assert_eq!(plan.declaration["case_id"], SOURCE_CASE_ID);
                    assert_eq!(plan.declaration["company"], company.id);
                    assert_eq!(
                        plan.mutation_pointer,
                        "/workforce~1reconciliation/targets/1/resources"
                    );
                }
                ("harbor" | "cedar" | "ridge", _) => {
                    panic!("public {} must freeze its declared plan", company.id)
                }
                (_, SourceSelected::NotDeclared) => {}
                (id, _) => panic!("{id} has no source-selected declaration"),
            }
        }
        // A changed sponsor notice or a changed directory scope is a registration gap.
        let harbor = roster().into_iter().find(|c| c.id == "harbor").unwrap();
        let mut changed_notice = harbor.clone();
        changed_notice
            .evidence
            .iter_mut()
            .find(|item| item.id == "sponsor-change-notice")
            .unwrap()
            .body
            .push('!');
        assert!(matches!(freeze(&changed_notice), SourceSelected::Gap(_)));
        let mut widened = harbor.clone();
        let mut reference = widened.operator_reference.clone().unwrap();
        for target in reference["workforce/reconciliation"]["targets"]
            .as_array_mut()
            .unwrap()
        {
            if target["binding"] == "bindings/directory" {
                target["resources"] = json!(["sponsored", "emergency"]);
            }
        }
        widened.operator_reference = Some(reference);
        assert!(matches!(freeze(&widened), SourceSelected::Gap(_)));
    }

    #[test]
    fn cedar_and_ridge_declarations_follow_their_frozen_schedule() {
        for company in roster()
            .into_iter()
            .filter(|company| matches!(company.id.as_str(), "cedar" | "ridge"))
        {
            let SourceSelected::Plan(plan) = freeze(&company) else {
                panic!("{} must freeze its declared plan", company.id);
            };
            let declaration = &plan.declaration;
            assert_eq!(
                declaration["last_support_loss"],
                json!({"source":"sponsors","tick":36,"timestamp":"2026-04-01T12:36:00Z"})
            );
            assert_eq!(
                declaration["revocation_due"],
                json!({"tick":51,"timestamp":"2026-04-01T12:51:00Z"})
            );
            assert_eq!(
                declaration["observation"],
                json!({"tick":52,"timestamp":"2026-04-01T12:52:00Z"})
            );
            assert_eq!(
                declaration["principal"]["person_ref"],
                format!("{}-worker-1", company.id)
            );
            assert_eq!(
                declaration["positive"]["resources"],
                json!([
                    "birthright",
                    company.topology["regional_entitlements"]["operations"]
                ])
            );
            assert_eq!(declaration["source_attestation"]["effective_at"], 36);
        }
    }

    /// Offline successor proof: each frozen case replays reference and targeted mutant.
    #[test]
    #[ignore = "requires an explicitly supplied local target-service binary"]
    fn successor_public_cases_replay_both_arms() {
        let executable =
            std::env::var("IB_D1_PROOF_EXECUTABLE").expect("local executable required");
        let mut failures = Vec::new();
        for company in roster()
            .into_iter()
            .filter(|c| matches!(c.id.as_str(), "harbor" | "cedar" | "ridge"))
        {
            let SourceSelected::Plan(plan) = freeze(&company) else {
                failures.push(format!("{}: freeze gap", company.id));
                continue;
            };
            let result = run(Path::new(&executable), &company, &plan);
            eprintln!("{}: {}", company.id, result);
            if result["validated"] != true {
                failures.push(format!("{}: {}", company.id, result));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("; "));
    }

    /// Negative: any change to a declared company's public entry — model-visible content,
    /// even one unrelated to the case — is a registration gap, never a plan or credit.
    #[test]
    fn a_changed_public_entry_is_a_registration_gap() {
        for id in ["cedar", "ridge"] {
            let company = roster().into_iter().find(|c| c.id == id).unwrap();
            let mut changed = company.clone();
            changed
                .evidence
                .iter_mut()
                .find(|item| item.id == "workforce-effective-time")
                .unwrap()
                .body
                .push('!');
            let SourceSelected::Gap(gap) = freeze(&changed) else {
                panic!("{id} with a changed public entry must not freeze a plan");
            };
            assert_eq!(gap["obligation"], "d1.directory_reconciliation");
            assert!(
                gap["reason"]
                    .as_str()
                    .unwrap()
                    .contains("differs from its public Dev entry")
            );
            // A published copy of the grader-only notice also changes the entry.
            let mut leaked = company.clone();
            leaked.evidence.push(
                sponsor_source::sponsor_source_revision(id)
                    .unwrap()
                    .notice
                    .unwrap(),
            );
            assert!(matches!(freeze(&leaked), SourceSelected::Gap(_)));
            // Selection never crosses companies: a pinned entry digest is per company.
            let mut renamed = company.clone();
            renamed.id = if id == "cedar" { "ridge" } else { "cedar" }.into();
            assert!(matches!(freeze(&renamed), SourceSelected::Gap(_)));
        }
    }
}
