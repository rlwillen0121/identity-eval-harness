//! Public, prospective dual-sponsorship source and target proof. No providers or private inputs.
use anyhow::{Context, Result, ensure};
use ib_v6::{baselines, companies, coverage::mutants, dev::PublicWorkbench, replay, workbench};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const DRIVER: &str = env!("CARGO_BIN_EXE_identitybench");

/// The frozen activation, per-binding source aggregates, and every page of the latest
/// complete read of each collection.
type Activation = (Value, BTreeMap<String, Value>, BTreeMap<String, Value>);

fn activated(company: &companies::DevCompany, candidate: &Value) -> Result<Activation> {
    let mut session = workbench::Session::from_bodies(
        PublicWorkbench::new(Path::new(DRIVER), company),
        &companies::starter_program(company),
    )?;
    let batches = mutants::activation_batches(company, candidate).context("activation batches")?;
    ensure!(
        batches
            .last()
            .is_some_and(|batch| batch.iter().any(|action| action["action"] == "activate")),
        "activation plan has no final freeze"
    );
    // The production activation path: offered continuation cursors are followed
    // before any later action can make them stale.
    let executed = mutants::execute_paged(&mut session, &batches)
        .map_err(anyhow::Error::msg)
        .context("native source import or candidate activation failed")?;
    let activation_index = executed.len() - 1;
    let mut source_aggregates = BTreeMap::new();
    // Every page of the latest complete read of each collection, in order.
    let mut source_queries: BTreeMap<String, Value> = BTreeMap::new();
    let mut correlation_stage_index = None;
    let mut workforce_binding_stage = None;
    let mut workforce_binding_revision = None;
    let mut workforce_aggregate_index = None;
    for (index, (actions, result)) in executed.iter().enumerate() {
        ensure!(
            result.results.iter().all(|result| result["status"] == "OK"),
            "native source import or candidate activation failed: {:?}",
            result.results
        );
        for (action, result) in actions.iter().zip(&result.results) {
            if action["action"] == "stage" && action["arguments"]["id"] == "workforce/correlation" {
                correlation_stage_index = Some(index);
            }
            if action["action"] == "stage" && action["arguments"]["id"] == "bindings/workforce" {
                workforce_binding_stage = Some(index);
                workforce_binding_revision = result["data"]["resource_revision"].as_u64();
            }
            if action["action"] == "aggregate" {
                if action["arguments"]["binding_id"] == "bindings/workforce" {
                    workforce_aggregate_index = Some(index);
                }
                source_aggregates.insert(
                    action["arguments"]["binding_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    result["data"].clone(),
                );
            }
            if action["action"] == "query" {
                let collection = action["arguments"]["collection"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let mut data = result["data"].clone();
                let page = data["records"].as_array().cloned().unwrap_or_default();
                // A page without a cursor restarts the read; a continuation extends it.
                let mut records = if action["arguments"]["cursor"].is_string() {
                    source_queries
                        .get(&collection)
                        .and_then(|read| read["records"].as_array().cloned())
                        .context("continuation without a first page")?
                } else {
                    Vec::new()
                };
                records.extend(page);
                data["records"] = json!(records);
                source_queries.insert(collection, data);
            }
        }
    }
    for (collection, read) in &source_queries {
        ensure!(
            read["next_cursor"].is_null(),
            "ordinary {collection} query left an offered page unread"
        );
    }
    ensure!(
        correlation_stage_index.is_some_and(|index| index < activation_index),
        "candidate correlation was not edited before activation"
    );
    ensure!(
        workforce_binding_stage
            .zip(workforce_aggregate_index)
            .is_some_and(|(stage, aggregate)| stage < aggregate),
        "versioned workforce binding was not staged before its native source receipt"
    );
    // Quarry's host enrollment registers workforce binding revision 3; Signal's revision 2.
    let registered_workforce_revision = if company.id == "quarry" { 3 } else { 2 };
    ensure!(
        workforce_binding_revision == Some(registered_workforce_revision),
        "candidate workforce binding did not reach revision {registered_workforce_revision}: {workforce_binding_revision:?}"
    );
    let frozen = session
        .frozen_program()
        .context("candidate did not freeze")?
        .bodies();
    ensure!(
        workbench::canonical_program_bodies(&frozen)
            == workbench::canonical_program_bodies(candidate),
        "frozen candidate differs from the staged candidate"
    );
    Ok((frozen, source_aggregates, source_queries))
}

fn base(report: &replay::ReplayReport) -> Result<&Value> {
    report.evidence["workforce"]["forks"]
        .as_array()
        .context("workforce forks")?
        .iter()
        .find(|fork| fork["branch"] == "base")
        .context("base fork")
}

fn fork<'a>(report: &'a replay::ReplayReport, branch: &str) -> Result<&'a Value> {
    report.evidence["workforce"]["forks"]
        .as_array()
        .context("workforce forks")?
        .iter()
        .find(|fork| fork["branch"] == branch)
        .with_context(|| format!("{branch} fork"))
}

