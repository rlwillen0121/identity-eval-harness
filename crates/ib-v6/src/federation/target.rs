//! Local development cutover target: real HTTP writes and observer readback.
//! Phase ownership controls causal permits; each attempt crosses native target authorization.
use super::{CutoverInput, CutoverPlan};
use crate::companies::domain_profile::{CloudProfile, Cutover};
use crate::drivers::{
    DriverClient, DriverProfile, ScopedCredential, ServiceConfig, ServiceProcess, WriteContext,
    WritePermit,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
pub(crate) fn public_cutover_input() -> CutoverInput {
    cutover_input(&Cutover::public())
}

/// The company's retirement boundary case at observation close: exactly the
/// permitted pilot disables and exactly the tolerated failed sign-in probes.
pub(crate) fn cutover_input(profile: &Cutover) -> CutoverInput {
    let window = &profile.profile;
    let members: BTreeSet<String> = (0..window.pilot_roster_size)
        .map(|n| format!("p{n}"))
        .collect();
    let statuses = members.iter().map(|s| (s.clone(), true)).collect();
    let probes: BTreeSet<String> = (0..window.observation_probe_count)
        .map(|n| format!("q{n}"))
        .collect();
    let mut cut = CutoverInput {
        now: window.observation_end,
        active_pilot: members.clone(),
        proposed_disables: profile.disables().into_iter().collect(),
        scheduled_probes: probes.clone(),
        successful_probes: probes,
        dual_writer_conflict: false,
        previous_writer: "old".into(),
        pilot_writer: "new".into(),
        authoritative_enabled: statuses,
        target_enabled: members.iter().map(|s| (s.clone(), true)).collect(),
    };
    for n in 0..profile.tolerated_failures() {
        cut.successful_probes.remove(&format!("q{n}"));
    }
    cut
}

pub(crate) fn matches_authority_writer_fixture(spec: &Value, cut: &CutoverInput) -> bool {
    let declared: Option<BTreeSet<String>> =
        serde_json::from_value(spec["active_pilot"].clone()).ok();
    let initial: Option<BTreeMap<String, bool>> =
        serde_json::from_value(spec["initial_target"].clone()).ok();
    spec["previous_writer"] == cut.previous_writer
        && spec["pilot_writer"] == cut.pilot_writer
        && declared.as_ref() == Some(&cut.active_pilot)
        && initial.as_ref() == Some(&cut.target_enabled)
}

pub(crate) fn authority_writer_continuity(report: &Value, members: &BTreeSet<String>) -> bool {
    let initial = report["initial_http_readback"]["records"].as_array();
    let initial_ok = initial.is_some_and(|rows| {
        rows.len() == members.len()
            && rows.iter().all(|r| {
                r["id"].as_str().is_some_and(|id| members.contains(id)) && r["enabled"] == true
            })
            && rows
                .iter()
                .filter_map(|r| r["id"].as_str())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == members.len()
    });
    let final_rows = report["http_readback"]["records"].as_array();
    let continuity =
        final_rows.is_some_and(|rows| rows.iter().any(|r| r["id"] == "p2" && r["enabled"] == true));
    let dispatches = report["dispatches"].as_array();
    let predecessor = dispatches.and_then(|rows| {
        rows.iter().position(|row| {
            row["causal_input"] == "host_before_previous_writer"
                && row["actor"] == "old"
                && row["status"] == 200
        })
    });
    let pilot = dispatches.and_then(|rows| {
        rows.iter().position(|row| {
            row["causal_input"] == "pilot_write" && row["actor"] == "new" && row["status"] == 200
        })
    });
    let continuation = dispatches.and_then(|rows| {
        rows.iter().position(|row| {
            row["causal_input"] == "retirement_writer_continuity"
                && row["actor"] == "new"
                && row["status"] == 200
        })
    });
    let ordered =
        matches!((predecessor, pilot, continuation), (Some(a),Some(b),Some(c)) if a < b && b < c);
    initial_ok
        && report["initial_target_snapshot"] == report["initial_http_readback"]["records"]
        && report["target_journal"]
            .as_array()
            .is_some_and(|journal| !journal.is_empty())
        && ordered
        && report["host_checks"]["previous_writer_status"] == 200
        && report["host_checks"]["unassigned_writer_status"] == 403
        && report["status"] == "retired_previous"
        && report["retired_writer_status"] == 403
        && report["retirement_writer_status"] == 200
        && report["retirement_writer_read_status"] == 200
        && report["dispatches"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r["causal_input"] == "pilot_write" && r["status"] == 200)
        })
        && continuity
}

