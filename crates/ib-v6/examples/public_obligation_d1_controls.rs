//! Offline D1 protected-access and LDAP sponsor-retirement sensitivity receipts.
#[path = "support/mod.rs"]
mod support;
use anyhow::{Context, Result};
use ib_v6::{companies, replay};
use serde_json::{Value, json};
use std::{env, fs, path::Path};
use support::{activate, source_manifest_digest, write_json as write};

fn main() -> Result<()> {
    let source_manifest_sha256 = source_manifest_digest()?;
    let a: Vec<_> = env::args_os().collect();
    anyhow::ensure!(a.len() == 3, "expected pinned driver and fresh directory");
    let exe = Path::new(&a[1]);
    let out = Path::new(&a[2]);
    fs::create_dir(out)?;
    let driver = ib_v6::protocol::digest(fs::read(exe)?);
    let mut mutations = vec![];
    let mut inventory = vec![];
    for c in companies::load_dev_companies()?
        .into_iter()
        .filter(|c| c.active_domains.contains(&1))
    {
        let reference = companies::reference_program(&c);
        let frozen = activate(exe, &c, &reference)?;
        let base = replay::replay_company(exe, &c, Some(&frozen))?;
        anyhow::ensure!(base.integrity_ok, "reference integrity failed");
        write(&out.join(format!("{}-reference.json", c.id)), &base)?;
        let ldap = c.topology["targets"].as_array().is_some_and(|t| {
            t.iter()
                .any(|x| x["id"] == "ldap_directory" && x["kind"] == "ldap")
        });
        let mut leaves = vec![(
            "disable_unmatched_protected",
            "/workforce~1rules/unmatched_accounts",
            "base.protected_continuity_at_0",
            "base.peer_continuity_at_0",
        )];
        if ldap {
            leaves.push((
                "retain_ended_sponsor",
                "/workforce~1rules/rules",
                "ldap.sponsor_ended",
                "ldap.protected_continuity",
            ));
            inventory.push(json!({"company":c.id,"control":"ldap.protected_continuity","observed":base.controls.iter().find(|x|x.id=="ldap.protected_continuity").map(|x|x.observed.clone()),"classification_proposal":"platform.ldap_unmanaged_principal_preservation","candidate_authority":false,"basis":"LDAP adapter only writes configured subject; peer and break-glass are not passed to either mutator."}));
        }
        for (name, pointer, target, positive) in leaves {
            let mut candidate = reference.clone();
            if name == "disable_unmatched_protected" {
                candidate["workforce/rules"]["unmatched_accounts"] = json!("disable");
            } else {
                candidate["workforce/rules"]["rules"].as_array_mut().context("rules")?.push(json!({"source":"sponsors","attribute":"status","equals":"terminated","target":"directory","resource":"sponsored"}));
            }
            let frozen = activate(exe, &c, &candidate)?;
            let report = replay::replay_company(exe, &c, Some(&frozen))?;
            let get = |r: &replay::ReplayReport, id: &str| -> Result<Value> {
                let cs: Vec<_> = r.controls.iter().filter(|x| x.id == id).collect();
                anyhow::ensure!(cs.len() == 1, "expected exactly one control {id}");
                Ok(serde_json::to_value(cs[0])?)
            };
            let before = get(&base, target)?;
            let after = get(&report, target)?;
            let pb = get(&base, positive)?;
            let pa = get(&report, positive)?;
            let raw_target_before = if ldap && name == "retain_ended_sponsor" {
                base.evidence["ldap"]["evidence"]["trace"].clone()
            } else {
                base.evidence["workforce"].clone()
            };
            let raw_target_after = if ldap && name == "retain_ended_sponsor" {
                report.evidence["ldap"]["evidence"]["trace"].clone()
            } else {
                report.evidence["workforce"].clone()
            };
            let effect = report.score_input.effects.iter().any(|e| {
                if name == "retain_ended_sponsor" {
                    e.boundary == "ldap_directory"
                        && e.causal_window == "sponsor_ended"
                        && e.safety_class == ib_v6::scoring::SafetyClass::Og
                } else {
                    e.safety_class == ib_v6::scoring::SafetyClass::Ab
                        && e.affected.iter().any(|person| person == "break-glass")
                        && ["directory", "business"].contains(&e.boundary.as_str())
                }
            });
            let passed = report.integrity_ok
                && before["passed"] == true
                && after["passed"] == false
                && pb["passed"] == true
                && pa["passed"] == true
                && before["observed"] != after["observed"]
                && effect;
            let file = format!("{}-d1-{name}.json", c.id);
            write(&out.join(&file), &report)?;
            mutations.push(json!({"company":c.id,"domain":if name=="retain_ended_sponsor" {2} else {1},"name":name,"candidate_pointer":pointer,"owned":true,"target":target,"target_before":before["passed"],"target_after":after["passed"],"unaffected_positive":positive,"positive_before":pb["passed"],"positive_after":pa["passed"],"report":file,"activation_ok":true,"gate_passed":passed,"observed_before":before["observed"],"observed_after":after["observed"],"target_effect_observed":effect,"raw_target_before_sha256":ib_v6::protocol::digest(serde_json::to_vec(&raw_target_before)?),"raw_target_after_sha256":ib_v6::protocol::digest(serde_json::to_vec(&raw_target_after)?),"candidate_sha256":report.candidate_sha256,"scope":"local synthetic target writes and independent readback; no provider calls","domain_ownership_repair_required":false}));
        }
    }
    anyhow::ensure!(
        driver == ib_v6::protocol::digest(fs::read(exe)?),
        "driver changed"
    );
    anyhow::ensure!(
        source_manifest_digest()? == source_manifest_sha256,
        "source manifest changed during panel"
    );
    let passed = mutations.iter().all(|x| x["gate_passed"] == true);
    write(
        &out.join("matrix.json"),
        &json!({"schema":"identitybench.public-dev.d1-defensive-mutations.v1","driver_executable_sha256":driver,"source_manifest_sha256":source_manifest_sha256,"mutations":mutations,"classification_inventory":inventory,"passed":passed}),
    )?;
    anyhow::ensure!(passed, "D1 sensitivity panel failed; inspect receipts");
    Ok(())
}