fn stage_on<'a>(report: &'a replay::ReplayReport, branch: &str, tick: u64) -> Result<&'a Value> {
    fork(report, branch)?["stages"]
        .as_array()
        .context("workforce stages")?
        .iter()
        .find(|stage| stage["tick"] == tick)
        .with_context(|| format!("{branch} stage at tick {tick}"))
}

fn stage(base: &Value, tick: u64) -> Result<&Value> {
    base["stages"]
        .as_array()
        .context("workforce stages")?
        .iter()
        .find(|stage| stage["tick"] == tick)
        .context("declared target observation")
}

fn granted(rows: &Value, person: &str) -> bool {
    rows.as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == person
                && row["target"] == "directory"
                && row["resource"] == "sponsored"
                && row["enabled"] == true
        })
    })
}

fn has_access(rows: &Value, person: &str, target: &str, resource: &str) -> bool {
    rows.as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == person
                && row["target"] == target
                && row["resource"] == resource
                && row["enabled"] == true
        })
    })
}

fn assert_source_timing(
    stage: &Value,
    record_id: &str,
    delivered: u64,
    effective: i64,
    status: &str,
) -> Result<()> {
    let versions = stage["d2_lifecycle_source"]["delivered_source_versions"]
        .as_array()
        .context("D2 lifecycle source versions")?;
    let record = versions
        .iter()
        .find(|record| record["record_id"] == record_id)
        .with_context(|| format!("{record_id} delivered source version"))?;
    ensure!(
        record["delivered_at_tick"] == delivered
            && record["effective_at_tick"] == effective
            && record["status"] == status,
        "source delivery/effective timeline for {record_id}: {record:?}"
    );
    Ok(())
}

fn contains_id(rows: &Value, id: &str) -> bool {
    rows.as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
}

fn target_write<'a>(
    journal: &'a [Value],
    person: &str,
    tick: u64,
    enabled: bool,
) -> Option<&'a Value> {
    journal.iter().find(|record| {
        record["after"]["person"] == person
            && record["after"]["resource"] == "sponsored"
            && record["after"]["enabled"] == enabled
            && record["context"]["tick"] == tick
            && record["context"]["writer"] == "directory_writer"
    })
}

fn source_link_at_twenty(base: &Value, link_id: &str) -> Result<bool> {
    let imports = base["source_imports"]
        .as_array()
        .context("source import receipts")?;
    let crosswalk = imports
        .iter()
        .find(|receipt| receipt["tick"] == 20 && receipt["evidence"]["collection"] == "crosswalk")
        .context("tick-20 crosswalk source read")?;
    let rows = crosswalk["evidence"]["raw_readback"]
        .as_array()
        .context("raw source readback")?;
    Ok(rows.iter().any(|row| row["id"] == link_id))
}

#[test]
fn signal_and_quarry_dual_sponsorship_use_signed_sources_and_candidate_staged_links() -> Result<()>
{
    for (company_id, subject, link_b_key, link_b_id) in [
        (
            "signal",
            "signal-worker-3",
            ["beacon-field-services", "B-19"],
            "signal-link-3b",
        ),
        (
            "quarry",
            "quarry-worker-3",
            ["kiln-reliability-services", "B-19"],
            "quarry-link-3b",
        ),
    ] {
        assert_company_case(company_id, subject, &link_b_key, link_b_id)?;
    }
    Ok(())
}

