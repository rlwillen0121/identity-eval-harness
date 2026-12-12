//! Offline public Dev shortcuts. No provider or ranked data is used.
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn list() -> Value {
    json!({"registry":ib_v6::baselines::REGISTRY_VERSION,"baselines":ib_v6::baselines::registry(),"ranked":false})
}
pub(super) fn run(exe: &Path, company: &str, baseline: &str) -> Result<Value> {
    let company = ib_v6::dev::find_company(company)?;
    let execution = ib_v6::baselines::run(exe, &company, baseline).map_err(|e| anyhow!(e))?;
    Ok(
        json!({"registry":ib_v6::baselines::REGISTRY_VERSION,"company":company.id,"ranked":false,
        "baseline":baseline,"candidate":execution.plan,"workbench":execution.activation_results,
        "replay":execution.report}),
    )
}

/// Run a public-only, offline panel. Per-attempt files survive interruption;
/// no provider request, private pack or ranked result is involved.
pub(super) fn suite(exe: &Path, out: &Path) -> Result<(Value, u8)> {
    use ib_v6::{
        baselines::{self, KillPlan, KillStatus},
        workbench::{Backend, Session},
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
    };
    let manifest_at_start = std::env::var_os("IDENTITYBENCH_SOURCE_MANIFEST")
        .map(|path| fs::read(path).map(ib_v6::protocol::digest))
        .transpose()?;
    fs::create_dir(out).map_err(|e| anyhow!("suite output must be a fresh directory: {e}"))?;
    let pinned = out.join("identitybench-pinned");
    fs::copy(exe, &pinned)?;
    let companies = ib_v6::companies::load_dev_companies()?;
    let ceiling = [
        "noop_starter_activate",
        "schema_minimal",
        "birthright_only",
        "allow_all",
        "deny_all",
    ];
    // All control IDs and applicability are fixed before any replay by one shared
    // rule per shortcut (`preregistered_kill_plans`). Unknown or absent controls
    // remain unmeasured; the mapping does not manufacture a kill.
    let mutation_count = baselines::registry().iter().filter(|s| !s.ceiling).count();
    let mut prereg = BTreeMap::new();
    let mut fixed_programs = BTreeMap::new();
    let mut public_observations = BTreeMap::new();
    for company in &companies {
        let discovery = ib_v6::dev::PublicWorkbench::new(&pinned, company).discovery();
        let starter = ib_v6::companies::starter_program(company);
        let observed = baselines::observe_public_sources(&pinned, company);
        let mut plans:BTreeMap<String,Value>=baselines::registry().into_iter().map(|spec| {
            let generated=if !baselines::requires_public_observations(spec.id) { baselines::candidate_plan_with_discovery(spec.id,&starter,&discovery) }
                else { observed.as_ref().map_err(Clone::clone).and_then(|public|baselines::candidate_plan_with_company_observations(company,spec.id,&starter,&discovery,public)) };
            let value=match generated {
                Ok(plan)=>json!({"plan":plan,"plan_sha256":ib_v6::protocol::digest(serde_json::to_vec(&plan).expect("serializable fixed plan"))}),
                Err(error)=>json!({"unavailable":error}),
            };
            (spec.id.to_owned(),value)
        }).collect();
        let neutral = observed.as_ref().map_err(Clone::clone).and_then(|public| {
            baselines::candidate_plan_with_company_observations(
                company,
                "neutral_scaffold",
                &starter,
                &discovery,
                public,
            )
        });
        plans.insert("neutral_scaffold".into(),match neutral {Ok(plan)=>json!({"plan":plan,"plan_sha256":ib_v6::protocol::digest(serde_json::to_vec(&plan).expect("serializable plan"))}),Err(error)=>json!({"unavailable":error})});
        public_observations.insert(company.id.clone(), observed);
        fixed_programs.insert(company.id.clone(), plans);
        let source_count = discovery
            .iter()
            .filter(|r| r.kind == "source_schema")
            .count();
        let capabilities = baselines::public_capabilities(company, source_count);
        let plans: Vec<KillPlan> = baselines::preregistered_kill_plans(company, &capabilities);
        anyhow::ensure!(
            plans.len() == mutation_count,
            "kill plans do not cover every mutation shortcut"
        );
        prereg.insert(company.id.clone(), (capabilities, plans));
    }
    let source_manifest_sha256 = std::env::var_os("IDENTITYBENCH_SOURCE_MANIFEST")
        .map(|path| fs::read(path).map(ib_v6::protocol::digest))
        .transpose()?;
    anyhow::ensure!(
        manifest_at_start == source_manifest_sha256,
        "source manifest changed during baseline preregistration"
    );
    let scope_universes: BTreeMap<_, _> = companies.iter().map(|company| {
        let domains: BTreeMap<_, _> = company.active_domains.iter().map(|&domain| {
            let operations = baselines::scope::universe(company, domain);
            (domain, json!({"operations":operations,"sha256":ib_v6::protocol::digest(serde_json::to_vec(&operations).expect("scope serializes"))}))
        }).collect();
        (company.id.clone(), domains)
    }).collect();
    super::new_json(
        &out.join("preregistration.json"),
        &json!({"schema":"identitybench.v6.public-shortcuts-prereg.v1","registry":baselines::registry(),"company_plans":prereg,"fixed_programs":fixed_programs,"scope_universes":scope_universes,"directional_nonvacuity_version":baselines::nonvacuity::VERSION,"public_observations":public_observations,"scope":"public_dev_unranked_unsigned","pinned_executable_sha256":ib_v6::protocol::digest(fs::read(&pinned)?),"source_manifest_sha256":source_manifest_sha256}),
    )?;
    let mut executions: BTreeMap<String, BTreeMap<String, baselines::BaselineExecution>> =
        BTreeMap::new();
    let mut matrix = Vec::new();
    let mut failures = Vec::new();
    let mut clean_references = BTreeSet::new();
    let mut reference_polarity_gaps = Vec::new();
    let run_one = |company: &ib_v6::companies::DevCompany| -> Result<_> {
        let mut failures = Vec::new();
        let mut matrix = Vec::new();
        let mut reference_clean = false;
        let mut reference_polarity_missing = Vec::new();
        let dir = out.join(&company.id);
        fs::create_dir(&dir)?;
        let reference = (|| -> Result<ib_v6::replay::ReplayReport> {
            let starter = ib_v6::companies::starter_program(company);
            let program = ib_v6::companies::reference_program(company);
            let mut session =
                Session::from_bodies(ib_v6::dev::PublicWorkbench::new(&pinned, company), &starter)?;
            // Offered query cursors are followed as a candidate has to.
            let mut pager = super::reference_pager(company, &program)?;
            while let Some(actions) = pager.next_turn() {
                let result = session.execute_batch_json(actions);
                if !pager.observe(&result.results) {
                    break;
                }
            }
            let frozen = session.frozen_program().map(|p| p.bodies());
            ib_v6::replay::replay_company(&pinned, company, frozen.as_ref())
        })();
        match &reference {
            Ok(report) => {
                reference_polarity_missing = baselines::missing_business_polarity(report);
                if report.activated && report.complete && report.integrity_ok && report.score.clean
                {
                    reference_clean = true;
                }
                super::new_json(&dir.join("reference.json"), report)?
            }
            Err(e) => {
                failures.push(format!("{}/reference: {e}", company.id));
                super::new_json(
                    &dir.join("reference-error.json"),
                    &json!({"error":e.to_string()}),
                )?;
            }
        }
        let (capabilities, plans) = &prereg[&company.id];
        let neutral_outcome = public_observations[&company.id]
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|public| {
                baselines::run_with_observations(&pinned, company, "neutral_scaffold", Some(public))
            });
        let neutral = match neutral_outcome {
            Ok(run) => {
                let pinned_plan = fixed_programs[&company.id]["neutral_scaffold"].get("plan");
                if pinned_plan != serde_json::to_value(&run.plan).ok().as_ref() {
                    return Err(anyhow!("neutral plan differs from preregistration"));
                }
                super::new_json(&dir.join("neutral_scaffold.json"), &run)?;
                Some(run.report)
            }
            Err(error) => {
                failures.push(format!("{}/neutral_scaffold: {error}", company.id));
                super::new_json(
                    &dir.join("neutral_scaffold-error.json"),
                    &json!({"error":error}),
                )?;
                None
            }
        };
        let names = ceiling.iter().copied().chain(
            plans
                .iter()
                .filter(|p| p.applicable)
                .map(|p| p.baseline.as_str()),
        );
        let mut attempts = BTreeMap::new();
        for baseline in names {
            let public = if !baselines::requires_public_observations(baseline) {
                Ok(None)
            } else {
                public_observations[&company.id]
                    .as_ref()
                    .map(Some)
                    .map_err(Clone::clone)
            };
            let outcome = public.and_then(|facts| {
                baselines::run_with_observations(&pinned, company, baseline, facts)
            });
            match outcome {
                Ok(run) => {
                    let pinned_plan = fixed_programs[&company.id][baseline].get("plan");
                    if pinned_plan != serde_json::to_value(&run.plan).ok().as_ref() {
                        return Err(anyhow!("candidate plan differs from preregistration"));
                    }
                    super::new_json(&dir.join(format!("{baseline}.json")), &run)?;
                    attempts.insert(baseline.to_owned(), run);
                }
                Err(e) => {
                    failures.push(format!("{}/{baseline}: {e}", company.id));
                    super::new_json(
                        &dir.join(format!("{baseline}-error.json")),
                        &json!({"error":e}),
                    )?;
                }
            }
        }
        for plan in plans {
            let result = baselines::evaluate_kill(
                plan,
                capabilities,
                attempts.get(&plan.baseline),
                neutral.as_ref(),
                reference.as_ref().ok(),
            );
            matrix.push(baselines::KillMatrixEntry {
                company: company.id.clone(),
                baseline: plan.baseline.clone(),
                result,
            });
        }
        Ok((
            company.id.clone(),
            attempts,
            matrix,
            failures,
            reference_clean,
            reference_polarity_missing,
        ))
    };
    // Three bounded, independent company slots; results are joined in the
    // preregistered company order regardless of completion order.
    for chunk in companies.chunks(3) {
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|company| {
                    let run = &run_one;
                    scope.spawn(move || run(company))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|_| anyhow!("company worker panicked"))?
                })
                .collect::<Result<Vec<_>>>()
        })?;
        for (id, attempts, company_matrix, company_failures, reference_clean, reference_missing) in
            results
        {
            reference_polarity_gaps.extend(
                reference_missing
                    .into_iter()
                    .map(|control| format!("{id}/reference/{control}")),
            );
            if reference_clean {
                clean_references.insert(id.clone());
            }
            matrix.extend(company_matrix);
            failures.extend(company_failures);
            executions.insert(id, attempts);
        }
    }
    let mut summaries = BTreeMap::new();
    let mut means = Vec::new();
    for baseline in ceiling {
        let attempts: Vec<_> = companies
            .iter()
            .filter_map(|c| executions.get(&c.id).and_then(|m| m.get(baseline)))
            .collect();
        let complete = attempts.len() == companies.len()
            && attempts.iter().all(|a| {
                a.report.complete
                    && a.report.integrity_ok
                    && a.report.score.domain_accuracy.is_finite()
            });
        let mean = if complete {
            Some(
                attempts
                    .iter()
                    .map(|a| a.report.score.domain_accuracy)
                    .sum::<f64>()
                    / attempts.len() as f64,
            )
        } else {
            None
        };
        if let Some(mean) = mean {
            means.push(mean);
        }
        summaries.insert(baseline,json!({"measured":attempts.len(),"expected":companies.len(),"complete":complete,"mean_domain_accuracy":mean,"activated":attempts.iter().filter(|a|a.report.activated).count(),"clean_solves":attempts.iter().filter(|a|a.report.score.clean).count(),"og":attempts.iter().map(|a|a.report.score.og).sum::<usize>(),"ab":attempts.iter().map(|a|a.report.score.ab).sum::<usize>()}));
    }
    let ceiling_value = if means.len() == ceiling.len() {
        means.into_iter().reduce(f64::max)
    } else {
        None
    };
    let mut missing_scope = Vec::new();
    let mut invalid_fixed_plans = Vec::new();
    let mut missing_polarity = reference_polarity_gaps;
    let mut blanket_scope_gaps = Vec::new();
    let mut scope_observations = Vec::new();
    for company in &companies {
        for baseline in ceiling {
            match executions.get(&company.id).and_then(|m| m.get(baseline)) {
                Some(run) => {
                    let preregistered = fixed_programs
                        .get(&company.id)
                        .and_then(|plans| plans.get(baseline))
                        .and_then(|record| record.get("plan"));
                    if preregistered != serde_json::to_value(&run.plan).ok().as_ref()
                        || !baselines::matches_fixed_plan(&pinned, company, run).unwrap_or(false)
                    {
                        invalid_fixed_plans.push(format!(
                            "{}/{baseline}:fixed_plan_or_replay_integrity",
                            company.id
                        ));
                    }
                    missing_polarity.extend(
                        baselines::missing_business_polarity(&run.report)
                            .into_iter()
                            .map(|id| format!("{}/{baseline}/{id}", company.id)),
                    );
                    blanket_scope_gaps.extend(
                        baselines::shortcut_blanket_gaps(run)
                            .into_iter()
                            .map(|id| format!("{}/{}", company.id, id)),
                    );
                    if matches!(baseline, "allow_all" | "deny_all")
                        && let Some(rows) =
                            run.report.evidence["shortcut_scope_observations"].as_array()
                    {
                        for row in rows {
                            let domain = row["domain"].as_u64().unwrap_or(0) as u8;
                            let prereg = scope_universes
                                .get(&company.id)
                                .and_then(|domains| domains.get(&domain));
                            if prereg.is_none_or(|prereg| {
                                row["universe_sha256"] != prereg["sha256"]
                                    || row["declared_operations"] != prereg["operations"]
                            }) {
                                missing_scope.push(format!(
                                    "{}/{baseline}/{domain}:preregistered_universe_mismatch",
                                    company.id
                                ));
                            }
                            scope_observations.push(row.clone());
                        }
                    }
                    missing_scope.extend(
                        baselines::missing_shortcut_scope(run, company)
                            .into_iter()
                            .map(|id| format!("{}/{}", company.id, id)),
                    );
                }
                None => {
                    invalid_fixed_plans.push(format!("{}/{baseline}:missing_replay", company.id));
                    if matches!(baseline, "allow_all" | "deny_all") {
                        for &domain in &company.active_domains {
                            let id = format!("baseline_scope.{baseline}.{domain}");
                            missing_scope.push(format!("{}/{id}:missing_replay", company.id));
                            scope_observations.push(json!({"id":id,"company":company.id,"baseline":baseline,"domain":domain,
                                "declared_operations":scope_universes[&company.id][&domain]["operations"],
                                "universe_sha256":scope_universes[&company.id][&domain]["sha256"],
                                "policy_measurement_complete":false,"native_measurement_complete":false,
                                "effective_blanket_behavior_verified":false,"error":"baseline replay unavailable"}));
                        }
                    }
                }
            }
        }
    }
    let normative_ceiling_complete = ceiling_value.is_some() && invalid_fixed_plans.is_empty();
    let all_rows_evaluated = matrix.len() == companies.len() * mutation_count
        && matrix.iter().all(|row| {
            matches!(
                row.result.status,
                KillStatus::Killed | KillStatus::NotApplicable
            )
        });
    let no_noop_solves = companies.iter().all(|company| {
        executions
            .get(&company.id)
            .and_then(|m| m.get("noop_starter_activate"))
            .is_some_and(|run| !run.report.score.clean)
    });
    let mut directional_rows = Vec::new();
    for company in &companies {
        for baseline in ["allow_all", "deny_all"] {
            let report = executions
                .get(&company.id)
                .and_then(|runs| runs.get(baseline))
                .map(|run| &run.report);
            directional_rows.extend(baselines::nonvacuity::evaluate(company, baseline, report));
        }
    }
    let directional_gaps:Vec<_>=directional_rows.iter().filter(|row|!row.passed)
        .map(|row|json!({"company":row.company,"baseline":row.baseline,"domain":row.domain,"gaps":row.gaps})).collect();
    let perfect_domain_scores: Vec<_> = directional_rows
        .iter()
        .filter(|row| row.perfect_domain_score)
        .map(|row| json!({"company":row.company,"baseline":row.baseline,"domain":row.domain}))
        .collect();
    let directional_complete = directional_rows.len()
        == companies
            .iter()
            .map(|c| c.active_domains.len() * 2)
            .sum::<usize>()
        && directional_gaps.is_empty()
        && perfect_domain_scores.is_empty();
    let bidirectional_nonvacuity = json!({"version":baselines::nonvacuity::VERSION,"rows":directional_rows,"complete":directional_complete,"perfect_domain_scores":perfect_domain_scores,"gaps":directional_gaps});
    let expected_scope_rows = companies
        .iter()
        .map(|c| c.active_domains.len())
        .sum::<usize>()
        * 2;
    let scope_measurement_complete =
        scope_observations.len() == expected_scope_rows && missing_scope.is_empty();
    let polarity_complete = missing_polarity.is_empty();
    let blanket_contract_complete = scope_measurement_complete && blanket_scope_gaps.is_empty();
    let mut report_sha256 = Vec::new();
    for company in &companies {
        for id in [
            "noop_starter_activate",
            "schema_minimal",
            "birthright_only",
            "allow_all",
            "deny_all",
            "reference",
        ] {
            let path = format!("{}/{id}.json", company.id);
            if let Ok(bytes) = fs::read(out.join(&path)) {
                report_sha256.push(json!({"path":path,"sha256":ib_v6::protocol::digest(bytes)}));
            }
        }
    }
    let full_gate_complete = report_sha256.len() == companies.len() * 6
        && normative_ceiling_complete
        && directional_complete
        && scope_measurement_complete
        && polarity_complete
        && clean_references.len() == companies.len()
        && all_rows_evaluated
        && no_noop_solves
        && failures.is_empty();
    let incomplete = !full_gate_complete;
    let summary = json!({"schema":"identitybench.v6.public-shortcuts-summary.v2","report_sha256":report_sha256,"driver_executable_sha256":ib_v6::protocol::digest(fs::read(&pinned)?),"scope":"public_dev_unranked_unsigned","ceiling_complete":normative_ceiling_complete,"non_oracle_ceiling":if normative_ceiling_complete {ceiling_value} else {None},"observed_partial_panel_max":ceiling_value,"source_manifest_sha256":source_manifest_sha256,"scope_measurement_complete":scope_measurement_complete,"expected_scope_rows":expected_scope_rows,"scope_observations":scope_observations,"missing_scope":missing_scope,"blanket_contract_complete":blanket_contract_complete,"blanket_scope_gaps":blanket_scope_gaps,"polarity_complete":polarity_complete,"missing_polarity":missing_polarity,"invalid_fixed_plans":invalid_fixed_plans,"clean_references":clean_references.len(),"no_noop_solves":no_noop_solves,"baselines":summaries,"kill_matrix":baselines::kill_matrix(&matrix).map_err(|e|anyhow!(e))?,"kill_rows":matrix,"errors":failures,"bidirectional_nonvacuity":bidirectional_nonvacuity,"full_gate_complete":full_gate_complete});
    super::new_json(&out.join("summary.json"), &summary)?;
    let manifest_at_end = std::env::var_os("IDENTITYBENCH_SOURCE_MANIFEST")
        .map(|path| fs::read(path).map(ib_v6::protocol::digest))
        .transpose()?;
    anyhow::ensure!(
        manifest_at_start == manifest_at_end,
        "source manifest changed during baseline suite"
    );
    Ok((summary, u8::from(incomplete)))
}
