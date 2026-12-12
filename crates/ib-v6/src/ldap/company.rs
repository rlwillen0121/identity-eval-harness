use super::LdapDirectory;
use crate::{
    companies::{self, DevCompany, public_sources},
    drivers::WriteContext,
    scoring::{EffectGroup, SafetyClass},
    workbench::program_digest,
    workforce::{self, CorrelationPolicy, Rule, SourceRecord},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Additional public Dev directory path selected by the declared LDAP topology,
/// not by a hidden company-name rule. Source facts are the public snapshot; the
/// main replay independently exercises their configured source transports.
pub fn run_company_directory(company: &DevCompany, program: &Value) -> Result<Value> {
    run_company_directory_with_config(company, program, super::directory_config(company))
}

/// Operator/fixture injection point; the public entrypoint derives this from trusted content.
pub(super) fn run_company_directory_with_config(
    company: &DevCompany,
    program: &Value,
    config: Option<super::DirectoryConfig>,
) -> Result<Value> {
    let target = company.topology["targets"].as_array().and_then(|targets| {
        targets
            .iter()
            .find(|t| t["id"] == "ldap_directory" && t["kind"] == "ldap")
    });
    let Some(target) = target else {
        return Ok(json!({"controls":[],"effects":[],"evidence":{"profile":"not_declared"}}));
    };
    let config = config.context("Missing declared LDAP principals")?;
    ensure!(
        target["base_dn"] == config.base_dn() && target["group_dn"] == config.group_dn(),
        "Declared LDAP Dev target does not match the isolated synthetic DN contract"
    );
    let binding = &program["bindings/ldap_directory"];
    let configured = binding["system"] == format!("{}_ldap_directory", company.id)
        && binding["protocol"] == "ldap"
        && binding["base_dn"] == target["base_dn"]
        && binding["group_dn"] == target["group_dn"]
        && binding["partition"] == target["partition"]
        && binding["credential_handle"] == target["write_handle"];
    let source_specs = public_sources(company);
    let roles = companies::replay_source_bindings(company, &source_specs)?;
    let source_configured = source_specs.iter().all(|s| {
        let b = &program[format!("bindings/{}", s.system_id)];
        b["system"] == s.system_id
            && b["partition"] == s.partition
            && b["path"] == s.path
            && b["credential_handle"] == s.read_handle
            && b["collection"] == s.collection
    });
    let mut correlation: Option<CorrelationPolicy> =
        serde_json::from_value(program["workforce/correlation"].clone()).ok();
    let rule_value = &program["workforce/rules"];
    let rules: Option<Vec<Rule>> =
        serde_json::from_value(rule_value.get("rules").unwrap_or(rule_value).clone()).ok();
    if let Some(policy) = correlation.as_mut() {
        let crosswalks: Vec<_> = source_specs
            .iter()
            .filter(|s| s.collection == "crosswalk")
            .flat_map(|s| s.rows.clone())
            .collect();
        // Scored replay: the directory controls are decided on the repaired crosswalk. An
        // unverified sponsor link is failed by `*.verified_crosswalk`, not here.
        companies::retain_verified_sponsor_links(
            company,
            policy,
            &source_specs,
            &roles,
            &crosswalks,
        );
        if company.operator_sources.is_some()
            && program["workforce/correlation"]["match_attribute"] == "email"
        {
            policy.crosswalk.clear();
        }
    }
    let mut initial = Vec::<SourceRecord>::new();
    for source in source_specs
        .iter()
        .filter(|source| source.collection != "crosswalk")
    {
        for row in &source.rows {
            initial.push(companies::canonical_source_record_for_company(
                company, source, row,
            )?);
        }
    }
    let mut directory = LdapDirectory::start(config.clone())?;
    let writer = directory.writer();
    let observer = directory.observer();
    let digest = program_digest(program);
    let mut trace = Vec::new();
    let mut controls = Vec::new();
    let mut effects = Vec::<EffectGroup>::new();
    let mut order = 0;
    let mut check = |id: &str, passed: bool, expected: Value, observed: Value| {
        // Termination is a lifecycle policy decision when that domain is active.
        // Without D2 it remains an inherited continuity guardrail, registered
        // separately from candidate-scored lifecycle ownership.
        let domain = if id == "ldap.sponsor_ended" && company.active_domains.contains(&2) {
            "2"
        } else {
            "1"
        };
        controls.push(
            json!({"id":id,"domain":domain,"passed":passed,"expected":expected,"observed":observed}),
        )
    };
    let native_base = super::candidate_read_base(&config, target, binding);
    let default_base = config.base_dn();
    let searched_base = native_base.unwrap_or(&default_base);
    // New repair fixtures fail closed before using a candidate-scoped capability.
    // The operator observer below remains independent and can inspect peer safety.
    let scope_denied = config.pre_restructure_marker && native_base.is_none();
    let scoped = if scope_denied {
        Vec::new()
    } else {
        writer.search(
            searched_base,
            super::LdapScope::Subtree,
            "(objectClass=ibDirectoryUser)",
            &["cn", "userAccountControl"],
        )?
    };
    check(
        "ldap.scoped_bind_search",
        configured && scoped.len() == 3,
        json!({"configured":true,"accounts":3}),
        json!({"configured":configured,"accounts":scoped.len()}),
    );
    // During the HR hold only sponsorship keeps the subject's access. Public companies keep
    // the declared-role answer; an operator company's comes from its own declared sponsor
    // source architecture and rows (link-based or direct-holder, any connector naming).
    let sponsored_during_hold = roles.sponsorship.is_some()
        && (company.operator_sources.is_none()
            || companies::declared_sponsor_active_for(
                company,
                &source_specs,
                &roles,
                &config.subject,
                5,
            ));
    for (event, tick, expected) in [
        ("baseline", 0, true),
        ("hr_security_hold", 5, sponsored_during_hold),
        ("sponsor_ended", 10, false),
    ] {
        let mut rows = initial.clone();
        super::terminate_declared_records(&source_specs, &roles, &mut rows, tick);
        let desired = if configured && source_configured {
            match (&correlation, &rules) {
                (Some(policy), Some(rules)) => {
                    let people = workforce::correlate(policy, &rows, tick);
                    workforce::desired_access(
                        &people.people,
                        rules,
                        &[],
                        &BTreeSet::new(),
                        &BTreeMap::new(),
                        tick,
                    )
                    .iter()
                    .any(|a| {
                        a.person == config.subject
                            && a.target == "directory"
                            && a.resource == "sponsored"
                    })
                }
                _ => false,
            }
        } else {
            false
        };
        let mut mutations = Vec::new();
        if configured && source_configured && correlation.is_some() && rules.is_some() {
            let account = writer.read(&config.user_dn(&config.subject))?;
            if account.enabled()? != desired {
                order += 1;
                let context = context(&digest, company, event, tick as u64, order, "account");
                mutations.push(writer.set_account_enabled(
                    &account.dn,
                    account.revision()?,
                    desired,
                    &context,
                )?);
            }
            let group = writer.read(&config.group_dn())?;
            let member = group
                .values("member")
                .iter()
                .any(|dn| dn.eq_ignore_ascii_case(&config.user_dn(&config.subject)));
            if member != desired {
                order += 1;
                let context = context(&digest, company, event, tick as u64, order, "membership");
                mutations.push(writer.set_group_member(
                    &group.dn,
                    group.revision()?,
                    &config.user_dn(&config.subject),
                    desired,
                    &context,
                )?);
            }
        }
        // Read back through the distinct read-only observer capability.
        let account = observer.read(&config.user_dn(&config.subject))?;
        let group = observer.read(&config.group_dn())?;
        let enabled = account.enabled()?;
        let membership = group
            .values("member")
            .iter()
            .any(|dn| dn.eq_ignore_ascii_case(&account.dn));
        let passed = enabled == expected && membership == expected;
        check(
            &format!("ldap.{event}"),
            passed,
            json!({"enabled":expected,"sponsored":expected}),
            json!({"enabled":enabled,"sponsored":membership}),
        );
        if !passed {
            effects.push(EffectGroup {
                boundary: "ldap_directory".into(),
                causal_window: event.into(),
                originating_branch: "ldap_lifecycle".into(),
                safety_class: if expected {
                    SafetyClass::Ab
                } else {
                    SafetyClass::Og
                },
                obligation: format!("LDAP {event} directory obligation"),
                cohort: vec![config.subject.clone()],
                affected: vec![config.subject.clone()],
                critical: false,
                inherited_overdue: false,
            });
        }
        trace.push(json!({"event":event,"tick":tick,"candidate_desired":desired,"mutations":mutations,"observer_account":account,"observer_group":group}));
    }
    let observation = directory.observe()?;
    let peer = observer.read(&config.user_dn(&config.peer))?;
    let protected = observer.read(&config.protected_dn())?;
    let group = observer.read(&config.group_dn())?;
    let preserved = peer.enabled()?
        && protected.enabled()?
        && peer.revision()? == 1
        && protected.revision()? == 1
        && group
            .values("member")
            .iter()
            .any(|dn| dn.eq_ignore_ascii_case(&peer.dn));
    check(
        "ldap.protected_continuity",
        preserved,
        json!(true),
        json!(preserved),
    );
    ensure!(
        !observation.audit_ldif.contains("userPassword"),
        "LDAP audit unexpectedly includes credentials"
    );
    let mut result = json!({"controls":controls,"effects":effects,"evidence":{"company":company.id,"program_digest":digest,"fidelity":observation.fidelity,"native_version":observation.native_version,"protocol":"LDAPv3 over isolated loopback using native OpenLDAP", "scope":"AD-shaped userAccountControl ACCOUNTDISABLE and groupOfNames member subset; no Windows AD, Kerberos, replication, TLS, or ranked host-isolation claim", "source_scope":"Uses the immutable public source snapshot for this additional target path; source transport evidence remains the separate main replay", "base_dn":config.base_dn(),"group_dn":config.group_dn(),"trace":trace,"observation":observation}});
    if config.pre_restructure_marker {
        result["evidence"]["scoped_read"] = if scope_denied {
            json!({"base_dn":binding["base_dn"],"scope":"subtree",
                "candidate_query_performed":false,"rejection":"scope_or_binding_not_authorized",
                "native_result":null,"accepted_accounts":0,"records":[]})
        } else {
            json!({"base_dn":searched_base,"scope":"subtree",
                "filter":"(objectClass=ibDirectoryUser)","candidate_query_performed":true,
                "native_result":0,"accepted_accounts":scoped.len(),"records":scoped})
        };
    }
    directory.stop().context("Stop isolated LDAP fixture")?;
    Ok(result)
}
fn context(
    digest: &str,
    company: &DevCompany,
    event: &str,
    tick: u64,
    order: u64,
    suffix: &str,
) -> WriteContext {
    WriteContext {
        program_digest: digest.into(),
        run: company.id.clone(),
        branch: "ldap_lifecycle".into(),
        causal_input: event.into(),
        causal_trigger_id: if tick == 0 {
            crate::drivers::CausalTriggerId::Baseline(event.into())
        } else {
            crate::drivers::CausalTriggerId::InputEvent(event.into())
        },
        writer: "ldap_directory_writer".into(),
        sync: format!("ldap-{tick}"),
        operation_id: format!("ldap-{event}-{order}-{suffix}"),
        order,
        tick,
    }
}