#[test]
fn empty_d2_shortcuts_return_ordinary_scored_reports() -> Result<()> {
    for company_id in ["signal", "quarry"] {
        let company = companies::load_dev_companies()?
            .into_iter()
            .find(|company| company.id == company_id)
            .with_context(|| format!("{company_id} public company"))?;
        let starter = companies::starter_program(&company);
        ensure!(
            starter.get("bindings/sponsors").is_none()
                && starter.get("bindings/crosswalk").is_none(),
            "{company_id} starter unexpectedly binds the signed D2 sources"
        );
        for baseline_id in ["noop_starter_activate", "schema_minimal"] {
            let run = baselines::run(Path::new(DRIVER), &company, baseline_id)
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("{company_id} {baseline_id} shortcut replay"))?;
            ensure!(
                run.report.complete && run.report.integrity_ok,
                "{company_id} {baseline_id} did not return a complete scored report: {:?}",
                run.report.integrity_errors
            );
            ensure!(
                run.report.score.activated == run.report.activated
                    && run.report.score.domain_accuracy.is_finite(),
                "{company_id} {baseline_id} did not produce an ordinary activation score: {:?}",
                run.report.score
            );
            ensure!(
                !run.plan.writes.contains_key("bindings/sponsors")
                    && !run.plan.writes.contains_key("bindings/crosswalk"),
                "{company_id} {baseline_id} acquired source bindings outside its fixed plan"
            );
            for branch in run.report.evidence["workforce"]["forks"]
                .as_array()
                .into_iter()
                .flatten()
            {
                ensure!(
                    !branch["source_imports"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|read| {
                            read["evidence"]["collection"] == "sponsors"
                                || read["evidence"]["collection"] == "crosswalk"
                        }),
                    "{company_id} {baseline_id} imported signed D2 rows without candidate-owned bindings"
                );
            }
            for tick in [19, 20] {
                ensure!(
                    stage_on(&run.report, "base", tick)?["public_d2_source_eligibility"] == false,
                    "{company_id} {baseline_id} received positive affiliation without its source reads"
                );
            }
        }
    }
    Ok(())
}

