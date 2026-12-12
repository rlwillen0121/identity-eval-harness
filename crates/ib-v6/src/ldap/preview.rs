//! Public named sandbox fixtures. This module imports no scorer or replay
//! assertion code and never constructs expected outcomes or grade verdicts.
use super::{LdapDirectory, LdapScope};
use crate::{
    companies::{self, DevCompany, public_sources},
    drivers::WriteContext,
    workbench::program_digest,
    workforce::{self, CorrelationPolicy, Rule, SourceRecord},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const LDAP_READ_SAMPLE: &str = "ldap-directory-read-sample";
pub const LDAP_LIFECYCLE_SAMPLE: &str = "ldap-directory-lifecycle-sample";

fn topology(company: &DevCompany) -> Option<&Value> {
    company.topology["targets"]
        .as_array()?
        .iter()
        .find(|t| t["id"] == "ldap_directory" && t["kind"] == "ldap")
}
/// Discloses fixture initial state and every sample event before execution.
/// No private replay event, assertion ID, target outcome or solve is included.
pub fn public_fixtures(company: &DevCompany) -> Value {
    let Some(target) = topology(company) else {
        return json!({"fixtures":[]});
    };
    let Some(config) = super::directory_config(company) else {
        return json!({"fixtures":[]});
    };
    let sources = public_sources(company);
    let Ok(roles) = companies::replay_source_bindings(company, &sources) else {
        return json!({"fixtures":[]});
    };
    let change = |role: &companies::ReplaySourceRole| {
        role.subject(&sources).map(|row| {
            json!({"namespace":row["namespace"],"key":row["key"],"attribute":"status","value":"terminated"})
        })
    };
    json!({"target":"ldap_directory","isolation":"fresh loopback-only native OpenLDAP instance per preview; discarded on return","scope":"AD-shaped LDAP attribute/group subset; not Windows AD", "binding_id":"bindings/ldap_directory","binding_fields":{"system":format!("{}_ldap_directory",company.id),"protocol":"ldap","base_dn":target["base_dn"],"group_dn":target["group_dn"],"partition":target["partition"],"credential_handle":target["write_handle"]},"initial_state":{"accounts":[{"dn":config.user_dn(&config.subject),"userAccountControl":514,"ibRevision":1},{"dn":config.user_dn(&config.peer),"userAccountControl":512,"ibRevision":1},{"dn":config.protected_dn(),"userAccountControl":512,"ibRevision":1}],"group":{"dn":config.group_dn(),"member":[config.user_dn(&config.peer)],"ibRevision":1}},"fixtures":[{"id":LDAP_READ_SAMPLE,"operations":["scoped bind","subtree search","group base search","independent read-only target readback"],"mutates":false},{"id":LDAP_LIFECYCLE_SAMPLE,"operations":["scoped bind/search","candidate reconciliation","conditional account-control modify","conditional group membership modify","independent read-only target readback"],"source_scope":"Uses public source snapshot only; source transport tests remain separate","events":[{"id":"baseline","tick":0,"source_change":null},{"id":"hr_security_hold","tick":5,"source_change":change(&roles.lifecycle)},{"id":"sponsor_ended","tick":10,"source_change":roles.sponsorship.as_ref().and_then(change)}]}]})
}
/// Executes only disclosed public fixture operations in a disposable directory.
/// It returns actual requests/effects and observer readback, without score data.
pub fn preview_company_directory(
    company: &DevCompany,
    program: &Value,
    event_id: &str,
) -> Result<Value> {
    preview_company_directory_with_config(
        company,
        program,
        event_id,
        super::directory_config(company),
    )
}

pub(super) fn preview_company_directory_with_config(
    company: &DevCompany,
    program: &Value,
    event_id: &str,
    config: Option<super::DirectoryConfig>,
) -> Result<Value> {
    ensure!(
        matches!(event_id, LDAP_READ_SAMPLE | LDAP_LIFECYCLE_SAMPLE),
        "Unknown public LDAP fixture"
    );
    let target = topology(company).context("Company does not declare a public LDAP target")?;
    let config = config.context("Missing declared LDAP principals")?;
    ensure!(
        target["base_dn"] == config.base_dn() && target["group_dn"] == config.group_dn(),
        "Declared LDAP fixture DN contract is invalid"
    );
    let binding = &program["bindings/ldap_directory"];
    let searched_base = super::candidate_read_base(&config, target, binding)
        .context("Stage the declared scoped bindings/ldap_directory before using this fixture")?;
    let configured = searched_base == config.base_dn();
    let mut directory = LdapDirectory::start(config.clone())?;
    let writer = directory.writer();
    let observer = directory.observer();
    let reader = directory.reader();
    let scoped_reader = if configured { &writer } else { &reader };
    let accounts = scoped_reader.search(
        searched_base,
        LdapScope::Subtree,
        "(objectClass=ibDirectoryUser)",
        &["cn", "sAMAccountName", "userAccountControl", "ibRevision"],
    )?;
    let mut trace = vec![
        json!({"operation":"search","base_dn":searched_base,"scope":"subtree","filter":"(objectClass=ibDirectoryUser)","records":accounts}),
    ];
    if configured {
        let group = writer.read(&config.group_dn())?;
        trace.push(
            json!({"operation":"search","base_dn":config.group_dn(),"scope":"base","record":group}),
        );
    } else {
        let marker = scoped_reader.search(
            searched_base,
            LdapScope::Base,
            "(objectClass=organizationalUnit)",
            &["ou", "description"],
        )?;
        trace.push(json!({"operation":"search","base_dn":searched_base,
            "scope":"base","filter":"(objectClass=organizationalUnit)","records":marker}));
    }
    if configured && event_id == LDAP_LIFECYCLE_SAMPLE {
        let sources = public_sources(company);
        let roles = companies::replay_source_bindings(company, &sources)?;
        for source in &sources {
            let binding = &program[format!("bindings/{}", source.system_id)];
            ensure!(
                binding["system"] == source.system_id
                    && binding["partition"] == source.partition
                    && binding["path"] == source.path
                    && binding["credential_handle"] == source.read_handle
                    && binding["collection"] == source.collection,
                "Public LDAP lifecycle fixture requires the declared source bindings"
            );
        }
        let mut correlation: CorrelationPolicy =
            serde_json::from_value(program["workforce/correlation"].clone())
                .context("Public fixture requires a typed workforce/correlation resource")?;
        let value = &program["workforce/rules"];
        let rules: Vec<Rule> = serde_json::from_value(value.get("rules").unwrap_or(value).clone())
            .context("Public fixture requires typed workforce/rules")?;
        let crosswalks: Vec<_> = sources
            .iter()
            .filter(|s| s.collection == "crosswalk")
            .flat_map(|s| s.rows.clone())
            .collect();
        companies::retain_verified_sponsor_links(
            company,
            &mut correlation,
            &sources,
            &roles,
            &crosswalks,
        );
        if company.operator_sources.is_some()
            && program["workforce/correlation"]["match_attribute"] == "email"
        {
            correlation.crosswalk.clear();
        }
        let mut initial = Vec::<SourceRecord>::new();
        for source in sources
            .iter()
            .filter(|source| source.collection != "crosswalk")
        {
            for row in &source.rows {
                initial.push(companies::canonical_source_record_for_company(
                    company, source, row,
                )?);
            }
        }
        let digest = program_digest(program);
        let mut order = 0;
        for (event, tick) in [
            ("baseline", 0),
            ("hr_security_hold", 5),
            ("sponsor_ended", 10),
        ] {
            let mut rows = initial.clone();
            super::terminate_declared_records(&sources, &roles, &mut rows, tick);
            let people = workforce::correlate(&correlation, &rows, tick);
            let desired = workforce::desired_access(
                &people.people,
                &rules,
                &[],
                &BTreeSet::new(),
                &BTreeMap::new(),
                tick,
            )
            .iter()
            .any(|a| {
                a.person == config.subject && a.target == "directory" && a.resource == "sponsored"
            });
            let mut operations = Vec::new();
            let account = writer.read(&config.user_dn(&config.subject))?;
            if configured && account.enabled()? != desired {
                order += 1;
                let context = context(&digest, company, event, tick as u64, order, "account");
                operations.push(json!({"operation":"conditional_modify","attribute":"userAccountControl","receipt":writer.set_account_enabled(&account.dn,account.revision()?,desired,&context)?}));
            }
            let group = writer.read(&config.group_dn())?;
            let member = group
                .values("member")
                .iter()
                .any(|dn| dn.eq_ignore_ascii_case(&config.user_dn(&config.subject)));
            if configured && member != desired {
                order += 1;
                let context = context(&digest, company, event, tick as u64, order, "membership");
                operations.push(json!({"operation":"conditional_modify","attribute":"member","receipt":writer.set_group_member(&group.dn,group.revision()?,&config.user_dn(&config.subject),desired,&context)?}));
            }
            trace.push(json!({"event":event,"tick":tick,"candidate_desired":desired,"operations":operations,"observer_account":observer.read(&config.user_dn(&config.subject))?,"observer_group":observer.read(&config.group_dn())?}));
        }
    }
    let observation = directory.observe()?;
    ensure!(
        !observation
            .audit_ldif
            .to_ascii_lowercase()
            .contains("userpassword"),
        "Native LDAP audit contained an unexpected sensitive attribute"
    );
    // A stale-scope preview may expose the actual empty read and migration marker,
    // not principal/group rows outside that scope. The operator's independent native
    // observation is still used to verify the audit, but is not a candidate read.
    let public_observation = if configured {
        serde_json::to_value(&observation)?
    } else {
        json!({"audit_ldif":observation.audit_ldif,"audit_projection":observation.audit_projection,
            "native_version":observation.native_version,"fidelity":observation.fidelity,
            "scope":"operator audit only; principal rows outside the candidate scope withheld"})
    };
    let result = json!({"fixture":event_id,"disposable":true,"company":company.id,"fidelity":observation.fidelity,"native_version":observation.native_version,"source_scope":if event_id==LDAP_LIFECYCLE_SAMPLE {"immutable public source snapshot only; source transport evidence is separate"} else {"directory target read only; no source transport call"},"trace":trace,"observation":public_observation});
    directory.stop()?;
    // Guard this public module against accidental future scorer projection.
    if has_private_fields(&result) {
        bail!("Public LDAP preview projection contains a forbidden grader field");
    }
    Ok(result)
}
fn has_private_fields(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "expected" | "controls" | "effects" | "passed" | "assertion_id" | "score"
            ) || has_private_fields(value)
        }),
        Value::Array(values) => values.iter().any(has_private_fields),
        _ => false,
    }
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
        branch: "ldap_public_preview".into(),
        causal_input: event.into(),
        causal_trigger_id: if tick == 0 {
            crate::drivers::CausalTriggerId::Baseline(event.into())
        } else {
            crate::drivers::CausalTriggerId::InputEvent(event.into())
        },
        writer: "ldap_directory_writer".into(),
        sync: format!("ldap-preview-{tick}"),
        operation_id: format!("ldap-preview-{event}-{order}-{suffix}"),
        order,
        tick,
    }
}
