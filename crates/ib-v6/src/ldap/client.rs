use super::server::NativeLdapTools;
use crate::drivers::WriteContext;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LdapScope {
    Base,
    OneLevel,
    Subtree,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LdapEntry {
    pub dn: String,
    pub attributes: BTreeMap<String, Vec<String>>,
}
impl LdapEntry {
    pub fn value(&self, name: &str) -> Option<&str> {
        self.attributes
            .get(&name.to_ascii_lowercase())
            .and_then(|v| v.first())
            .map(String::as_str)
    }
    pub fn values(&self, name: &str) -> &[String] {
        self.attributes
            .get(&name.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    pub fn revision(&self) -> Result<u64> {
        self.value("ibRevision")
            .context("LDAP entry revision unavailable")?
            .parse()
            .context("LDAP entry revision invalid")
    }
    pub fn enabled(&self) -> Result<bool> {
        let flags: u32 = self
            .value("userAccountControl")
            .context("LDAP account flags unavailable")?
            .parse()?;
        Ok(flags & 2 == 0)
    }
}
#[derive(Clone)]
pub struct LdapClient {
    pub(super) origin: String,
    pub(super) bind_dn: String,
    pub(super) secret: PathBuf,
    pub(super) tools: NativeLdapTools,
    /// Set when the directory lives with the target role; no native tool runs here.
    #[cfg(unix)]
    pub(super) remote: Option<(crate::drivers::transport::LdapRoute, String)>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LdapMutation {
    pub dn: String,
    pub expected_revision: u64,
    pub revision: u64,
    pub operation_id: String,
    pub repeated: bool,
    pub target_readback: LdapEntry,
}
impl LdapClient {
    fn command(&self, tool: &std::path::Path) -> Command {
        let mut command = Command::new(tool);
        command
            .env_clear()
            .env("LDAPNOINIT", "1")
            .args(["-x", "-P", "3", "-H"])
            .arg(&self.origin)
            .arg("-D")
            .arg(&self.bind_dn)
            .arg("-y")
            .arg(&self.secret)
            .args(["-o", "nettimeout=3"]);
        command
    }
    /// Runs an authenticated LDAPv3 SearchRequest over the actual loopback listener.
    pub fn search(
        &self,
        base_dn: &str,
        scope: LdapScope,
        filter: &str,
        attributes: &[&str],
    ) -> Result<Vec<LdapEntry>> {
        ensure!(
            base_dn.len() <= 512
                && !base_dn.chars().any(char::is_control)
                && filter.len() <= 4096
                && !filter.contains('\0'),
            "Invalid bounded LDAP search arguments"
        );
        ensure!(
            attributes.iter().all(|s| !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'*' || c == b'+')),
            "Invalid LDAP attribute projection"
        );
        #[cfg(unix)]
        if let Some((route, role)) = &self.remote {
            return Ok(route.search(role, base_dn, scope, filter, attributes)?);
        }
        let scope = match scope {
            LdapScope::Base => "base",
            LdapScope::OneLevel => "one",
            LdapScope::Subtree => "sub",
        };
        let output = self
            .command(&self.tools.ldapsearch)
            .args(["-LLL", "-o", "ldif-wrap=no", "-l", "5", "-z", "128", "-b"])
            .arg(base_dn)
            .arg("-s")
            .arg(scope)
            .arg(filter)
            .args(attributes)
            .output()?;
        ensure!(
            output.stdout.len() <= 1_048_576,
            "LDAP search exceeded fixture readback limit"
        );
        ensure!(
            output.status.success(),
            "LDAPv3 bind/search rejected with native result {}",
            output.status.code().unwrap_or(-1)
        );
        parse_ldif(&String::from_utf8(output.stdout)?)
    }
    pub fn read(&self, dn: &str) -> Result<LdapEntry> {
        let mut result = self.search(
            dn,
            LdapScope::Base,
            "(objectClass=*)",
            &[
                "cn",
                "userAccountControl",
                "member",
                "ibRevision",
                "ibOperationId",
                "ibProgramDigest",
                "ibLogicalTime",
            ],
        )?;
        ensure!(
            result.len() == 1,
            "LDAP entry is absent or outside the bind scope"
        );
        Ok(result.remove(0))
    }
    /// Preserve every account-control bit except ACCOUNTDISABLE (0x2).
    pub fn set_account_enabled(
        &self,
        dn: &str,
        expected_revision: u64,
        enabled: bool,
        context: &WriteContext,
    ) -> Result<LdapMutation> {
        #[cfg(unix)]
        if let Some((route, role)) = &self.remote {
            return Ok(route.set_account_enabled(role, dn, expected_revision, enabled, context)?);
        }
        let before = self.read(dn)?;
        let flags: u32 = before
            .value("userAccountControl")
            .context("Not an LDAP account")?
            .parse()?;
        let desired = if enabled { flags & !2 } else { flags | 2 };
        if before.value("ibOperationId") == Some(context.operation_id.as_str()) {
            ensure!(
                before.enabled()? == enabled,
                "Idempotency key reused for a different LDAP effect"
            );
            return Ok(LdapMutation {
                dn: dn.into(),
                expected_revision,
                revision: before.revision()?,
                operation_id: context.operation_id.clone(),
                repeated: true,
                target_readback: before,
            });
        }
        self.modify(
            dn,
            expected_revision,
            &[("replace", "userAccountControl", desired.to_string())],
            context,
        )?;
        let after = self.read(dn)?;
        ensure!(
            after.enabled()? == enabled,
            "LDAP account target readback disagrees"
        );
        self.receipt(dn, expected_revision, context, after)
    }
    /// Adds/deletes just the specified DN; unrelated membership values are untouched.
    pub fn set_group_member(
        &self,
        group_dn: &str,
        expected_revision: u64,
        member_dn: &str,
        present: bool,
        context: &WriteContext,
    ) -> Result<LdapMutation> {
        ensure!(
            !member_dn.is_empty()
                && member_dn.len() <= 512
                && !member_dn.chars().any(char::is_control),
            "Invalid LDAP member DN"
        );
        #[cfg(unix)]
        if let Some((route, role)) = &self.remote {
            return Ok(route.set_group_member(
                role,
                group_dn,
                expected_revision,
                member_dn,
                present,
                context,
            )?);
        }
        let before = self.read(group_dn)?;
        if before.value("ibOperationId") == Some(context.operation_id.as_str()) {
            ensure!(
                before
                    .values("member")
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(member_dn))
                    == present,
                "Idempotency key reused for a different LDAP membership effect"
            );
            return Ok(LdapMutation {
                dn: group_dn.into(),
                expected_revision,
                revision: before.revision()?,
                operation_id: context.operation_id.clone(),
                repeated: true,
                target_readback: before,
            });
        }
        let exists = before
            .values("member")
            .iter()
            .any(|m| m.eq_ignore_ascii_case(member_dn));
        ensure!(
            exists != present,
            "LDAP membership is already in requested state; no mutation needed"
        );
        self.modify(
            group_dn,
            expected_revision,
            &[(
                if present { "add" } else { "delete" },
                "member",
                member_dn.into(),
            )],
            context,
        )?;
        let after = self.read(group_dn)?;
        ensure!(
            after
                .values("member")
                .iter()
                .any(|m| m.eq_ignore_ascii_case(member_dn))
                == present,
            "LDAP group target readback disagrees"
        );
        self.receipt(group_dn, expected_revision, context, after)
    }
    fn receipt(
        &self,
        dn: &str,
        expected: u64,
        context: &WriteContext,
        after: LdapEntry,
    ) -> Result<LdapMutation> {
        ensure!(
            after.revision()? == expected + 1
                && after.value("ibOperationId") == Some(context.operation_id.as_str()),
            "LDAP revision or operation readback mismatch"
        );
        Ok(LdapMutation {
            dn: dn.into(),
            expected_revision: expected,
            revision: expected + 1,
            operation_id: context.operation_id.clone(),
            repeated: false,
            target_readback: after,
        })
    }
    fn modify(
        &self,
        dn: &str,
        expected: u64,
        changes: &[(&str, &str, String)],
        context: &WriteContext,
    ) -> Result<()> {
        let next = expected.checked_add(1).context("LDAP revision overflow")?;
        ensure!(
            context.operation_id.len() <= 192
                && !context.operation_id.is_empty()
                && context.program_digest.len() <= 128,
            "Invalid bounded LDAP mutation context"
        );
        let mut ldif = format!(
            "dn:: {}\nchangetype: modify\n",
            STANDARD.encode(dn.as_bytes())
        );
        for (op, attribute, value) in changes {
            ldif += &format!(
                "{op}: {attribute}\n{attribute}:: {}\n-\n",
                STANDARD.encode(value.as_bytes())
            );
        }
        for (attribute, value) in [
            ("ibRevision", next.to_string()),
            ("ibOperationId", context.operation_id.clone()),
            ("ibProgramDigest", context.program_digest.clone()),
            ("ibLogicalTime", context.tick.to_string()),
        ] {
            ldif += &format!(
                "replace: {attribute}\n{attribute}:: {}\n-\n",
                STANDARD.encode(value.as_bytes())
            );
        }
        ldif.push('\n');
        let mut child = self
            .command(&self.tools.ldapmodify)
            .arg("-e")
            .arg(format!("!assert=(ibRevision={expected})"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("LDAP modify input unavailable")?
            .write_all(ldif.as_bytes())?;
        let output = child.wait_with_output()?;
        ensure!(
            output.status.success(),
            "LDAPv3 conditional modify rejected with native result {}",
            output.status.code().unwrap_or(-1)
        );
        Ok(())
    }
}
fn parse_ldif(text: &str) -> Result<Vec<LdapEntry>> {
    let mut unfolded = Vec::<String>::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(' ') {
            unfolded
                .last_mut()
                .context("Invalid folded LDIF")?
                .push_str(rest);
        } else {
            unfolded.push(line.into());
        }
    }
    let mut result = Vec::new();
    let mut current: Option<LdapEntry> = None;
    for line in unfolded.into_iter().chain(std::iter::once(String::new())) {
        if line.is_empty() {
            if let Some(mut entry) = current.take() {
                for values in entry.attributes.values_mut() {
                    values.sort();
                }
                result.push(entry);
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once(':')
            .context("Malformed LDAP LDIF readback")?;
        let value = if let Some(encoded) = value.strip_prefix(':') {
            String::from_utf8(STANDARD.decode(encoded.trim_start())?)?
        } else if value.starts_with('<') {
            bail!("External LDIF values are forbidden")
        } else {
            value.strip_prefix(' ').unwrap_or(value).to_string()
        };
        if key.eq_ignore_ascii_case("dn") {
            ensure!(current.is_none(), "LDAP LDIF entries require separators");
            current = Some(LdapEntry {
                dn: value,
                attributes: BTreeMap::new(),
            });
        } else {
            current
                .as_mut()
                .context("LDAP attribute before DN")?
                .attributes
                .entry(key.to_ascii_lowercase())
                .or_default()
                .push(value);
        }
    }
    result.sort_by(|a, b| a.dn.cmp(&b.dn));
    Ok(result)
}