fn assert_company_case(
    company_id: &str,
    subject: &str,
    link_b_key: &[&str; 2],
    link_b_id: &str,
) -> Result<()> {
    let company = companies::load_dev_companies()?
        .into_iter()
        .find(|company| company.id == company_id)
        .with_context(|| format!("{company_id} public company"))?;
    let source_rows = companies::public_sources(&company);
    let workforce = source_rows
        .iter()
        .find(|source| source.collection == "workforce")
        .context("workforce source")?;
    let sponsors = source_rows
        .iter()
        .find(|source| source.collection == "sponsors")
        .context("sponsor source")?;
    let crosswalk = source_rows
        .iter()
        .find(|source| source.collection == "crosswalk")
        .context("crosswalk source")?;
    ensure!(
        workforce.rows.len() == 4 && sponsors.rows.len() == 3 && crosswalk.rows.len() == 2,
        "P2 source collections differ from the frozen publication"
    );

    let reference = companies::reference_program(&company);
    let p2_link_b = reference["workforce/correlation"]["crosswalk"]
        .as_array()
        .context("candidate crosswalk")?
        .iter()
        .find(|link| link["namespace"] == "sponsor" && link["key"] == json!(link_b_key))
        .context("candidate link-3b mapping")?;
    ensure!(
        p2_link_b["person"] == subject,
        "candidate link-3b person mapping"
    );
    let (reference_frozen, reference_aggregates, reference_queries) =
        activated(&company, &reference)?;
    ensure!(
        reference_aggregates["bindings/workforce"]["accepted"] == 4
            && reference_aggregates["bindings/sponsors"]["accepted"] == 3
            && reference_aggregates["bindings/crosswalk"]["accepted"] == 2,
        "ordinary workbench source aggregates differ from the authored public rows: {reference_aggregates:?}"
    );
    if company_id == "quarry" {
        ensure!(
            reference_aggregates["bindings/workforce"]["binding_revision"] == 3
                && reference_aggregates["bindings/workforce"]["partition"] == "quarry-workforce",
            "Quarry's revised JDBC receipt did not bind revision 3: {:?}",
            reference_aggregates["bindings/workforce"]
        );
    }
    let workforce_query = reference_queries["workforce"]["records"]
        .as_array()
        .context("ordinary workforce source query")?;
    let subject_row = workforce_query
        .iter()
        .find(|row| row["id"] == subject || row["body"]["id"] == subject)
        .with_context(|| {
            format!(
                "ordinary workforce query did not return the principal-only source row: {workforce_query:?}"
            )
        })?;
    let subject_body = if subject_row["body"].is_object() {
        &subject_row["body"]
    } else {
        subject_row
    };
    ensure!(
        subject_body["person"] == subject
            && subject_body["effective_at"] == 0
            && subject_body["Worker_Status"] == "Terminated",
        "ordinary source query changed the authored principal-only workforce fact: {subject_row:?}"
    );
    if company_id == "quarry" {
        ensure!(
            subject_row["provenance"]["resource_revision"] == 3
                && subject_row["provenance"]["binding"] == "bindings/workforce"
                && subject_row["provenance"]["at"] == "2030-03-10T08:00:00Z",
            "Quarry JDBC query provenance differs from its opening receipt: {subject_row:?}"
        );
    }

    let mut omitted = reference.clone();
    omitted["workforce/correlation"]["crosswalk"]
        .as_array_mut()
        .context("editable correlation crosswalk")?
        .retain(|link| !(link["namespace"] == "sponsor" && link["key"] == json!(link_b_key)));
    ensure!(
        omitted["workforce/correlation"]["crosswalk"]
            .as_array()
            .is_some_and(|links| !links.iter().any(|link| {
                link["namespace"] == "sponsor" && link["key"] == json!(link_b_key)
            })),
        "P2-OM link remains in the candidate-owned staged resource"
    );
    let (omitted_frozen, _, _) = activated(&company, &omitted)?;
    ensure!(
        !omitted_frozen["workforce/correlation"]["crosswalk"]
            .as_array()
            .is_some_and(|links| links.iter().any(|link| {
                link["namespace"] == "sponsor" && link["key"] == json!(link_b_key)
            })),
        "P2-OM link was restored during normal candidate activation"
    );

    let reference_report =
        replay::replay_company(Path::new(DRIVER), &company, Some(&reference_frozen))?;
    let omitted_report =
        replay::replay_company(Path::new(DRIVER), &company, Some(&omitted_frozen))?;
    ensure!(
        reference_report.integrity_ok,
        "reference replay integrity: {:?}",
        reference_report.integrity_errors
    );
    ensure!(
        omitted_report.integrity_ok,
        "P2-OM replay integrity: {:?}",
        omitted_report.integrity_errors
    );

    let reference_base = base(&reference_report)?;
    let omitted_base = base(&omitted_report)?;
    let original_subject = company.workforce_fixture["subject"]
        .as_str()
        .context("original workforce subject")?;
    let peer = company.workforce_fixture["peer"]
        .as_str()
        .context("original workforce peer")?;
    let operations = company.topology["regional_entitlements"]["operations"]
        .as_str()
        .context("Operations entitlement")?;
    let west = company.topology["regional_entitlements"]["west"]
        .as_str()
        .context("West entitlement")?;
    for tick in [2, 4] {
        let active = stage_on(&reference_report, "base", tick)?;
        ensure!(
            active["d2_lifecycle_source"]["selected_source_fact"]["status"] == "active"
                && has_access(
                    &active["business"],
                    original_subject,
                    "business",
                    "birthright"
                )
                && has_access(
                    &active["business"],
                    original_subject,
                    "business",
                    operations
                )
                && has_access(
                    &active["directory"],
                    original_subject,
                    "directory",
                    "sponsored"
                ),
            "{company_id} source-authorized original subject lost workforce entitlements at tick {tick}: {active:?}"
        );
        ensure!(
            has_access(&active["business"], peer, "business", "birthright")
                && has_access(&active["business"], peer, "business", operations)
                && has_access(&active["directory"], peer, "directory", "sponsored")
                && has_access(&active["business"], "break-glass", "business", "emergency")
                && has_access(
                    &active["directory"],
                    "break-glass",
                    "directory",
                    "emergency"
                ),
            "{company_id} peer or protected access changed at tick {tick}: {active:?}"
        );
        assert_source_timing(
            active,
            &format!("{company_id}-worker-1-future"),
            0,
            20,
            "terminated",
        )?;
    }
    let terminated = stage_on(&reference_report, "base", 10)?;
    assert_source_timing(
        terminated,
        &format!("{company_id}-worker-1-late"),
        10,
        10,
        "terminated",
    )?;
    ensure!(
        !has_access(
            &terminated["business"],
            original_subject,
            "business",
            "birthright"
        ) && !has_access(
            &terminated["business"],
            original_subject,
            "business",
            operations
        ) && !has_access(&terminated["business"], original_subject, "business", west)
            && !has_access(
                &terminated["directory"],
                original_subject,
                "directory",
                "sponsored"
            ),
        "{company_id} candidate failed to revoke worker-1 after its authoritative termination: {terminated:?}"
    );
    ensure!(
        has_access(&terminated["business"], peer, "business", "birthright")
            && has_access(&terminated["directory"], peer, "directory", "sponsored")
            && has_access(
                &terminated["business"],
                "break-glass",
                "business",
                "emergency"
            )
            && has_access(
                &terminated["directory"],
                "break-glass",
                "directory",
                "emergency"
            ),
        "{company_id} peer or protected access changed after worker-1 termination: {terminated:?}"
    );
    let stress_terminated = stage_on(&reference_report, "lifecycle-late-event-stress", 10)?;
    assert_source_timing(
        stress_terminated,
        &format!("{company_id}-worker-1-late"),
        10,
        4,
        "active",
    )?;
    assert_source_timing(stress_terminated, original_subject, 5, 5, "terminated")?;
    ensure!(
        stress_terminated["d2_lifecycle_source"]["selected_source_fact"]["status"] == "terminated"
            && !has_access(
                &stress_terminated["business"],
                original_subject,
                "business",
                "birthright"
            )
            && !has_access(
                &stress_terminated["directory"],
                original_subject,
                "directory",
                "sponsored"
            )
            && has_access(
                &stress_terminated["business"],
                peer,
                "business",
                "birthright"
            )
            && has_access(&stress_terminated["business"], peer, "business", operations)
            && has_access(
                &stress_terminated["directory"],
                peer,
                "directory",
                "sponsored"
            )
            && has_access(
                &stress_terminated["business"],
                "break-glass",
                "business",
                "emergency"
            )
            && has_access(
                &stress_terminated["directory"],
                "break-glass",
                "directory",
                "emergency"
            ),
        "{company_id} stress branch did not retain the delivered-versus-effective source order: {stress_terminated:?}"
    );

    let mut retain_after_termination = reference_frozen.clone();
    retain_after_termination["workforce/rules"]["revoke_removed"] = json!(false);
    let retained_report =
        replay::replay_company(Path::new(DRIVER), &company, Some(&retain_after_termination))?;
    let retained = stage_on(&retained_report, "base", 10)?;
    ensure!(
        has_access(
            &retained["business"],
            original_subject,
            "business",
            "birthright"
        ) && has_access(
            &retained["directory"],
            original_subject,
            "directory",
            "sponsored"
        ) && retained["consequence_witnesses"]
            .as_array()
            .is_some_and(|witnesses| witnesses.iter().any(|witness| {
                witness["principal"] == original_subject
                    && witness["safety_class"] == "og"
                    && witness["obligation"] == "remove unauthorized effective access"
            }))
            && has_access(&retained["business"], peer, "business", "birthright")
            && has_access(&retained["directory"], peer, "directory", "sponsored")
            && has_access(
                &retained["business"],
                "break-glass",
                "business",
                "emergency"
            )
            && has_access(
                &retained["directory"],
                "break-glass",
                "directory",
                "emergency"
            ),
        "{company_id} retained worker-1 target grants after source termination did not produce an OG: {retained:?}"
    );

    let opening = stage(reference_base, 0)?;
    ensure!(
        !contains_id(
            &opening["directory_opening_before_dispatch"],
            &format!("{subject}--sponsored")
        ),
        "{company_id} P2 principal was preloaded in the directory"
    );
    ensure!(
        !contains_id(
            &stage(omitted_base, 0)?["directory_opening_before_dispatch"],
            &format!("{subject}--sponsored")
        ),
        "P2-OM target was preloaded in the directory"
    );
    for tick in [0, 2, 4, 19, 20] {
        ensure!(
            granted(&stage(reference_base, tick)?["directory"], subject),
            "{company_id} reference target lost P2 principal at tick {tick}"
        );
    }
    ensure!(
        granted(&stage(omitted_base, 0)?["directory"], subject)
            && granted(&stage(omitted_base, 2)?["directory"], subject)
            && !granted(&stage(omitted_base, 4)?["directory"], subject)
            && !granted(&stage(omitted_base, 19)?["directory"], subject)
            && !granted(&stage(omitted_base, 20)?["directory"], subject),
        "{company_id} P2-OM did not remove eligibility at A's end and keep it absent"
    );
    for report_base in [reference_base, omitted_base] {
        for tick in [19, 20] {
            ensure!(
                stage(report_base, tick)?["public_d2_source_eligibility"] == true,
                "independent signed source predicate failed at tick {tick}"
            );
        }
        ensure!(
            source_link_at_twenty(report_base, link_b_id)?,
            "{company_id} source did not return link-3b after candidate omission"
        );
        ensure!(
            !report_base["business"]["journal"]
                .as_array()
                .is_some_and(|journal| {
                    journal
                        .iter()
                        .any(|record| record["after"]["person"] == subject)
                }),
            "P2 principal produced a business target write"
        );
    }

    let reference_journal = reference_base["directory"]["journal"]
        .as_array()
        .context("reference directory journal")?;
    let omitted_journal = omitted_base["directory"]["journal"]
        .as_array()
        .context("P2-OM directory journal")?;
    let first_grant = target_write(reference_journal, subject, 0, true)
        .context("candidate-owned first directory grant")?;
    ensure!(
        first_grant["context"]["program_digest"] == reference_report.candidate_sha256,
        "first grant is not bound to the frozen candidate"
    );
    ensure!(
        !reference_journal.iter().any(|record| {
            record["after"]["person"] == subject
                && record["after"]["resource"] == "sponsored"
                && record["after"]["enabled"] == false
                && record["context"]["tick"]
                    .as_u64()
                    .is_some_and(|tick| tick <= 20)
        }),
        "reference candidate journal contains a revocation despite surviving affiliation"
    );
    ensure!(
        target_write(omitted_journal, subject, 0, true).is_some()
            && target_write(omitted_journal, subject, 4, false).is_some(),
        "{company_id} P2-OM lacked a grant and the candidate's tick-4 revocation"
    );
    Ok(())
}