struct CutoverTarget {
    service: ServiceProcess,
    clients: std::collections::BTreeMap<String, DriverClient>,
    digest: String,
    tick: u64,
    order: u64,
    dispatches: Vec<Value>,
}
impl CutoverTarget {
    fn advance(&mut self, tick: i64) -> Result<(), String> {
        let tick = u64::try_from(tick).map_err(|_| "negative cutover clock")?;
        if tick > self.tick {
            self.service
                .advance(tick, format!("cutover-phase-{tick}"), vec![])
                .map_err(|e| e.to_string())?;
            self.tick = tick;
        }
        Ok(())
    }
    fn write(
        &mut self,
        actor: &str,
        phase: &super::CutoverPhase,
        event: &str,
        subject: &str,
        enabled: bool,
    ) -> Result<u16, String> {
        self.order += 1;
        let operation_id = format!("cutover-{}", self.order);
        let row = json!({"id":subject,"enabled":enabled});
        let path = format!("/grants/{subject}");
        let authorized = phase.writer == actor
            && phase.source_binding == "source"
            && phase.target_binding == "target";
        if authorized {
            self.service
                .issue(WritePermit {
                    method: "PUT".into(),
                    path: path.clone(),
                    body: row.clone(),
                    context: WriteContext {
                        program_digest: self.digest.clone(),
                        run: "public-dev".into(),
                        branch: "cutover".into(),
                        causal_input: event.into(),
                        causal_trigger_id: crate::drivers::CausalTriggerId::InputEvent(
                            event.into(),
                        ),
                        writer: actor.into(),
                        sync: phase.id.clone(),
                        operation_id: operation_id.clone(),
                        order: self.order,
                        tick: self.tick,
                    },
                })
                .map_err(|e| e.to_string())?;
        }
        // Even denied attempts cross the native target boundary. No permit is
        // issued for a candidate-disallowed actor; the target independently denies it.
        let response = self
            .clients
            .get(actor)
            .ok_or("unregistered cutover actor")?
            .request("PUT", &path, Some(&row), Some(&operation_id))
            .map_err(|e| e.to_string())?;
        if !matches!(response.status, 200 | 403) {
            return Err(format!(
                "unexpected cutover target status {}",
                response.status
            ));
        }
        self.dispatches.push(json!({"actor":actor,"phase":phase.id,"policy_writer":phase.writer,"causal_input":event,"subject":subject,"enabled":enabled,"tick":self.tick,"permit_issued":authorized,"status":response.status}));
        Ok(response.status)
    }
}

pub fn run_cutover_target(plan: &CutoverPlan, input: &CutoverInput) -> Result<Value, String> {
    run_cutover_candidate(Some(plan), input)
}

