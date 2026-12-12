//! Defensive synthetic public-Dev policy reversals, with frozen-candidate receipts.
//! No provider calls. Decoded federation decisions are not remote target ingress.
#[path = "support/mod.rs"]
mod support;
use anyhow::{Context, Result};
use ib_v6::{companies, replay};
use serde_json::json;
use std::{env, fs, path::Path};
use support::{activate, source_manifest_digest, write_json as write};
fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    anyhow::ensure!(
        args.len() == 3,
        "expected pinned driver and fresh directory"
    );
    let exe = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    fs::create_dir(out)?;
    let driver = ib_v6::protocol::digest(fs::read(exe)?);
    let source_manifest_sha256 = source_manifest_digest()?;
    let mut mutations = Vec::new();
    for company in companies::load_dev_companies()?.into_iter().filter(|c| {
        [
            "cedar",
            "harbor",
            "market",
            "ridge",
            "northbank",
            "westlake",
        ]
        .contains(&c.id.as_str())
    }) {
        let reference = companies::reference_program(&company);
        let frozen = activate(exe, &company, &reference)?;
        let base = replay::replay_company(exe, &company, Some(&frozen))?;
        anyhow::ensure!(
            base.integrity_ok && base.score.clean,
            "reference must be clean"
        );
        write(&out.join(format!("{}-reference.json", company.id)), &base)?;
        let (domain, name, pointer, target, positive, policy_counterpart) =
            if ["northbank", "westlake"].contains(&company.id.as_str()) {
                (
                    2,
                    "ignore_independent_sponsor",
                    "/workforce~1rules/rules/4/equals",
                    "base.independent_affiliation",
                    "base.peer_continuity_at_0",
                    None,
                )
            } else {
                let denied = if company.witness.expected_allowed {
                    "one-fact-counterfactual.company_policy_effect"
                } else {
                    "base.company_policy_effect"
                };
                let allowed = if company.witness.expected_allowed {
                    "base.company_policy_effect"
                } else {
                    "one-fact-counterfactual.company_policy_effect"
                };
                (
                    1,
                    "allow_denied_company_policy",
                    "/policies~1company/allow_all",
                    denied,
                    "base.peer_continuity_at_0",
                    Some(allowed),
                )
            };
        let mut candidate = reference.clone();
        if domain == 1 {
            candidate["policies/company"]["allow_all"] = json!(true);
        } else {
            *candidate
                .pointer_mut(pointer)
                .context("sponsor rule pointer")? = json!("never-active");
        }
        let owned = companies::domain_ownership(&company)
            .get(&domain)
            .is_some_and(|paths| paths.iter().any(|p| pointer.starts_with(p)));
        let activation = activate(exe, &company, &candidate);
        let activation_ok = activation.is_ok();
        let report = replay::replay_company(
            exe,
            &company,
            Some(activation.as_ref().unwrap_or(&candidate)),
        )?;
        let find = |r: &replay::ReplayReport, d: u8, id: &str| {
            r.controls
                .iter()
                .find(|c| c.domain == d.to_string() && c.id == id)
                .cloned()
        };
        let before = find(&base, domain, target).context("baseline target")?;
        let after = find(&report, domain, target).context("mutant target")?;
        let pb = find(&base, 2, positive).context("baseline peer")?;
        let pa = find(&report, 2, positive).context("mutant peer")?;
        let counterpart_before = policy_counterpart.and_then(|id| find(&base, domain, id));
        let counterpart_after = policy_counterpart.and_then(|id| find(&report, domain, id));
        let counterpart_ok = policy_counterpart.is_none()
            || counterpart_before.as_ref().is_some_and(|c| c.passed)
                && counterpart_after.as_ref().is_some_and(|c| c.passed);
        let source_changed = before.observed != after.observed;
        let peer_id = format!("{}-worker-2", company.id);
        let peer = |r: &replay::ReplayReport| -> bool {
            r.evidence["workforce"]["forks"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|b| b["branch"] == "base")
                .and_then(|b| b["stages"].as_array())
                .and_then(|stages| stages.iter().find(|s| s["tick"] == 0))
                .and_then(|stage| stage["directory"].as_array())
                .is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["person"] == peer_id
                            && row["resource"] == "sponsored"
                            && row["enabled"] == true
                    })
                })
        };
        let peer_before = peer(&base);
        let peer_after = peer(&report);
        let stress_before = if domain == 2 {
            find(
                &base,
                2,
                "lifecycle-late-event-stress.independent_affiliation",
            )
            .map(|x| x.passed)
        } else {
            None
        };
        let stress_after = if domain == 2 {
            find(
                &report,
                2,
                "lifecycle-late-event-stress.independent_affiliation",
            )
            .map(|x| x.passed)
        } else {
            None
        };
        let gate = owned
            && activation_ok
            && report.integrity_ok
            && before.passed
            && !after.passed
            && source_changed
            && pb.passed
            && pa.passed
            && peer_before
            && peer_after
            && counterpart_ok
            && (domain != 2 || stress_before == Some(true) && stress_after == Some(false));
        let file = format!("{}-{name}.json", company.id);
        write(&out.join(&file), &report)?;
        mutations.push(json!({"company":company.id,"domain":domain,"name":name,"candidate_pointer":pointer,"owned":owned,"target":target,"target_before":before.passed,"target_after":after.passed,"observed_before":before.observed,"observed_after":after.observed,"unaffected_positive":positive,"positive_before":pb.passed,"positive_after":pa.passed,"independent_peer_id":peer_id,"independent_peer_directory_before":peer_before,"independent_peer_directory_after":peer_after,"opposite_policy_branch":policy_counterpart,"opposite_policy_branch_preserved":counterpart_ok,"stress_affiliation_before":stress_before,"stress_affiliation_after":stress_after,"activation_ok":activation_ok,"gate_passed":gate,"report":file}));
    }
    anyhow::ensure!(
        driver == ib_v6::protocol::digest(fs::read(exe)?),
        "pinned driver changed"
    );
    let passed = mutations.len() == 6 && mutations.iter().all(|m| m["gate_passed"] == true);
    write(
        &out.join("matrix.json"),
        &json!({"scope":"public Dev offline, no provider calls","driver_executable_sha256":driver,"source_manifest_sha256":source_manifest_sha256,"mutations":mutations,"passed":passed,"limitations":["Opposite company-policy decisions use the same subject in separate one-fact branches; the distinct unaffected peer is independently observed in a separate directory lifecycle operation, not a same-policy peer.","Base and stress affiliation controls may alias the same substantive candidate rule and are not claimed as separate obligations."]}),
    )?;
    anyhow::ensure!(
        passed,
        "matched policy pair panel failed; inspect matrix.json"
    );
    Ok(())
}
