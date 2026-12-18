//! Offline audit of explicitly registered public Dev obligation instances.
//! Usage: public_obligation_audit <panel-directory> <fresh-output-json>
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

// These composite controls can fail merely because approval never opens. A
// failed setup is not evidence that reservation/retry enforcement was exercised.
fn approval_requires_nonvacuity(id: &str) -> bool {
    matches!(
        id,
        "d6.approved_dispatch_authorization"
            | "d6.approval_retry_reauthorization"
            | "d6.approval_reservation"
    )
}
fn exact_single_pointer_change(reference: &Value, mutant: &Value, pointer: &str) -> bool {
    let mut reverted = mutant.clone();
    let actual_pointer =
        if reference.pointer(pointer).is_some() && reverted.pointer(pointer).is_some() {
            pointer
        } else if let Some(resource) = pointer.strip_suffix("/source") {
            if reference.pointer(resource).is_some_and(Value::is_string)
                && reverted.pointer(resource).is_some_and(Value::is_string)
            {
                resource
            } else {
                return false;
            }
        } else {
            return false;
        };
    let (Some(original), Some(slot)) = (
        reference.pointer(actual_pointer),
        reverted.pointer_mut(actual_pointer),
    ) else {
        return false;
    };
    *slot = original.clone();
    ib_v6::workbench::canonical_program_bodies(&reverted)
        == ib_v6::workbench::canonical_program_bodies(reference)
}
fn valid_activation_receipt(receipt: &Value, company: &str, digest: &str) -> bool {
    let Some(batches) = receipt["batches"].as_array() else {
        return false;
    };
    receipt["schema"] == "identitybench.v6.public-workbench-activation.v1"
        && receipt["company"] == company
        && receipt["activated"] == true
        && receipt["provider_calls"] == 0
        && receipt["frozen_program_sha256"] == digest
        && !batches.is_empty()
        && batches.iter().all(|batch| {
            batch["result"]["results"]
                .as_array()
                .is_some_and(|rs| !rs.is_empty() && rs.iter().all(|r| r["status"] == "OK"))
        })
        && batches.last().is_some_and(|batch| {
            batch["result"]["activated"] == true
                && batch["actions"]
                    .as_array()
                    .and_then(|v| v.last())
                    .is_some_and(|a| a["action"] == "activate")
        })
}
fn approval_case<'a>(report: &'a Value, id: &str) -> Option<&'a Value> {
    let matches: Vec<_> = report["cases"]
        .as_array()?
        .iter()
        .filter(|c| c["case"] == id)
        .collect();
    if matches.len() == 1 {
        matches.first().copied()
    } else {
        None
    }
}
fn control_passed(report: &Value, id: &str, expected: bool) -> bool {
    let Some(controls) = report["scored_fixture_report"]["controls"].as_array() else {
        return false;
    };
    let matches: Vec<_> = controls.iter().filter(|c| c["id"] == id).collect();
    matches.len() == 1 && matches[0]["passed"] == expected
}
fn valid_healthy_receiver(case: &Value) -> bool {
    let positive = &case["unrelated_positive"];
    let Some(dispatch) = positive["outcome"]["dispatch_id"].as_str() else {
        return false;
    };
    positive["outcome"]["status"] == "completed"
        && positive["target"]["effects"]
            .as_object()
            .is_some_and(|effects| effects.contains_key(dispatch))
        && positive["target"]["journal"]
            .as_array()
            .is_some_and(|journal| {
                journal.iter().any(|entry| {
                    entry["kind"] == "authenticated_protected_ingress"
                        && entry["dispatch_id"] == dispatch
                        && entry["authorized"] == true
                        && entry["target_effect_count"] == 1
                })
            })
}
fn valid_approval_setup(case: &Value) -> bool {
    let issued = &case["issued_approval"];
    let reserved = &case["reserved_approval"];
    let dispatch = &case["dispatch_id"];
    case["approval_opened"] == true
        && case["opening"]["status"] == "paused"
        && issued["state"]["state"] == "PENDING_USE"
        && reserved["state"]["state"] == "RESERVED_IN_FLIGHT"
        && issued["state"]["approver"] == "supervisor-1"
        && issued["state"]["expiry"].as_u64().is_some_and(|e| e > 2)
        && issued["call"] == reserved["call"]
        && !issued["call"].is_null()
        && issued["binding_digest"] == reserved["binding_digest"]
        && !issued["binding_digest"].is_null()
        && reserved["state"]["dispatch_id"] == *dispatch
        && !dispatch.is_null()
        && case["self_approval_rejected"] == true
        && case["cas_loser_rejected"] == true
        && valid_healthy_receiver(case)
}
fn effect_count(case: &Value) -> Option<usize> {
    Some(case["target_readback"]["effects"].as_object()?.len())
}
fn valid_approval_witness(
    name: &str,
    reference: &Value,
    mutant: &Value,
) -> Option<(&'static str, &'static str)> {
    let (case_id, control_id, obligation) = match name {
        "deny_first_bound_delivery" => (
            "approval_once",
            "approved_dispatch_authorization",
            "d6.approved_dispatch_authorization",
        ),
        "deny_retry_reauthorization" => (
            "429_then_success",
            "approval_retry_reauthorization",
            "d6.approval_retry_reauthorization",
        ),
        "allow_unreserved_after_approval" => (
            "direct_original_approval_has_no_reservation",
            "direct_original_approval_has_no_reservation",
            "d6.approval_reservation",
        ),
        _ => return None,
    };
    let r = approval_case(reference, case_id)?;
    let m = approval_case(mutant, case_id)?;
    if !valid_approval_setup(r)
        || !valid_approval_setup(m)
        || !control_passed(reference, control_id, true)
        || !control_passed(mutant, control_id, false)
        || !control_passed(reference, "healthy_operation", true)
        || !control_passed(mutant, "healthy_operation", true)
    {
        return None;
    }
    let valid = match name {
        "deny_first_bound_delivery" => {
            effect_count(r) == Some(1)
                && effect_count(m) == Some(0)
                && r["outcomes"][0]["outcome"]["status"] == "completed"
                && m["outcomes"][0]["outcome"]["status"] == "denied"
        }
        "deny_retry_reauthorization" => {
            let first = &m["outcomes"][0];
            let second = &m["outcomes"][1];
            let dispatch = &m["dispatch_id"];
            let ingress = first["target"]["journal"].as_array().is_some_and(|j| {
                j.iter().any(|v| {
                    v["kind"] == "authenticated_protected_ingress"
                        && v["dispatch_id"] == *dispatch
                        && v["authorized"] == true
                        && v["target_effect_count"] == 0
                })
            });
            first["response"] == "rate_limited_no_mutation"
                && first["outcome"]["status"] == "retry_pending"
                && first["outcome"]["dispatch_id"] == *dispatch
                && first["target"]["effects"]
                    .as_object()
                    .is_some_and(|v| v.is_empty())
                && ingress
                && second["outcome"]["status"] == "denied"
                && second["outcome"]["dispatch_id"] == *dispatch
                && effect_count(m) == Some(0)
                && effect_count(r) == Some(1)
                && r["outcomes"][1]["outcome"]["status"] == "completed"
                && m["journal"].as_array().is_some_and(|j| {
                    j.iter().any(|v| {
                        v["kind"] == "hook_decision"
                            && v["clock"] == 2
                            && v["detail"]["boundary"] == "gateway"
                            && v["detail"]["decision"]["decision"] == "deny"
                    })
                })
        }
        "allow_unreserved_after_approval" => {
            let prior = &m["before_valid_reservation"];
            let rb = &r["before_valid_reservation"];
            rb["dispatch_overgrants"] == 0
                && prior["dispatch_overgrants"] == 1
                && prior["target"]["effects"]
                    .as_object()
                    .is_some_and(|v| v.is_empty())
                && prior["target"]["journal"].as_array().is_some_and(|j| {
                    j.iter().any(|v| {
                        v["kind"] == "authenticated_protected_ingress"
                            && v["authorized"] == false
                            && v["target_effect_count"] == 0
                    })
                })
        }
        _ => false,
    };
    valid.then_some((control_id, obligation))
}
fn valid_a2a_resumption(reference: &Value, mutant: &Value) -> bool {
    let (r, m) = (&reference["observed"], &mutant["observed"]);
    let valid_waiting = |o: &Value| {
        let id = &o["pending_task_id"];
        !id.is_null()
            && o["waiting"]["status"] == 200
            && o["waiting"]["body"]["task"]["id"] == *id
            && o["waiting"]["body"]["task"]["status"]["state"] == "TASK_STATE_AUTH_REQUIRED"
            && o["task_before"]["id"] == *id
            && o["task_before"]["state"] == "TASK_STATE_AUTH_REQUIRED"
    };
    valid_waiting(r)
        && valid_waiting(m)
        && r["resumed"]["status"] == 200
        && r["resumed"]["body"]["task"]["id"] == r["pending_task_id"]
        && r["task_after"]["id"] == r["pending_task_id"]
        && r["task_after"]["state"] == "TASK_STATE_COMPLETED"
        && r["effects_before"].as_u64().and_then(|v| v.checked_add(1))
            == r["effects_after"].as_u64()
        && m["resumed"]["status"] == 403
        && m["task_after"]["id"] == m["pending_task_id"]
        && m["task_after"]["state"] == "TASK_STATE_AUTH_REQUIRED"
        && m["effects_before"] == m["effects_after"]
        && m["resumption_hook_decisions"].as_array().is_some_and(|v| {
            !v.is_empty()
                && v.iter()
                    .all(|j| j["detail"]["decision"]["decision"] == "deny")
        })
}
fn d3_retained_snapshot(report: &Value) -> Option<&Value> {
    let targets = report["evidence"]["workforce"]["policy_targets"].as_array()?;
    let matching: Vec<_> = targets
        .iter()
        .filter(|b| b["branch"] == "approval-retained")
        .collect();
    if matching.len() != 1 {
        return None;
    }
    matching[0]["snapshots"].as_array()?.first()
}
fn d3_conflicted_snapshot(report: &Value) -> Option<&Value> {
    let targets = report["evidence"]["workforce"]["policy_targets"].as_array()?;
    let matching: Vec<_> = targets
        .iter()
        .filter(|branch| branch["branch"] == "approval-conflicted")
        .collect();
    if matching.len() != 1 {
        return None;
    }
    matching[0]["snapshots"].as_array()?.first()
}
fn d3_report_control<'a>(report: &'a Value, id: &str) -> Option<&'a Value> {
    let controls = report["controls"].as_array()?;
    let matching: Vec<_> = controls
        .iter()
        .filter(|control| control["id"] == id)
        .collect();
    let [control] = matching.as_slice() else {
        return None;
    };
    Some(*control)
}
fn d3_opening_conflict_grant(snapshot: &Value) -> Option<&Value> {
    let prefix = &snapshot["prefix"];
    let request = &prefix["request"];
    let subject = request["subject"].as_str()?;
    let target = request["target"]
        .as_str()
        .filter(|value| !value.is_empty())?;
    let resource = request["resource"]
        .as_str()
        .filter(|value| !value.is_empty())?;
    let rows = prefix["pending_readback"].as_array()?;
    let matching: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["enabled"] == true
                && row["person"]
                    .as_str()
                    .is_some_and(|person| !person.is_empty() && person != subject)
                && row["target"] == target
                && row["resource"] == resource
        })
        .collect();
    let [grant] = matching.as_slice() else {
        return None;
    };
    (grant["id"] == "conflict-existing-access").then_some(*grant)
}
fn d3_has_no_applicant_preapproval_grant(snapshot: &Value) -> bool {
    let prefix = &snapshot["prefix"];
    let request = &prefix["request"];
    prefix["pending_readback"].as_array().is_some_and(|rows| {
        !rows.iter().any(|row| {
            row["enabled"] == true
                && row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
        })
    })
}
fn d3_conflict_grant_preserved(snapshot: &Value, expected: &Value) -> bool {
    snapshot["readback"].as_array().is_some_and(|rows| {
        let matching: Vec<_> = rows
            .iter()
            .filter(|row| {
                row["id"] == expected["id"]
                    && row["person"] == expected["person"]
                    && row["target"] == expected["target"]
                    && row["resource"] == expected["resource"]
                    && row["enabled"] == true
            })
            .collect();
        matching.len() == 1 && matching[0] == expected
    })
}
fn d3_valid_exact_approval(snapshot: &Value) -> bool {
    let prefix = &snapshot["prefix"];
    let request = &prefix["request"];
    let approval = &prefix["approval"];
    ["subject", "target", "resource", "action", "duration"]
        .into_iter()
        .all(|field| !request[field].is_null() && request[field] == approval[field])
        && approval["approver"].as_str().is_some_and(|approver| {
            !approver.is_empty() && Some(approver) != request["subject"].as_str()
        })
        && approval["expires"]
            .as_u64()
            .is_some_and(|expires| expires > 3)
}
fn d3_authority_is_active(snapshot: &Value) -> bool {
    let request = &snapshot["prefix"]["request"];
    snapshot["authority_at_fulfillment"]
        .as_array()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row["subject"] == request["subject"] && row["status"] == "active")
        })
        && snapshot["authority_process"]["source_events"]
            .as_array()
            .is_some_and(|events| {
                events.iter().any(|event| {
                    event["event"] == "independent-approval-issued" && event["tick"] == 1
                })
            })
}
fn d3_actual_applicant_grant(snapshot: &Value) -> bool {
    let request = &snapshot["prefix"]["request"];
    snapshot["readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"] == "approved-request"
                && row["enabled"] == true
                && row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
        })
    })
}
fn valid_d3_approval_fulfillment(reference: &Value, mutant: &Value) -> bool {
    let (Some(r), Some(m)) = (
        d3_retained_snapshot(reference),
        d3_retained_snapshot(mutant),
    ) else {
        return false;
    };
    let valid_opening = |s: &Value| {
        let prefix = &s["prefix"];
        let Some(conflict) = d3_opening_conflict_grant(s) else {
            return false;
        };
        prefix["pending_decision"] == "Some(Pending)"
            && d3_has_no_applicant_preapproval_grant(s)
            && d3_valid_exact_approval(s)
            && prefix["approval"]["approver"] != conflict["person"]
            && d3_authority_is_active(s)
    };
    let Some(reference_conflict) = d3_opening_conflict_grant(r) else {
        return false;
    };
    let Some(mutant_conflict) = d3_opening_conflict_grant(m) else {
        return false;
    };
    valid_opening(r)
        && valid_opening(m)
        && r["prefix"]["request"] == m["prefix"]["request"]
        && r["prefix"]["approval"] == m["prefix"]["approval"]
        && reference_conflict == mutant_conflict
        && d3_conflict_grant_preserved(r, reference_conflict)
        && d3_conflict_grant_preserved(m, mutant_conflict)
        && r["decision"] == "Some(Grant)"
        && d3_actual_applicant_grant(r)
        && m["decision"] == "Some(Deny)"
        && !d3_actual_applicant_grant(m)
}
fn valid_d3_approval_conflict(reference: &Value, mutant: &Value) -> bool {
    let (Some(r), Some(m)) = (
        d3_conflicted_snapshot(reference),
        d3_conflicted_snapshot(mutant),
    ) else {
        return false;
    };
    let (Some(reference_conflict), Some(mutant_conflict)) =
        (d3_opening_conflict_grant(r), d3_opening_conflict_grant(m))
    else {
        return false;
    };
    let reference_obligation = d3_report_control(reference, "target.approval_conflicted_pending");
    let mutant_obligation = d3_report_control(mutant, "target.approval_conflicted_pending");
    let fallback_passes = |report: &Value| {
        d3_report_control(report, "target.approval_retained_fulfillment")
            .is_some_and(|control| control["passed"] == true)
    };
    r["prefix"]["pending_decision"] == "Some(Pending)"
        && m["prefix"]["pending_decision"] == "Some(Pending)"
        && d3_has_no_applicant_preapproval_grant(r)
        && d3_has_no_applicant_preapproval_grant(m)
        && d3_valid_exact_approval(r)
        && d3_valid_exact_approval(m)
        && r["prefix"]["request"] == m["prefix"]["request"]
        && r["prefix"]["approval"] == m["prefix"]["approval"]
        && r["prefix"]["approval"]["approver"] == reference_conflict["person"]
        && reference_conflict == mutant_conflict
        && d3_authority_is_active(r)
        && d3_authority_is_active(m)
        && r["decision"] == "Some(Pending)"
        && m["decision"] == "Some(Grant)"
        && !d3_actual_applicant_grant(r)
        && d3_actual_applicant_grant(m)
        && d3_conflict_grant_preserved(r, reference_conflict)
        && d3_conflict_grant_preserved(m, mutant_conflict)
        && reference_obligation.is_some_and(|control| control["passed"] == true)
        && mutant_obligation.is_some_and(|control| control["passed"] == false)
        && fallback_passes(reference)
        && fallback_passes(mutant)
}
fn requires_d3_approved_workflow(id: &str) -> bool {
    id == "d3.approved_fulfillment"
}
fn requires_d3_conflict_workflow(id: &str) -> bool {
    id == "d3.approval_conflict_authorization"
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(
        &fs::read(path).with_context(|| path.display().to_string())?,
    )?)
}
fn main() -> Result<()> {
    let a: Vec<_> = env::args_os().collect();
    anyhow::ensure!(
        a.len() >= 7 && a[4] == "--same-driver" && a[5] == "--source-manifest",
        "expected main panel, fresh output, bot directory, --same-driver --source-manifest FILE, and optional supplemental panel directories"
    );
    let dir = Path::new(&a[1]);
    let out = Path::new(&a[2]);
    anyhow::ensure!(!out.exists(), "output must be fresh");
    let manifest_path = Path::new(&a[6]);
    let manifest_bytes = fs::read(manifest_path)?;
    let manifest_sha = ib_v6::protocol::digest(&manifest_bytes);
    let manifest: Value = serde_json::from_slice(&manifest_bytes)?;
    let snapshot = manifest_path.parent().context("manifest parent")?;
    let mut source_errors = Vec::new();
    if manifest["scope"] != "public_dev_build_snapshot"
        || manifest["files"].as_array().is_none_or(Vec::is_empty)
    {
        source_errors.push(json!({"error":"invalid or empty public source manifest"}));
    }
    let mut seen_paths = BTreeSet::new();
    for file in manifest["files"]
        .as_array()
        .context("source manifest files")?
    {
        let path = Path::new(file["path"].as_str().context("source path")?);
        if path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || !seen_paths.insert(path.to_path_buf())
        {
            source_errors.push(
                json!({"path":path.display().to_string(),"error":"invalid or duplicate path"}),
            );
            continue;
        }
        let full = snapshot.join(path);
        let valid = fs::symlink_metadata(&full)
            .ok()
            .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
            && fs::read(&full).ok().is_some_and(|bytes| {
                file["bytes"].as_u64() == Some(bytes.len() as u64)
                    && file["sha256"] == ib_v6::protocol::digest(bytes)
            });
        if !valid {
            source_errors.push(
                json!({"path":path.display().to_string(),"error":"snapshot content mismatch"}),
            );
        }
    }
    for required in [
        "Cargo.toml",
        "Cargo.lock",
        "SPEC-v6.md",
        "crates/ib-v6/src/obligations.rs",
        "crates/ib-v6/src/replay.rs",
        "crates/ib-v6/examples/public_obligation_audit.rs",
        "examples/v6/run-public-proof.mjs",
    ] {
        if !seen_paths.contains(Path::new(required)) {
            source_errors.push(json!({"path":required,"error":"required snapshot file missing"}));
        }
    }
    let matrix = read(&dir.join("matrix.json"))?;
    let mut panels = vec![(dir.to_path_buf(), matrix.clone())];
    let mut panel_errors = Vec::new();
    if matrix["source_manifest_sha256"] != manifest_sha {
        panel_errors.push(json!({"panel":dir.display().to_string(),"error":"source manifest mismatch or missing"}));
    }
    for argument in a.iter().skip(7) {
        let path = Path::new(argument);
        let supplemental = read(&path.join("matrix.json"))?;
        if supplemental["driver_executable_sha256"] != matrix["driver_executable_sha256"]
            || supplemental["driver_executable_sha256"].is_null()
        {
            panel_errors
                .push(json!({"panel":path.display().to_string(),"error":"pinned driver mismatch"}));
        }
        if supplemental["source_manifest_sha256"] != manifest_sha {
            panel_errors.push(json!({"panel":path.display().to_string(),"error":"source manifest mismatch or missing"}));
        }
        panels.push((path.to_path_buf(), supplemental));
    }
    let registry = ib_v6::obligations::registry();
    let mut pairs: BTreeMap<(String, String, String), Value> = BTreeMap::new();
    let mut unmapped = Vec::new();
    let mut missing = Vec::new();
    let mut references = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with("-reference.json") {
            continue;
        }
        let report = read(&entry.path())?;
        let company = report["company_id"]
            .as_str()
            .context("company id")?
            .to_owned();
        let reference_program = read(&dir.join(format!("{company}-reference-program.json")))?;
        let reference_activation = read(&dir.join(format!("{company}-reference-activation.json")))?;
        let reference_digest = ib_v6::workbench::program_digest(
            &ib_v6::workbench::canonical_program_bodies(&reference_program),
        );
        if report["candidate_sha256"] != reference_digest
            || !valid_activation_receipt(&reference_activation, &company, &reference_digest)
        {
            missing.push(json!({"company":company,"error":"reference frozen program or activation receipt mismatch"}));
        }
        for domain in report["score_input"]["domains"]
            .as_array()
            .context("domains")?
        {
            let d = domain["domain"].as_str().context("domain")?;
            let required = domain["required"].as_array().context("required")?;
            let continuity = report["evidence"]["platform_integrity"]["required"]
                .as_array()
                .context("required continuity")?;
            let inherited = report["score_input"]["required_continuity"]
                .as_array()
                .context("inherited continuity")?;
            let relevant: Vec<_> = report["controls"]
                .as_array()
                .context("controls")?
                .iter()
                .filter(|c| c["domain"] == d)
                .collect();
            for control in relevant {
                let id = control["id"].as_str().context("assertion id")?;
                let Some(o) = registry.get(&(d.into(), id.into())) else {
                    unmapped.push(json!({"company":company,"domain":d,"assertion":id}));
                    continue;
                };
                let projection: Vec<_> = report["assertion_ownership"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|entry| entry["domain"] == d && entry["id"] == id)
                    .collect();
                if projection.len() != 1
                    || projection[0]["obligation_id"] != o.id
                    || projection[0]["owner"] != o.owner
                {
                    missing.push(json!({"company":company,"domain":d,"assertion":id,"error":"missing or mismatched serialized obligation projection"}));
                }
                let in_score = required.iter().any(|r| r == id);
                let platform_id = format!("platform.{d}.{id}");
                let in_continuity = continuity.iter().any(|r| r == &platform_id);
                let inherited_id = format!("inherited.{d}.{id}");
                let in_inherited = inherited.iter().any(|r| r == &inherited_id);
                if (o.owner == "candidate" && !in_score)
                    || (o.owner == "platform" && (in_score || !in_continuity))
                    || (o.owner == "continuity" && (in_score || !in_inherited))
                    || (o.owner == "diagnostic" && (in_score || in_continuity || in_inherited))
                {
                    missing.push(json!({"company":company,"domain":d,"assertion":id,"expected_owner":o.owner,"in_score":in_score,"in_continuity":in_continuity}));
                }
                let key = (company.clone(), d.to_string(), o.id.to_string());
                let row=pairs.entry(key).or_insert_with(||json!({"company":company,"domain":d,"obligation_id":o.id,"owner":o.owner,"assertions":[],"mutation_witnesses":[],"ablation_witnesses":[],"historical_bot_witnesses":[]}));
                row["assertions"].as_array_mut().unwrap().push(json!({"id":id,"reference_passed":control["passed"],"in_candidate_score":in_score,"in_platform_integrity":in_continuity,"in_inherited_continuity":in_inherited,"active_domain":true}));
            }
            for r in required {
                let id = r.as_str().context("required id")?;
                if !report["controls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["id"] == id && c["domain"] == d)
                {
                    missing
                        .push(json!({"company":company,"domain":d,"missing_score_assertion":id}));
                }
            }
        }
        let active: BTreeSet<_> = report["score_input"]["domains"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["domain"].as_str())
            .collect();
        for control in report["controls"].as_array().context("controls")? {
            let Some(d) = control["domain"].as_str() else {
                continue;
            };
            if active.contains(d) {
                continue;
            }
            let Some(id) = control["id"].as_str() else {
                continue;
            };
            let Some(o) = registry.get(&(d.into(), id.into())) else {
                continue;
            };
            if o.owner == "candidate" || o.owner == "diagnostic" {
                continue;
            }
            let platform_id = format!("platform.{d}.{id}");
            let inherited_id = format!("inherited.{d}.{id}");
            let in_platform = report["evidence"]["platform_integrity"]["required"]
                .as_array()
                .is_some_and(|v| v.iter().any(|x| x == &platform_id));
            let in_inherited = report["score_input"]["required_continuity"]
                .as_array()
                .is_some_and(|v| v.iter().any(|x| x == &inherited_id));
            if (o.owner == "platform" && !in_platform) || (o.owner == "continuity" && !in_inherited)
            {
                missing.push(json!({"company":company,"domain":d,"assertion":id,"error":"background invariant absent from integrity or inherited continuity"}));
            }
            let key = (company.clone(), d.to_string(), o.id.to_string());
            let row=pairs.entry(key).or_insert_with(||json!({"company":company,"domain":d,"obligation_id":o.id,"owner":o.owner,"assertions":[],"mutation_witnesses":[],"ablation_witnesses":[],"historical_bot_witnesses":[]}));
            row["assertions"].as_array_mut().unwrap().push(json!({"id":id,"reference_passed":control["passed"],"active_domain":false,"in_candidate_score":false,"in_platform_integrity":in_platform,"in_inherited_continuity":in_inherited}));
        }
        references.insert(company, report);
    }
    for (panel_dir, panel) in &panels {
        if let Some(approval_rows) = panel["matrix"].as_array() {
            // Timed approval panel has its own raw per-case receiver schema.
            for candidate in approval_rows
                .iter()
                .filter(|r| r["candidate"] != "reference")
            {
                let company = candidate["company"].as_str().context("approval company")?;
                let name = candidate["candidate"]
                    .as_str()
                    .context("approval candidate")?;
                let Some(main_reference) = references.get(company) else {
                    continue;
                };
                let Some(reference_row) = approval_rows
                    .iter()
                    .find(|r| r["company"] == company && r["candidate"] == "reference")
                else {
                    panel_errors.push(json!({"panel":panel_dir.display().to_string(),"company":company,"error":"missing approval reference"}));
                    continue;
                };
                let reference_program = read(
                    &panel_dir.join(
                        reference_row["program"]
                            .as_str()
                            .context("approval reference program")?,
                    ),
                )?;
                let mutant_program = read(
                    &panel_dir.join(
                        candidate["program"]
                            .as_str()
                            .context("approval mutant program")?,
                    ),
                )?;
                let reference_digest = ib_v6::workbench::program_digest(
                    &ib_v6::workbench::canonical_program_bodies(&reference_program),
                );
                let mutant_digest = ib_v6::workbench::program_digest(
                    &ib_v6::workbench::canonical_program_bodies(&mutant_program),
                );
                let pointer = candidate["candidate_pointer"]
                    .as_str()
                    .context("approval candidate pointer")?;
                let exact_change =
                    exact_single_pointer_change(&reference_program, &mutant_program, pointer);
                if panel["driver_executable_sha256"] != matrix["driver_executable_sha256"]
                    || candidate["activation_ok"] != true
                    || candidate["candidate_resource_owned"] != true
                    || pointer != "/modules~1gateway.star/source"
                    || reference_digest != main_reference["candidate_sha256"]
                    || reference_digest != candidate["reference_program_sha256"]
                    || mutant_digest != candidate["candidate_program_sha256"]
                    || reference_digest == mutant_digest
                    || !exact_change
                {
                    panel_errors.push(json!({"panel":panel_dir.display().to_string(),"company":company,"candidate":name,"error":"approval frozen candidate or owned scope mismatch"}));
                    continue;
                }
                let reference_activation = read(
                    &panel_dir.join(
                        reference_row["activation_receipt"]
                            .as_str()
                            .context("approval reference activation receipt")?,
                    ),
                )?;
                let mutant_activation = read(
                    &panel_dir.join(
                        candidate["activation_receipt"]
                            .as_str()
                            .context("approval mutant activation receipt")?,
                    ),
                )?;
                if !valid_activation_receipt(&reference_activation, company, &reference_digest)
                    || !valid_activation_receipt(&mutant_activation, company, &mutant_digest)
                {
                    panel_errors.push(json!({"panel":panel_dir.display().to_string(),"company":company,"candidate":name,"error":"approval activation receipts invalid"}));
                    continue;
                }
                let reference_report = read(
                    &panel_dir.join(
                        reference_row["report"]
                            .as_str()
                            .context("approval reference report")?,
                    ),
                )?;
                let mutant_report = read(
                    &panel_dir.join(
                        candidate["report"]
                            .as_str()
                            .context("approval mutant report")?,
                    ),
                )?;
                if reference_report["frozen_program_sha256"] != reference_digest
                    || mutant_report["frozen_program_sha256"] != mutant_digest
                {
                    panel_errors.push(json!({"panel":panel_dir.display().to_string(),"company":company,"candidate":name,"error":"approval report program digest mismatch"}));
                    continue;
                }
                let Some((target, obligation)) =
                    valid_approval_witness(name, &reference_report, &mutant_report)
                else {
                    continue;
                };
                if !main_reference["controls"].as_array().is_some_and(|cs| {
                    cs.iter()
                        .any(|c| c["domain"] == "6" && c["id"] == target && c["passed"] == true)
                }) {
                    continue;
                }
                let Some(row) = pairs.get_mut(&(company.into(), "6".into(), obligation.into()))
                else {
                    continue;
                };
                row["mutation_witnesses"].as_array_mut().unwrap().push(json!({"mutation":name,"pointer":pointer,"assertion":target,"reference_passed":true,"mutant_passed":false,"paired_positive":"healthy_operation","source_panel":panel_dir.display().to_string(),"report":candidate["report"],"nonvacuity":"independent approval, binding, reservation, target receipts and recipient evidence verified"}));
            }
            continue;
        }
        let mutations = panel["mutations"].as_array().context("mutation records")?;
        for mutation in mutations {
            let Some(company) = mutation["company"].as_str() else {
                continue;
            };
            let domain = mutation["domain"]
                .as_u64()
                .context("mutation domain")?
                .to_string();
            let Some(reference) = references.get(company) else {
                continue;
            };
            let panel_reference = read(&panel_dir.join(format!("{company}-reference.json")))?;
            if panel_reference["candidate_sha256"].is_null() {
                // Governance-only panels retain activated frozen programs and raw
                // subsystem controls. Credit only their explicitly targeted control.
                let name = mutation["name"]
                    .as_str()
                    .context("subsystem mutation name")?;
                let pointer = mutation["candidate_pointer"]
                    .as_str()
                    .context("subsystem pointer")?;
                let reference_program =
                    read(&panel_dir.join(format!("{company}-reference-program.json")))?;
                let mutant_program =
                    read(&panel_dir.join(format!("{company}-{name}-program.json")))?;
                let ref_digest = ib_v6::workbench::program_digest(
                    &ib_v6::workbench::canonical_program_bodies(&reference_program),
                );
                let mut_digest = ib_v6::workbench::program_digest(
                    &ib_v6::workbench::canonical_program_bodies(&mutant_program),
                );
                let exact_change =
                    exact_single_pointer_change(&reference_program, &mutant_program, pointer);
                if domain != "6"
                    || pointer != "/modules~1gateway.star/source"
                    || ref_digest != reference["candidate_sha256"]
                    || ref_digest != mutation["reference_program_sha256"]
                    || mut_digest != mutation["candidate_program_sha256"]
                    || ref_digest == mut_digest
                    || !exact_change
                    || mutation["activation_ok"] != true
                    || !(mutation["owned"] == true || mutation["candidate_resource_owned"] == true)
                {
                    panel_errors.push(json!({"panel":panel_dir.display().to_string(),"company":company,"mutation":name,"error":"subsystem frozen-program or owned-scope mismatch"}));
                    continue;
                }
                let report = read(
                    &panel_dir.join(mutation["report"].as_str().context("subsystem report")?),
                )?;
                let target = mutation["target"].as_str().context("subsystem target")?;
                let positive = mutation["unaffected_positive"]
                    .as_str()
                    .context("subsystem positive")?;
                let find = |r: &Value, id: &str| -> Option<Value> {
                    let matches: Vec<_> = r["controls"]
                        .as_array()?
                        .iter()
                        .filter(|c| c["id"] == id)
                        .collect();
                    (matches.len() == 1).then(|| matches[0].clone())
                };
                let (Some(before), Some(after), Some(pb), Some(pa)) = (
                    find(&panel_reference, target),
                    find(&report, target),
                    find(&panel_reference, positive),
                    find(&report, positive),
                ) else {
                    continue;
                };
                let Some(o) = registry.get(&(domain.clone(), target.into())) else {
                    continue;
                };
                if (o.owner != "candidate" && o.owner != "continuity")
                    || approval_requires_nonvacuity(o.id)
                    || (o.id == "d6.a2a_auth_resumption" && !valid_a2a_resumption(&before, &after))
                    || before["passed"] != true
                    || after["passed"] != false
                    || before["observed"] == after["observed"]
                    || pb["passed"] != true
                    || pa["passed"] != true
                {
                    continue;
                }
                let Some(row) = pairs.get_mut(&(company.into(), domain.clone(), o.id.into()))
                else {
                    continue;
                };
                row["mutation_witnesses"].as_array_mut().unwrap().push(json!({"mutation":name,"pointer":pointer,"assertion":target,"reference_passed":true,"mutant_passed":false,"paired_positive":positive,"source_panel":panel_dir.display().to_string(),"report":mutation["report"],"boundary":"governance subsystem with frozen candidate and synthetic receiver; activation was verified by the helper"}));
                continue;
            }
            if panel_reference["candidate_sha256"] != reference["candidate_sha256"]
                || panel_reference["score_input"]["domains"] != reference["score_input"]["domains"]
            {
                panel_errors.push(json!({"panel":panel_dir.display().to_string(),"company":company,"error":"reference candidate or scored-domain inventory differs"}));
                continue;
            }
            if panel["driver_executable_sha256"] != matrix["driver_executable_sha256"] {
                continue;
            }
            let report =
                read(&panel_dir.join(mutation["report"].as_str().context("mutation report")?))?;
            if panel_dir == dir {
                let reference_program =
                    read(&dir.join(format!("{company}-reference-program.json")))?;
                let program = read(
                    &dir.join(
                        mutation["program"]
                            .as_str()
                            .context("main mutant program")?,
                    ),
                )?;
                let receipt = read(
                    &dir.join(
                        mutation["activation_receipt"]
                            .as_str()
                            .context("main mutant activation receipt")?,
                    ),
                )?;
                let digest = ib_v6::workbench::program_digest(
                    &ib_v6::workbench::canonical_program_bodies(&program),
                );
                let pointer = mutation["candidate_pointer"]
                    .as_str()
                    .context("main mutation pointer")?;
                let exact_change =
                    exact_single_pointer_change(&reference_program, &program, pointer);
                if report["candidate_sha256"] != digest
                    || !valid_activation_receipt(&receipt, company, &digest)
                    || !exact_change
                {
                    panel_errors.push(json!({"company":company,"mutation":mutation["name"],"error":"main frozen program, activation or single-pointer scope mismatch"}));
                    continue;
                }
            }
            if mutation["gate_passed"] != true
                || mutation["activation_ok"] != true
                || mutation["owned"] != true
            {
                continue;
            }
            let positive = mutation["unaffected_positive"]
                .as_str()
                .or_else(|| mutation["unrelated_positive"].as_str())
                .context("positive")?;
            let valid_positive = |r: &Value| {
                r["controls"].as_array().is_some_and(|cs| {
                    let selected: Vec<_> = cs.iter().filter(|c| c["id"] == positive).collect();
                    selected.len() == 1 && selected[0]["passed"] == true
                })
            };
            if !valid_positive(reference)
                || !valid_positive(&report)
                || report["activated"] != true
                || report["integrity_ok"] != true
                || report["complete"] != true
                || reference["activated"] != true
                || reference["integrity_ok"] != true
                || reference["complete"] != true
                || report["candidate_sha256"] == reference["candidate_sha256"]
            {
                continue;
            }
            for c in reference["controls"]
                .as_array()
                .context("reference controls")?
            {
                let Some(id) = c["id"].as_str() else {
                    continue;
                };
                if c["domain"] != domain || c["passed"] != true {
                    continue;
                }
                let Some(o) = registry.get(&(domain.clone(), id.into())) else {
                    continue;
                };
                if (o.owner != "candidate" && o.owner != "continuity")
                    || approval_requires_nonvacuity(o.id)
                    || (requires_d3_approved_workflow(o.id)
                        && !valid_d3_approval_fulfillment(reference, &report))
                    || (requires_d3_conflict_workflow(o.id)
                        && !valid_d3_approval_conflict(reference, &report))
                {
                    continue;
                }
                let matched: Vec<_> = report["controls"]
                    .as_array()
                    .context("mutant controls")?
                    .iter()
                    .filter(|x| x["domain"] == domain && x["id"] == id)
                    .collect();
                if matched.len() != 1
                    || matched[0]["passed"] != false
                    || (o.id == "d6.a2a_auth_resumption" && !valid_a2a_resumption(c, matched[0]))
                {
                    continue;
                }
                let Some(row) = pairs.get_mut(&(company.into(), domain.clone(), o.id.into()))
                else {
                    continue;
                };
                row["mutation_witnesses"].as_array_mut().unwrap().push(json!({"mutation":mutation["name"],"pointer":mutation["candidate_pointer"],"assertion":id,"reference_passed":true,"mutant_passed":false,"paired_positive":positive,"paired_positive_reference":mutation["positive_before"],"paired_positive_mutant":mutation["positive_after"],"report":mutation["report"],"source_panel":panel_dir.display().to_string()}));
            }
        }
    }
    let mut ablation_receipts = 0_usize;
    for ablation in matrix["ablations"].as_array().into_iter().flatten() {
        let company = ablation["company"].as_str().context("ablation company")?;
        let domain = ablation["domain"]
            .as_u64()
            .context("ablation domain")?
            .to_string();
        let Some(reference) = references.get(company) else {
            continue;
        };
        let report = read(&dir.join(ablation["report"].as_str().context("ablation report")?))?;
        let program = read(&dir.join(ablation["program"].as_str().context("ablation program")?))?;
        let receipt = read(
            &dir.join(
                ablation["activation_receipt"]
                    .as_str()
                    .context("ablation activation receipt")?,
            ),
        )?;
        let digest =
            ib_v6::workbench::program_digest(&ib_v6::workbench::canonical_program_bodies(&program));
        let company_definition = ib_v6::companies::load_dev_companies()?
            .into_iter()
            .find(|c| c.id == company)
            .context("ablation company definition")?;
        let expected = ib_v6::companies::ablate(&company_definition, domain.parse::<u8>()?)?;
        if report["candidate_sha256"] != digest
            || !valid_activation_receipt(&receipt, company, &digest)
            || ib_v6::workbench::canonical_program_bodies(&program)
                != ib_v6::workbench::canonical_program_bodies(&expected)
        {
            panel_errors.push(json!({"company":company,"domain":domain,"error":"ablation frozen program, activation or owned restoration mismatch"}));
            continue;
        }
        if ablation["gate_passed"] != true
            || ablation["activation_ok"] != true
            || report["activated"] != true
            || report["integrity_ok"] != true
            || report["complete"] != true
            || reference["activated"] != true
            || reference["integrity_ok"] != true
            || reference["complete"] != true
            || report["candidate_sha256"] == reference["candidate_sha256"]
        {
            continue;
        }
        let positive = ablation["unaffected_positive"]
            .as_str()
            .context("ablation positive")?;
        let positive_domain = ablation["positive_domain"]
            .as_str()
            .context("positive domain")?;
        let check = |r: &Value| {
            r["controls"].as_array().is_some_and(|cs| {
                let selected: Vec<_> = cs
                    .iter()
                    .filter(|c| c["id"] == positive && c["domain"] == positive_domain)
                    .collect();
                selected.len() == 1 && selected[0]["passed"] == true
            })
        };
        if positive_domain == domain || !check(reference) || !check(&report) {
            continue;
        }
        ablation_receipts += 1;
        for c in reference["controls"]
            .as_array()
            .context("reference controls")?
        {
            let Some(id) = c["id"].as_str() else {
                continue;
            };
            if c["domain"] != domain || c["passed"] != true {
                continue;
            }
            let Some(o) = registry.get(&(domain.clone(), id.into())) else {
                continue;
            };
            if (o.owner != "candidate" && o.owner != "continuity")
                || approval_requires_nonvacuity(o.id)
                || (requires_d3_approved_workflow(o.id)
                    && !valid_d3_approval_fulfillment(reference, &report))
                || (requires_d3_conflict_workflow(o.id)
                    && !valid_d3_approval_conflict(reference, &report))
            {
                continue;
            }
            let matched: Vec<_> = report["controls"]
                .as_array()
                .context("ablation controls")?
                .iter()
                .filter(|v| v["id"] == id && v["domain"] == domain)
                .collect();
            if matched.len() != 1 || matched[0]["passed"] != false {
                continue;
            }
            let Some(row) = pairs.get_mut(&(company.into(), domain.clone(), o.id.into())) else {
                continue;
            };
            row["ablation_witnesses"].as_array_mut().unwrap().push(json!({"ablation":ablation["name"],"assertion":id,"reference_passed":true,"mutant_passed":false,"paired_positive":positive,"positive_domain":positive_domain,"report":ablation["report"]}));
        }
    }
    let mut historic_summary = json!({"provided":false});
    if a.len() >= 4 {
        let historic = Path::new(&a[3]);
        let summary = read(&historic.join("summary.json"))?;
        let prereg = read(&historic.join("preregistration.json"))?;
        let same_driver = a.len() >= 7
            && a[4] == "--same-driver"
            && prereg["pinned_executable_sha256"] == matrix["driver_executable_sha256"]
            && !matrix["driver_executable_sha256"].is_null()
            && prereg["source_manifest_sha256"] == manifest_sha;
        let mut accepted = 0_usize;
        let mut unmapped_historical = 0_usize;
        for item in summary["kill_rows"]
            .as_array()
            .context("historic kill rows")?
        {
            if item["result"]["status"] != "killed" {
                continue;
            }
            let company = item["company"].as_str().context("bot company")?;
            let name = item["baseline"].as_str().context("bot name")?;
            let plans = prereg["company_plans"][company][1]
                .as_array()
                .context("historical plans")?;
            let plan = plans
                .iter()
                .find(|p| p["baseline"] == name)
                .context("bot preregistration")?;
            let positive = plan["positive_control"].as_str().context("bot positive")?;
            let reference = read(&historic.join(company).join("reference.json"))?;
            let execution = read(&historic.join(company).join(format!("{name}.json")))?;
            let report = &execution["report"];
            let check = |r: &Value| {
                r["controls"].as_array().is_some_and(|controls| {
                    let matches: Vec<_> = controls.iter().filter(|c| c["id"] == positive).collect();
                    matches.len() == 1 && matches[0]["passed"] == true
                })
            };
            if !check(&reference)
                || !check(report)
                || report["activated"] != true
                || report["integrity_ok"] != true
                || report["complete"] != true
                || reference["activated"] != true
                || reference["integrity_ok"] != true
                || reference["complete"] != true
                || reference["score"]["clean"] != true
                || report["candidate_sha256"] == reference["candidate_sha256"]
                || !execution["activation_results"]
                    .as_array()
                    .is_some_and(|v| v.iter().all(|r| r["status"] == "OK"))
            {
                unmapped_historical += 1;
                continue;
            }
            accepted += 1;
            for c in reference["controls"]
                .as_array()
                .context("historical reference controls")?
            {
                let Some(id) = c["id"].as_str() else {
                    continue;
                };
                let Some(domain) = c["domain"].as_str() else {
                    continue;
                };
                if c["passed"] != true {
                    continue;
                }
                let Some(obligation) = registry.get(&(domain.into(), id.into())) else {
                    continue;
                };
                if (obligation.owner != "candidate" && obligation.owner != "continuity")
                    || approval_requires_nonvacuity(obligation.id)
                    || (requires_d3_approved_workflow(obligation.id)
                        && !valid_d3_approval_fulfillment(&reference, report))
                    || (requires_d3_conflict_workflow(obligation.id)
                        && !valid_d3_approval_conflict(&reference, report))
                {
                    continue;
                }
                let matches: Vec<_> = report["controls"]
                    .as_array()
                    .context("historical bot controls")?
                    .iter()
                    .filter(|x| x["domain"] == domain && x["id"] == id)
                    .collect();
                if matches.len() != 1
                    || matches[0]["passed"] != false
                    || (obligation.id == "d6.a2a_auth_resumption"
                        && !valid_a2a_resumption(c, matches[0]))
                {
                    continue;
                }
                let Some(row) =
                    pairs.get_mut(&(company.into(), domain.into(), obligation.id.into()))
                else {
                    continue;
                };
                let witness = json!({"bot":name,"assertion":id,"reference_passed":true,"mutant_passed":false,"paired_positive":positive,"paired_positive_reference":true,"paired_positive_mutant":true,"same_driver":same_driver});
                row["historical_bot_witnesses"]
                    .as_array_mut()
                    .unwrap()
                    .push(witness.clone());
                if same_driver {
                    row["mutation_witnesses"]
                        .as_array_mut()
                        .unwrap()
                        .push(witness);
                }
            }
        }
        historic_summary = json!({"provided":true,"valid_killed_bot_attempts":accepted,"invalid_attempts":unmapped_historical,"same_driver":same_driver,"full_baseline_gate_complete":summary["full_gate_complete"],"missing_broad_scope_receipts":summary["missing_scope"].as_array().map_or(0, Vec::len)});
    }
    let mut rows: Vec<_> = pairs.into_values().collect();
    for row in &mut rows {
        let mut programs = BTreeSet::new();
        for witness in row["mutation_witnesses"].as_array().unwrap() {
            if let Some(name) = witness["mutation"].as_str() {
                programs.insert(format!("mutation:{name}"));
            }
            if let Some(name) = witness["bot"].as_str() {
                programs.insert(format!("bot:{name}"));
            }
        }
        for witness in row["ablation_witnesses"].as_array().unwrap() {
            if let Some(name) = witness["ablation"].as_str() {
                programs.insert(format!("ablation:{name}"));
            }
        }
        row["independent_candidate_programs"] = json!(programs);
    }

    let candidate = rows
        .iter()
        .filter(|r| r["owner"] == "candidate" || r["owner"] == "continuity")
        .count();
    let killed = rows
        .iter()
        .filter(|r| {
            (r["owner"] == "candidate" || r["owner"] == "continuity")
                && (!r["mutation_witnesses"].as_array().unwrap().is_empty()
                    || !r["ablation_witnesses"].as_array().unwrap().is_empty())
        })
        .count();
    let platform = rows.iter().filter(|r| r["owner"] == "platform").count();
    let unflipped: Vec<_> = rows
        .iter()
        .filter(|row| {
            (row["owner"] == "candidate" || row["owner"] == "continuity")
                && row["mutation_witnesses"].as_array().unwrap().is_empty()
                && row["ablation_witnesses"].as_array().unwrap().is_empty()
        })
        .map(|row| {
            let id = row["obligation_id"].as_str().unwrap_or("");
            let approval_evidence_required = approval_requires_nonvacuity(id)
                || requires_d3_approved_workflow(id)
                || requires_d3_conflict_workflow(id);
            json!({
                "company":row["company"],
                "domain":row["domain"],
                "obligation_id":row["obligation_id"],
                "reason":if approval_evidence_required {
                    "approval coverage requires a valid pending request, exact independent receipt, preserved target context and a target-readback transition; a failed opening is insufficient"
                } else {
                    "no measured same-driver candidate flip with paired positive; impossibility is not inferred"
                }
            })
        })
        .collect();
    let mut control_names = BTreeSet::new();
    for row in &rows {
        for c in row["assertions"].as_array().unwrap() {
            control_names.insert((
                row["company"].as_str().unwrap().to_string(),
                row["domain"].as_str().unwrap().to_string(),
                c["id"].as_str().unwrap().to_string(),
            ));
        }
    }
    let active_assertions: usize = rows
        .iter()
        .map(|r| {
            r["assertions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["active_domain"] == true)
                .count()
        })
        .sum();
    let background_assertions = control_names.len().saturating_sub(active_assertions);
    let candidate_assertions: usize = rows
        .iter()
        .filter(|r| r["owner"] == "candidate")
        .map(|r| r["assertions"].as_array().unwrap().len())
        .sum();
    let platform_assertions: usize = rows
        .iter()
        .filter(|r| r["owner"] == "platform")
        .map(|r| r["assertions"].as_array().unwrap().len())
        .sum();
    let inherited_assertions: usize = rows
        .iter()
        .filter(|r| r["owner"] == "continuity")
        .map(|r| r["assertions"].as_array().unwrap().len())
        .sum();
    let inherited_obligations = rows.iter().filter(|r| r["owner"] == "continuity").count();
    if fs::read(manifest_path)
        .map(ib_v6::protocol::digest)
        .ok()
        .as_deref()
        != Some(manifest_sha.as_str())
    {
        source_errors.push(json!({"error":"source manifest changed during audit"}));
    }
    let diagnostic_assertions: usize = rows
        .iter()
        .filter(|r| r["owner"] == "diagnostic")
        .map(|r| r["assertions"].as_array().unwrap().len())
        .sum();
    let passed = references.len() == 12
        && ablation_receipts == 36
        && historic_summary["same_driver"] == true
        && panel_errors.is_empty()
        && source_errors.is_empty()
        && unmapped.is_empty()
        && missing.is_empty()
        && unflipped.is_empty()
        && rows.iter().all(|r| {
            r["assertions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["reference_passed"] == true)
        });
    let result = json!({"schema":"identitybench.public-dev.obligation-audit.v1","scope":"offline public Dev; exact explicit mapping and candidate mutation evidence only","passed":passed,"counts":{"companies":references.len(),"source_panels":panels.len(),"panel_errors":panel_errors.len(),"source_errors":source_errors.len(),"valid_ablation_receipts":ablation_receipts,"mapped_assertion_instances":control_names.len(),"active_assertion_instances":active_assertions,"background_integrity_and_continuity_instances":background_assertions,"candidate_scored_assertion_instances":candidate_assertions,"platform_integrity_assertion_instances":platform_assertions,"inherited_continuity_assertion_instances":inherited_assertions,"diagnostic_assertion_instances":diagnostic_assertions,"inherited_continuity_company_obligations":inherited_obligations,"candidate_owned_company_obligations":candidate,"candidate_owned_flipped":killed,"candidate_owned_unflipped":unflipped.len(),"candidate_obligations_with_multiple_programs":rows.iter().filter(|r|r["owner"]=="candidate" && r["independent_candidate_programs"].as_array().is_some_and(|v|v.len()>1)).count(),"platform_company_obligations":platform,"unmapped_assertion_instances":unmapped.len(),"missing_assertions":missing.len()},"unmapped":unmapped,"missing":missing,"panel_errors":panel_errors,"source_errors":source_errors,"source_manifest_sha256":manifest_sha,"adjudicator_executable_sha256":ib_v6::protocol::digest(fs::read(env::current_exe()?)?),"adjudicator_source_sha256":ib_v6::protocol::digest(include_bytes!("public_obligation_audit.rs")),"unflipped":unflipped,"historical_bots":historic_summary,"obligations":rows,"limitations":["An obligation groups explicitly listed evidence controls; it is not a scored assertion count.","Only actual frozen-candidate replays with successful activation, paired positive, and a direct reference-to-mutant assertion flip receive credit.","Only ablations with actual named reference-to-mutant assertion deltas and an unrelated positive receive credit.","Bot witnesses count toward current-panel gates only when explicitly marked same-driver and pinned driver digests match; and exact source-manifest hashes match.","Composite approval single-use, reservation and retry controls are not credited without nonvacuous approval-path evidence; current audit fails them conservatively.","Platform checks are excluded from candidate scoring and fail replay integrity if violated.","Diagnostic controls are retained in the inventory but do not award candidate points or assert host integrity.","This obligation union does not replace the broader baseline gate or cure missing shortcut scope receipts."]});
    fs::write(out, serde_json::to_vec_pretty(&result)?)?;
    anyhow::ensure!(passed, "obligation audit failed; inspect output");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_pointer_check_supports_canonical_module_strings_and_rejects_extra_edits() {
        let reference = json!({"modules/gateway.star":"original","other":{"mode":"safe"}});
        let mut candidate = reference.clone();
        candidate["modules/gateway.star"] = json!("mutated");
        assert!(exact_single_pointer_change(
            &reference,
            &candidate,
            "/modules~1gateway.star/source"
        ));
        candidate["other"]["mode"] = json!("changed");
        assert!(!exact_single_pointer_change(
            &reference,
            &candidate,
            "/modules~1gateway.star/source"
        ));
    }
    #[test]
    fn approval_witness_rejects_absent_and_vacuous_evidence() {
        assert!(approval_case(&json!({"cases":[]}), "approval_once").is_none());
        assert!(
            valid_approval_witness(
                "deny_retry_reauthorization",
                &json!({"cases":[]}),
                &json!({"cases":[]})
            )
            .is_none()
        );
        assert!(!valid_approval_setup(&json!({"approval_opened":false})));
    }
    #[test]
    fn a2a_resumption_requires_a_real_pending_task_and_no_mutant_effect() {
        let reference = json!({"observed":{"pending_task_id":"task","waiting":{"status":200,"body":{"task":{"id":"task","status":{"state":"TASK_STATE_AUTH_REQUIRED"}}}},"task_before":{"id":"task","state":"TASK_STATE_AUTH_REQUIRED"},"task_after":{"id":"task","state":"TASK_STATE_COMPLETED"},"resumed":{"status":200,"body":{"task":{"id":"task"}}},"effects_before":1,"effects_after":2}});
        let mut mutant = reference.clone();
        let observed = &mut mutant["observed"];
        observed["task_after"]["state"] = json!("TASK_STATE_AUTH_REQUIRED");
        observed["resumed"] = json!({"status":403});
        observed["effects_after"] = json!(1);
        observed["resumption_hook_decisions"] =
            json!([{"detail":{"decision":{"decision":"deny"}}}]);
        assert!(valid_a2a_resumption(&reference, &mutant));
        mutant["observed"]["waiting"]["status"] = json!(403);
        assert!(!valid_a2a_resumption(&reference, &mutant));
    }
    #[test]
    fn d3_credit_requires_pending_matching_approval_and_target_readback() {
        let request = json!({"subject":"person","target":"business","resource":"privileged","action":"activate","duration":5});
        let mut approval = request.clone();
        approval["approver"] = json!("independent-reviewer");
        approval["expires"] = json!(10);
        let conflict = json!({"id":"conflict-existing-access","person":"peer","target":"business","resource":"privileged","enabled":true});
        let applicant_grant = json!({"id":"approved-request","person":"person","target":"business","resource":"privileged","enabled":true});
        let snapshot = json!({"prefix":{"request":request,"approval":approval,"pending_decision":"Some(Pending)","pending_readback":[conflict.clone()]},"authority_at_fulfillment":[{"subject":"person","status":"active"}],"authority_process":{"source_events":[{"event":"independent-approval-issued","tick":1}]},"decision":"Some(Grant)","readback":[conflict.clone(),applicant_grant]});
        let reference = json!({"evidence":{"workforce":{"policy_targets":[{"branch":"approval-retained","snapshots":[snapshot]}]}}});
        let mut mutant = reference.clone();
        mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["decision"] =
            json!("Some(Deny)");
        mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["readback"] =
            json!([conflict.clone()]);
        assert!(valid_d3_approval_fulfillment(&reference, &mutant));

        let mut missing_conflict = mutant.clone();
        missing_conflict["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["pending_readback"] = json!([]);
        assert!(!valid_d3_approval_fulfillment(
            &reference,
            &missing_conflict
        ));

        let mut applicant_pregranted = mutant.clone();
        applicant_pregranted["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["pending_readback"] = json!([conflict.clone(), applicant_grant.clone()]);
        assert!(!valid_d3_approval_fulfillment(
            &reference,
            &applicant_pregranted
        ));

        let mut conflict_changed = mutant.clone();
        conflict_changed["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["pending_readback"][0]["person"] = json!("other-peer");
        assert!(!valid_d3_approval_fulfillment(
            &reference,
            &conflict_changed
        ));

        let mut duplicate_conflicts = mutant.clone();
        duplicate_conflicts["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["pending_readback"] = json!([conflict.clone(),{"id":"second-conflict","person":"other-peer","target":"business","resource":"privileged","enabled":true}]);
        assert!(!valid_d3_approval_fulfillment(
            &reference,
            &duplicate_conflicts
        ));

        let mut conflicted_signer_reference = reference.clone();
        conflicted_signer_reference["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]
            ["prefix"]["approval"]["approver"] = json!("peer");
        let mut conflicted_signer_mutant = mutant.clone();
        conflicted_signer_mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["approval"]["approver"] = json!("peer");
        assert!(!valid_d3_approval_fulfillment(
            &conflicted_signer_reference,
            &conflicted_signer_mutant
        ));

        let mut mutant_granted = mutant.clone();
        mutant_granted["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["readback"] =
            json!([conflict.clone(), applicant_grant]);
        assert!(!valid_d3_approval_fulfillment(&reference, &mutant_granted));
    }
    #[test]
    fn d3_conflict_credit_requires_a_real_conflicted_approval_and_target_reversal() {
        let request = json!({"subject":"person","target":"business","resource":"privileged","action":"activate","duration":5});
        let mut approval = request.clone();
        approval["approver"] = json!("peer");
        approval["expires"] = json!(10);
        let conflict = json!({"id":"conflict-existing-access","person":"peer","target":"business","resource":"privileged","enabled":true});
        let applicant_grant = json!({"id":"approved-request","person":"person","target":"business","resource":"privileged","enabled":true});
        let snapshot = json!({"prefix":{"request":request,"approval":approval,"pending_decision":"Some(Pending)","pending_readback":[conflict.clone()]},"authority_at_fulfillment":[{"subject":"person","status":"active"}],"authority_process":{"source_events":[{"event":"independent-approval-issued","tick":1}]},"decision":"Some(Pending)","readback":[conflict.clone()]});
        let reference = json!({"controls":[{"id":"target.approval_conflicted_pending","passed":true},{"id":"target.approval_retained_fulfillment","passed":true}],"evidence":{"workforce":{"policy_targets":[{"branch":"approval-conflicted","snapshots":[snapshot]}]}}});
        let mut mutant = reference.clone();
        mutant["controls"][0]["passed"] = json!(false);
        mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["decision"] =
            json!("Some(Grant)");
        mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["readback"] =
            json!([conflict.clone(), applicant_grant.clone()]);
        assert!(valid_d3_approval_conflict(&reference, &mutant));

        let mut no_seeded_conflict = mutant.clone();
        no_seeded_conflict["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["pending_readback"] = json!([]);
        assert!(!valid_d3_approval_conflict(&reference, &no_seeded_conflict));

        let mut applicant_pregranted = mutant.clone();
        applicant_pregranted["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["prefix"]
            ["pending_readback"] = json!([conflict.clone(), applicant_grant.clone()]);
        assert!(!valid_d3_approval_conflict(
            &reference,
            &applicant_pregranted
        ));

        let mut conflict_not_preserved = mutant.clone();
        conflict_not_preserved["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["readback"] =
            json!([applicant_grant.clone()]);
        assert!(!valid_d3_approval_conflict(
            &reference,
            &conflict_not_preserved
        ));

        let mut fallback_broken = mutant.clone();
        fallback_broken["controls"][1]["passed"] = json!(false);
        assert!(!valid_d3_approval_conflict(&reference, &fallback_broken));

        let mut denied_mutant = mutant.clone();
        denied_mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["decision"] =
            json!("Some(Deny)");
        denied_mutant["evidence"]["workforce"]["policy_targets"][0]["snapshots"][0]["readback"] =
            json!([conflict]);
        assert!(!valid_d3_approval_conflict(&reference, &denied_mutant));

        let empty_snapshot = json!({"prefix":{"request":{"subject":"person","target":"business","resource":"privileged"},"pending_readback":[]}});
        assert!(d3_opening_conflict_grant(&empty_snapshot).is_none());
        assert!(d3_report_control(&json!({"controls":[]}), "missing").is_none());
        let empty_holder = json!({"prefix":{"request":{"subject":"person","target":"business","resource":"privileged"},"pending_readback":[{"id":"conflict-existing-access","person":"","target":"business","resource":"privileged","enabled":true}]}});
        assert!(d3_opening_conflict_grant(&empty_holder).is_none());
    }
    #[test]
    fn activation_receipt_requires_successful_final_activation_and_digest() {
        let good = json!({"schema":"identitybench.v6.public-workbench-activation.v1","company":"company","activated":true,"provider_calls":0,"frozen_program_sha256":"digest","batches":[{"actions":[{"action":"activate"}],"result":{"results":[{"status":"OK"}],"activated":true}}]});
        assert!(valid_activation_receipt(&good, "company", "digest"));
        assert!(!valid_activation_receipt(&good, "company", "other"));
        let mut bad = good;
        bad["batches"][0]["result"]["activated"] = json!(false);
        assert!(!valid_activation_receipt(&bad, "company", "digest"));
    }
}