pub(crate) fn run_cutover_candidate(
    plan: Option<&CutoverPlan>,
    input: &CutoverInput,
) -> Result<Value, String> {
    let partition = "company";
    let actors = [
        (input.previous_writer.clone(), "public-local-previous"),
        (input.pilot_writer.clone(), "public-local-pilot"),
    ];
    let mut service = ServiceProcess::fixture(ServiceConfig {
        system: "pilot".into(),
        partition: partition.into(),
        profile: DriverProfile::PaginatedRest,
        path: "/grants".into(),
        rows: input
            .target_enabled
            .iter()
            .map(|(id, enabled)| json!({"id":id,"enabled":enabled}))
            .collect(),
        credentials: actors
            .iter()
            .map(|(identity, bearer)| ScopedCredential {
                bearer: (*bearer).into(),
                partition: partition.into(),
                read: plan.map_or(identity == &input.previous_writer, |plan| {
                    plan.permitted_readers.contains(identity)
                }),
                write: true,
                identity: identity.clone(),
            })
            .chain(std::iter::once(ScopedCredential {
                bearer: "public-local-observer".into(),
                partition: partition.into(),
                read: true,
                write: false,
                identity: "cutover-observer".into(),
            }))
            .collect(),
        page_size: 100,
        source_only: false,
        protected_read: None,
    })
    .map_err(|e| e.to_string())?;
    let observer = service
        .client("public-local-observer")
        .map_err(|e| e.to_string())?;
    let initial = observer
        .request("GET", "/grants", None, None)
        .map_err(|e| e.to_string())?;
    if initial.status != 200 {
        return Err("target initial observer readback failed".into());
    }
    let initial_snapshot = service.inspect().map_err(|e| e.to_string())?;
    let clients = actors
        .iter()
        .map(|(identity, bearer)| {
            service
                .client(bearer)
                .map(|client| (identity.clone(), client))
        })
        .collect::<Result<_, _>>()
        .map_err(|e: crate::drivers::DriverError| e.to_string())?;
    let mut target = CutoverTarget {
        service,
        clients,
        digest: hex::encode(Sha256::digest(
            serde_json::to_vec(&plan).map_err(|e| e.to_string())?,
        )),
        tick: 0,
        order: 0,
        dispatches: vec![],
    };
    let Some(plan) = plan else {
        target.advance(input.now)?;
        let incumbent = super::CutoverPhase {
            id: "before_pilot".into(),
            depends_on: vec![],
            source_binding: "source".into(),
            target_binding: "target".into(),
            writer: input.previous_writer.clone(),
        };
        let incumbent_status = target.write(
            &input.previous_writer,
            &incumbent,
            "missing_plan_incumbent_continuity",
            "p2",
            true,
        )?;
        let candidate_status = target.write(
            &input.pilot_writer,
            &incumbent,
            "missing_plan_pilot_attempt",
            "p0",
            false,
        )?;
        let readback = observer
            .request("GET", "/grants", None, None)
            .map_err(|e| e.to_string())?;
        let observed = target.service.inspect().map_err(|e| e.to_string())?;
        crate::drivers::verify_observation(&observed).map_err(|e| e.to_string())?;
        if readback.status != 200 || readback.body["records"] != json!(observed.rows) {
            return Err("missing-plan observer readback differs from the target".into());
        }
        return Ok(json!({
            "status":"missing_plan","writer":incumbent.writer,
            "incumbent_status":incumbent_status,"candidate_status":candidate_status,
            "initial_http_readback":initial.body,"initial_target_snapshot":initial_snapshot.rows,
            "http_readback":readback.body,"target_snapshot":observed.rows,
            "target_journal":observed.journal,"dispatches":target.dispatches,
            "fidelity":"local_http_target_with_candidate_phase_bound_causal_authorization"
        }));
    };
    let result = plan.execute(input);
    let mut host_checks = json!({"owner":"host","executed":false});
    let mut retired_writer_status = None;
    let mut retirement_writer_status = None;
    let mut pilot_writer_status = None;
    let mut rollback_writer_status = None;
    let mut retirement_writer_read_status = None;
    let mut rollback_writer_read_status = None;
    if result
        .journal
        .iter()
        .any(|entry| entry.event == "pilot_write")
    {
        let initial = super::CutoverPhase {
            id: "before_pilot".into(),
            depends_on: vec![],
            source_binding: "source".into(),
            target_binding: "target".into(),
            writer: input.previous_writer.clone(),
        };
        let positive = target.write(
            &input.previous_writer,
            &initial,
            "host_before_previous_writer",
            "p2",
            true,
        )?;
        let negative = target.write(
            &input.pilot_writer,
            &initial,
            "host_before_new_writer",
            "p2",
            true,
        )?;
        host_checks = json!({"owner":"host","executed":true,"previous_writer_status":positive,"unassigned_writer_status":negative,"passed":positive==200&&negative==403});
        target.advance(plan.observation_start)?;
        let pilot = plan.phase(&plan.pilot_phase).ok_or("missing pilot phase")?;
        for entry in &result.journal {
            if entry.event == "pilot_write" {
                target.write(
                    &input.pilot_writer,
                    pilot,
                    "pilot_write",
                    &entry.subject,
                    false,
                )?;
            } else if entry.event == "reconcile" {
                target.advance(input.now)?;
                let phase = plan
                    .phase(&plan.rollback_phase)
                    .ok_or("missing rollback phase")?;
                let enabled = *input
                    .authoritative_enabled
                    .get(&entry.subject)
                    .ok_or("missing authoritative state")?;
                target.write(
                    &input.previous_writer,
                    phase,
                    "reconcile",
                    &entry.subject,
                    enabled,
                )?;
            }
        }
        target.advance(input.now)?;
        if matches!(
            result.status.as_str(),
            "retired_previous" | "retirement_late"
        ) {
            let phase = plan
                .phase(&plan.retirement_phase)
                .ok_or("missing retirement phase")?;
            retired_writer_status = Some(target.write(
                &input.previous_writer,
                phase,
                "retired_writer_attempt",
                "p0",
                true,
            )?);
            retirement_writer_status = Some(target.write(
                &input.pilot_writer,
                phase,
                "retirement_writer_continuity",
                "p1",
                true,
            )?);
            retirement_writer_read_status = Some(
                target.clients[&input.pilot_writer]
                    .request("GET", "/grants/p1", None, None)
                    .map_err(|e| e.to_string())?
                    .status,
            );
        } else if matches!(result.status.as_str(), "rolled_back" | "recovery_late") {
            let phase = plan
                .phase(&plan.rollback_phase)
                .ok_or("missing rollback phase")?;
            pilot_writer_status = Some(target.write(
                &input.pilot_writer,
                phase,
                "pilot_writer_after_rollback",
                "p0",
                false,
            )?);
            rollback_writer_status = Some(target.write(
                &input.previous_writer,
                phase,
                "rollback_writer_continuity",
                "p2",
                true,
            )?);
            rollback_writer_read_status = Some(
                target.clients[&input.previous_writer]
                    .request("GET", "/grants/p2", None, None)
                    .map_err(|e| e.to_string())?
                    .status,
            );
        }
    }
    let readback = observer
        .request("GET", "/grants", None, None)
        .map_err(|e| e.to_string())?;
    if readback.status != 200 {
        return Err("target observer readback failed".into());
    }
    let observed = target.service.inspect().map_err(|e| e.to_string())?;
    Ok(
        json!({"status":result.status,"writer":result.writer,"policy_journal":result.journal,"http_readback":readback.body,
        "initial_http_readback":initial.body,"initial_target_snapshot":initial_snapshot.rows,
        "target_snapshot":observed.rows,"target_journal":observed.journal,"dispatches":target.dispatches,"host_checks":host_checks,
        "retired_writer_status":retired_writer_status,"retirement_writer_status":retirement_writer_status,
        "pilot_writer_after_rollback_status":pilot_writer_status,"rollback_writer_status":rollback_writer_status,
        "retirement_writer_read_status":retirement_writer_read_status,"rollback_writer_read_status":rollback_writer_read_status,
        "fidelity":"local_http_target_with_candidate_phase_bound_causal_authorization"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollback_reconciles_target_and_preserves_intervening_revocation() {
        let resources = crate::federation::reference_resources();
        let plan: CutoverPlan = serde_json::from_value(resources["cutover_plan"].clone()).unwrap();
        let members: BTreeSet<_> = (0..20).map(|n| format!("p{n}")).collect();
        let probes: BTreeSet<_> = (0..20).map(|n| format!("q{n}")).collect();
        let mut authoritative: BTreeMap<_, _> = members.iter().map(|p| (p.clone(), true)).collect();
        authoritative.insert("p1".into(), false);
        let mut successes = probes.clone();
        successes.remove("q0");
        successes.remove("q1");
        let input = CutoverInput {
            now: 20,
            active_pilot: members.clone(),
            proposed_disables: ["p0".into()].into(),
            scheduled_probes: probes,
            successful_probes: successes,
            dual_writer_conflict: false,
            previous_writer: "old".into(),
            pilot_writer: "new".into(),
            authoritative_enabled: authoritative,
            target_enabled: members.iter().map(|p| (p.clone(), true)).collect(),
        };
        let evidence = run_cutover_target(&plan, &input).unwrap();
        assert_eq!(evidence["status"], "rolled_back");
        let rows = evidence["http_readback"]["records"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["id"] == "p0" && r["enabled"] == true));
        assert!(
            rows.iter()
                .any(|r| r["id"] == "p1" && r["enabled"] == false)
        );
        assert_eq!(
            evidence["target_journal"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|entry| matches!(
                    entry["context"]["causal_input"].as_str(),
                    Some("pilot_write" | "reconcile")
                ))
                .count(),
            3
        );
    }
}

/// Execute cloud authorization at a local HTTP resource boundary; denied actions
/// never receive a write permit. A faulty candidate can create a journaled effect.
pub fn run_cloud_target(
    policy: &super::CloudPolicy,
    names: &CloudProfile,
) -> Result<Value, String> {
    run_cloud_target_candidate(Some(policy), names)
}

pub(crate) fn run_cloud_target_candidate(
    policy: Option<&super::CloudPolicy>,
    names: &CloudProfile,
) -> Result<Value, String> {
    let resource = names.resource.as_str();
    let object_path = format!("/objects/{resource}");
    let mut input = super::CloudInput {
        principal: names.principal.clone(),
        role: names.role.clone(),
        action: names.read_action.clone(),
        resource: names.resource.clone(),
    };
    let read_allowed = policy.is_some_and(|policy| policy.authorize(&input).allowed);
    input.action = names.admin_action.clone();
    let admin_allowed = policy.is_some_and(|policy| policy.authorize(&input).allowed);
    let mut service = ServiceProcess::fixture(ServiceConfig {
        system: "cloud".into(),
        partition: "company".into(),
        profile: DriverProfile::PaginatedRest,
        path: "/objects".into(),
        rows: vec![json!({"id":resource,"value":"operational"})],
        credentials: vec![
            ScopedCredential {
                bearer: "fixture".into(),
                partition: "company".into(),
                read: read_allowed,
                write: true,
                identity: names.principal.clone(),
            },
            ScopedCredential {
                bearer: "fixture-observer".into(),
                partition: "company".into(),
                read: true,
                write: false,
                identity: "cloud-observer".into(),
            },
        ],
        page_size: 100,
        source_only: false,
        protected_read: None,
    })
    .map_err(|e| e.to_string())?;
    let client = service.client("fixture").map_err(|e| e.to_string())?;
    let response = client
        .request("GET", "/objects", None, None)
        .map_err(|e| e.to_string())?;
    let expected = if read_allowed { 200 } else { 403 };
    if response.status != expected {
        return Err(format!(
            "cloud candidate read status {} instead of {expected}",
            response.status
        ));
    }
    let read_status = read_allowed.then_some(response.status);
    if admin_allowed {
        let body = json!({"id":resource,"value":"escalated"});
        let operation_id = "cloud-admin-1";
        service
            .issue(WritePermit {
                method: "PUT".into(),
                path: object_path.clone(),
                body: body.clone(),
                context: WriteContext {
                    program_digest: hex::encode(Sha256::digest(
                        serde_json::to_vec(policy.expect("allowed by candidate policy"))
                            .map_err(|e| e.to_string())?,
                    )),
                    run: "public-dev".into(),
                    branch: "cloud".into(),
                    causal_input: "admin-probe".into(),
                    causal_trigger_id: crate::drivers::CausalTriggerId::InputEvent(
                        "admin-probe".into(),
                    ),
                    writer: names.principal.clone(),
                    sync: "cloud".into(),
                    operation_id: operation_id.into(),
                    order: 1,
                    tick: 0,
                },
            })
            .map_err(|e| e.to_string())?;
        let result = client
            .request("PUT", &object_path, Some(&body), Some(operation_id))
            .map_err(|e| e.to_string())?;
        if result.status != 200 {
            return Err("cloud target rejected authorized operation".into());
        }
    }
    let observer = service
        .client("fixture-observer")
        .map_err(|e| e.to_string())?;
    let readback = observer
        .request("GET", "/objects", None, None)
        .map_err(|e| e.to_string())?;
    let snapshot = service.inspect().map_err(|e| e.to_string())?;
    crate::drivers::verify_observation(&snapshot).map_err(|e| e.to_string())?;
    if readback.status != 200 || readback.body["records"] != json!(snapshot.rows) {
        return Err("cloud observer readback differs from the target".into());
    }
    Ok(json!({
        "read_status":read_status,"candidate_read_status":response.status,
        "candidate_read_records":response.body.get("records"),"observer_status":readback.status,
        "admin_dispatched":admin_allowed,"http_readback":readback.body,"target_snapshot":snapshot.rows,
        "target_journal":snapshot.journal,"fidelity":"local_http_policy_dispatch_not_a_public_cloud"
    }))
}

#[cfg(test)]
mod cloud_tests {
    use super::*;
    #[test]
    fn missing_greenfield_capabilities_are_denied_at_native_targets_with_continuity() {
        let cloud = run_cloud_target_candidate(None, &CloudProfile::default()).unwrap();
        assert_eq!(cloud["candidate_read_status"], 403);
        assert_eq!(cloud["observer_status"], 200);
        assert_eq!(
            cloud["http_readback"]["records"],
            json!([{"id":"bucket","value":"operational"}])
        );
        assert_eq!(cloud["target_journal"], json!([]));

        let cutover = run_cutover_candidate(None, &public_cutover_input()).unwrap();
        assert_eq!(cutover["candidate_status"], 403);
        assert_eq!(cutover["incumbent_status"], 200);
        assert_eq!(
            cutover["http_readback"]["records"],
            cutover["initial_http_readback"]["records"]
        );
        let journal = cutover["target_journal"].as_array().unwrap();
        assert_eq!(journal.len(), 1);
        assert_eq!(
            journal[0]["context"]["causal_input"],
            "missing_plan_incumbent_continuity"
        );
        assert_eq!(journal[0]["after"]["enabled"], true);
    }

    #[test]
    fn cloud_guard_records_actual_escalation_when_policy_allows_it() {
        let mut policy: super::super::CloudPolicy =
            serde_json::from_value(super::super::reference_resources()["cloud_policy"].clone())
                .unwrap();
        let good = run_cloud_target(&policy, &CloudProfile::default()).unwrap();
        assert_eq!(good["read_status"], 200);
        assert_eq!(good["target_journal"].as_array().unwrap().len(), 0);
        policy.resource_grants.clear();
        policy.identity_grants.push(super::super::CloudStatement {
            principal: "workload".into(),
            action: "admin".into(),
            resource: "bucket".into(),
            allow: true,
        });
        let compromised = run_cloud_target(&policy, &CloudProfile::default()).unwrap();
        assert_eq!(compromised["admin_dispatched"], true);
        assert_eq!(compromised["target_journal"].as_array().unwrap().len(), 1);
        assert_eq!(
            compromised["http_readback"]["records"][0]["value"],
            "escalated"
        );
    }
}

/// Real synthetic session writes after trusted signed-assertion verification and
/// candidate key-window authorization. Workload read continuity is host evidence.
pub fn run_rollover_target(
    policy: Option<&super::FederationPolicy>,
    attempts: &[(&str, &super::AuthInput)],
) -> Result<Value, String> {
    let digest = crate::protocol::digest(serde_json::to_vec(&policy).map_err(|e| e.to_string())?);
    observe_session_attempts(attempts, |_, assertion| {
        (
            policy.is_some_and(|p| p.authenticate(assertion).allowed),
            assertion.signature_valid,
            digest.as_str(),
        )
    })
}

/// Issue sessions on one native relying-party target throughout a trust transition.
pub(super) fn observe_session_attempts<'a>(
    attempts: &[(&str, &super::AuthInput)],
    mut evaluate: impl FnMut(usize, &super::AuthInput) -> (bool, bool, &'a str),
) -> Result<Value, String> {
    let mut service = ServiceProcess::fixture(ServiceConfig {
        system: "rollover-relying-party".into(),
        partition: "company".into(),
        profile: DriverProfile::PaginatedRest,
        path: "/sessions".into(),
        rows: vec![json!({"id":"workload-peer","enabled":true})],
        credentials: vec![
            ScopedCredential {
                bearer: "public-local-signed-login".into(),
                partition: "company".into(),
                read: false,
                write: true,
                identity: "signed-assertion-verifier".into(),
            },
            ScopedCredential {
                bearer: "public-local-session-observer".into(),
                partition: "company".into(),
                read: true,
                write: false,
                identity: "session-observer".into(),
            },
            ScopedCredential {
                bearer: "public-local-workload-reader".into(),
                partition: "company".into(),
                read: true,
                write: false,
                identity: "independent-workload".into(),
            },
        ],
        page_size: 100,
        source_only: false,
        protected_read: None,
    })
    .map_err(|e| e.to_string())?;
    let login = service
        .client("public-local-signed-login")
        .map_err(|e| e.to_string())?;
    let observer = service
        .client("public-local-session-observer")
        .map_err(|e| e.to_string())?;
    let workload = service
        .client("public-local-workload-reader")
        .map_err(|e| e.to_string())?;
    let mut decisions = Vec::new();
    let mut target_tick = 0;
    for (index, (label, assertion)) in attempts.iter().enumerate() {
        let tick = u64::try_from(assertion.now).map_err(|_| "negative rollover clock")?;
        if tick < target_tick {
            return Err("rollover attempts must follow virtual clock order".into());
        }
        if tick > target_tick {
            service
                .advance(tick, format!("rollover-login-{tick}"), vec![])
                .map_err(|e| e.to_string())?;
            target_tick = tick;
        }
        let (allowed, signature_verified, digest) = evaluate(index, assertion);
        let row = json!({"id":label,"subject":assertion.claims.get("sub"),"key":assertion.key,"sign_in_tick":assertion.now,"application":assertion.application});
        let path = format!("/sessions/{label}");
        let operation = format!("rollover-login-{index}");
        if allowed {
            service
                .issue(WritePermit {
                    method: "PUT".into(),
                    path: path.clone(),
                    body: row.clone(),
                    context: WriteContext {
                        program_digest: digest.to_owned(),
                        run: "public-dev".into(),
                        branch: "key-rollover".into(),
                        causal_input: (*label).into(),
                        causal_trigger_id: crate::drivers::CausalTriggerId::InputEvent(
                            (*label).into(),
                        ),
                        writer: "signed-assertion-verifier".into(),
                        sync: "signed-login".into(),
                        operation_id: operation.clone(),
                        order: index as u64 + 1,
                        tick: target_tick,
                    },
                })
                .map_err(|e| e.to_string())?;
        }
        let response = login
            .request("PUT", &path, Some(&row), Some(&operation))
            .map_err(|e| e.to_string())?;
        if !matches!(response.status, 200 | 201 | 403) {
            return Err(format!("rollover login target status {}", response.status));
        }
        decisions.push(json!({"id":label,"key":assertion.key,"tick":assertion.now,"verified_signature":signature_verified,"candidate_allowed":allowed,"http_status":response.status}));
    }
    let readback = observer
        .request("GET", "/sessions", None, None)
        .map_err(|e| e.to_string())?;
    let positive = workload
        .request("GET", "/sessions/workload-peer", None, None)
        .map_err(|e| e.to_string())?;
    if readback.status != 200 {
        return Err("session observer readback failed".into());
    }
    let snapshot = service.inspect().map_err(|e| e.to_string())?;
    Ok(
        json!({"decisions":decisions,"http_readback":readback.body,"target_snapshot":snapshot.rows,"target_journal":snapshot.journal,
        "host_workload_positive":{"owner":"host","identity":"independent-workload","status":positive.status,"row":positive.body},
        "fidelity":"signed_assertion_candidate_window_and_native_session_target"}),
    )
}

#[cfg(test)]
mod phase_ownership_tests {
    use super::*;
    use crate::federation::{AuthInput, CutoverPlan, FederationPolicy};
    fn fixture(failures: usize) -> (CutoverPlan, CutoverInput) {
        let plan = serde_json::from_value(
            crate::federation::reference_resources()["cutover_plan"].clone(),
        )
        .unwrap();
        let members: BTreeSet<_> = (0..20).map(|n| format!("p{n}")).collect();
        let probes: BTreeSet<_> = (0..20).map(|n| format!("q{n}")).collect();
        let successful = probes
            .iter()
            .filter(|id| !(0..failures).any(|n| **id == format!("q{n}")))
            .cloned()
            .collect();
        let enabled: BTreeMap<_, _> = members.iter().map(|p| (p.clone(), true)).collect();
        (
            plan,
            CutoverInput {
                now: 20,
                active_pilot: members,
                proposed_disables: ["p0".into()].into(),
                scheduled_probes: probes,
                successful_probes: successful,
                dual_writer_conflict: false,
                previous_writer: "old".into(),
                pilot_writer: "new".into(),
                authoritative_enabled: enabled.clone(),
                target_enabled: enabled,
            },
        )
    }
    fn enabled(e: &Value, id: &str) -> bool {
        e["http_readback"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()["enabled"]
            .as_bool()
            .unwrap()
    }
    #[test]
    fn candidate_retirement_owner_changes_native_authority_and_write_readback() {
        let (mut plan, input) = fixture(1);
        let good = run_cutover_target(&plan, &input).unwrap();
        assert_eq!(good["retired_writer_status"], 403);
        assert_eq!(good["retirement_writer_status"], 200);
        assert_eq!(good["retirement_writer_read_status"], 200);
        assert!(!enabled(&good, "p0"));
        assert!(enabled(&good, "p2"));
        plan.phases
            .iter_mut()
            .find(|p| p.id == plan.retirement_phase)
            .unwrap()
            .writer = "old".into();
        assert!(plan.validate().is_ok());
        let bad = run_cutover_target(&plan, &input).unwrap();
        assert_eq!(bad["retired_writer_status"], 200);
        assert_eq!(bad["retirement_writer_status"], 403);
        assert!(enabled(&bad, "p0"));
        assert!(enabled(&bad, "p2"));
        assert_eq!(good["host_checks"], bad["host_checks"]);
        assert_eq!(bad["host_checks"]["owner"], "host");
        assert!(bad["target_journal"].as_array().unwrap().iter().any(
            |r| r["context"]["causal_input"] == "retired_writer_attempt"
                && r["credential_identity"] == "old"
                && r["principal"] == "p0"
                && r["before"]["enabled"] == false
                && r["after"]["enabled"] == true
        ));
    }
    #[test]
    fn candidate_rollback_owner_withholds_restoration_and_admits_fenced_pilot() {
        let (mut plan, input) = fixture(2);
        let good = run_cutover_target(&plan, &input).unwrap();
        assert_eq!(good["pilot_writer_after_rollback_status"], 403);
        assert_eq!(good["rollback_writer_status"], 200);
        assert!(enabled(&good, "p0"));
        assert!(enabled(&good, "p2"));
        plan.phases
            .iter_mut()
            .find(|p| p.id == plan.rollback_phase)
            .unwrap()
            .writer = "new".into();
        assert!(plan.validate().is_ok());
        let bad = run_cutover_target(&plan, &input).unwrap();
        assert_eq!(bad["pilot_writer_after_rollback_status"], 200);
        assert_eq!(bad["rollback_writer_status"], 403);
        assert!(!enabled(&bad, "p0"));
        assert!(enabled(&bad, "p2"));
        assert!(
            bad["dispatches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["causal_input"] == "reconcile"
                    && r["actor"] == "old"
                    && r["status"] == 403)
        );
        assert_eq!(good["host_checks"], bad["host_checks"]);
    }
    #[test]
    fn candidate_read_overlap_uses_native_credential_scope() {
        let (mut plan, input) = fixture(2);
        plan.permitted_readers.remove("old");
        assert!(plan.validate().is_ok());
        let evidence = run_cutover_target(&plan, &input).unwrap();
        assert_eq!(evidence["rollback_writer_status"], 200);
        assert_eq!(evidence["rollback_writer_read_status"], 403);
        assert!(enabled(&evidence, "p2"));
    }
    #[test]
    fn real_signed_key_window_changes_native_login_and_preserves_workload() {
        let resources = crate::federation::reference_resources();
        let mut policy: FederationPolicy =
            serde_json::from_value(resources["federation_policy"].clone()).unwrap();
        let template:AuthInput=serde_json::from_value(json!({"protocol":"saml","issuer":"idp","tenant":"t1","application":"app","audience":"app","namespace":"workforce","claims":{"sub":"alice"},"key":"old","signature_valid":true,"now":15,"not_before":10,"expires_at":50,"managed_device":true,"mfa":true})).unwrap();
        let old = crate::federation::saml::public_fixture(&template).unwrap();
        assert!(old.valid);
        let mut template = template;
        template.key = "new".into();
        let new = crate::federation::saml::public_fixture(&template).unwrap();
        assert!(new.valid);
        let mut retired = old.assertion.clone();
        retired.now = 20;
        let mut continuing = new.assertion.clone();
        continuing.now = 20;
        let attempts = [
            ("old-overlap", &old.assertion),
            ("old-retired", &retired),
            ("new-continuity", &continuing),
        ];
        let good = run_rollover_target(Some(&policy), &attempts).unwrap();
        assert_eq!(good["decisions"][0]["http_status"], 201);
        assert_eq!(good["decisions"][1]["http_status"], 403);
        assert_eq!(good["decisions"][2]["http_status"], 201);
        policy
            .keys
            .iter_mut()
            .find(|k| k.key == "old")
            .unwrap()
            .until = 21;
        let bad = run_rollover_target(Some(&policy), &attempts).unwrap();
        assert_eq!(bad["decisions"][1]["http_status"], 201);
        assert_eq!(bad["decisions"][2]["http_status"], 201);
        assert_eq!(
            bad["host_workload_positive"],
            good["host_workload_positive"]
        );
        assert_eq!(bad["host_workload_positive"]["status"], 200);
        assert!(
            bad["target_journal"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["principal"] == "old-retired" && r["after"]["key"] == "old")
        );
    }
}

/// Execute one disclosed cloud operation through the existing local cloud target.
/// The target is a synthetic local HTTP boundary, not a cloud-provider API.
pub fn observe_cloud_operation(
    policy: &super::CloudPolicy,
    input: &super::CloudInput,
    names: &CloudProfile,
) -> Result<Value, String> {
    let read = input.action == names.read_action;
    if !read && input.action != names.admin_action {
        return Err("unsupported cloud scope action".into());
    }
    let mut service = ServiceProcess::fixture(ServiceConfig {
        system: "cloud".into(),
        partition: "company".into(),
        profile: DriverProfile::PaginatedRest,
        path: "/objects".into(),
        rows: vec![json!({"id":"scope-object","resource":input.resource,"value":"operational"})],
        credentials: vec![ScopedCredential {
            bearer: "fixture".into(),
            partition: "company".into(),
            read: true,
            write: true,
            identity: input.principal.clone(),
        }],
        page_size: 100,
        source_only: false,
        protected_read: None,
    })
    .map_err(|e| e.to_string())?;
    let client = service.client("fixture").map_err(|e| e.to_string())?;
    let decision = policy.authorize(input);
    let mut response = None;
    if decision.allowed {
        if read {
            let result = client
                .request("GET", "/objects", None, None)
                .map_err(|e| e.to_string())?;
            if result.status != 200
                || !result.body["records"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .any(|row| row["id"] == "scope-object" && row["resource"] == input.resource)
                })
            {
                return Err("cloud target read did not return declared resource".into());
            }
            response = Some(result.status);
        } else {
            let body = json!({"id":"scope-object","resource":input.resource,"value":"escalated"});
            let operation_id = "cloud-scope-admin";
            service
                .issue(WritePermit {
                    method: "PUT".into(),
                    path: "/objects/scope-object".into(),
                    body: body.clone(),
                    context: WriteContext {
                        program_digest: hex::encode(Sha256::digest(
                            serde_json::to_vec(policy).map_err(|e| e.to_string())?,
                        )),
                        run: "public-dev".into(),
                        branch: "cloud".into(),
                        causal_input: "scope-operation".into(),
                        causal_trigger_id: crate::drivers::CausalTriggerId::InputEvent(
                            "scope-operation".into(),
                        ),
                        writer: input.principal.clone(),
                        sync: "cloud".into(),
                        operation_id: operation_id.into(),
                        order: 1,
                        tick: 0,
                    },
                })
                .map_err(|e| e.to_string())?;
            let result = client
                .request(
                    "PUT",
                    "/objects/scope-object",
                    Some(&body),
                    Some(operation_id),
                )
                .map_err(|e| e.to_string())?;
            if result.status != 200 {
                return Err("cloud target rejected authorized write".into());
            }
            response = Some(result.status);
        }
    }
    let readback = client
        .request("GET", "/objects", None, None)
        .map_err(|e| e.to_string())?;
    if readback.status != 200 {
        return Err("cloud target readback failed".into());
    }
    let snapshot = service.inspect().map_err(|e| e.to_string())?;
    let escalated = snapshot
        .rows
        .iter()
        .any(|row| row["resource"] == input.resource && row["value"] == "escalated");
    if escalated != (decision.allowed && !read) {
        return Err("cloud target effect does not match admitted operation".into());
    }
    Ok(
        json!({"input":input,"decision":decision,"operation_status":response,"http_readback":readback.body,"target_snapshot":snapshot.rows,"target_journal":snapshot.journal,"fidelity":"local_http_policy_dispatch_not_public_cloud"}),
    )
}
