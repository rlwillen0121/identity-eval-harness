//! Real isolated OpenLDAP LDAPv3 Dev fixture. Uses native slapd and OpenLDAP
//! clients over loopback; AD-shaped account flags and groups are a scoped
//! synthetic schema, not Windows AD, Kerberos, replication or ranked isolation.
mod client;
mod company;
mod lmdb_sem;
mod preview;
mod server;
pub use client::{LdapClient, LdapEntry, LdapMutation, LdapScope};
pub use company::run_company_directory;
pub use preview::{
    LDAP_LIFECYCLE_SAMPLE, LDAP_READ_SAMPLE, preview_company_directory, public_fixtures,
};
pub use server::{DirectoryConfig, LdapDirectory, LdapObservation, NativeLdapTools};
#[cfg(test)]
mod tests;

fn directory_config(company: &crate::companies::DevCompany) -> Option<DirectoryConfig> {
    DirectoryConfig::for_company(company)
}

/// A candidate may read only the declared people container or its exact, read-only
/// pre-restructure sibling. Every remaining credential and partition field must match.
fn candidate_read_base<'a>(
    config: &DirectoryConfig,
    target: &serde_json::Value,
    binding: &'a serde_json::Value,
) -> Option<&'a str> {
    let base = binding["base_dn"].as_str()?;
    (binding["system"] == format!("{}_ldap_directory", config.company)
        && binding["protocol"] == "ldap"
        && binding["group_dn"] == target["group_dn"]
        && binding["partition"] == target["partition"]
        && binding["credential_handle"] == target["write_handle"]
        && (base == config.base_dn()
            || (config.pre_restructure_marker && base == config.pre_restructure_base_dn())))
    .then_some(base)
}

fn terminate_declared_records(
    sources: &[crate::companies::PublicSource],
    roles: &crate::companies::ReplaySourceBindings,
    rows: &mut [crate::workforce::SourceRecord],
    tick: i64,
) {
    for (role, _) in std::iter::once((&roles.lifecycle, 5))
        .chain(roles.sponsorship.iter().map(|role| (role, 10)))
        .filter(|(_, boundary)| tick >= *boundary)
    {
        let Some(subject) = role.subject(sources) else {
            continue;
        };
        for row in rows.iter_mut().filter(|row| {
            row.source == role.system
                && row.effective_at <= tick
                && subject["namespace"] == row.namespace
                && subject["key"] == serde_json::json!(row.key)
        }) {
            row.attributes
                .insert("status".into(), crate::workforce::DEPARTED_STATUS.into());
            row.effective_at = tick;
            row.sequence = tick as u64 + 1;
        }
    }
}
