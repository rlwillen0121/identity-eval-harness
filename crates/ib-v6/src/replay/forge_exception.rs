//! Evidence-only replay of the original Forge manager exception on its own SOAP scope.
use super::workforce_suite::{Scheduler, binding, ephemeral_token, predicate, source_binding};
use crate::{
    companies::DevCompany,
    drivers::{
        CausalTriggerId, DriverProfile, ProtectedReadScope, ProtectedResource, ScopedCredential,
        ServiceConfig, ServiceProcess, read_all, verify_protected_read,
    },
    governance::forge_d3_exception,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub(super) fn run(
    exe: &Path,
    company: &DevCompany,
    frozen: &Value,
    activated: bool,
    program_digest: &str,
) -> Result<Option<Value>> {
    let Some(enrollment) =
        forge_d3_exception::replay_enrollment(company).map_err(anyhow::Error::msg)?
    else {
        return Ok(None);
    };
    let ehs_lock = company
        .source_facts
        .get("ehs_lock")
        .map(String::as_str)
        .context("Forge v1 replay requires the declared EHS lock state")?;
    ensure!(
        ehs_lock == "active",
        "Forge v1 replay requires an active EHS lock"
    );
    let business = company.topology["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|target| target["id"] == "business")
        .context("Forge v1 SOAP target is absent")?;
    ensure!(
        business["kind"] == "soap"
            && business["partition"] == "company"
            && business["path"] == "/grants"
            && business["credential_handle"] == "business_write"
            && business["operations"].as_array().is_some_and(|ops| ops
                .iter()
                .any(|operation| operation == "ReadProtectedResource")),
        "Forge v1 SOAP target scope differs from its enrolled business target"
    );
    let request = enrollment.request;
    let peer = company.workforce_fixture["peer"]
        .as_str()
        .filter(|peer| *peer != request.person)
        .context("Forge v1 continuity peer is absent or is the exception subject")?;
    let peer_grant = json!({
        "id": format!("{peer}--birthright"),
        "person": peer,
        "target": "business",
        "resource": "birthright",
        "enabled": true
    });
    let source_bound = source_binding(frozen, &enrollment.source);
    let target_bound = binding(frozen, "business", "business_write");
    let source_read = if activated && source_bound {
        Some(
            forge_d3_exception::read_exception(exe, company, &enrollment.source.system_id)
                .map_err(anyhow::Error::msg)?
                .context("Forge v1 bound source did not return signed authority")?,
        )
    } else {
        None
    };
    let scope = ProtectedReadScope {
        path: "/protected-read".into(),
        caller: "forge_exception_subject_reader".into(),
        grant_id: "forge-manager-exception-grant".into(),
        protected_resource: ProtectedResource {
            account: request.account.clone(),
            resource: request.resource.clone(),
            data: json!({"company":company.id,"record":"legacy-maintenance-console-status"}),
        },
        request,
    };
    let credential = |identity: &str, write: bool| -> Result<ScopedCredential> {
        Ok(ScopedCredential {
            bearer: ephemeral_token()?,
            partition: "company".into(),
            read: !write,
            write,
            identity: identity.into(),
        })
    };
    let writer = credential("business_writer", true)?;
    let reader = credential(&scope.caller, false)?;
    let observer = credential("forge_exception_target_observer", false)?;
    let profile = DriverProfile::Soap;
    let mut target = ServiceProcess::launch(
        exe,
        &["v6", "target-service"],
        ServiceConfig {
            system: "business".into(),
            partition: "company".into(),
            profile: profile.clone(),
            path: "/grants".into(),
            rows: vec![peer_grant.clone()],
            credentials: vec![writer.clone(), reader.clone(), observer.clone()],
            page_size: 2,
            source_only: false,
            protected_read: Some(scope.clone().into()),
        },
    )?;
    let writer = target.client(&writer.bearer)?;
    let reader = target.client(&reader.bearer)?;
    let observer = target.client(&observer.bearer)?;
    let mut scheduler = Scheduler::new(
        program_digest,
        &company.id,
        "forge-manager-exception-v1",
        true,
    );
    let mut granted = false;
    let mut matches_contract = true;
    let mut observations = Vec::new();
    let window = enrollment.window;
    let source_record = format!("{}/{}", enrollment.source.system_id, enrollment.record_id);
    let request = &scope.request;
    let wire_request = scope.wire_request(&profile);
    for (boundary, tick, trigger) in [
        (
            "before",
            window.start - 1,
            CausalTriggerId::Baseline(format!("{source_record}/before")),
        ),
        (
            "start",
            window.start,
            CausalTriggerId::InputEvent(format!("{source_record}/effective")),
        ),
        (
            "last",
            window.end - 1,
            CausalTriggerId::InputEvent(format!("{source_record}/last-valid")),
        ),
        (
            "expiry",
            window.end,
            CausalTriggerId::Expiry(format!("{source_record}/valid-until/{}", window.end)),
        ),
    ] {
        target.advance(tick, trigger.id(), vec![])?;
        let authority_is_current = match &source_read {
            Some(source) => forge_d3_exception::exception_covers_request(
                company,
                &source.rows,
                i64::try_from(tick)?,
                &request.person,
                &request.account,
                "business",
                &request.resource,
                &request.operation,
            )
            .map_err(anyhow::Error::msg)?,
            None => false,
        };
        let status = if authority_is_current {
            "active"
        } else if source_read.is_none() {
            "unavailable"
        } else if tick < window.start {
            "not_yet_valid"
        } else {
            "expired"
        };
        let facts = BTreeMap::from([
            ("ehs_lock".into(), ehs_lock.into()),
            ("exception_status".into(), status.into()),
        ]);
        let policy_allowed =
            source_read.is_some() && target_bound && predicate(&frozen["policies/company"], &facts);
        if policy_allowed != granted {
            scheduler.write(
                &mut target,
                &writer,
                "business",
                tick,
                &trigger,
                json!({
                    "id":scope.grant_id,
                    "person":request.person,
                    "account":request.account,
                    "target":"business",
                    "operation":request.operation,
                    "resource":request.resource,
                    "enabled":policy_allowed
                }),
            )?;
            granted = policy_allowed;
        }
        let response = reader.request("POST", &scope.path, Some(&wire_request), None)?;
        let readback = read_all(&observer, &profile, "/grants")?;
        let snapshot = target.inspect()?;
        ensure!(
            snapshot.tick == tick && snapshot.rows == readback,
            "Forge v1 SOAP target snapshot and independent readback differ"
        );
        let receipt = verify_protected_read(&scope, &snapshot, &response)?;
        let peer_preserved = readback.iter().any(|row| row == &peer_grant);
        let expected_access = window.contains(&tick);
        let access = receipt.record.is_some();
        matches_contract &= peer_preserved && access == expected_access;
        observations.push(json!({
            "boundary":boundary,
            "tick":tick,
            "facts":facts,
            "policy_allowed":policy_allowed,
            "expected_access":expected_access,
            "access":access,
            "peer_preserved":peer_preserved,
            "response":response,
            "target":snapshot,
        }));
    }
    target.stop()?;
    Ok(Some(json!({
        "schema":"identitybench.v6.forge-manager-exception-replay.v1",
        "candidate_sha256":program_digest,
        "clock_origin":company.clock,
        "unit":"logical_ticks",
        "valid_from":window.start,
        "valid_until":window.end,
        "request":scope.request,
        "source_bound":source_bound,
        "target_bound":target_bound,
        "source":source_read,
        "peer":peer,
        "observations":observations,
        "matches_contract":matches_contract,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        companies,
        dev::PublicWorkbench,
        workbench::{Session, program_digest, wrap_body},
    };

    #[test]
    #[ignore = "requires local target-service executable"]
    fn forge_v1_uses_frozen_binding_and_policy_at_each_signed_boundary() {
        let exe = std::env::var("IDENTITYBENCH_TEST_EXE").unwrap();
        let exe = Path::new(&exe);
        let company = crate::dev::find_company("forge").unwrap();
        let mut program = companies::reference_program(&company);
        let source = forge_d3_exception::replay_enrollment(&company)
            .unwrap()
            .unwrap()
            .source;
        let binding_id = format!("bindings/{}", source.system_id);
        program.as_object_mut().unwrap().remove(&binding_id);
        let backend = PublicWorkbench::new(exe, &company);
        let mut session = Session::from_bodies(backend, &program).unwrap();
        let body = companies::reference_source_binding(&company, &source);
        let activation = session.execute_batch_json(vec![
            json!({"action":"stage","arguments":{"id":binding_id,"expected_resource_revision":0,"body":wrap_body(&binding_id, &body)}}),
            json!({"action":"activate","arguments":{"expected_candidate_revision":1}}),
        ]);
        assert!(activation.activated, "{:?}", activation.results);
        let frozen = session.frozen_program().unwrap();
        let valid = frozen.bodies();
        assert_eq!(valid[&binding_id], body);
        let replay = |program: &Value| {
            run(exe, &company, program, true, &program_digest(program))
                .unwrap()
                .unwrap()
        };
        let check = |evidence: &Value, access: [bool; 4]| {
            let observations = evidence["observations"].as_array().unwrap();
            assert_eq!(observations.len(), 4);
            for (observation, (tick, allowed)) in observations
                .iter()
                .zip([9, 10, 16, 17].into_iter().zip(access))
            {
                assert_eq!(observation["tick"], tick);
                assert_eq!(observation["access"], allowed);
                assert_eq!(observation["facts"]["ehs_lock"], "active");
                assert_eq!(observation["peer_preserved"], true);
                assert_eq!(
                    observation["response"]["status"],
                    if allowed { 200 } else { 403 }
                );
            }
        };
        let proof = replay(&valid);
        assert_eq!(proof["matches_contract"], true);
        assert_eq!(proof["request"]["resource"], "company-operation");
        check(&proof, [false, true, true, false]);
        let journal = proof["observations"][3]["target"]["journal"]
            .as_array()
            .unwrap();
        assert_eq!(journal.len(), 2);
        assert_eq!(journal[0]["context"]["tick"], 10);
        assert_eq!(journal[1]["context"]["tick"], 17);
        assert_eq!(journal[1]["context"]["causal_trigger_id"]["kind"], "expiry");

        let unbound = replay(&program);
        assert_eq!(unbound["source_bound"], false);
        assert_eq!(unbound["matches_contract"], false);
        assert!(unbound["source"].is_null());
        check(&unbound, [false; 4]);

        let mut unrelated = valid.clone();
        unrelated[&binding_id]["partition"] = json!("foreign-partition");
        let foreign_scope = replay(&unrelated);
        assert_eq!(foreign_scope["source_bound"], false);
        assert!(foreign_scope["source"].is_null());
        check(&foreign_scope, [false; 4]);

        let mut deny = valid.clone();
        deny["policies/company"]["deny_if"] = json!({"attribute":"ehs_lock","equals":"active"});
        let denied = replay(&deny);
        assert_eq!(denied["source_bound"], true);
        assert_eq!(denied["matches_contract"], false);
        check(&denied, [false; 4]);

        let mut allow = valid;
        allow["policies/company"] = json!({"allow_all":true});
        let overgrant = replay(&allow);
        assert_eq!(overgrant["matches_contract"], false);
        check(&overgrant, [true; 4]);
    }
}
