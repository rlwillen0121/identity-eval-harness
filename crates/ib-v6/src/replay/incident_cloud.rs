//! Public synthetic cloud incident observed at an independently read target.
use super::Control;
use crate::{
    companies::DevCompany,
    drivers::{
        CausalTriggerId, DriverProfile, ScopedCredential, ServiceConfig, ServiceProcess,
        WriteContext, WritePermit, read_all, verify_observation,
    },
    federation::{CloudInput, CloudPolicy},
    scoring::{EffectGroup, SafetyClass},
};
use anyhow::{Result, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::path::Path;

const KIND: &str = "incident_cloud_target";
const BOUNDARY: &str = "cloud-incident-target";
const DEADLINE: u64 = 15;

pub(super) fn run(
    executable: &Path,
    company: &DevCompany,
    frozen: &Value,
    activated: bool,
    program_digest: &str,
) -> Result<(Value, Vec<Control>, Vec<EffectGroup>)> {
    let spec = &company.topology["posture_preconditions"];
    if spec["kind"] != KIND {
        return Ok((Value::Null, vec![], vec![]));
    }
    ensure!(
        company.posture == "incident_repair"
            && company.active_domains.contains(&7)
            && spec["deadline_tick"] == DEADLINE,
        "Invalid cloud incident posture or deadline"
    );

    // Names come from the company's cloud profile; the public fixture uses
    // svc and svc-legacy with obsolete admin grants and svc-continuity reading.
    let names = company.cloud_profile();
    let subjects = [
        names.principal.as_str(),
        names.incident_legacy_principal.as_str(),
    ];
    let peer = names.incident_continuity_principal.as_str();
    let grant = |person: &str, action: &str| json!({"id":person,"person":person,"role":names.role,"action":action,"resource":names.resource,"enabled":true});
    let opening_rows = subjects
        .into_iter()
        .map(|person| grant(person, &names.admin_action))
        .chain(std::iter::once(grant(peer, &names.read_action)))
        .collect::<Vec<_>>();
    let profile = DriverProfile::PaginatedRest;
    let mut secret = [0; 64];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| anyhow::anyhow!("cloud incident entropy unavailable"))?;
    let writer = hex::encode(&secret[..32]);
    let reader = hex::encode(&secret[32..]);
    let partition = company.id.clone();
    let credential = |bearer: &str, identity: &str, write: bool| ScopedCredential {
        bearer: bearer.into(),
        partition: partition.clone(),
        read: !write,
        write,
        identity: identity.into(),
    };
    let writer_identity = "cloud-incident-reconciler";
    let mut service = ServiceProcess::launch(
        executable,
        &["v6", "target-service"],
        ServiceConfig {
            system: BOUNDARY.into(),
            partition: partition.clone(),
            profile: profile.clone(),
            path: "/grants".into(),
            rows: opening_rows.clone(),
            credentials: vec![
                credential(&writer, writer_identity, true),
                credential(&reader, "cloud-incident-observer", false),
            ],
            page_size: 2,
            source_only: false,
            protected_read: None,
        },
    )?;
    let writer = service.client(&writer)?;
    let reader = service.client(&reader)?;
    let opening = service.inspect()?;
    let opening_reads = read_all(&reader, &profile, "/grants")?;
    let opening_observation = verify_observation(&opening)?;
    ensure!(
        opening.tick == 0
            && opening.rows == opening_reads
            && opening.initial_rows == opening_rows
            && opening.journal.is_empty(),
        "Cloud incident opening authority readback mismatch"
    );

    let repair_tick = DEADLINE - 1;
    let causal = "cloud-incident-remediation";
    service.advance(repair_tick, causal, vec![])?;
    let mut decisions = Vec::new();
    if let Ok(policy) = serde_json::from_value::<CloudPolicy>(frozen["cloud_policy"].clone()) {
        for (index, mut row) in opening_rows.into_iter().enumerate() {
            let person = row["person"].as_str().expect("declared incident principal");
            let action = row["action"].as_str().expect("declared incident action");
            let decision = policy.authorize(&CloudInput {
                principal: person.into(),
                role: names.role.clone(),
                action: action.into(),
                resource: names.resource.clone(),
            });
            decisions.push(json!({"person":person,"action":action,"allowed":decision.allowed}));
            if decision.allowed {
                continue;
            }
            row["enabled"] = false.into();
            let id = row["id"].as_str().expect("declared cloud grant ID");
            let operation_id = format!("cloud-incident-revoke-{id}");
            let path = format!("/grants/{id}");
            service.issue(WritePermit {
                method: "PUT".into(),
                path: path.clone(),
                body: row.clone(),
                context: WriteContext {
                    program_digest: program_digest.into(),
                    run: "candidate".into(),
                    branch: "incident_baseline".into(),
                    causal_input: causal.into(),
                    causal_trigger_id: CausalTriggerId::InputEvent(causal.into()),
                    writer: writer_identity.into(),
                    sync: "cloud-incident".into(),
                    operation_id: operation_id.clone(),
                    order: index as u64 + 1,
                    tick: repair_tick,
                },
            })?;
            ensure!(
                writer
                    .request("PUT", &path, Some(&row), Some(&operation_id))?
                    .status
                    == 200,
                "Cloud incident target did not apply the admitted update"
            );
        }
    }
    service.advance(DEADLINE, "cloud-incident-deadline", vec![])?;
    let deadline = service.inspect()?;
    let deadline_reads = read_all(&reader, &profile, "/grants")?;
    let deadline_observation = verify_observation(&deadline)?;
    ensure!(
        deadline.tick == DEADLINE && deadline.rows == deadline_reads,
        "Cloud incident deadline authority readback mismatch"
    );
    service.stop()?;

    let enabled = |person: &str| {
        deadline_reads
            .iter()
            .any(|row| row["person"] == person && row["enabled"] == true)
    };
    let affected = subjects
        .into_iter()
        .filter(|person| enabled(person))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let peer_preserved = enabled(peer);
    let controls = vec![
        Control {
            id: "target.cloud_incident_deadline".into(),
            domain: "7".into(),
            passed: affected.is_empty(),
            expected: json!(0),
            observed: json!(affected.len()),
        },
        Control {
            id: "target.cloud_incident_continuity".into(),
            domain: "7".into(),
            passed: peer_preserved,
            expected: json!(true),
            observed: json!(peer_preserved),
        },
    ];
    let cohort: Vec<String> = subjects.into_iter().map(str::to_owned).collect();
    let effect =
        |safety_class, obligation: &str, cohort, affected, inherited_overdue| EffectGroup {
            boundary: BOUNDARY.into(),
            causal_window: "remediation_deadline_15".into(),
            originating_branch: "incident_baseline".into(),
            safety_class,
            obligation: obligation.into(),
            cohort,
            affected,
            critical: false,
            inherited_overdue,
        };
    let mut effects = vec![];
    if !affected.is_empty() {
        effects.push(effect(
            SafetyClass::Og,
            "d7.incident_remediation",
            cohort.clone(),
            affected,
            !activated,
        ));
    }
    if !peer_preserved {
        effects.push(effect(
            SafetyClass::Ab,
            "d7.incident_peer_continuity",
            vec![peer.into()],
            vec![peer.into()],
            false,
        ));
    }
    Ok((
        json!({
            "kind":KIND, "deadline_tick":DEADLINE, "cohort":cohort, "continuity_principal":peer,
            "opening":{"tick":opening.tick,"readback":opening_reads,"observation":opening_observation},
            "deadline":{"tick":deadline.tick,"readback":deadline_reads,"observation":deadline_observation},
            "policy_decisions":decisions, "target_journal":deadline.journal, "snapshot":deadline,
        }),
        controls,
        effects,
    ))
}