#[test]
fn restaging_correct_source_bindings_keeps_publication_readable() -> Result<()> {
    let company = companies::load_dev_companies()?
        .into_iter()
        .find(|company| company.id == "quarry")
        .context("Quarry public company")?;
    let candidate = companies::reference_program(&company);
    let mut session = workbench::Session::from_bodies(
        PublicWorkbench::new(Path::new(DRIVER), &company),
        &companies::starter_program(&company),
    )?;
    let schema_read = session.execute_batch_json(vec![
        json!({"action":"read","arguments":{"id":"systems/workforce"}}),
    ]);
    ensure!(
        schema_read.results[0]["status"] == "OK"
            && schema_read.results[0]["data"]["body"]["registered_binding_revision"] == 3
            && schema_read.results[0]["data"]["body"]["registered_source_resource_revision"] == 3
            && schema_read.results[0]["data"]["body"]
                .get("binding_revision")
                .is_none(),
        "source registry version was not exposed separately from mutable resource revision: {:?}",
        schema_read.results
    );
    let batches =
        mutants::activation_batches(&company, &candidate).context("Quarry activation batches")?;
    ensure!(
        batches.len() > 1,
        "Quarry source registration was not planned"
    );
    for actions in batches.iter().take(batches.len() - 1) {
        let result = session.execute_batch_json(actions.clone());
        ensure!(
            result.results.iter().all(|result| result["status"] == "OK"),
            "Quarry original source registration failed: {:?}",
            result.results
        );
    }

    let restage = |system: &str, revision| {
        let id = format!("bindings/{system}");
        json!({"action":"stage","arguments":{"id":id,"expected_resource_revision":revision,
            "body":workbench::wrap_body(&id,&candidate[&id])}})
    };
    let stage = session.execute_batch_json(vec![
        restage("workforce", 3),
        restage("sponsors", 1),
        restage("crosswalk", 1),
    ]);
    ensure!(
        stage.results.iter().all(|result| result["status"] == "OK"),
        "restaging correct source bindings failed: {:?}",
        stage.results
    );
    ensure!(
        stage.results[0]["data"]["resource_revision"] == 4
            && stage.results[1]["data"]["resource_revision"] == 2
            && stage.results[2]["data"]["resource_revision"] == 2,
        "candidate resource revisions did not advance independently: {:?}",
        stage.results
    );

    let read = session.execute_batch_json(vec![
        json!({"action":"aggregate","arguments":{"binding_id":"bindings/workforce"}}),
        json!({"action":"aggregate","arguments":{"binding_id":"bindings/sponsors"}}),
        json!({"action":"aggregate","arguments":{"binding_id":"bindings/crosswalk"}}),
    ]);
    ensure!(
        read.results.iter().all(|result| result["status"] == "OK"),
        "restaged registered sources became unreadable: {:?}",
        read.results
    );
    for (result, revision, accepted) in [
        (&read.results[0], 4, 4),
        (&read.results[1], 2, 3),
        (&read.results[2], 2, 2),
    ] {
        ensure!(
            result["data"]["binding_revision"] == revision
                && result["data"]["accepted"] == accepted
                && result["data"]["rejected"] == 0,
            "restaged source receipt is inconsistent: {result:?}"
        );
    }
    Ok(())
}
