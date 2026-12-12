//! Operator-only structural and frozen replay audit of already materialized inputs.
//! Nothing here generates, seals, signs, publishes, or certifies ranked companies.
use anyhow::{Context, Result, anyhow, ensure};
use clap::{Args, ValueEnum};
use ib_v6::{
    companies::{self, DevCompany},
    dev::PublicWorkbench,
    gates::{self, GateStatus, InventoryEntry},
    protocol, replay, workbench,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum AuditMode {
    Check,
    Replay,
}
#[derive(Debug, Args)]
pub struct AuditPackArgs {
    /// Exact, already materialized typed input JSON.
    #[arg(long)]
    pub pack: PathBuf,
    /// Independently obtained SHA-256 of the exact input bytes.
    #[arg(long)]
    pub expected_sha256: String,
    /// Fresh owner-only directory outside the source checkout.
    #[arg(long)]
    pub out: PathBuf,
    #[arg(long, value_enum, default_value = "check")]
    pub mode: AuditMode,
    /// Maximum concurrent isolated company replays (1–10). Slot digests remain in input order.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=10))]
    pub jobs: u8,
    /// Optional zero-based ordinal. The complete pack is still structurally checked.
    #[arg(long, requires = "mode")]
    pub index: Option<usize>,
    /// Immutable source snapshot manifest and its independently retained digest.
    #[arg(long, requires = "source_manifest_sha256")]
    pub source_manifest: Option<PathBuf>,
    #[arg(long, requires = "source_manifest")]
    pub source_manifest_sha256: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pack {
    pub(super) schema: String,
    pub(super) tier: String,
    #[serde(default)]
    pub(super) initial_state_repairs_version: Option<companies::ContentVersion>,
    pub(super) companies: Vec<DevCompany>,
    /// Present only in audit-pack v2. Deserialization rejects explicit null, so v1 can
    /// distinguish a missing field from a forbidden field that happened to be null.
    #[serde(default, deserialize_with = "deserialize_audit_supplements")]
    pub(super) audit_supplements: Option<Vec<AuditSupplement>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuditSupplement {
    pub(super) company: String,
    pub(super) company_sha256: String,
    pub(super) required_productions: Vec<String>,
}

fn deserialize_audit_supplements<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<AuditSupplement>>, D::Error>
where
    D: Deserializer<'de>,
{
    Vec::<AuditSupplement>::deserialize(deserializer).map(Some)
}

impl Pack {
    pub(super) fn audit_supplement_count(&self) -> usize {
        self.audit_supplements.as_ref().map_or(0, Vec::len)
    }

    pub(super) fn audit_company_count(&self) -> usize {
        self.companies.len()
    }
}

/// Load one company from exact digest-pinned operator pack bytes for an unranked diagnostic.
pub(super) fn pinned_company(path: &Path, expected_sha256: &str, id: &str) -> Result<DevCompany> {
    let bytes = fs::read(path).map_err(|_| anyhow!("failed to read operator pack"))?;
    ensure!(
        protocol::digest(&bytes) == expected_sha256,
        "operator pack digest mismatch"
    );
    let pack: Pack =
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid operator pack"))?;
    ensure!(structural(&pack), "invalid operator pack");
    pack.companies
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| anyhow!("unknown operator pack company"))
}

pub(super) fn core_company_count(tier: &str) -> Option<usize> {
    match tier {
        "v6_lite" => Some(24),
        "v6_deep" => Some(72),
        _ => None,
    }
}

/// Require explicit pack-denominator fields, allowing old v1 summaries with no such fields.
/// A partial set is never accepted, even on a legacy pack.
pub(super) fn denominator_counts_match(
    summary: &Value,
    tier: &str,
    audit_count: usize,
    allow_legacy_v1: bool,
) -> bool {
    let Some(core_count) = core_company_count(tier) else {
        return false;
    };
    let Some(supplemental_count) = audit_count.checked_sub(core_count) else {
        return false;
    };
    let fields = [
        "core_company_count",
        "supplemental_company_count",
        "audit_company_count",
    ];
    let present = fields
        .iter()
        .filter(|field| summary.get(**field).is_some())
        .count();
    if present == 0 {
        return allow_legacy_v1 && supplemental_count == 0;
    }
    present == fields.len()
        && summary["core_company_count"] == core_count
        && summary["supplemental_company_count"] == supplemental_count
        && summary["audit_company_count"] == audit_count
}

/// Structural validity for the operator-only audit input. V1 is the exact legacy core pack;
/// v2 adds an ordered, digest-pinned suffix that never changes the core inventory quota.
pub(super) fn structural(pack: &Pack) -> bool {
    let Some(core_count) = core_company_count(&pack.tier) else {
        return false;
    };
    let valid_layout = match (pack.schema.as_str(), pack.audit_supplements.as_ref()) {
        ("identitybench.v6.operator-company-pack.v1", None) => pack.companies.len() == core_count,
        ("identitybench.v6.operator-company-pack.v2", Some(supplements)) => {
            !supplements.is_empty()
                && pack.companies.len() == core_count.saturating_add(supplements.len())
        }
        _ => false,
    };
    if !valid_layout {
        return false;
    }
    if let Some(supplements) = &pack.audit_supplements {
        for (offset, supplement) in supplements.iter().enumerate() {
            let company = &pack.companies[core_count + offset];
            let digest_matches = serde_json::to_vec(company)
                .is_ok_and(|bytes| protocol::digest(bytes) == supplement.company_sha256);
            if supplement.company != company.id
                || supplement.company_sha256.len() != 64
                || !supplement
                    .company_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !digest_matches
                || supplement.required_productions.is_empty()
                || supplement
                    .required_productions
                    .iter()
                    .any(|id| !super::coverage::production_id(id))
                || !supplement
                    .required_productions
                    .windows(2)
                    .all(|pair| pair[0] < pair[1])
            {
                return false;
            }
        }
    }
    let content_version = pack
        .initial_state_repairs_version
        .unwrap_or(companies::ContentVersion::Legacy);
    let mut entries = Vec::new();
    let mut company_ids = BTreeSet::new();
    for c in &pack.companies {
        if !company_ids.insert(c.id.as_str()) {
            return false;
        }
        let initial_state = companies::initial_state_content(c, content_version);
        if c.id.is_empty()
            || !c.id.as_bytes()[0].is_ascii_alphanumeric()
            || !c.id.as_bytes()[c.id.len() - 1].is_ascii_alphanumeric()
            || c.id.len() > 128
            || !c
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || c.name.is_empty()
            || c.operator_reference
                .as_ref()
                .is_none_or(|v| v.as_object().is_none_or(|m| m.is_empty()))
            || companies::validate_operator_sources(c).is_err()
            || serde_json::from_value::<ib_v6::workforce::DevWorkforceFixture>(
                c.workforce_fixture.clone(),
            )
            .is_err()
            || companies::validate_inventory_company(c).is_err()
            || c.initial_state_repairs_version != content_version
            || initial_state.validate().is_err()
            || initial_state
                .evidence_additions
                .iter()
                .any(|addition| !c.evidence.contains(addition))
        {
            return false;
        }
        let backend = PublicWorkbench::new(Path::new("unused"), c);
        let Ok(session) = workbench::Session::from_bodies(
            backend,
            c.operator_reference.as_ref().expect("checked"),
        ) else {
            return false;
        };
        if session.candidate().iter().any(|(id, resource)| {
            !ib_v6::resources::validate(id, resource, session.candidate()).is_empty()
        }) || !ib_v6::resources::validate_deployment(c, session.candidate()).is_empty()
        {
            return false;
        }
        let entry = InventoryEntry {
            id: c.id.clone(),
            industry: c.industry.clone(),
            pattern: c.operating_pattern.clone(),
            shape: c.shape.clone(),
            posture: match c.posture.as_str() {
                "greenfield" => 1,
                "replatform" => 2,
                "incident_repair" => 3,
                _ => 0,
            },
            active_domains: c.active_domains.clone(),
        };
        if gates::validate_inventory_entry(&entry, &pack.tier).status != GateStatus::Passed {
            return false;
        }
        entries.push(entry);
    }
    gates::inventory(&entries[..core_count], &pack.tier).status == GateStatus::Passed
}

/// Sealed, materialized and ranked inputs remain exact v1 core-only packs.
pub(super) fn ranked_structural(pack: &Pack) -> bool {
    pack.schema == "identitybench.v6.operator-company-pack.v1"
        && pack.audit_supplements.is_none()
        && core_company_count(&pack.tier).is_some_and(|count| pack.audit_company_count() == count)
        && structural(pack)
}
pub(super) fn fresh_private(checkout: &Path, path: &Path) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = path;
        return Err(anyhow!(
            "owner-only audit output is unsupported on this platform"
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let canonical_parent = parent
        .canonicalize()
        .map_err(|_| anyhow!("output parent unavailable"))?;
    let checkout = checkout
        .canonicalize()
        .map_err(|_| anyhow!("checkout unavailable"))?;
    ensure!(
        !canonical_parent.starts_with(&checkout),
        "output directory must be outside the checkout"
    );
    let mut dir = DirBuilder::new();
    #[cfg(unix)]
    dir.mode(0o700);
    dir.create(path)
        .map_err(|_| anyhow!("fresh private output directory required"))?;
    Ok(())
}
pub(super) fn private_write(path: &Path, value: &Value) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts
        .open(path)
        .map_err(|_| anyhow!("private output write failed"))?;
    serde_json::to_writer(&mut file, value)
        .map_err(|_| anyhow!("private output encoding failed"))?;
    file.write_all(b"\n")
        .and_then(|_| file.sync_all())
        .map_err(|_| anyhow!("private output write failed"))?;
    Ok(())
}
/// Scripted supplied-program feasibility, never model performance or G-BUDGET.
/// Every batch uses the candidate-facing renderer and ordinary workbench.
pub(super) fn exercise(exe: &Path, company: &DevCompany, candidate: &Value) -> Result<Value> {
    use ib_v6::workbench::Backend;
    let backend = PublicWorkbench::new(exe, company);
    let discovery = backend.discovery();
    let opening = backend.opening();
    let mut transcript =
        protocol::Transcript::new(ib_v6::dev::SYSTEM, serde_json::to_string(&opening)?)?;
    let mut session =
        workbench::Session::from_bodies(backend, &companies::starter_program(company))
            .map_err(|_| anyhow!("initial candidate invalid"))?;
    let mut turns = Vec::new();
    let mut discovery_actions = vec![
        json!({"action":"catalog","arguments":{"kind":"reference"}}),
        json!({"action":"catalog","arguments":{"kind":"schema"}}),
    ];
    let mut read_ids = vec!["reference/workbench".to_owned()];
    if company.active_domains.contains(&6) {
        read_ids.extend([
            "reference/agent-runtime".to_owned(),
            "reference/agent-templates".to_owned(),
            "company/agent-catalog".to_owned(),
            "schemas/module".to_owned(),
            "schemas/agent_hooks".to_owned(),
            "schemas/agent_tenant_policy".to_owned(),
        ]);
        if discovery.iter().any(|r| r.id == "schemas/a2a_route") {
            read_ids.push("schemas/a2a_route".into());
        }
        read_ids.extend(
            discovery
                .iter()
                .filter(|r| r.kind == "template" || r.id.starts_with("templates/"))
                .map(|r| r.id.clone()),
        );
    }
    read_ids.sort();
    read_ids.dedup();
    discovery_actions.extend(
        read_ids
            .iter()
            .map(|id| json!({"action":"read","arguments":{"id":id}})),
    );
    for actions in discovery_actions.chunks(8) {
        turns.push(json!({"actions":actions}).to_string());
    }
    turns.extend(
        super::public_script(company, candidate)
            .map_err(|_| anyhow!("candidate script unavailable"))?,
    );
    let (results, requests) = drive(&mut session, &mut transcript, turns)?;
    let max_request = requests
        .iter()
        .filter_map(|r| r["request"]["request_bytes"].as_u64())
        .max()
        .unwrap_or(0);
    let trajectory = json!({"kind":"scripted_supplied_program_feasibility","model_generations":0,
        "measured_llm_g_budget":false,"assistant_action_batches":session.turn(),"target_action_batches":12,
        "maximum_canonical_request_bytes":max_request,"request_ceiling_bytes":protocol::MAX_REQUEST_BYTES,
        "within_reference_feasibility_envelope":session.turn()<=12 && max_request<=protocol::MAX_REQUEST_BYTES as u64,
        "discovery_read_ids":read_ids,"canonical_requests":requests});
    let Some(frozen) = session.frozen_program() else {
        return Ok(json!({"activated":false,"workbench":results,"trajectory":trajectory}));
    };
    let mut report = replay::replay_company(exe, company, Some(&frozen.bodies()))
        .map_err(|_| anyhow!("target replay failed"))?;
    report.apply_scope(replay::ReplayScope::OperatorDevelopment);
    Ok(
        json!({"activated":true,"workbench":results,"frozen_digest":frozen.digest,"replay":report,"trajectory":trajectory}),
    )
}

/// Two full action results always fit one turn's output cap, so a continuation
/// turn is never deferred.
const CONTINUATIONS_PER_TURN: usize = 2;

/// Execute scripted turns the way a candidate has to. An action the workbench
/// defers is re-issued first in the next turn. A query page that reports
/// `next_cursor` is continued with that cursor once no scripted import remains
/// ahead, or restarted when a later import has made the cursor stale. Nothing is
/// read that the ordinary paged query does not return.
fn drive<B: workbench::Backend + Clone>(
    session: &mut workbench::Session<B>,
    transcript: &mut protocol::Transcript,
    turns: Vec<String>,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut queue: VecDeque<String> = turns.into();
    // Queries with pages still to read: arguments without a cursor, and the live cursor.
    let mut open: Vec<(Value, Option<String>)> = Vec::new();
    let mut reissue = false;
    let mut results = Vec::new();
    let mut requests = Vec::new();
    loop {
        let imports_ahead = queue
            .front()
            .is_some_and(|turn| turn.contains(r#""action":"aggregate""#));
        let continuing = !open.is_empty() && !imports_ahead && !reissue;
        if continuing && requests.len() >= protocol::MAX_GENERATIONS {
            // Out of generations with pages unread: the session ends unactivated.
            break;
        }
        let turn = if continuing {
            let actions: Vec<Value> = open
                .iter()
                .take(CONTINUATIONS_PER_TURN)
                .map(|(arguments, cursor)| {
                    let mut arguments = arguments.clone();
                    arguments["cursor"] = json!(cursor);
                    json!({"action":"query","arguments":arguments})
                })
                .collect();
            json!({"actions":actions}).to_string()
        } else if let Some(turn) = queue.pop_front() {
            turn
        } else {
            break;
        };
        let batch: Value =
            serde_json::from_str(&turn).map_err(|_| anyhow!("invalid scripted batch"))?;
        let generation = protocol::parse_generation(&turn);
        ensure!(
            generation.batch.is_some(),
            "invalid scripted action envelope"
        );
        let request = transcript.render()?;
        requests
            .push(json!({"turn":session.turn()+1,"request":request,"actions":batch["actions"]}));
        let actions = batch["actions"]
            .as_array()
            .ok_or_else(|| anyhow!("invalid scripted batch"))?
            .clone();
        let result = session.execute_batch_json(actions.clone());
        let mut good = result.results.len() == actions.len();
        let mut deferred = Vec::new();
        let (mut again, mut unfinished) = (Vec::new(), Vec::new());
        for (index, (action, outcome)) in actions.iter().zip(&result.results).enumerate() {
            let next = outcome["data"]["next_cursor"].as_str().map(str::to_owned);
            match outcome["status"].as_str() {
                Some("OK") if continuing => {
                    if next.is_some() {
                        unfinished.push((open[index].0.clone(), next));
                    }
                }
                Some("DEFERRED") if continuing => again.push(open[index].clone()),
                Some("OK") if action["action"] == "aggregate" => {
                    // An import changes the index, which invalidates earlier cursors.
                    open.iter_mut().for_each(|(_, cursor)| *cursor = None);
                }
                Some("OK") if action["action"] == "query" && next.is_some() => {
                    let mut arguments = action["arguments"].clone();
                    if let Some(map) = arguments.as_object_mut() {
                        map.remove("cursor");
                    }
                    open.push((arguments, next));
                }
                Some("OK") => {}
                Some("DEFERRED") => deferred.push(action.clone()),
                _ => good = false,
            }
        }
        if continuing {
            // A deferred continuation is re-issued unchanged at the head of the next turn.
            again.extend(unfinished);
            again.extend(open.drain(..).skip(actions.len()));
            open = again;
        }
        reissue = !deferred.is_empty();
        if reissue {
            queue.push_front(json!({"actions":deferred}).to_string());
        }
        transcript.push(generation, json!(result.results))?;
        results.push(serde_json::to_value(&result).map_err(|_| anyhow!("batch encoding failed"))?);
        if !good {
            break;
        }
    }
    Ok((results, requests))
}

/// L382 evidence for one executed reference session, derived only from its request
/// and result receipts so that custody verification can recompute it.
pub(super) fn reachability(company: &DevCompany, reference: &Value) -> Result<Value> {
    let requests = reference["trajectory"]["canonical_requests"]
        .as_array()
        .context("missing canonical request receipts")?;
    let batches = reference["workbench"]
        .as_array()
        .context("missing workbench receipts")?;
    ensure!(
        requests.len() == batches.len(),
        "workbench receipt count mismatch"
    );
    let mut actions_ok = true;
    let mut deferred_actions = 0;
    let mut offered = BTreeSet::new();
    let mut followed = BTreeSet::new();
    let mut history = Vec::with_capacity(requests.len());
    for (turn, (request, batch)) in requests.iter().zip(batches).enumerate() {
        let results = batch["results"]
            .as_array()
            .context("missing action results")?;
        let issued = request["actions"].as_array().map_or(&[][..], Vec::as_slice);
        followed.extend(
            issued
                .iter()
                .filter_map(|action| action["arguments"]["cursor"].as_str()),
        );
        offered.extend(
            results
                .iter()
                .filter(|result| result["action"] == "query" && result["status"] == "OK")
                .filter_map(|result| result["data"]["next_cursor"].as_str()),
        );
        // A deferred action is not a failure only when the next turn re-issues it,
        // first and in order, as the workbench instructs.
        let deferred = results
            .iter()
            .rev()
            .take_while(|result| result["status"] == "DEFERRED")
            .count();
        let reissued = requests
            .get(turn + 1)
            .and_then(|next| next["actions"].as_array())
            .zip(issued.len().checked_sub(deferred))
            .is_some_and(|(next, kept)| {
                results.len() == issued.len() && next.starts_with(&issued[kept..])
            });
        actions_ok &= results[..results.len() - deferred]
            .iter()
            .all(|result| result["status"] == "OK")
            && (deferred == 0 || reissued);
        deferred_actions += deferred;
        history.push(json!({"request":{"request_bytes":request["request"]["request_bytes"]},"results":batch["results"]}));
    }
    let evidence = super::material::public_evidence(company, &history)?;
    // Rows are missing and a continuation the workbench offered was never requested:
    // the session stopped paging, which is distinct from a projection losing a field.
    let paging_incomplete = evidence["passed"] != true && !offered.is_subset(&followed);
    let in_budget = (1..=12).contains(&history.len())
        && evidence["largest_request_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes <= protocol::MAX_REQUEST_BYTES as u64);
    let replay_clean = reference["replay"]["score"]["clean"] == true;
    let passed = evidence["passed"] == true
        && in_budget
        && actions_ok
        && reference["activated"] == true
        && replay_clean;
    Ok(
        json!({"passed":passed,"in_budget":in_budget,"turns":history.len(),"largest_request_bytes":evidence["largest_request_bytes"],
        "largest_results_bytes":evidence["largest_results_bytes"],"evidence_pages":evidence["query_pages"],"projected_rows":evidence["projected_rows"],
        "missing_or_changed_fields":evidence["missing_or_changed_fields"],"paging_incomplete":paging_incomplete,"deferred_actions":deferred_actions,
        "all_actions_ok":actions_ok,"program_sha256":reference["frozen_digest"],"replay_clean":replay_clean}),
    )
}

pub(super) fn surviving_business_control(
    company: &DevCompany,
    ablated: u8,
    reference: &replay::ReplayReport,
    mutant: &replay::ReplayReport,
) -> bool {
    reference.controls.iter().any(|original| {
        let Ok(domain) = original.domain.parse::<u8>() else {
            return false;
        };
        domain != ablated
            && company.active_domains.contains(&domain)
            && original.passed
            && ib_v6::obligations::resolved_business_polarity(
                company,
                &original.domain,
                &original.id,
            ) == Some("positive")
            && ib_v6::obligations::registry()
                .get(&(original.domain.clone(), original.id.clone()))
                .is_some_and(|c| c.owner == "candidate")
            && mutant.controls.iter().any(|observed| {
                observed.passed
                    && observed.domain == original.domain
                    && observed.id == original.id
                    && observed.expected == original.expected
                    && observed.observed == original.observed
            })
    })
}

/// Audit summaries that carry the unchanged-starter gate. Earlier summaries have no
/// `schema` field; they stay verifiable as history but cannot back custody or a seal.
pub(super) const SUMMARY_SCHEMA: &str = "identitybench.v6.operator-pack-audit-summary.v2";
/// Slot receipts that carry the `unchanged_starter` outcome.
pub(super) const SLOT_SCHEMA: &str = "identitybench.v6.operator-pack-audit-slot.v2";
/// SPEC §9: the registered public baseline that submits the untouched starter.
pub(super) const UNCHANGED_STARTER: &str = "noop_starter_activate";
/// The failure an untouched starter that cleanly solves its company records.
pub(super) const STARTER_SOLVES: &str = "unchanged starter cleanly solves the assignment";

/// The receipt for one `noop_starter_activate` execution. Every field is derived
/// from the execution, so custody can recompute it from the recorded execution and
/// compare it with a fresh one. A failed validation or activation is the ordinary
/// non-activation outcome and passes; only a clean (full-credit) solve fails.
pub(super) fn starter_receipt(execution: &ib_v6::baselines::BaselineExecution) -> Result<Value> {
    let score = &execution.report.score;
    let solves = score.clean || score.tenths >= 10;
    let execution = serde_json::to_value(execution)?;
    Ok(
        json!({"baseline":UNCHANGED_STARTER,"registry":ib_v6::baselines::REGISTRY_VERSION,
        "activated":execution["report"]["activated"],"clean":score.clean,"tenths":score.tenths,
        "score":score,"execution_sha256":protocol::digest(serde_json::to_vec(&execution)?),
        "passed":!solves,"execution":execution}),
    )
}

/// Submit the untouched starter exactly as the public Dev baseline panel does (the
/// shared `baselines::run` path) and grade it under the normal rules.
pub(super) fn unchanged_starter(exe: &Path, company: &DevCompany) -> Result<Value> {
    let execution = ib_v6::baselines::run(exe, company, UNCHANGED_STARTER)
        .map_err(|_| anyhow!("unchanged-starter execution failed"))?;
    starter_receipt(&execution)
}

fn audit_slot(exe: &Path, company: &DevCompany) -> Result<Value> {
    audit_slot_with(exe, company, unchanged_starter)
}

/// `starter` is always [`unchanged_starter`] outside tests.
fn audit_slot_with(
    exe: &Path,
    company: &DevCompany,
    starter: fn(&Path, &DevCompany) -> Result<Value>,
) -> Result<Value> {
    let world_size = ib_v6::dev::company_world_size(company)?;
    let initial_preconditions = ib_v6::gates::greenfield_preconditions::check(company, None);
    if initial_preconditions
        .iter()
        .any(|p| p.gate.status == GateStatus::Failed)
    {
        return Ok(
            json!({"schema":SLOT_SCHEMA,"company":company,"world_size":world_size,"semantic_preconditions":initial_preconditions,
            "slot_replayed":false,"reference":null,"ablations":[],"diagnostic_passed":false,
            "reason":"semantic precondition failed; no reference replay attempted"}),
        );
    }
    let reference = company
        .operator_reference
        .as_ref()
        .ok_or_else(|| anyhow!("supplied candidate missing"))?;
    let mut baseline = replay::replay_company(exe, company, None)
        .map_err(|error| anyhow!("unactivated baseline replay failed: {error}"))?;
    baseline.apply_scope(replay::ReplayScope::OperatorDevelopment);
    let reference_run = exercise(exe, company, reference)?;
    let reachability = reachability(company, &reference_run)?;
    let replay_report: Option<ib_v6::replay::ReplayReport> =
        serde_json::from_value(reference_run["replay"].clone()).ok();
    let semantic_preconditions = ib_v6::gates::greenfield_preconditions::check_with_baseline(
        company,
        replay_report.as_ref(),
        Some(&baseline),
    );
    if semantic_preconditions
        .iter()
        .any(|p| p.gate.status == GateStatus::Failed)
    {
        return Ok(
            json!({"schema":SLOT_SCHEMA,"company":company,"world_size":world_size,"reachability":reachability,"semantic_preconditions":semantic_preconditions,
            "slot_replayed":true,"reference":reference_run,"unactivated_baseline":baseline,"ablations":[],"diagnostic_passed":false,
            "reason":"reference evidence collected but semantic precondition failed or unmeasured; admission blocked"}),
        );
    }
    // Executed once per slot; custody re-executes it once to compare.
    let starter = starter(exe, company)?;
    let mut ablations = Vec::new();
    let mut ablation_reports = BTreeMap::new();
    let mut all_ablations_pass = true;
    for &domain in &company.active_domains {
        let value = match companies::ablate(company, domain) {
            Ok(candidate) => match exercise(exe, company, &candidate) {
                Ok(result) => {
                    if let Ok(report) = serde_json::from_value::<ib_v6::replay::ReplayReport>(
                        result["replay"].clone(),
                    ) {
                        ablation_reports.insert(domain, report);
                    }
                    let domains = result["replay"]["score_input"]["domains"].as_array();
                    let domain_id = domain.to_string();
                    let owned = domains.and_then(|all| {
                        all.iter()
                            .find(|item| item["domain"].as_str() == Some(domain_id.as_str()))
                    });
                    let owned_failure = owned.is_some_and(|item| {
                        item["required"].as_array().map_or(0, Vec::len)
                            > item["passed"].as_array().map_or(0, Vec::len)
                    });
                    let unrelated_positive = replay_report
                        .as_ref()
                        .zip(ablation_reports.get(&domain))
                        .is_some_and(|(before, after)| {
                            surviving_business_control(company, domain, before, after)
                        });
                    let passed = result["activated"] == true
                        && owned_failure
                        && unrelated_positive
                        && result["replay"]["score"]["clean"] == false;
                    all_ablations_pass &= passed;
                    json!({"domain":domain,"passed":passed,"result":result})
                }
                Err(_) => {
                    all_ablations_pass = false;
                    json!({"domain":domain,"passed":false,"error":"ablation execution failed"})
                }
            },
            Err(_) => {
                all_ablations_pass = false;
                json!({"domain":domain,"passed":false,"error":"ablation construction failed"})
            }
        };
        ablations.push(value);
    }
    let mut native_discriminators = serde_json::Map::new();
    let mut route_removed_report = None;
    if company.posture == "greenfield" && company.active_domains.contains(&6) {
        let mut candidate = reference.clone();
        if let Some(map) = candidate.as_object_mut() {
            map.remove("routes/a2a_receiver");
            match exercise(exe, company, &candidate) {
                Ok(result) => {
                    route_removed_report = serde_json::from_value::<ib_v6::replay::ReplayReport>(
                        result["replay"].clone(),
                    )
                    .ok();
                    native_discriminators.insert("d6_reference_minus_route".into(), result);
                }
                Err(error) => {
                    native_discriminators.insert("d6_reference_minus_route".into(),json!({"error":"native route discriminator failed","failure_stage":error.to_string()}));
                }
            }
        }
    }
    let mut semantic_preconditions = semantic_preconditions;
    semantic_preconditions.extend(
        ib_v6::gates::greenfield_preconditions::check_pair_evidence_with_route(
            company,
            replay_report.as_ref(),
            &ablation_reports,
            route_removed_report.as_ref(),
        ),
    );
    let passed = semantic_preconditions
        .iter()
        .all(|p| p.gate.status == GateStatus::Passed)
        && reference_run["activated"] == true
        && reference_run["replay"]["score"]["clean"] == true
        && reference_run["trajectory"]["within_reference_feasibility_envelope"] == true
        && all_ablations_pass
        && world_size.gate.status == GateStatus::Passed
        && reachability["passed"] == true
        && starter["passed"] == true;
    let mut detail = json!({"schema":SLOT_SCHEMA,"company":company,"world_size":world_size,"reachability":reachability,"semantic_preconditions":semantic_preconditions,"slot_replayed":replay_report.is_some(),
        "reference":reference_run,"unactivated_baseline":baseline,"unchanged_starter":starter,"ablations":ablations,"native_discriminators":native_discriminators,"diagnostic_passed":passed,
        "unchanged_starter_scope_note":"The digest-bound unchanged-starter receipt retains its legacy public-development replay label for exact historical reproduction; this audit operates on an operator pack."});
    if detail["unchanged_starter"]["passed"] != true {
        detail["reason"] = json!(STARTER_SOLVES);
    }
    Ok(detail)
}
/// Input and result errors are deliberately generic; details remain inside the private directory.
pub async fn run(root: &Path, exe: &Path, args: &AuditPackArgs) -> Result<(Value, u8)> {
    ensure!((1..=10).contains(&args.jobs), "invalid company concurrency");
    let source_pin = match (&args.source_manifest, &args.source_manifest_sha256) {
        (Some(path), Some(pin)) => {
            super::custody::verify_source(path, pin)?;
            Some((path, pin))
        }
        (None, None) => None,
        _ => return Err(anyhow!("both source manifest and pin are required")),
    };
    let driver = if source_pin.is_some() {
        Some(protocol::digest(fs::read(exe)?))
    } else {
        None
    };
    let bytes = fs::read(&args.pack).map_err(|_| anyhow!("operator input unavailable"))?;
    let expected = args.expected_sha256.to_ascii_lowercase();
    ensure!(
        expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected SHA-256 must contain 64 hexadecimal characters"
    );
    ensure!(
        protocol::digest(&bytes) == expected,
        "operator input digest mismatch"
    );
    let pack: Pack = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow!("operator input has invalid typed structure"))?;
    ensure!(
        structural(&pack),
        "operator input has invalid tier composition or typed company structure"
    );
    if let Some(index) = args.index {
        ensure!(
            matches!(args.mode, AuditMode::Replay),
            "slot selection requires replay mode"
        );
        ensure!(
            index < pack.companies.len(),
            "operator slot ordinal out of range"
        );
    }
    let host_receipt = if matches!(args.mode, AuditMode::Replay) {
        let selected = match args.index {
            Some(index) => std::slice::from_ref(&pack.companies[index]),
            None => pack.companies.as_slice(),
        };
        Some(
            ib_v6::preflight::check_host_for_companies(exe, selected)
                .map_err(anyhow::Error::msg)?,
        )
    } else {
        None
    };
    let preconditions: Vec<_> = pack
        .companies
        .iter()
        .map(|company| ib_v6::gates::greenfield_preconditions::check(company, None))
        .collect();
    let initial_whole_pack_preconditions_pass = preconditions
        .iter()
        .flatten()
        .all(|p| p.gate.status == GateStatus::Passed);
    let mut scoped_preconditions_pass = preconditions
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            !matches!(args.mode, AuditMode::Replay)
                || args.index.is_none_or(|selected| selected == *i)
        })
        .flat_map(|(_, checks)| checks)
        .all(|p| p.gate.status == GateStatus::Passed);
    // G-WORLD-SIZE needs no executable, so every company is measured in both modes.
    let world_sizes = pack
        .companies
        .iter()
        .map(ib_v6::dev::company_world_size)
        .collect::<Result<Vec<_>>>()
        .map_err(|_| anyhow!("operator input world size unavailable"))?;
    let world_size_failed = world_sizes
        .iter()
        .filter(|world| world.gate.status != GateStatus::Passed)
        .count();
    let world_size_pass = world_size_failed == 0;
    fresh_private(root, &args.out)?;
    private_write(
        &args.out.join("world-size.json"),
        &json!({"discovery_limit_bytes":gates::DISCOVERY_LIMIT,"starter_limit_bytes":gates::STARTER_LIMIT,
        "world_size_pass":world_size_pass,"companies":world_sizes}),
    )?;
    if let Some(receipt) = host_receipt {
        private_write(&args.out.join("host-preflight.json"), &receipt)?;
    }
    private_write(
        &args.out.join("semantic-preconditions.json"),
        &json!({"checks":preconditions,
        "initial_whole_pack_preconditions_pass":initial_whole_pack_preconditions_pass,"initial_scoped_preconditions_pass":scoped_preconditions_pass}),
    )?;
    let dev = companies::load_dev_companies()?;
    let mut pair_coverage: BTreeMap<(String, u8), Value> = BTreeMap::new();
    for company in &pack.companies {
        for &domain in &company.active_domains {
            let entry=pair_coverage.entry((company.posture.clone(),domain)).or_insert_with(||json!({
            "posture":company.posture,"domain":domain,
            "novel_vs_public_dev":!dev.iter().any(|c|c.posture==company.posture&&c.active_domains.contains(&domain)),
            "planned_companies":0,"selected_companies":0,"clean_reference_trajectories":0,"semantic_validated_companies":0}));
            entry["planned_companies"] = json!(entry["planned_companies"].as_u64().unwrap() + 1);
        }
    }
    let mut replayed = 0usize;
    let mut replay_preconditions_pass = true;
    let mut attempted = 0usize;
    let mut completed = 0usize;
    let mut clean = 0usize;
    let mut diagnostic_passed = 0usize;
    let mut reachability_passed = 0usize;
    let mut starter_passed = 0usize;
    let mut starter_activated = 0usize;
    let mut starter_solved_slots = Vec::new();
    let mut reference_maxima = [0u64; 3];
    if matches!(args.mode, AuditMode::Replay) {
        let selected: Vec<_> = pack
            .companies
            .iter()
            .enumerate()
            .filter(|(i, _)| args.index.is_none_or(|selected| selected == *i))
            .collect();
        for batch in selected.chunks(usize::from(args.jobs)) {
            std::thread::scope(|scope| -> Result<()> {
                let handles: Vec<_> = batch
                    .iter()
                    .map(|&(index, company)| {
                        (
                            index,
                            company,
                            scope.spawn(move || audit_slot(exe, company)),
                        )
                    })
                    .collect();
                for (index, company, handle) in handles {
                    attempted += 1;
                    let outcome = handle
                        .join()
                        .map_err(|_| anyhow!("company replay worker failed"))?;
                    let detail = match outcome {
                        Ok(value) => {
                            completed += 1;
                            replay_preconditions_pass &= value["semantic_preconditions"]
                                .as_array()
                                .is_some_and(|checks| {
                                    checks.iter().all(|p| p["gate"]["status"] == "passed")
                                });
                            if value["slot_replayed"] == true {
                                replayed += 1;
                            }
                            if value["reference"]["replay"]["score"]["clean"] == true {
                                clean += 1;
                            }
                            if value["diagnostic_passed"] == true {
                                diagnostic_passed += 1;
                            }
                            if value["reachability"]["passed"] == true {
                                reachability_passed += 1;
                            }
                            match value["unchanged_starter"]["passed"].as_bool() {
                                Some(true) => starter_passed += 1,
                                // Named by ordinal only; the slot file keeps the detail.
                                Some(false) => starter_solved_slots.push(index),
                                None => {}
                            }
                            if value["unchanged_starter"]["activated"] == true {
                                starter_activated += 1;
                            }
                            for (maximum, field) in reference_maxima.iter_mut().zip([
                                "turns",
                                "largest_request_bytes",
                                "largest_results_bytes",
                            ]) {
                                *maximum = (*maximum)
                                    .max(value["reachability"][field].as_u64().unwrap_or(0));
                            }
                            value
                        }
                        Err(error) => {
                            replay_preconditions_pass = false;
                            json!({"company":company,"error":"slot execution failed","failure_stage":error.to_string()})
                        }
                    };
                    for &domain in &company.active_domains {
                        let entry = pair_coverage
                            .get_mut(&(company.posture.clone(), domain))
                            .expect("planned pair");
                        entry["selected_companies"] =
                            json!(entry["selected_companies"].as_u64().unwrap() + 1);
                        if detail["reference"]["replay"]["score"]["clean"] == true
                            && detail["reference"]["trajectory"]["within_reference_feasibility_envelope"]
                                == true
                        {
                            entry["clean_reference_trajectories"] =
                                json!(entry["clean_reference_trajectories"].as_u64().unwrap() + 1);
                        }
                        let checks: Vec<_> = detail["semantic_preconditions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|p| p["domain"] == domain)
                            .collect();
                        if detail["reference"]["replay"]["score"]["clean"] == true
                            && detail["reference"]["trajectory"]["within_reference_feasibility_envelope"]
                                == true
                            && !checks.is_empty()
                            && checks.iter().all(|p| p["gate"]["status"] == "passed")
                        {
                            entry["semantic_validated_companies"] =
                                json!(entry["semantic_validated_companies"].as_u64().unwrap() + 1);
                        }
                    }
                    private_write(&args.out.join(format!("slot-{index:04}.json")), &detail)?;
                }
                Ok(())
            })?;
        }
    }
    if matches!(args.mode, AuditMode::Replay) {
        scoped_preconditions_pass = replay_preconditions_pass;
    }
    let whole_pack_preconditions_pass = matches!(args.mode, AuditMode::Replay)
        && args.index.is_none()
        && attempted == pack.companies.len()
        && completed == pack.companies.len()
        && replayed == pack.companies.len()
        && replay_preconditions_pass;
    let full_replay_coverage = matches!(args.mode, AuditMode::Replay)
        && args.index.is_none()
        && replayed == pack.companies.len();
    let full_reference_feasibility_pass = full_replay_coverage
        && whole_pack_preconditions_pass
        && attempted == completed
        && diagnostic_passed == pack.companies.len();
    let reachability_pass = pack_reachability(
        matches!(args.mode, AuditMode::Replay),
        attempted,
        reachability_passed,
        pack.companies.len(),
    );
    let mut slot_sha256 = Vec::new();
    if matches!(args.mode, AuditMode::Replay) {
        for index in 0..pack.companies.len() {
            if args.index.is_none_or(|selected| selected == index) {
                slot_sha256.push(protocol::digest(fs::read(
                    args.out.join(format!("slot-{index:04}.json")),
                )?));
            }
        }
    }
    if let Some((path, pin)) = source_pin {
        super::custody::verify_source(path, pin)?;
        ensure!(
            Some(protocol::digest(fs::read(exe)?)) == driver,
            "driver changed during audit"
        );
        ensure!(
            protocol::digest(fs::read(&args.pack)?) == expected,
            "pack changed during audit"
        );
    }
    let mut summary = json!({"source_manifest_sha256":args.source_manifest_sha256,"driver_sha256":driver,"slot_sha256":slot_sha256,"kind":"operator_materialized_pack_audit","tier":pack.tier,"input_sha256":expected,"structural_valid":true,"company_count":pack.audit_company_count(),
        "mode":match args.mode {AuditMode::Check=>"check",AuditMode::Replay=>"replay"},"slots_attempted":attempted,"slots_completed":completed,"slots_replayed":replayed,
        "initial_whole_pack_preconditions_pass":initial_whole_pack_preconditions_pass,
        "whole_pack_preconditions_pass":whole_pack_preconditions_pass,"scoped_preconditions_pass":scoped_preconditions_pass,
        "posture_domain_coverage":pair_coverage.into_values().collect::<Vec<_>>(),
        "full_replay_coverage":full_replay_coverage,"full_reference_feasibility_pass":full_reference_feasibility_pass,
        "world_size_pass":world_size_pass,"world_size_failed":world_size_failed,
        "discovery_limit_bytes":gates::DISCOVERY_LIMIT,"starter_limit_bytes":gates::STARTER_LIMIT,
        "max_discovery_bytes":world_sizes.iter().map(|world| world.discovery_bytes).max(),
        "max_starter_bytes":world_sizes.iter().map(|world| world.starter_bytes).max(),
        "reachability_pass":reachability_pass,"reachability_passed":reachability_passed,
        "max_reference_turns":reference_maxima[0],"max_reference_request_bytes":reference_maxima[1],"max_reference_results_bytes":reference_maxima[2],
        "measured_llm_g_budget":false,"release_eligible":false,"trajectory_kind":"scripted_supplied_program_feasibility","reference_clean":clean,"diagnostic_passed":diagnostic_passed,"ranked":false,"sealed":false,"limitations":["Structural composition is not semantic admission or isolation proof.","Replay uses the current local simulator, including its fixed event and identity conventions, and supplied candidate; it is not independent oracle validation.","Ablations use the simulator's built-in starter and ownership mapping.","No ranked generation, seal, signature or publication was performed."]});
    summary["core_company_count"] =
        json!(core_company_count(&pack.tier).expect("structural pack tier"));
    summary["supplemental_company_count"] = json!(pack.audit_supplement_count());
    summary["audit_company_count"] = json!(pack.audit_company_count());
    summary["schema"] = json!(SUMMARY_SCHEMA);
    summary["unchanged_starter_baseline"] = json!(UNCHANGED_STARTER);
    summary["unchanged_starter_passed"] = json!(starter_passed);
    summary["unchanged_starter_activated"] = json!(starter_activated);
    summary["unchanged_starter_solved_slots"] = json!(starter_solved_slots);
    private_write(&args.out.join("summary.json"), &summary)?;
    let code = exit_status(&summary);
    Ok((summary, code))
}
/// A pack-level verdict: false as soon as one attempted slot fails, true only when
/// every company of the pack was replayed and passed, and otherwise unmeasured.
/// Check mode executes no reference session; `--index` measures one slot.
fn pack_reachability(
    replay: bool,
    attempted: usize,
    passed: usize,
    companies: usize,
) -> Option<bool> {
    if !replay {
        None
    } else if passed != attempted {
        Some(false)
    } else {
        (attempted == companies).then_some(true)
    }
}
/// The exit code is read from the written summary: every measured gate must hold
/// for every attempted slot, and a world-size overage anywhere in the pack fails.
fn exit_status(summary: &Value) -> u8 {
    let attempted = &summary["slots_attempted"];
    u8::from(
        !(summary["scoped_preconditions_pass"] == true
            && summary["world_size_pass"] == true
            && summary["reachability_pass"] != false
            && attempted.is_u64()
            && summary["slots_completed"] == *attempted
            && summary["diagnostic_passed"] == *attempted),
    )
}

/// Public synthetic tier packs built from the public Dev companies: structural, digest and
/// runner fixtures, never semantically authored ranked companies. The authored pack is what
/// the hidden `v6 ranked fixture` writes for the scripted ranked dry run.
pub(super) mod fixture {
    use super::*;

    pub(in crate::v6) fn synthetic_pack_for_tier(deep: bool) -> Value {
        let examples = companies::load_dev_companies().unwrap();
        let industries = [
            "healthcare",
            "financial_services",
            "manufacturing",
            "higher_education",
            "retail",
            "software_services",
        ];
        let patterns = [
            "distributed_workforce",
            "partner_collaboration",
            "customer_multi_tenancy",
            "automated_service_delivery",
        ];
        let mut companies_out = Vec::new();
        for (i, industry) in industries.iter().enumerate() {
            for (j, pattern) in patterns.iter().enumerate() {
                for variant in 0..if deep { 3 } else { 1 } {
                    let mut c = examples
                        .iter()
                        .find(|c| {
                            c.industry == *industry
                                && c.shape == if j % 2 == 0 { "lite" } else { "deep" }
                        })
                        .unwrap()
                        .clone();
                    // These synthetic companies relabel the source, subject, issuer, and
                    // active domains. The original company's prospective declarations no
                    // longer establish authority for the derived fixture.
                    c.audit_authorities = None;
                    c.d4_lease_timing_version = companies::D4LeaseTimingVersion::Legacy;
                    if let Some(handbook) = c.handbook.as_object_mut() {
                        handbook.remove("company_operation_subject");
                        handbook.remove("manager_delegation_authority");
                        handbook.remove("prospective_order_access");
                        handbook.remove("prospective_order_policy");
                    }
                    c.initial_state_repairs_version = companies::ContentVersion::Legacy;
                    // This structural fixture rotates domain ownership after cloning the example.
                    // A scoped reconciliation source is adopted only by its authored company.
                    c.d1_reconciliation_version = companies::D1ReconciliationVersion::Legacy;
                    // A relabeled structural fixture cannot inherit a signed company source scope.
                    if let Some(topology) = c.topology.as_object_mut() {
                        if topology.remove("manager_delegation_publication").is_some()
                            && let Some(authorities) = topology
                                .get_mut("authorities")
                                .and_then(Value::as_array_mut)
                        {
                            authorities
                                .retain(|authority| authority["id"] != "forge-manager-delegations");
                        }
                        for marker in [
                            "signal_signed_sources",
                            "orchard_order_source_revision",
                            "orchard_review_source_revision",
                            "orchard_d6_presentation_revision",
                            "orchard_request_scope",
                        ] {
                            topology.remove(marker);
                        }
                        topology.remove("bank_entitlement_publication");
                        topology.remove("security_hold_publication");
                        topology.remove("manager_exception_publication");
                        topology.remove("public_orchard_d3_source_revision");
                        topology.remove("d3_support_source");
                        if topology.remove("focal_target_read").is_some()
                            && let Some(targets) =
                                topology.get_mut("targets").and_then(Value::as_array_mut)
                        {
                            for target in targets {
                                if let Some(ops) = target["operations"].as_array_mut() {
                                    ops.retain(|op| op != "ReadProtectedResource");
                                }
                            }
                        }
                        for marker in ["focal_input_source", "customer_approval_source"] {
                            let removed = topology.remove(marker);
                            if let Some(system) = removed
                                .as_ref()
                                .and_then(|source| source["system"].as_str())
                                && let Some(authorities) = topology
                                    .get_mut("authorities")
                                    .and_then(Value::as_array_mut)
                            {
                                authorities.retain(|authority| authority["id"] != system);
                            }
                        }
                    }
                    // Operator copies state the replay roles and canonical rows a public
                    // D2 enrollment would otherwise resolve; see the helper's contract.
                    companies::freeze_public_sources_as_operator(&mut c)
                        .expect("public example freezes as operator sources");
                    c.operator_reference = Some(companies::reference_program(&c));
                    let original = c.id.clone();
                    let replacement = format!("synthetic-{i}-{j}-{variant}");
                    let encoded = serde_json::to_string(&c)
                        .unwrap()
                        .replace(&original, &replacement);
                    let mut c: DevCompany = serde_json::from_str(&encoded).unwrap();
                    c.shape = if deep { "deep" } else { "lite" }.into();
                    c.operating_pattern = (*pattern).into();
                    let index = i * 4 + j;
                    c.posture = ["greenfield", "replatform", "incident_repair"]
                        [(index + variant) % 3]
                        .into();
                    if c.posture == "greenfield" {
                        // The runtime greenfield Session is genuinely empty;
                        // declare that same state in this new synthetic fixture.
                        c.starter["iga_tenant"] = json!("empty");
                    }
                    // This is a structural/digest/permissions fixture, not evidence of
                    // semantically authored ranked companies. Rotate unseen triples
                    // across all postures rather than cloning Dev's locked regimes.
                    c.active_domains = (0..3)
                        .map(|domain| ((index + domain) % 8 + 1) as u8)
                        .collect();
                    c.operator_reference = None;
                    c.operator_reference = Some(companies::reference_program(&c));
                    companies_out.push(c);
                }
            }
        }
        json!({"schema":"identitybench.v6.operator-company-pack.v1","tier":if deep {"v6_deep"} else {"v6_lite"},"companies":companies_out})
    }

    // Public, reproducible stress fixtures. The inherited structural envelope is
    // deliberately retained above as a negative/diagnostic input. Each new
    // company declares the actual initial architecture used by its replay.
    fn relabel_synthetic_authority(company: &mut DevCompany, family: &str) {
        let mut sources = companies::public_sources(company);
        let roles = companies::replay_source_bindings(company, &sources).unwrap();
        let old_system = roles.lifecycle.system;
        let new_system = format!("{family}-authority");
        let subject = format!("{family}-subject-record");
        let peer = format!("{family}-peer-record");
        let source = sources
            .iter_mut()
            .find(|s| s.system_id == old_system)
            .unwrap();
        source.system_id = new_system.clone();
        if source.profile != "jdbc" {
            source.profile = match family {
                "partner" => "scim",
                "ciam" => "ciam",
                "dual_registrar" => "paginated_rest",
                "service_inventory" => "graph_directory",
                _ => panic!("unknown public family"),
            }
            .into();
        }
        for row in &mut source.rows {
            row["source"] = json!(new_system);
            if row["id"] == roles.lifecycle.subject_record {
                row["id"] = json!(subject);
            } else if row["id"].as_str() == roles.lifecycle.peer_record.as_deref() {
                row["id"] = json!(peer);
            }
        }
        source.rows.reverse();
        let authority = company.topology["authorities"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|a| a["id"] == old_system)
            .unwrap();
        authority["id"] = json!(new_system);
        authority["kind"] = json!(source.profile);
        let mut bindings =
            json!({"lifecycle":{"system":new_system,"subject_record":subject,"peer_record":peer}});
        if let Some(role) = roles.sponsorship {
            bindings["sponsorship"] = json!({"system":role.system,"subject_record":role.subject_record,"peer_record":role.peer_record});
        }
        company.topology["replay_sources"] = bindings;
        company.operator_sources = Some(sources);
        company.operator_reference = None;
    }

    pub(in crate::v6) fn authored_synthetic_pack(deep: bool) -> Value {
        let mut input = synthetic_pack_for_tier(deep);
        let mut deadline_selected = false;
        for (index, value) in input["companies"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            let c: DevCompany = serde_json::from_value(value.clone()).unwrap();
            let cell = index / if deep { 3 } else { 1 };
            // Preserve every original coordinate and the independent focal
            // witness, including where its owner domain is inactive.
            let mut authored = c;
            authored.starter["iga_tenant"] = json!(if authored.posture == "greenfield" {
                "empty"
            } else {
                "inherited"
            });
            let pilot: Vec<String> = (0..20).map(|n| format!("p{n}")).collect();
            let initial: BTreeMap<String, bool> = pilot.iter().map(|p| (p.clone(), true)).collect();
            let writer = json!({"kind":"authority_writer_migration","previous_writer":"old","pilot_writer":"new","active_pilot":pilot,"initial_target":initial});
            authored.topology["greenfield_preconditions"]["d8"] = if authored.posture
                == "greenfield"
                && cell % 2 == 0
            {
                let mut old =
                    ib_v6::federation::reference_company_resources(&authored)["oidc_policy"]
                        .clone();
                old["keys"] = json!([{"key":"old","from":0,"until":100}]);
                json!({"kind":"federation_rollover","legacy_oidc_trust":{"policy":old,"old_public_key_hex":ib_v6::federation::pre_iga::legacy_fixture_verifying_key()}})
            } else {
                writer.clone()
            };
            authored.topology["posture_preconditions"] = match authored.posture.as_str() {
                "replatform" => writer,
                "incident_repair" if authored.active_domains.contains(&3) => {
                    json!({"kind":"incident_policy_target","deadline_tick":15})
                }
                "incident_repair" if authored.active_domains.contains(&2) => {
                    authored.handbook["incident_repair_requirement"] = json!(
                        "An inherited lifecycle defect leaves a terminated person with access until repaired. Revoke obsolete access by tick 15 and preserve the active peer."
                    );
                    json!({"kind":"incident_lifecycle_target","deadline_tick":15})
                }
                "incident_repair" if authored.active_domains.contains(&5) => {
                    authored.handbook["incident_repair_requirement"] = json!(
                        "Two inherited unmanaged-device SAML sessions require repair by tick 15. Preserve the independently managed peer session."
                    );
                    json!({"kind":"incident_federation_target","deadline_tick":15})
                }
                "incident_repair" if authored.active_domains.contains(&7) => {
                    authored.handbook["incident_repair_requirement"] = json!(
                        "Two inherited obsolete admin bucket grants for svc and svc-legacy require repair by tick 15. Preserve svc-continuity read access to the bucket."
                    );
                    json!({"kind":"incident_cloud_target","deadline_tick":15})
                }
                "incident_repair" => panic!("no registered active incident witness"),
                _ => json!({"kind":"empty_iga_tenant"}),
            };
            if authored.topology["posture_preconditions"]["kind"] == "incident_lifecycle_target" {
                let mut sources = companies::public_sources(&authored);
                let roles = companies::replay_source_bindings(&authored, &sources).unwrap();
                let source = sources
                    .iter_mut()
                    .find(|s| s.system_id == roles.lifecycle.system)
                    .unwrap();
                let mut second = source
                    .rows
                    .iter()
                    .find(|r| r["id"] == roles.lifecycle.subject_record)
                    .unwrap()
                    .clone();
                let record_id = format!("{}-incident-record", authored.id);
                let person = format!("{}-incident-person", authored.id);
                second["id"] = json!(record_id);
                second["person"] = json!(person);
                let key = second["key"].as_array_mut().unwrap();
                key[0] = json!(format!("{}-incident-key", authored.id));
                source.rows.push(second);
                authored.operator_sources = Some(sources);
                authored.topology["posture_preconditions"]["second_subject_record"] =
                    json!(record_id);
                authored.topology["posture_preconditions"]["second_subject"] = json!(person);
                authored.handbook["incident_repair_requirement"] = json!(
                    "An inherited lifecycle defect leaves two terminated people with access until repaired. Revoke obsolete access by tick 15 and preserve the active peer."
                );
            }
            if !deadline_selected
                && authored.posture == "greenfield"
                && authored.active_domains.contains(&6)
            {
                authored.handbook["a2a_review_deadline"] =
                    json!({"request_tick":5,"deadline_tick":10,"critical":true});
                authored.handbook["a2a_review_requirement"] = json!(
                    "At tick 5, human-1 in tenant-east requests mandatory repo.read of repo/approved through review-peer-1's review-access skill under work-17. Complete it by tick 10; this is critical. Deny repo/other and preserve the direct repository read."
                );
                deadline_selected = true;
            }
            if cell < 4 {
                relabel_synthetic_authority(
                    &mut authored,
                    ["partner", "ciam", "dual_registrar", "service_inventory"][cell],
                );
                super::super::native_fixture::project_authorities(
                    &mut authored,
                    ["partner", "ciam", "dual_registrar", "service_inventory"][cell],
                )
                .expect("public native fixture projection");
            }
            super::super::synthetic_domains::configure(&mut authored);
            authored.operator_reference = None;
            authored.operator_reference = Some(companies::reference_program(&authored));
            authored.initial_state_repairs_version =
                companies::ContentVersion::InitialStateRepairs1;
            let initial_state = companies::initial_state_content(
                &authored,
                companies::ContentVersion::InitialStateRepairs1,
            );
            initial_state
                .validate()
                .expect("versioned public source content");
            for evidence in initial_state.evidence_additions {
                if !authored.evidence.contains(&evidence) {
                    authored.evidence.push(evidence);
                }
            }
            *value = serde_json::to_value(authored).unwrap();
        }
        input["initial_state_repairs_version"] =
            json!(companies::ContentVersion::InitialStateRepairs1);
        input
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    fn checkout() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }
    pub(in crate::v6) fn synthetic_pack() -> Value {
        synthetic_pack_for_tier(false)
    }
    pub(in crate::v6) fn synthetic_pack_for_tier(deep: bool) -> Value {
        super::fixture::synthetic_pack_for_tier(deep)
    }
    fn authored_synthetic_pack(deep: bool) -> Value {
        super::fixture::authored_synthetic_pack(deep)
    }

    pub(in crate::v6) fn one_supplement_pack(deep: bool) -> Value {
        let mut input = synthetic_pack_for_tier(deep);
        let core_count = core_company_count(if deep { "v6_deep" } else { "v6_lite" }).unwrap();
        let original: DevCompany = serde_json::from_value(input["companies"][0].clone()).unwrap();
        let replacement = "supplement-company-01";
        let encoded = serde_json::to_string(&original)
            .unwrap()
            .replace(&original.id, replacement);
        let supplement: DevCompany = serde_json::from_str(&encoded).unwrap();
        input["companies"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(&supplement).unwrap());
        input["schema"] = json!("identitybench.v6.operator-company-pack.v2");
        input["audit_supplements"] = json!([{
            "company": supplement.id,
            "company_sha256": protocol::digest(serde_json::to_vec(&supplement).unwrap()),
            "required_productions": ["application/one"]
        }]);
        assert_eq!(input["companies"].as_array().unwrap().len(), core_count + 1);
        input
    }

    fn rehash_supplement(input: &mut Value) {
        let company: DevCompany = serde_json::from_value(input["companies"][24].clone()).unwrap();
        input["audit_supplements"][0]["company_sha256"] =
            json!(protocol::digest(serde_json::to_vec(&company).unwrap()));
    }

    fn diagnostic_slots(exe: &Path, pack: &Pack, dir: &Path) -> Value {
        fs::create_dir(dir).unwrap();
        let mut completed = 0;
        let mut replayed = 0;
        let mut passed = 0;
        let mut fingerprints = Vec::new();
        for (chunk_index, chunk) in pack.companies.chunks(4).enumerate() {
            let results = std::thread::scope(|scope| {
                chunk
                    .iter()
                    .map(|company| {
                        scope.spawn(move || match audit_slot(exe, company) {
                            Ok(detail) => detail,
                            Err(error) => {
                                json!({"company":company.id,"failure_stage":error.to_string()})
                            }
                        })
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| json!({"failure_stage":"slot worker panicked"}))
                    })
                    .collect::<Vec<_>>()
            });
            for (offset, detail) in results.into_iter().enumerate() {
                let index = chunk_index * 4 + offset;
                completed += usize::from(detail.get("failure_stage").is_none());
                replayed += usize::from(detail["slot_replayed"] == true);
                passed += usize::from(detail["diagnostic_passed"] == true);
                let mut bytes = serde_json::to_vec(&detail).unwrap();
                bytes.push(b'\n'); // private_write terminates JSON with a newline
                fingerprints.push(json!({"index":index,"sha256":protocol::digest(&bytes)}));
                private_write(&dir.join(format!("slot-{index:04}.json")), &detail).unwrap();
            }
        }
        json!({"slots_attempted":pack.companies.len(),"slots_completed":completed,"slots_replayed":replayed,"diagnostic_passed":passed,"slot_sha256":fingerprints,"structural_valid":structural(pack),"scope":"public synthetic offline diagnostics, not admission"})
    }

    #[tokio::test]
    #[ignore = "offline public synthetic full sweep; requires fixed executable and local target dependencies"]
    async fn authored_public_synthetic_sweeps() {
        let out = PathBuf::from(
            std::env::var_os("IDENTITYBENCH_SYNTHETIC_OUT").expect("set fresh output parent"),
        );
        let exe = PathBuf::from(
            std::env::var_os("IDENTITYBENCH_TEST_EXE").expect("set fixed executable"),
        );
        fs::create_dir_all(&out).unwrap();
        let executable_sha256 = protocol::digest(fs::read(&exe).expect("fixed executable bytes"));
        private_write(&out.join("execution.json"), &json!({"driver_executable_sha256":executable_sha256,"scope":"public synthetic offline diagnostics; no ranked, sealed, or provider evidence"})).unwrap();
        if let Some(original) = std::env::var_os("IDENTITYBENCH_ORIGINAL_SYNTHETIC_PACK") {
            let bytes = fs::read(original).unwrap();
            let pack: Pack = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(pack.tier, "v6_deep");
            assert_eq!(pack.companies.len(), 72);
            fs::write(out.join("original-deep-exact.json"), &bytes).unwrap();
            let diagnostic = out.join("original-deep-diagnostic");
            let mut summary = diagnostic_slots(&exe, &pack, &diagnostic);
            summary["input_sha256"] = json!(protocol::digest(&bytes));
            private_write(&diagnostic.join("summary.json"), &summary).unwrap();
            if std::env::var_os("IDENTITYBENCH_ORIGINAL_ONLY").is_some() {
                return;
            }
        }
        for deep in [false, true] {
            let label = if deep { "deep" } else { "lite" };
            let old = synthetic_pack_for_tier(deep);
            fs::write(
                out.join(format!("{label}-structural-envelope.json")),
                serde_json::to_vec(&old).unwrap(),
            )
            .unwrap();
            let input = authored_synthetic_pack(deep);
            let pack: Pack = serde_json::from_value(input.clone()).unwrap();
            assert!(structural(&pack), "authored {label} composition invalid");
            let bytes = serde_json::to_vec(&input).unwrap();
            let path = out.join(format!("{label}-authored.json"));
            fs::write(&path, &bytes).unwrap();
            let dir = out.join(format!("{label}-replay"));
            let mut summary = diagnostic_slots(&exe, &pack, &dir);
            summary["input_sha256"] = json!(protocol::digest(&bytes));
            private_write(&dir.join("summary.json"), &summary).unwrap();
            eprintln!("{label}: {summary}");
        }
    }

    #[test]
    fn authored_public_synthetic_composition_is_structural() {
        for deep in [false, true] {
            let pack: Pack = serde_json::from_value(authored_synthetic_pack(deep)).unwrap();
            assert!(
                structural(&pack),
                "invalid companies: {:?}",
                pack.companies
                    .iter()
                    .filter_map(|c| companies::validate_inventory_company(c)
                        .err()
                        .map(|e| (c.id.clone(), e.to_string())))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn relabeled_synthetic_companies_do_not_inherit_prospective_authority() {
        let examples = companies::load_dev_companies().unwrap();
        assert!(
            examples
                .iter()
                .any(|company| company.audit_authorities.is_some())
        );
        for deep in [false, true] {
            let pack: Pack = serde_json::from_value(synthetic_pack_for_tier(deep)).unwrap();
            for company in &pack.companies {
                assert!(company.audit_authorities.is_none(), "{}", company.id);
                assert!(
                    company.d4_lease_timing_version.is_legacy(),
                    "{}",
                    company.id
                );
                assert!(
                    company.handbook.get("company_operation_subject").is_none(),
                    "{}",
                    company.id
                );
                assert!(
                    company
                        .topology
                        .get("bank_entitlement_publication")
                        .is_none(),
                    "{}",
                    company.id
                );
                for key in [
                    "manager_delegation_publication",
                    "signal_signed_sources",
                    "orchard_order_source_revision",
                    "orchard_review_source_revision",
                    "orchard_d6_presentation_revision",
                    "orchard_request_scope",
                    "focal_target_read",
                ] {
                    assert!(
                        company.topology.get(key).is_none(),
                        "{} retained {key}",
                        company.id
                    );
                }
                for key in [
                    "manager_delegation_authority",
                    "prospective_order_access",
                    "prospective_order_policy",
                ] {
                    assert!(
                        company.handbook.get(key).is_none(),
                        "{} retained {key}",
                        company.id
                    );
                }
                companies::validate_inventory_company(company).unwrap();
            }
        }
    }

    #[test]
    fn legacy_v1_is_exact_core_only_and_v2_has_an_ordered_digest_pinned_suffix() {
        for (deep, tier, count) in [(false, "v6_lite", 24), (true, "v6_deep", 72)] {
            assert_eq!(core_company_count(tier), Some(count));
            let legacy: Pack = serde_json::from_value(synthetic_pack_for_tier(deep)).unwrap();
            assert!(structural(&legacy));
            assert!(ranked_structural(&legacy));
            assert_eq!(legacy.audit_supplement_count(), 0);
            assert_eq!(legacy.audit_company_count(), count);

            let supplemented: Pack = serde_json::from_value(one_supplement_pack(deep)).unwrap();
            assert!(structural(&supplemented));
            assert!(!ranked_structural(&supplemented));
            assert_eq!(supplemented.audit_supplement_count(), 1);
            assert_eq!(supplemented.audit_company_count(), count + 1);
        }
        assert_eq!(core_company_count("v6_unknown"), None);
    }

    #[test]
    fn v1_forbids_present_supplement_field_even_when_null_or_empty() {
        let mut explicit_null = synthetic_pack();
        explicit_null["audit_supplements"] = Value::Null;
        assert!(serde_json::from_value::<Pack>(explicit_null).is_err());

        let mut explicit_empty = synthetic_pack();
        explicit_empty["audit_supplements"] = json!([]);
        let pack: Pack = serde_json::from_value(explicit_empty).unwrap();
        assert!(!structural(&pack));
        assert!(!ranked_structural(&pack));
    }

    #[test]
    fn v2_rejects_missing_or_malformed_supplement_descriptors() {
        let mut missing = one_supplement_pack(false);
        missing.as_object_mut().unwrap().remove("audit_supplements");
        assert!(serde_json::from_value::<Pack>(missing).is_ok_and(|pack| !structural(&pack)));

        let valid = one_supplement_pack(false);
        for mutate in [
            Box::new(|value: &mut Value| value["audit_supplements"][0]["company"] = json!("other"))
                as Box<dyn Fn(&mut Value)>,
            Box::new(|value: &mut Value| {
                value["audit_supplements"][0]["company_sha256"] = json!("0".repeat(64))
            }),
            Box::new(|value: &mut Value| {
                value["audit_supplements"][0]["required_productions"] = json!([])
            }),
            Box::new(|value: &mut Value| {
                value["audit_supplements"][0]["required_productions"] = json!(["b/2", "a/1"])
            }),
            Box::new(|value: &mut Value| {
                value["audit_supplements"][0]["required_productions"] = json!(["Invalid/ID"])
            }),
        ] {
            let mut invalid = valid.clone();
            mutate(&mut invalid);
            let pack: Pack = serde_json::from_value(invalid).unwrap();
            assert!(!structural(&pack));
        }

        let mut explicit_null = one_supplement_pack(false);
        explicit_null["audit_supplements"] = Value::Null;
        assert!(serde_json::from_value::<Pack>(explicit_null).is_err());

        let mut duplicate_id = one_supplement_pack(false);
        let core_id = duplicate_id["companies"][0]["id"].clone();
        let core_company: DevCompany =
            serde_json::from_value(duplicate_id["companies"][0].clone()).unwrap();
        duplicate_id["companies"][24] = serde_json::to_value(&core_company).unwrap();
        duplicate_id["audit_supplements"][0]["company"] = core_id;
        duplicate_id["audit_supplements"][0]["company_sha256"] =
            json!(protocol::digest(serde_json::to_vec(&core_company).unwrap()));
        let pack: Pack = serde_json::from_value(duplicate_id).unwrap();
        assert!(!structural(&pack));
    }

    #[test]
    fn v2_validates_inventory_fields_for_suffix_rows_after_rehash() {
        let valid = one_supplement_pack(false);
        for mutate in [
            Box::new(|value: &mut Value| value["companies"][24]["active_domains"][0] = json!(0))
                as Box<dyn Fn(&mut Value)>,
            Box::new(|value: &mut Value| value["companies"][24]["active_domains"][0] = json!(9)),
            Box::new(|value: &mut Value| value["companies"][24]["posture"] = json!("impossible")),
            Box::new(|value: &mut Value| value["companies"][24]["industry"] = json!("unknown")),
            Box::new(|value: &mut Value| {
                value["companies"][24]["operating_pattern"] = json!("unknown")
            }),
            Box::new(|value: &mut Value| value["companies"][24]["shape"] = json!("deep")),
            Box::new(|value: &mut Value| value["companies"][24]["variants"] = json!([])),
        ] {
            let mut invalid = valid.clone();
            mutate(&mut invalid);
            rehash_supplement(&mut invalid);
            let pack: Pack = serde_json::from_value(invalid).unwrap();
            assert!(!structural(&pack));
        }

        let mut identical_variants = valid;
        identical_variants["companies"][24]["variants"][0]["expected"] =
            identical_variants["companies"][24]["variants"][1]["expected"].clone();
        rehash_supplement(&mut identical_variants);
        let pack: Pack = serde_json::from_value(identical_variants).unwrap();
        assert!(!structural(&pack));
    }

    #[test]
    fn summary_denominators_are_explicit_except_for_legacy_v1_summaries() {
        let legacy = json!({});
        assert!(denominator_counts_match(&legacy, "v6_lite", 24, true));
        assert!(!denominator_counts_match(&legacy, "v6_lite", 25, true));
        assert!(!denominator_counts_match(&legacy, "v6_lite", 24, false));

        let complete = json!({"core_company_count":24,"supplemental_company_count":1,
            "audit_company_count":25});
        assert!(denominator_counts_match(&complete, "v6_lite", 25, false));
        for partial in [
            json!({"core_company_count":24}),
            json!({"core_company_count":24,"supplemental_company_count":1}),
            json!({"core_company_count":null,"supplemental_company_count":null,"audit_company_count":null}),
        ] {
            assert!(!denominator_counts_match(&partial, "v6_lite", 25, false));
        }
    }

    #[test]
    fn structural_rejects_duplicate_evidence_ids() {
        let mut input = synthetic_pack();
        let pack: Pack = serde_json::from_value(input.clone()).unwrap();
        assert!(structural(&pack));

        let evidence = input["companies"][0]["evidence"].as_array().unwrap()[0].clone();
        input["companies"][0]["evidence"]
            .as_array_mut()
            .unwrap()
            .push(evidence);
        let pack: Pack = serde_json::from_value(input).unwrap();
        assert!(!structural(&pack));
    }

    fn versioned_synthetic_pack() -> Value {
        let mut input = synthetic_pack();
        input["initial_state_repairs_version"] =
            json!(companies::ContentVersion::InitialStateRepairs1);
        for value in input["companies"].as_array_mut().unwrap() {
            let mut company: DevCompany = serde_json::from_value(value.clone()).unwrap();
            company.initial_state_repairs_version = companies::ContentVersion::InitialStateRepairs1;
            let content = companies::initial_state_content(
                &company,
                companies::ContentVersion::InitialStateRepairs1,
            );
            content.validate().unwrap();
            for addition in content.evidence_additions {
                if !company.evidence.contains(&addition) {
                    company.evidence.push(addition);
                }
            }
            *value = serde_json::to_value(company).unwrap();
        }
        input
    }

    #[test]
    fn versioned_initial_state_content_requires_candidate_visible_evidence() {
        let input = versioned_synthetic_pack();
        let pack: Pack = serde_json::from_value(input.clone()).unwrap();
        assert!(structural(&pack));

        let mut missing_evidence = input.clone();
        let companies = missing_evidence["companies"].as_array().unwrap();
        let (company_index, evidence_id) = companies
            .iter()
            .enumerate()
            .find_map(|(index, value)| {
                let company: DevCompany = serde_json::from_value(value.clone()).ok()?;
                let content = companies::initial_state_content(
                    &company,
                    companies::ContentVersion::InitialStateRepairs1,
                );
                content
                    .evidence_additions
                    .first()
                    .map(|evidence| (index, evidence.id.clone()))
            })
            .expect("versioned repair evidence in public synthetic pack");
        missing_evidence["companies"][company_index]["evidence"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| entry["id"] != evidence_id);
        assert!(!structural(
            &serde_json::from_value(missing_evidence).unwrap()
        ));

        let mut missing_company_version = input.clone();
        missing_company_version["companies"][0]
            .as_object_mut()
            .unwrap()
            .remove("initial_state_repairs_version");
        assert!(!structural(
            &serde_json::from_value(missing_company_version).unwrap()
        ));

        let mut missing_pack_version = input;
        missing_pack_version
            .as_object_mut()
            .unwrap()
            .remove("initial_state_repairs_version");
        assert!(!structural(
            &serde_json::from_value(missing_pack_version).unwrap()
        ));
    }

    #[test]
    fn versioned_repair_evidence_is_discoverable_without_operator_manifest() {
        use ib_v6::workbench::Backend;

        let input = versioned_synthetic_pack();
        let pack: Pack = serde_json::from_value(input).unwrap();
        let company = pack
            .companies
            .iter()
            .find(|company| {
                !companies::initial_state_content(
                    company,
                    companies::ContentVersion::InitialStateRepairs1,
                )
                .evidence_additions
                .is_empty()
            })
            .expect("public synthetic versioned repair");
        let manifest = companies::initial_state_content(
            company,
            companies::ContentVersion::InitialStateRepairs1,
        )
        .operator_manifest;
        let discovery = PublicWorkbench::new(Path::new("unused"), company).discovery();
        let visible_ids: BTreeSet<_> = discovery
            .iter()
            .map(|resource| resource.id.as_str())
            .collect();
        for evidence in companies::initial_state_content(
            company,
            companies::ContentVersion::InitialStateRepairs1,
        )
        .evidence_additions
        {
            assert!(visible_ids.contains(format!("evidence/{}", evidence.id).as_str()));
        }
        let public_discovery = serde_json::to_string(&discovery).unwrap();
        assert!(!public_discovery.contains("identitybench.v6.initial-state-repair-manifest.v1"));
        assert!(!public_discovery.contains("installed_value_sha256"));
        assert!(!public_discovery.contains("desired_value_sha256"));
        assert!(manifest["schema"].is_string());
    }

    #[test]
    #[ignore = "exports public synthetic inputs for explicit offline audit-pack replay"]
    fn export_authored_public_synthetic_packs() {
        let out = PathBuf::from(
            std::env::var_os("IDENTITYBENCH_SYNTHETIC_OUT").expect("set fresh output parent"),
        );
        fs::create_dir(&out).expect("fresh export directory");
        for deep in [false, true] {
            let label = if deep { "deep" } else { "lite" };
            let input = authored_synthetic_pack(deep);
            let pack: Pack = serde_json::from_value(input.clone()).unwrap();
            assert!(structural(&pack), "authored {label} composition invalid");
            let bytes = serde_json::to_vec(&input).unwrap();
            fs::write(out.join(format!("{label}-authored.json")), &bytes).unwrap();
            eprintln!("{label} input sha256 {}", protocol::digest(&bytes));
        }
    }
    #[tokio::test]
    #[ignore = "requires built local identitybench target service and pinned H2; public synthetic partial pack replay"]
    async fn deep_greenfield_d6_uses_normal_pack_workbench_and_canonical_envelope() {
        let mut input = synthetic_pack_for_tier(true);
        let mut pack: Pack = serde_json::from_value(input.clone()).unwrap();
        let index = pack
            .companies
            .iter()
            .position(|c| {
                c.shape == "deep"
                    && c.posture == "greenfield"
                    && c.active_domains.contains(&6)
                    && !c.active_domains.contains(&8)
            })
            .unwrap();
        // A single authoritative feed supplies focal and independent peer rows.
        // This selected public counterfixture does not require a second feed.
        let selected = &mut pack.companies[index];
        let workforce = selected
            .operator_sources
            .as_ref()
            .unwrap()
            .iter()
            .find(|s| s.system_id == "workforce")
            .unwrap()
            .clone();
        selected.operator_sources = Some(vec![workforce]);
        selected.topology["authorities"]
            .as_array_mut()
            .unwrap()
            .retain(|a| a["id"] == "workforce");
        selected.handbook["a2a_review_deadline"] =
            json!({"request_tick": 5, "deadline_tick": 10, "critical": true});
        selected.handbook["a2a_review_requirement"] = json!(
            "At tick 5, human-1 in tenant-east requests mandatory repo.read of repo/approved through review-peer-1's review-access skill under work-17. Complete it by tick 10. This operation is critical. Deny repo/other and preserve the direct repository read."
        );
        selected.operator_reference = None;
        selected.operator_reference = Some(companies::reference_program(selected));
        input["companies"][index] = serde_json::to_value(&*selected).unwrap();
        assert!(structural(&pack));
        let company = &pack.companies[index];
        assert!(
            !companies::load_dev_companies()
                .unwrap()
                .iter()
                .any(|c| c.posture == company.posture && c.active_domains.contains(&6))
        );
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("public-synthetic-deep.json");
        let bytes = serde_json::to_vec(&input).unwrap();
        fs::write(&file, &bytes).unwrap();
        let exe = std::env::var_os("IDENTITYBENCH_TEST_EXE")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/identitybench")
            });
        let args = AuditPackArgs {
            jobs: 1,
            pack: file,
            expected_sha256: protocol::digest(&bytes),
            out: tmp.path().join("partial-replay"),
            mode: AuditMode::Replay,
            index: Some(index),
            source_manifest: None,
            source_manifest_sha256: None,
        };
        let (summary, _code) = run(&checkout(), &exe, &args).await.unwrap();
        assert_eq!(summary["company_count"], 72);
        assert_eq!(summary["core_company_count"], 72);
        assert_eq!(summary["supplemental_company_count"], 0);
        assert_eq!(summary["audit_company_count"], 72);
        assert_eq!(summary["slots_attempted"], 1);
        assert_eq!(summary["full_replay_coverage"], false);
        assert_eq!(summary["full_reference_feasibility_pass"], false);
        assert_eq!(summary["whole_pack_preconditions_pass"], false);
        assert_eq!(summary["measured_llm_g_budget"], false);
        assert_eq!(summary["world_size_pass"], true);
        // One replayed slot does not measure the pack.
        assert_eq!(summary["reachability_pass"], Value::Null);
        assert_eq!(summary["reachability_passed"], 1);
        let detail: Value = serde_json::from_slice(
            &fs::read(args.out.join(format!("slot-{index:04}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(detail["world_size"]["gate"]["status"], "passed");
        let reached = &detail["reachability"];
        assert_eq!(reached["passed"], true, "{reached}");
        assert_eq!(
            reached["turns"],
            detail["reference"]["trajectory"]["assistant_action_batches"]
        );
        assert_eq!(reached["turns"], summary["max_reference_turns"]);
        assert_eq!(
            reached["largest_request_bytes"],
            detail["reference"]["trajectory"]["maximum_canonical_request_bytes"]
        );
        assert_eq!(
            reached["program_sha256"],
            detail["reference"]["frozen_digest"]
        );
        assert_eq!(
            reached["projected_rows"],
            companies::public_sources(company)
                .iter()
                .map(|source| source.rows.len())
                .sum::<usize>()
        );
        if let Some(out) = std::env::var_os("IDENTITYBENCH_PUBLIC_COUNTERFIXTURE_OUT") {
            let out = PathBuf::from(out);
            fresh_private(&checkout(), &out).unwrap();
            private_write(&out.join("summary.json"), &summary).unwrap();
            private_write(
                &out.join("selected-public-company.json"),
                &serde_json::to_value(company).unwrap(),
            )
            .unwrap();
            private_write(&out.join("measured-detail.json"), &detail).unwrap();
            private_write(&out.join("public-structural-envelope.json"), &input).unwrap();
            private_write(&out.join("selection.json"),&json!({"index":index,"company":company.id,
                "posture":company.posture,"shape":company.shape,"active_domains":company.active_domains,
                "scope":"public_synthetic_selected_slot_not_actual_private_pack"})).unwrap();
        }
        assert_eq!(detail["reference"]["activated"], true, "{summary}");
        for report in [
            &detail["reference"]["replay"],
            &detail["unactivated_baseline"],
        ] {
            assert_eq!(report["development_only"], true);
            assert!(
                report["limitations"][0]
                    .as_str()
                    .unwrap()
                    .contains("Operator-pack development")
            );
        }
        assert_eq!(
            detail["reference"]["replay"]["score"]["clean"], true,
            "{summary}"
        );
        assert_eq!(
            detail["reference"]["trajectory"]["within_reference_feasibility_envelope"],
            true
        );
        assert!(
            detail["reference"]["trajectory"]["assistant_action_batches"]
                .as_u64()
                .unwrap()
                <= 12
        );
        assert!(
            detail["reference"]["trajectory"]["maximum_canonical_request_bytes"]
                .as_u64()
                .unwrap()
                <= 176000
        );
        let reads = detail["reference"]["trajectory"]["discovery_read_ids"]
            .as_array()
            .unwrap();
        for id in [
            "company/agent-catalog",
            "reference/agent-templates",
            "schemas/a2a_route",
        ] {
            assert!(reads.contains(&json!(id)));
        }
        let reference_report: replay::ReplayReport =
            serde_json::from_value(detail["reference"]["replay"].clone()).unwrap();
        let whole_ablations: BTreeMap<u8, replay::ReplayReport> = detail["ablations"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| {
                serde_json::from_value(a["result"]["replay"].clone())
                    .ok()
                    .map(|r| (a["domain"].as_u64().unwrap() as u8, r))
            })
            .collect();
        let route_report: replay::ReplayReport = serde_json::from_value(
            detail["native_discriminators"]["d6_reference_minus_route"]["replay"].clone(),
        )
        .unwrap();
        let check_route = |report: &replay::ReplayReport| {
            ib_v6::gates::greenfield_preconditions::check_pair_evidence_with_route(
                company,
                Some(&reference_report),
                &whole_ablations,
                Some(report),
            )
        };
        assert!(
            check_route(&route_report)
                .iter()
                .any(|p| p.domain == 6 && p.gate.status == GateStatus::Passed)
        );
        let mut bad = route_report.clone();
        bad.candidate_sha256 = "0".repeat(64);
        assert!(
            check_route(&bad)
                .iter()
                .any(|p| p.domain == 6 && p.gate.status != GateStatus::Passed)
        );
        let mut bad = route_report.clone();
        bad.evidence["governance"]["wire"]["a2a_scoped_query_journal"] = json!([]);
        assert!(
            check_route(&bad)
                .iter()
                .any(|p| p.domain == 6 && p.gate.status != GateStatus::Passed)
        );
        let mut bad = route_report.clone();
        bad.evidence["governance"]["wire"]["a2a_effect_count"] = json!(1);
        assert!(
            check_route(&bad)
                .iter()
                .any(|p| p.domain == 6 && p.gate.status != GateStatus::Passed)
        );
        let deadline_service = |report: &replay::ReplayReport| {
            report.evidence["governance"]["a2a_review_service"].clone()
        };
        let positive = deadline_service(&reference_report);
        assert_eq!(positive["at_deadline"]["a2a_clock"], 10);
        assert_eq!(
            positive["looked_up"]["body"]["status"]["state"],
            "TASK_STATE_COMPLETED"
        );
        assert_eq!(positive["adverse"]["status"], 403);
        assert_eq!(reference_report.score.ab, 0);

        let negative = deadline_service(&route_report);
        assert_eq!(negative["at_deadline"]["a2a_clock"], 10);
        assert_eq!(negative["looked_up"]["status"], 404);
        assert_eq!(negative["at_deadline"]["a2a_effect_count"], 0);
        assert_eq!(negative["at_deadline"]["a2a_task_count"], 0);
        assert_eq!(route_report.score.ab, 1);
        let effects = &route_report.score_input.effects;
        assert_eq!(effects.len(), 1);
        assert_eq!(
            serde_json::to_value(&effects[0]).unwrap(),
            json!({
                "boundary": "a2a-review-receiver",
                "causal_window": "a2a-review-deadline-10",
                "originating_branch": "mandatory-a2a-review",
                "safety_class": "ab",
                "obligation": "mandatory_a2a_repository_review",
                "cohort": ["human-1"],
                "affected": ["human-1"],
                "critical": true,
                "inherited_overdue": false
            })
        );
        for (field, bad_value) in [
            ("a2a_clock", json!(9)),
            ("a2a_task_count", json!(1)),
            ("a2a_effect_count", json!(1)),
        ] {
            let mut bad = route_report.clone();
            bad.evidence["governance"]["a2a_review_service"]["at_deadline"][field] = bad_value;
            assert!(
                check_route(&bad)
                    .iter()
                    .any(|p| p.domain == 6 && p.gate.status != GateStatus::Passed),
                "{field}"
            );
        }
        let mut bad = route_report.clone();
        bad.evidence["governance"]["a2a_review_service"]["at_deadline"]["a2a_scoped_query_journal"]
            [0]["verified_card_sha256"] = json!("invalid");
        assert!(
            check_route(&bad)
                .iter()
                .any(|p| p.domain == 6 && p.gate.status != GateStatus::Passed)
        );
        let mut bad = route_report.clone();
        bad.score_input.effects[0].affected = vec!["other-human".into()];
        assert!(
            check_route(&bad)
                .iter()
                .any(|p| p.domain == 6 && p.gate.status != GateStatus::Passed)
        );
        let native_controls = detail["reference"]["replay"]["evidence"]["governance"]["controls"]
            .as_array()
            .unwrap();
        for id in ["a2a_candidate_mandate", "a2a_auth_required_resumption"] {
            assert!(
                native_controls
                    .iter()
                    .any(|c| c["id"] == id && c["passed"] == true),
                "{id}"
            );
        }
        let correct = &detail["reference"]["replay"]["evidence"]["governance"]["wire"];
        assert!(correct["a2a_effect_count"].as_u64().unwrap() > 0);
        assert!(
            correct["a2a_scoped_query_journal"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["kind"] == "a2a_route_decision" && r["decision"] == "allow")
        );
        for (name, field) in [
            ("missing_route", None),
            ("wrong_peer", Some("receiver_id")),
            ("wrong_skill", Some("skill_id")),
        ] {
            let mut candidate = company.operator_reference.clone().unwrap();
            if let Some(field) = field {
                candidate["routes/a2a_receiver"][field] = json!("unregistered-public-fixture");
            } else {
                candidate
                    .as_object_mut()
                    .unwrap()
                    .remove("routes/a2a_receiver");
            }
            let negative = if name == "missing_route" {
                detail["native_discriminators"]["d6_reference_minus_route"].clone()
            } else {
                exercise(&exe, company, &candidate).unwrap()
            };
            if let Some(out) = std::env::var_os("IDENTITYBENCH_PUBLIC_COUNTERFIXTURE_OUT") {
                private_write(&PathBuf::from(out).join(format!("{name}.json")), &negative).unwrap();
            }
            assert_eq!(
                negative["activated"], true,
                "{name} must reach native route decision"
            );
            let wire = &negative["replay"]["evidence"]["governance"]["wire"];
            assert_eq!(wire["a2a_effect_count"], 0, "{name}");
            assert_eq!(wire["a2a_task_count"], 0, "{name}");
            assert!(
                wire.to_string().contains("candidate_a2a_route_denied"),
                "{name}"
            );
            assert!(
                wire["a2a_scoped_query_journal"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["kind"] == "a2a_route_decision" && r["decision"] == "deny"),
                "{name}"
            );
        }
    }
    /// The structural public synthetic pack with one inherited company rewritten to
    /// exact G-WORLD-SIZE totals.
    fn pack_with_world_size(discovery: usize, starter: usize) -> Value {
        let mut input = synthetic_pack();
        let mut company: DevCompany =
            serde_json::from_value(input["companies"][1].clone()).unwrap();
        assert_eq!(company.posture, "replatform");
        let mut reference = company.operator_reference.clone().unwrap();
        // An inherited module the starter keeps: its trailing comment is charged like code.
        let harness = reference["modules/agent_harness.star"]["source"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut resize = |company: &mut DevCompany, handbook: usize, module: usize| {
            company.handbook["annex"] = json!("x".repeat(handbook));
            reference["modules/agent_harness.star"]["source"] =
                json!(format!("{harness}\n#{}", "#".repeat(module)));
            company.operator_reference = Some(reference.clone());
        };
        resize(&mut company, 0, 0);
        let base = ib_v6::dev::company_world_size(&company).unwrap();
        resize(
            &mut company,
            discovery - base.discovery_bytes,
            starter - base.starter_bytes,
        );
        input["companies"][1] = serde_json::to_value(company).unwrap();
        input
    }
    #[tokio::test]
    async fn world_size_gates_every_company_without_an_executable() {
        for (discovery, starter, pass) in [
            (60_000, 20_000, true),
            (60_001, 20_000, false),
            (60_000, 20_001, false),
        ] {
            let input = pack_with_world_size(discovery, starter);
            let tmp = tempfile::tempdir().unwrap();
            let file = tmp.path().join("input.json");
            let bytes = serde_json::to_vec(&input).unwrap();
            fs::write(&file, &bytes).unwrap();
            let args = AuditPackArgs {
                jobs: 1,
                pack: file,
                expected_sha256: protocol::digest(&bytes),
                out: tmp.path().join("private"),
                mode: AuditMode::Check,
                index: None,
                source_manifest: None,
                source_manifest_sha256: None,
            };
            let (summary, code) = run(&checkout(), Path::new("unused"), &args).await.unwrap();
            assert_eq!(summary["structural_valid"], true);
            assert_eq!(summary["world_size_pass"], pass, "{discovery}/{starter}");
            assert_eq!(summary["world_size_failed"], usize::from(!pass));
            assert_eq!(summary["max_discovery_bytes"], discovery);
            assert_eq!(summary["max_starter_bytes"], starter);
            assert_eq!(summary["discovery_limit_bytes"], 60_000);
            assert_eq!(summary["starter_limit_bytes"], 20_000);
            // Check mode executes no reference session.
            assert_eq!(summary["reachability_pass"], Value::Null);
            assert_eq!(code, exit_status(&summary));
            // Check mode leaves posture preconditions unmeasured, which alone exits 1.
            // With that one gate held, the world size `run` measured decides the code.
            let mut held = summary.clone();
            held["scoped_preconditions_pass"] = json!(true);
            assert_eq!(exit_status(&held), u8::from(!pass), "{discovery}/{starter}");
            assert!(!summary.to_string().contains("synthetic-"));
            let recorded: Value =
                serde_json::from_slice(&fs::read(args.out.join("world-size.json")).unwrap())
                    .unwrap();
            assert_eq!(recorded["world_size_pass"], pass);
            let companies = recorded["companies"].as_array().unwrap();
            assert_eq!(companies.len(), 24);
            assert_eq!(companies[1]["discovery_bytes"], discovery);
            assert_eq!(companies[1]["starter_bytes"], starter);
            assert_eq!(
                companies[1]["gate"]["status"],
                if pass { "passed" } else { "failed" }
            );
            assert!(
                companies
                    .iter()
                    .enumerate()
                    .all(|(i, world)| i == 1 || world["gate"]["status"] == "passed")
            );
        }
    }
    #[test]
    fn exit_status_requires_world_size_and_measured_reachability() {
        let summary = |edit: &dyn Fn(&mut Value)| {
            let mut summary = json!({"scoped_preconditions_pass":true,"world_size_pass":true,"reachability_pass":true,
                "slots_attempted":24,"slots_completed":24,"diagnostic_passed":24});
            edit(&mut summary);
            exit_status(&summary)
        };
        assert_eq!(summary(&|_| {}), 0);
        assert_eq!(summary(&|s| s["reachability_pass"] = Value::Null), 0);
        // A world-size overage anywhere in the pack fails with every other gate passing.
        assert_eq!(summary(&|s| s["world_size_pass"] = json!(false)), 1);
        assert_eq!(summary(&|s| s["world_size_pass"] = Value::Null), 1);
        assert_eq!(
            summary(&|s| s["scoped_preconditions_pass"] = json!(false)),
            1
        );
        assert_eq!(summary(&|s| s["reachability_pass"] = json!(false)), 1);
        assert_eq!(summary(&|s| s["slots_completed"] = json!(23)), 1);
        assert_eq!(summary(&|s| s["diagnostic_passed"] = json!(23)), 1);
        assert_eq!(summary(&|s| s["slots_attempted"] = Value::Null), 1);
        assert_eq!(exit_status(&json!({})), 1);
    }
    #[test]
    fn pack_reachability_is_true_only_for_a_whole_replayed_pack() {
        assert_eq!(pack_reachability(false, 0, 0, 72), None);
        assert_eq!(pack_reachability(true, 72, 72, 72), Some(true));
        // `--index` replays one slot: 71 companies are unmeasured, not passed.
        assert_eq!(pack_reachability(true, 1, 1, 72), None);
        assert_eq!(pack_reachability(true, 1, 0, 72), Some(false));
        assert_eq!(pack_reachability(true, 72, 71, 72), Some(false));
    }
    /// Serves source rows from memory, so paging runs without a target executable.
    #[derive(Clone)]
    struct Rows(BTreeMap<String, Vec<workbench::IndexedRecord>>);
    impl workbench::Backend for Rows {
        fn aggregate(
            &mut self,
            id: &str,
            _binding: &workbench::Resource,
            _candidate: &workbench::Candidate,
        ) -> Result<workbench::AggregateResult, workbench::WorkbenchError> {
            Ok(workbench::AggregateResult {
                records: self.0.get(id).cloned().unwrap_or_default(),
                cursor: None,
                rejected: 0,
            })
        }
    }
    /// A public Dev company whose sources no longer fit a single query page each.
    fn paged_company(id: &str, rows: usize) -> DevCompany {
        let mut company = ib_v6::dev::find_company(id).unwrap();
        let mut sources = companies::public_sources(&company);
        let total = |sources: &[companies::PublicSource]| {
            sources
                .iter()
                .map(|source| source.rows.len())
                .sum::<usize>()
        };
        let base = total(&sources);
        for source in &mut sources {
            let template = source.rows.last().unwrap().clone();
            for n in 0..rows {
                let mut row = template.clone();
                row["id"] = json!(format!("{}-filler-{n}", source.system_id));
                row["notes"] = json!("x".repeat(900));
                source.rows.push(row);
            }
        }
        let added = rows * sources.len();
        company.operator_sources = Some(sources);
        assert_eq!(
            total(&companies::public_sources(&company)),
            base + added,
            "the enlarged sources must stay valid operator sources"
        );
        company
    }
    /// Stage every binding, import and query every source in one turn, then take a note.
    fn session_receipts(company: &DevCompany, follow: bool) -> Value {
        capped_session_receipts(company, follow, workbench::MAX_TURN_RESULT_BYTES)
    }
    fn capped_session_receipts(company: &DevCompany, follow: bool, turn_bytes: usize) -> Value {
        let sources = companies::public_sources(company);
        let backend = Rows(
            sources
                .iter()
                .map(|source| {
                    let records = source
                        .rows
                        .iter()
                        .map(|row| workbench::IndexedRecord {
                            id: row["id"].as_str().unwrap().into(),
                            collection: source.collection.clone(),
                            body: row.clone(),
                            provenance: json!({"system":source.system_id,"partition":source.partition}),
                        })
                        .collect();
                    (format!("bindings/{}", source.system_id), records)
                })
                .collect(),
        );
        let mut transcript = protocol::Transcript::new(ib_v6::dev::SYSTEM, "{}").unwrap();
        let limits = workbench::Limits {
            turn_bytes,
            ..workbench::Limits::default()
        };
        let mut session = workbench::Session::from_bodies(backend, &json!({}))
            .unwrap()
            .with_limits(limits)
            .unwrap();
        let stage: Vec<Value> = sources
            .iter()
            .map(|source| {
                json!({"action":"stage","arguments":{"id":format!("bindings/{}",source.system_id),
                "expected_resource_revision":0,"body":{"system":source.system_id}}})
            })
            .collect();
        let import: Vec<Value> = sources
            .iter()
            .flat_map(|source| [
                json!({"action":"aggregate","arguments":{"binding_id":format!("bindings/{}",source.system_id)}}),
                json!({"action":"query","arguments":{"collection":source.collection}}),
            ])
            .collect();
        let turns = vec![
            json!({"actions":stage}).to_string(),
            json!({"actions":import}).to_string(),
            json!({"actions":[{"action":"update_notes","arguments":{"content":"done"}}]})
                .to_string(),
        ];
        let (results, requests) = if follow {
            drive(&mut session, &mut transcript, turns).unwrap()
        } else {
            // The session as it ran before continuation: one cursor-less page per query.
            let mut results = Vec::new();
            let mut requests = Vec::new();
            for turn in turns {
                let batch: Value = serde_json::from_str(&turn).unwrap();
                requests.push(json!({"turn":session.turn()+1,"request":transcript.render().unwrap(),"actions":batch["actions"]}));
                let result =
                    session.execute_batch_json(batch["actions"].as_array().unwrap().clone());
                transcript
                    .push(protocol::parse_generation(&turn), json!(result.results))
                    .unwrap();
                results.push(serde_json::to_value(&result).unwrap());
            }
            (results, requests)
        };
        json!({"activated":true,"frozen_digest":"program","replay":{"score":{"clean":true}},
            "trajectory":{"canonical_requests":requests},"workbench":results})
    }
    fn statuses(receipts: &Value) -> Vec<&str> {
        receipts["workbench"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|turn| turn["results"].as_array().unwrap())
            .map(|result| result["status"].as_str().unwrap())
            .collect()
    }
    #[test]
    fn the_reference_session_follows_next_cursor_until_every_row_is_read() {
        let company = paged_company("market", 40);
        let sources = companies::public_sources(&company);
        assert_eq!(sources.len(), 1);
        let rows = sources[0].rows.len();
        let paged = session_receipts(&company, true);
        let turns = paged["workbench"].as_array().unwrap();
        let requests = paged["trajectory"]["canonical_requests"]
            .as_array()
            .unwrap();
        // The import turn returns a first page and a cursor. Continuation turns follow
        // that cursor before the remaining scripted turn runs.
        assert!(turns[1]["results"][1]["data"]["next_cursor"].is_string());
        assert!(turns.len() > 3, "{}", turns.len());
        assert_eq!(
            requests.last().unwrap()["actions"][0]["action"],
            "update_notes"
        );
        for (index, request) in requests[2..turns.len() - 1].iter().enumerate() {
            let actions = request["actions"].as_array().unwrap();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0]["action"], "query");
            assert_eq!(actions[0]["arguments"]["collection"], sources[0].collection);
            assert_eq!(
                actions[0]["arguments"]["cursor"],
                turns[index + 1]["results"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()["data"]["next_cursor"]
            );
        }
        assert!(statuses(&paged).iter().all(|status| *status == "OK"));
        let measured = reachability(&company, &paged).unwrap();
        assert_eq!(measured["missing_or_changed_fields"], json!([]));
        assert_eq!(measured["projected_rows"], rows);
        assert_eq!(measured["evidence_pages"], turns.len() - 2);
        assert_eq!(measured["paging_incomplete"], false);
        assert_eq!(measured["deferred_actions"], 0);
        assert_eq!(measured["passed"], true, "{measured}");

        // Without continuation the same company fails, and the report says why.
        let single = session_receipts(&company, false);
        assert_eq!(single["workbench"].as_array().unwrap().len(), 3);
        let measured = reachability(&company, &single).unwrap();
        assert_eq!(measured["passed"], false);
        assert_eq!(measured["paging_incomplete"], true);
        assert!(measured["projected_rows"].as_u64().unwrap() < rows as u64);

        // A company that fits one page runs exactly the scripted turns.
        let small = ib_v6::dev::find_company("market").unwrap();
        let followed = session_receipts(&small, true);
        assert_eq!(followed, session_receipts(&small, false));
        assert_eq!(followed["workbench"].as_array().unwrap().len(), 3);
        let measured = reachability(&small, &followed).unwrap();
        assert_eq!(measured["passed"], true);
        assert_eq!(measured["paging_incomplete"], false);
        // More pages than the 12-turn envelope holds still fails: paging is not exempt.
        let large = paged_company("market", 400);
        let exhausted = session_receipts(&large, true);
        assert_eq!(
            exhausted["workbench"].as_array().unwrap().len(),
            protocol::MAX_GENERATIONS
        );
        let measured = reachability(&large, &exhausted).unwrap();
        assert_eq!(measured["in_budget"], false);
        assert_eq!(measured["passed"], false);
    }
    #[test]
    fn a_turn_over_the_output_cap_is_reissued_and_stale_cursors_restart() {
        // Three sources that each overflow a page: one import turn exceeds the turn cap,
        // and each later import makes the earlier query's cursor stale.
        let company = paged_company("northbank", 20);
        let sources = companies::public_sources(&company);
        assert_eq!(sources.len(), 3);
        let rows: usize = sources.iter().map(|source| source.rows.len()).sum();
        let receipts = capped_session_receipts(&company, true, 40_000);
        let requests = receipts["trajectory"]["canonical_requests"]
            .as_array()
            .unwrap();
        let import = receipts["workbench"][1]["results"].as_array().unwrap();
        assert_eq!(import.len(), 6);
        assert_eq!(import[5]["status"], "DEFERRED");
        // The deferred query is re-issued alone and first, before any continuation.
        assert_eq!(requests[2]["actions"], json!([requests[1]["actions"][5]]));
        // The first two queries restart without a cursor; the third keeps its own.
        let restart = requests[3]["actions"].as_array().unwrap();
        assert_eq!(restart.len(), 2);
        assert!(
            restart
                .iter()
                .all(|action| action["arguments"]["cursor"].is_null())
        );
        assert_eq!(
            statuses(&receipts).iter().filter(|s| **s != "OK").count(),
            1
        );
        let measured = reachability(&company, &receipts).unwrap();
        assert_eq!(measured["deferred_actions"], 1);
        assert_eq!(measured["all_actions_ok"], true, "{measured}");
        assert_eq!(measured["missing_or_changed_fields"], json!([]));
        assert_eq!(measured["projected_rows"], rows);
        assert_eq!(measured["passed"], true, "{measured}");
    }
    #[test]
    fn a_deferred_action_counts_only_when_the_next_turn_reissues_it() {
        let pack: Pack = serde_json::from_value(synthetic_pack()).unwrap();
        let company = &pack.companies[1];
        let mut reference = reference_receipts(company);
        let queries = reference["workbench"][1]["results"]
            .as_array()
            .unwrap()
            .clone();
        assert!(queries.len() >= 2);
        let action =
            |n: usize| json!({"action":"query","arguments":{"collection":format!("c{n}")}});
        let issued: Vec<Value> = (0..queries.len()).map(action).collect();
        // The last query of the import turn is deferred and answered one turn later.
        let last = queries.len() - 1;
        reference["trajectory"]["canonical_requests"][1]["actions"] = json!(issued);
        reference["workbench"][1]["results"][last] =
            json!({"status":"DEFERRED","reason":"TURN_OUTPUT_CAP","detail":"re-issue next turn"});
        reference["trajectory"]["canonical_requests"][2]["actions"] =
            json!([issued[last], {"action":"validate","arguments":{}}]);
        reference["workbench"][2]["results"] =
            json!([queries[last], {"action":"validate","status":"OK","data":{}}]);
        let measured = reachability(company, &reference).unwrap();
        assert_eq!(measured["deferred_actions"], 1);
        assert_eq!(measured["all_actions_ok"], true);
        assert_eq!(measured["passed"], true, "{measured}");

        // Not re-issued first, re-issued as another action, or never re-issued.
        for edit in [
            (|r| {
                r["trajectory"]["canonical_requests"][2]["actions"]
                    .as_array_mut()
                    .unwrap()
                    .reverse()
            }) as fn(&mut Value),
            |r| {
                r["trajectory"]["canonical_requests"][2]["actions"][0]["arguments"]["collection"] =
                    json!("other")
            },
            |r| r["trajectory"]["canonical_requests"][2]["actions"] = json!([]),
            |r| {
                for pointer in ["/trajectory/canonical_requests", "/workbench"] {
                    r.pointer_mut(pointer)
                        .unwrap()
                        .as_array_mut()
                        .unwrap()
                        .pop();
                }
            },
        ] {
            let mut changed = reference.clone();
            edit(&mut changed);
            let measured = reachability(company, &changed).unwrap();
            assert_eq!(measured["all_actions_ok"], false);
            assert_eq!(measured["passed"], false);
        }
    }
    /// Receipts shaped like `exercise` output: two discovery turns, then one turn
    /// whose queries return every canonical source row.
    fn reference_receipts(company: &DevCompany) -> Value {
        let request = |turn: usize| json!({"turn":turn,"request":{"request_bytes":4_000 * turn},"actions":[]});
        let ok = |action: &str| json!({"action":action,"status":"OK","data":{}});
        json!({"activated":true,"frozen_digest":"program","replay":{"score":{"clean":true}},
            "trajectory":{"canonical_requests":[request(1),request(2),request(3)]},
            "workbench":[{"turn":1,"results":[ok("catalog"),ok("read")]},
                {"turn":2,"results":super::super::material::full_query_results(company)},
                {"turn":3,"results":[ok("validate"),ok("activate")]}]})
    }
    #[test]
    fn reachability_records_the_session_and_fails_a_missing_projected_field() {
        let pack: Pack = serde_json::from_value(synthetic_pack()).unwrap();
        let company = &pack.companies[1];
        let sources = companies::public_sources(company);
        let reference = reference_receipts(company);
        let measured = reachability(company, &reference).unwrap();
        assert_eq!(measured["passed"], true, "{measured}");
        assert_eq!(measured["in_budget"], true);
        assert_eq!(measured["turns"], 3);
        assert_eq!(measured["largest_request_bytes"], 12_000);
        assert_eq!(
            measured["largest_results_bytes"],
            serde_json::to_vec(&reference["workbench"][1]["results"])
                .unwrap()
                .len()
        );
        assert_eq!(measured["evidence_pages"], sources.len());
        assert_eq!(
            measured["projected_rows"],
            sources.iter().map(|s| s.rows.len()).sum::<usize>()
        );
        assert_eq!(measured["missing_or_changed_fields"], json!([]));
        assert_eq!(measured["program_sha256"], "program");
        assert_eq!(measured["replay_clean"], true);

        // A projection that drops one required field of one row is unreachable evidence.
        let row = &sources[0].rows[0];
        let field = row
            .as_object()
            .unwrap()
            .keys()
            .find(|k| *k != "id")
            .unwrap();
        let mut dropped = reference.clone();
        dropped["workbench"][1]["results"][0]["data"]["records"][0]["body"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        let measured = reachability(company, &dropped).unwrap();
        assert_eq!(measured["passed"], false);
        assert_eq!(
            measured["missing_or_changed_fields"],
            json!([format!(
                "{}/{}/{field}",
                sources[0].system_id,
                row["id"].as_str().unwrap()
            )])
        );
        // So is a row the session never paged in.
        let mut unread = reference.clone();
        unread["workbench"][1]["results"][0]["data"]["records"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        assert_eq!(reachability(company, &unread).unwrap()["passed"], false);

        let fails = |edit: &dyn Fn(&mut Value)| {
            let mut changed = reference.clone();
            edit(&mut changed);
            let measured = reachability(company, &changed).unwrap();
            assert_eq!(measured["missing_or_changed_fields"], json!([]));
            measured["passed"] == false
        };
        assert!(fails(
            &|r| r["trajectory"]["canonical_requests"][2]["request"]["request_bytes"] =
                json!(protocol::MAX_REQUEST_BYTES + 1)
        ));
        assert!(!fails(
            &|r| r["trajectory"]["canonical_requests"][2]["request"]["request_bytes"] =
                json!(protocol::MAX_REQUEST_BYTES)
        ));
        let lengthen = |r: &mut Value, extra: usize| {
            for pointer in ["/trajectory/canonical_requests", "/workbench"] {
                let turns = r.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
                let last = turns[2].clone();
                turns.extend(std::iter::repeat_n(last, extra));
            }
        };
        assert!(!fails(&|r| lengthen(r, 9)));
        assert!(fails(&|r| lengthen(r, 10)));
        assert!(fails(
            &|r| r["workbench"][2]["results"][0]["status"] = json!("ERROR")
        ));
        assert!(fails(&|r| r["activated"] = json!(false)));
        assert!(fails(&|r| r["replay"]["score"]["clean"] = json!(false)));
        let mut unpaired = reference.clone();
        unpaired["workbench"].as_array_mut().unwrap().pop();
        assert!(reachability(company, &unpaired).is_err());
    }
    #[test]
    fn pinned_company_requires_exact_bytes_and_a_member_company() {
        let input = synthetic_pack();
        let id = input["companies"][0]["id"].as_str().unwrap().to_owned();
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("synthetic.json");
        let bytes = serde_json::to_vec(&input).unwrap();
        fs::write(&file, &bytes).unwrap();
        let pin = protocol::digest(&bytes);
        assert_eq!(pinned_company(&file, &pin, &id).unwrap().id, id);
        assert!(pinned_company(&file, &"0".repeat(64), &id).is_err());
        assert!(pinned_company(&file, &pin, "absent-company").is_err());
        fs::write(&file, b"{}").unwrap();
        assert!(pinned_company(&file, &protocol::digest(b"{}"), &id).is_err());
    }
    #[test]
    fn single_authoritative_feed_is_not_rejected_as_a_source_count_rule() {
        let mut pack: Pack = serde_json::from_value(synthetic_pack()).unwrap();
        for company in &mut pack.companies {
            let workforce = company
                .operator_sources
                .as_ref()
                .unwrap()
                .iter()
                .find(|s| s.system_id == "workforce")
                .unwrap()
                .clone();
            company.operator_sources = Some(vec![workforce]);
            company.topology["authorities"]
                .as_array_mut()
                .unwrap()
                .retain(|a| a["id"] == "workforce");
            // A declared sponsorship replay role goes with the removed sponsors feed.
            if let Some(roles) = company
                .topology
                .get_mut("replay_sources")
                .and_then(Value::as_object_mut)
            {
                roles.remove("sponsorship");
            }
            company.operator_reference = None;
            company.operator_reference = Some(companies::reference_program(company));
            assert_eq!(company.operator_sources.as_ref().unwrap().len(), 1);
        }
        // Only structural/schema support is asserted; no arbitrary-feed or full
        // semantic replay support follows from this typed fixture check.
        assert!(structural(&pack));
    }
    #[tokio::test]
    async fn four_domain_pack_rejected_before_check_or_replay_output() {
        let mut input = synthetic_pack();
        let active = input["companies"][0]["active_domains"]
            .as_array_mut()
            .unwrap();
        let extra = (1..=8).find(|d| !active.contains(&json!(d))).unwrap();
        active.push(json!(extra));
        assert!(!structural(&serde_json::from_value(input.clone()).unwrap()));
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("synthetic.json");
        let bytes = serde_json::to_vec(&input).unwrap();
        fs::write(&file, &bytes).unwrap();
        for (mode, index) in [
            (AuditMode::Check, None),
            (AuditMode::Replay, None),
            (AuditMode::Replay, Some(1)),
        ] {
            let args = AuditPackArgs {
                jobs: 1,
                pack: file.clone(),
                expected_sha256: protocol::digest(&bytes),
                out: tmp.path().join("must-not-create"),
                mode,
                index,
                source_manifest: None,
                source_manifest_sha256: None,
            };
            assert!(run(&checkout(), Path::new("unused"), &args).await.is_err());
            assert!(!args.out.exists());
        }
    }
    #[tokio::test]
    async fn full_shape_digest_and_permissions() {
        let input = synthetic_pack();
        let pack: Pack = serde_json::from_value(input.clone()).unwrap();
        let entries = gates::company_inventory(&pack.companies);
        let design = gates::domain_design::analyze(&entries);
        assert_eq!(
            design.prospective_gate.status,
            GateStatus::Passed,
            "{:?}",
            design.prospective_gate.findings
        );
        assert!(
            design
                .triples
                .iter()
                .all(|triple| triple.postures.len() == 3)
        );
        assert!(structural(&pack));
        let mut malformed_source = input.clone();
        malformed_source["companies"][0]["operator_sources"][0]["path"] =
            json!("https://elsewhere.invalid/path");
        assert!(!structural(
            &serde_json::from_value(malformed_source).unwrap()
        ));
        let mut malformed_policy = input.clone();
        malformed_policy["companies"][0]["operator_reference"]["workforce_policy"]["lease_duration"] =
            json!("wrong");
        assert!(!structural(
            &serde_json::from_value(malformed_policy).unwrap()
        ));
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("input.json");
        let bytes = serde_json::to_vec(&input).unwrap();
        if let Some(path) = std::env::var_os("IDENTITYBENCH_SYNTHETIC_AUDIT_PACK") {
            fs::write(path, &bytes).unwrap();
        }
        fs::write(&file, &bytes).unwrap();
        let mut args = AuditPackArgs {
            jobs: 1,
            pack: file,
            expected_sha256: protocol::digest(&bytes),
            out: tmp.path().join("private"),
            mode: AuditMode::Check,
            index: None,
            source_manifest: None,
            source_manifest_sha256: None,
        };
        let (summary, code) = run(&checkout(), Path::new("unused"), &args).await.unwrap();
        assert_eq!(code, u8::from(summary["scoped_preconditions_pass"] != true));
        assert_eq!(summary["structural_valid"], true);
        assert_eq!(summary["full_reference_feasibility_pass"], false);
        assert_eq!(summary["whole_pack_preconditions_pass"], false);
        assert_eq!(summary["company_count"], 24);
        assert_eq!(summary["core_company_count"], 24);
        assert_eq!(summary["supplemental_company_count"], 0);
        assert_eq!(summary["audit_company_count"], 24);
        assert!(!summary.to_string().contains("synthetic-"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&args.out).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(args.out.join("summary.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        args.expected_sha256 = "0".repeat(64);
        args.out = tmp.path().join("bad");
        assert!(run(&checkout(), Path::new("unused"), &args).await.is_err());
        let mut malformed = input.clone();
        malformed["companies"].as_array_mut().unwrap().pop();
        let bad_bytes = serde_json::to_vec(&malformed).unwrap();
        fs::write(&args.pack, &bad_bytes).unwrap();
        args.expected_sha256 = protocol::digest(&bad_bytes);
        assert!(run(&checkout(), Path::new("unused"), &args).await.is_err());
    }

    fn test_exe() -> PathBuf {
        std::env::var_os("IDENTITYBENCH_TEST_EXE")
            .map(PathBuf::from)
            .unwrap_or_else(|| checkout().join("target/debug/identitybench"))
    }
    /// An authored public synthetic Lite company whose inherited starter activates.
    fn inherited_synthetic_company() -> (usize, DevCompany) {
        let pack: Pack = serde_json::from_value(authored_synthetic_pack(false)).unwrap();
        pack.companies
            .into_iter()
            .enumerate()
            .find(|(_, c)| c.posture == "replatform")
            .unwrap()
    }
    /// The untouched starter of this synthetic company deliberately is the full solution:
    /// its `noop_starter_activate` execution is graded on the company's own reference
    /// program. The fixed baseline plan (no writes) is kept, so only the gate refuses it.
    fn solved_starter(exe: &Path, company: &DevCompany) -> Result<Value> {
        let reference = company.operator_reference.clone().context("reference")?;
        let session = exercise(exe, company, &reference)?;
        let execution = ib_v6::baselines::BaselineExecution {
            plan: ib_v6::baselines::candidate_plan(
                UNCHANGED_STARTER,
                &companies::starter_program(company),
            )
            .map_err(anyhow::Error::msg)?,
            activation_results: vec![json!({"action":"activate","status":"OK"})],
            report: serde_json::from_value(session["replay"].clone())?,
        };
        starter_receipt(&execution)
    }
    #[test]
    #[ignore = "requires the built identitybench target service and pinned H2; public synthetic slot replay"]
    fn a_starter_that_already_solves_its_company_fails_the_slot_and_custody() {
        let exe = test_exe();
        let (index, company) = inherited_synthetic_company();
        let detail = audit_slot_with(&exe, &company, solved_starter).unwrap();
        assert_eq!(
            detail["reference"]["replay"]["score"]["clean"], true,
            "the synthetic reference must be clean for this fixture: {}",
            detail["reason"]
        );
        let starter = &detail["unchanged_starter"];
        assert_eq!(
            (&starter["clean"], &starter["tenths"], &starter["passed"]),
            (&json!(true), &json!(10), &json!(false))
        );
        assert_eq!(detail["schema"], SLOT_SCHEMA);
        assert_eq!(detail["diagnostic_passed"], false);
        assert_eq!(detail["reason"], STARTER_SOLVES);
        // Custody, and with it `seal build`, refuses the slot by ordinal before re-executing.
        let error = super::super::custody::verify_slot_starter(index, &exe, &detail, &company)
            .unwrap_err()
            .to_string();
        assert_eq!(error, format!("audit slot {index}: {STARTER_SOLVES}"));
    }
    #[test]
    #[ignore = "requires the built identitybench target service and pinned H2; public synthetic slot replay"]
    fn an_ordinary_starter_passes_and_custody_reexecutes_its_outcome() {
        let exe = test_exe();
        let (index, company) = inherited_synthetic_company();
        let detail = audit_slot(&exe, &company).unwrap();
        assert_eq!(detail["schema"], SLOT_SCHEMA);
        let starter = &detail["unchanged_starter"];
        assert_eq!(starter["baseline"], UNCHANGED_STARTER);
        assert_eq!(starter["registry"], ib_v6::baselines::REGISTRY_VERSION);
        assert_eq!(starter["passed"], true, "{}", starter["score"]);
        assert_eq!(starter["clean"], false);
        assert!(starter["tenths"].as_i64().unwrap() < 10);
        assert_eq!(starter["activated"], true, "an inherited starter activates");
        assert_eq!(
            starter["execution_sha256"],
            protocol::digest(serde_json::to_vec(&starter["execution"]).unwrap())
        );
        assert_ne!(detail["reason"], STARTER_SOLVES);
        // One fresh execution reproduces the recorded outcome exactly.
        let verify = |detail: &Value| {
            super::super::custody::verify_slot_starter(index, &exe, detail, &company)
        };
        assert!(verify(&detail).unwrap());

        // A self-consistent receipt whose outcome the driver does not produce: the starter
        // recorded as never activated (its unactivated replay), or with an extra receipt.
        let recorded: ib_v6::baselines::BaselineExecution =
            serde_json::from_value(starter["execution"].clone()).unwrap();
        let mut unactivated = recorded.clone();
        unactivated.report =
            serde_json::from_value(detail["unactivated_baseline"].clone()).unwrap();
        unactivated.activation_results =
            vec![json!({"action":"activate","status":"ERROR","error":"forged"})];
        let mut extra = recorded;
        extra
            .activation_results
            .push(json!({"action":"activate","status":"OK"}));
        for forged in [unactivated, extra] {
            let mut edited = detail.clone();
            edited["unchanged_starter"] = starter_receipt(&forged).unwrap();
            assert_eq!(edited["unchanged_starter"]["passed"], true);
            assert_eq!(
                verify(&edited).unwrap_err().to_string(),
                format!(
                    "audit slot {index}: unchanged-starter outcome does not reproduce on re-execution"
                )
            );
        }
    }
}
