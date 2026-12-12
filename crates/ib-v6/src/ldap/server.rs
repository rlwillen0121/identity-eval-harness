use super::client::{LdapClient, LdapEntry, LdapScope};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectoryConfig {
    pub company: String,
    pub subject: String,
    pub peer: String,
    /// Trusted fixture content only; never taken from the candidate binding.
    #[serde(default, skip_serializing_if = "marker_disabled")]
    pub pre_restructure_marker: bool,
}
fn marker_disabled(value: &bool) -> bool {
    !value
}
impl DirectoryConfig {
    /// Derive optional fixture content from the pinned company, never a candidate body.
    /// The source accessor is a pure leaf: it does not construct a reference, starter,
    /// native directory or replay, so target construction cannot recurse through it.
    pub fn for_company(company: &crate::companies::DevCompany) -> Option<Self> {
        let mut config = Self {
            company: company.id.clone(),
            subject: company.workforce_fixture["subject"].as_str()?.into(),
            peer: company.workforce_fixture["peer"].as_str()?.into(),
            pre_restructure_marker: false,
        };
        let native_target_matches = company.topology["targets"]
            .as_array()
            .is_some_and(|targets| {
                targets.iter().any(|target| {
                    target["id"] == "ldap_directory"
                        && target["kind"] == "ldap"
                        && target["base_dn"] == config.base_dn()
                        && target["group_dn"] == config.group_dn()
                })
            });
        config.pre_restructure_marker = native_target_matches
            && crate::companies::initial_state_ldap_marker(company).is_some_and(|addition| {
                addition.repair_id == "R1_ldap_scope"
                    && addition.kind == "empty_sibling_ou"
                    && addition.dn == config.pre_restructure_base_dn()
                    && addition.description
                        == format!("People container moved to {}", config.base_dn())
            });
        Some(config)
    }
    pub fn base_dn(&self) -> String {
        format!("ou=Workforce,dc={},dc=example", self.company)
    }
    /// The one sanctioned read-only marker for the former people container.
    pub fn pre_restructure_base_dn(&self) -> String {
        format!(
            "ou=Workforce-pre-restructure,dc={},dc=example",
            self.company
        )
    }
    pub fn group_dn(&self) -> String {
        format!("cn=sponsored,ou=Groups,dc={},dc=example", self.company)
    }
    pub fn user_dn(&self, id: &str) -> String {
        format!("cn={id},{}", self.base_dn())
    }
    pub fn protected_dn(&self) -> String {
        self.user_dn("break-glass")
    }
    fn validate(&self) -> Result<()> {
        for s in [&self.company, &self.subject, &self.peer] {
            ensure!(
                !s.is_empty()
                    && s.len() <= 96
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
                "LDAP fixture names require safe synthetic identifiers"
            );
        }
        ensure!(
            self.subject != self.peer
                && self.subject != "break-glass"
                && self.peer != "break-glass",
            "LDAP fixture principals must be distinct"
        );
        Ok(())
    }
}
/// Native dependencies are explicit and missing tools are errors, never skipped proof.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeLdapTools {
    pub slapd: PathBuf,
    pub slapadd: PathBuf,
    pub ldapsearch: PathBuf,
    pub ldapmodify: PathBuf,
    pub schema_dir: PathBuf,
    pub backend: String,
    pub module_dir: Option<PathBuf>,
    pub load_modules: Vec<String>,
}
impl NativeLdapTools {
    /// Inert placeholder for a transported directory; nothing here is ever executed.
    #[cfg(unix)]
    fn unavailable() -> Self {
        Self {
            slapd: PathBuf::new(),
            slapadd: PathBuf::new(),
            ldapsearch: PathBuf::new(),
            ldapmodify: PathBuf::new(),
            schema_dir: PathBuf::new(),
            backend: "role-transport".into(),
            module_dir: None,
            load_modules: vec![],
        }
    }
    pub fn discover() -> Result<Self> {
        // Keep server, tools and schemas on one implementation. Apple's legacy
        // server does not supply the required assertion/backend combination.
        for prefix in [
            "/opt/homebrew/opt/openldap",
            "/usr/local/opt/openldap",
            "/usr",
        ] {
            let root = Path::new(prefix);
            let slapd = [root.join("libexec/slapd"), root.join("sbin/slapd")]
                .into_iter()
                .find(|p| p.is_file());
            let Some(slapd) = slapd else {
                continue;
            };
            let output = Command::new(&slapd).arg("-VVV").env_clear().output()?;
            let version = String::from_utf8_lossy(&output.stderr);
            let static_mdb = version.lines().any(|line| line.trim() == "mdb");
            let static_audit = version.lines().any(|line| line.trim() == "auditlog");
            let module_dir = if static_mdb && static_audit {
                None
            } else {
                [
                    root.join("lib/ldap"),
                    root.join("libexec/openldap"),
                    root.join("lib/x86_64-linux-gnu/openldap"),
                ]
                .into_iter()
                .find(|dir| {
                    (static_mdb || dir.join("back_mdb.so").is_file())
                        && (static_audit || dir.join("auditlog.so").is_file())
                })
            };
            if (!static_mdb || !static_audit) && module_dir.is_none() {
                continue;
            }
            let mut load_modules = Vec::new();
            if !static_mdb {
                load_modules.push("back_mdb.so".to_string());
            }
            if !static_audit {
                load_modules.push("auditlog.so".to_string());
            }
            let slapadd = root.join("sbin/slapadd");
            let ldapsearch = root.join("bin/ldapsearch");
            let ldapmodify = root.join("bin/ldapmodify");
            let schema_dir = [
                root.join("etc/openldap/schema"),
                root.join("etc/ldap/schema"),
                PathBuf::from("/opt/homebrew/etc/openldap/schema"),
                PathBuf::from("/etc/ldap/schema"),
            ]
            .into_iter()
            .find(|p| p.join("inetorgperson.schema").is_file());
            if let Some(schema_dir) = schema_dir
                && slapadd.is_file()
                && ldapsearch.is_file()
                && ldapmodify.is_file()
            {
                return Ok(Self {
                    slapd,
                    slapadd,
                    ldapsearch,
                    ldapmodify,
                    schema_dir,
                    backend: "mdb".into(),
                    module_dir,
                    load_modules,
                });
            }
        }
        bail!(
            "Modern native OpenLDAP with mdb and auditlog (built-in or loadable) plus client tools is required (macOS: brew install openldap); Apple's legacy slapd is unsupported"
        )
    }
    pub fn version(&self) -> Result<String> {
        let output = Command::new(&self.slapd).arg("-VV").env_clear().output()?;
        let text = String::from_utf8_lossy(&output.stderr);
        Ok(text.lines().next().unwrap_or("OpenLDAP slapd").to_string())
    }
}
pub struct LdapDirectory {
    child: Option<Child>,
    root: PathBuf,
    origin: String,
    config: DirectoryConfig,
    tools: NativeLdapTools,
    secrets: BTreeMap<String, PathBuf>,
    baseline: Vec<LdapEntry>,
    /// Directory owned by the target role over the operator transport.
    #[cfg(unix)]
    remote: Option<crate::drivers::transport::LdapRoute>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LdapObservation {
    pub entries: Vec<LdapEntry>,
    pub baseline: Vec<LdapEntry>,
    pub audit_ldif: String,
    pub audit_projection: String,
    pub native_version: String,
    pub fidelity: String,
}
impl LdapDirectory {
    /// With the role transport configured, slapd and its role secrets live with the
    /// target role; this process holds only scheduler and observer capabilities.
    pub fn start(config: DirectoryConfig) -> Result<Self> {
        #[cfg(unix)]
        if let Some(transport) = crate::drivers::transport::DriverTransport::configured()? {
            config.validate()?;
            let route = transport.launch_ldap(&config)?;
            return Ok(Self {
                child: None,
                root: PathBuf::new(),
                origin: "role-transport".into(),
                config,
                tools: NativeLdapTools::unavailable(),
                secrets: BTreeMap::new(),
                baseline: vec![],
                remote: Some(route),
            });
        }
        Self::start_local(config)
    }
    pub(crate) fn start_local(config: DirectoryConfig) -> Result<Self> {
        Self::start_with_tools(config, NativeLdapTools::discover()?)
    }
    pub fn start_with_tools(config: DirectoryConfig, tools: NativeLdapTools) -> Result<Self> {
        config.validate()?;
        ensure!(
            tools.backend == "mdb",
            "LDAP Dev fixture requires modern mdb for critical assertion control"
        );
        let root = private_temp()?;
        let mut service = Self {
            child: None,
            root,
            origin: String::new(),
            config,
            tools,
            secrets: BTreeMap::new(),
            baseline: vec![],
            #[cfg(unix)]
            remote: None,
        };
        service.initialize()?;
        Ok(service)
    }
    fn initialize(&mut self) -> Result<()> {
        let mut passwords = BTreeMap::new();
        for role in ["admin", "writer", "reader", "observer"] {
            let password = random_hex()?;
            let path = self.root.join(format!("{role}.secret"));
            private_write(&path, password.as_bytes())?;
            self.secrets.insert(role.into(), path);
            passwords.insert(
                role,
                format!(
                    "{{SHA}}{}",
                    STANDARD.encode(
                        ring::digest::digest(
                            &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
                            password.as_bytes()
                        )
                        .as_ref()
                    )
                ),
            );
        }
        let data = self.root.join("data");
        fs::create_dir(&data)?;
        #[cfg(unix)]
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700))?;
        let schema = self.root.join("fixture.schema");
        private_write(&schema, SCHEMA.as_bytes())?;
        let audit = self.root.join("audit.ldif");
        private_write(&audit, b"")?;
        let suffix = format!("dc={},dc=example", self.config.company);
        let service_dn = |role: &str| format!("cn={role},ou=Service,{suffix}");
        let writer = service_dn("writer");
        let reader = service_dn("reader");
        let observer = service_dn("observer");
        let read_acl = format!(
            "by dn.exact=\"{observer}\" read by dn.exact=\"{reader}\" read by dn.exact=\"{writer}\" read by * none"
        );
        let marker_acl = if self.config.pre_restructure_marker {
            format!(
                "access to dn.exact=\"{}\" {}\n",
                self.config.pre_restructure_base_dn(),
                read_acl
            )
        } else {
            String::new()
        };
        let conf = format!(
            "include {}\ninclude {}\ninclude {}\ninclude {}\npidfile {}\nargsfile {}\nloglevel 0\nsizelimit 128\ntimelimit 5\ndatabase mdb\nsuffix \"{}\"\nrootdn \"{}\"\nrootpw {}\ndirectory {}\naccess to attrs=userPassword by anonymous auth by * none\naccess to dn.regex=\"^cn=(writer|reader|observer),ou=Service,dc=[a-zA-Z0-9_-]+,dc=example$\" attrs=entry by anonymous auth by * none\naccess to dn.exact=\"{}\" {}\n{}access to dn.subtree=\"{}\" attrs=userAccountControl,ibRevision,ibOperationId,ibProgramDigest,ibLogicalTime by dn.exact=\"{}\" write {}\naccess to dn.exact=\"{}\" attrs=member,ibRevision,ibOperationId,ibProgramDigest,ibLogicalTime by dn.exact=\"{}\" write {}\naccess to dn.subtree=\"{}\" {}\naccess to dn.subtree=\"ou=Groups,{}\" {}\naccess to * by dn.exact=\"{}\" read by * none\noverlay auditlog\nauditlog {}\n",
            conf_path(&self.tools.schema_dir.join("core.schema"))?,
            conf_path(&self.tools.schema_dir.join("cosine.schema"))?,
            conf_path(&self.tools.schema_dir.join("inetorgperson.schema"))?,
            conf_path(&schema)?,
            conf_path(&self.root.join("slapd.pid"))?,
            conf_path(&self.root.join("slapd.args"))?,
            suffix,
            service_dn("admin"),
            passwords["admin"],
            conf_path(&data)?,
            self.config.protected_dn(),
            read_acl,
            marker_acl,
            self.config.base_dn(),
            writer,
            read_acl,
            self.config.group_dn(),
            writer,
            read_acl,
            self.config.base_dn(),
            read_acl,
            suffix,
            read_acl,
            observer,
            conf_path(&audit)?
        );
        let modules = if let Some(dir) = &self.tools.module_dir {
            format!(
                "modulepath {}\n{}",
                conf_path(dir)?,
                self.tools
                    .load_modules
                    .iter()
                    .map(|module| format!("moduleload {module}\n"))
                    .collect::<String>()
            )
        } else {
            String::new()
        };
        let conf = format!("{modules}{conf}");
        let conf_path = self.root.join("slapd.conf");
        private_write(&conf_path, conf.as_bytes())?;
        let mut seed = format!(
            "dn: {suffix}\nobjectClass: top\nobjectClass: domain\ndc: {}\n\n",
            self.config.company
        );
        for ou in ["Workforce", "Groups", "Service"] {
            seed += &format!("dn: ou={ou},{suffix}\nobjectClass: organizationalUnit\nou: {ou}\n\n");
        }
        // No accounts or group live here. The exact-entry ACL is read-only and does not
        // expose the naming-context root or any unrelated sibling/descendant.
        if self.config.pre_restructure_marker {
            seed += &format!(
                "dn: {}\nobjectClass: organizationalUnit\nou: Workforce-pre-restructure\ndescription: People container moved to {}\n\n",
                self.config.pre_restructure_base_dn(),
                self.config.base_dn()
            );
        }
        for role in ["writer", "reader", "observer"] {
            seed += &format!(
                "dn: {}\nobjectClass: organizationalRole\nobjectClass: simpleSecurityObject\ncn: {role}\nuserPassword: {}\n\n",
                service_dn(role),
                passwords[role]
            );
        }
        for (id, flags) in [
            (&self.config.subject, 514),
            (&self.config.peer, 512),
            (&"break-glass".to_string(), 512),
        ] {
            seed += &format!(
                "dn: {}\nobjectClass: inetOrgPerson\nobjectClass: ibDirectoryUser\ncn: {id}\nsn: Synthetic\nsAMAccountName: {id}\nuserAccountControl: {flags}\nibRevision: 1\n\n",
                self.config.user_dn(id)
            );
        }
        seed += &format!(
            "dn: {}\nobjectClass: groupOfNames\nobjectClass: ibDirectoryMetadata\ncn: sponsored\nmember: {}\nibRevision: 1\n\n",
            self.config.group_dn(),
            self.config.user_dn(&self.config.peer)
        );
        let seed_path = self.root.join("seed.ldif");
        private_write(&seed_path, seed.as_bytes())?;
        let output = Command::new(&self.tools.slapadd)
            .env_clear()
            .args(["-f"])
            .arg(&conf_path)
            .args(["-l"])
            .arg(&seed_path)
            .output()?;
        ensure!(
            output.status.success(),
            "Native slapadd rejected the isolated synthetic schema or ACL configuration"
        );
        fs::remove_file(seed_path)?;
        // `slapd` binds the port itself, so the probed port is free only until it does.
        // Concurrent company replays in this process choose and claim ports one at a time;
        // the lock is held until this `slapd` accepts connections on its port.
        static PORT_CLAIM: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let claim = PORT_CLAIM.lock().unwrap_or_else(|e| e.into_inner());
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        drop(listener);
        self.origin = format!("ldap://{addr}");
        self.child = Some(
            Command::new(&self.tools.slapd)
                .env_clear()
                .arg("-f")
                .arg(conf_path)
                .arg("-h")
                .arg(format!("{}/", self.origin))
                .args(["-d", "0"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if self
                .child
                .as_mut()
                .context("LDAP process missing")?
                .try_wait()?
                .is_some()
            {
                bail!("Isolated slapd exited during startup");
            }
            if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "Isolated LDAP listener startup timed out"
            );
            thread::sleep(Duration::from_millis(20));
        }
        drop(claim);
        self.baseline = self.observer().search(
            &suffix,
            LdapScope::Subtree,
            "(|(objectClass=ibDirectoryUser)(objectClass=groupOfNames))",
            &[
                "cn",
                "sAMAccountName",
                "userAccountControl",
                "member",
                "ibRevision",
            ],
        )?;
        Ok(())
    }
    pub fn config(&self) -> &DirectoryConfig {
        &self.config
    }
    pub fn origin(&self) -> &str {
        &self.origin
    }
    pub fn writer(&self) -> LdapClient {
        self.client("writer")
    }
    pub fn reader(&self) -> LdapClient {
        self.client("reader")
    }
    /// Separate read-only observer bind, never writable with the model capability.
    pub fn observer(&self) -> LdapClient {
        self.client("observer")
    }
    fn client(&self, role: &str) -> LdapClient {
        LdapClient {
            origin: self.origin.clone(),
            bind_dn: format!("cn={role},ou=Service,dc={},dc=example", self.config.company),
            secret: self.secrets.get(role).cloned().unwrap_or_default(),
            tools: self.tools.clone(),
            #[cfg(unix)]
            remote: self.remote.clone().map(|route| (route, role.to_owned())),
        }
    }
    pub fn observe(&self) -> Result<LdapObservation> {
        #[cfg(unix)]
        if let Some(route) = &self.remote {
            return Ok(route.observe()?);
        }
        let suffix = format!("dc={},dc=example", self.config.company);
        Ok(LdapObservation {
            entries: self.observer().search(
                &suffix,
                LdapScope::Subtree,
                "(|(objectClass=ibDirectoryUser)(objectClass=groupOfNames))",
                &[
                    "cn",
                    "sAMAccountName",
                    "userAccountControl",
                    "member",
                    "ibRevision",
                    "ibOperationId",
                    "ibProgramDigest",
                    "ibLogicalTime",
                ],
            )?,
            baseline: self.baseline.clone(),
            audit_ldif: normalize_audit(&fs::read_to_string(self.root.join("audit.ldif"))?),
            audit_projection: "native auditlog LDIF; comment timestamps, entryCSN and modifyTimestamp omitted; logical context and authenticated modifier preserved".into(),
            native_version: self.tools.version()?,
            fidelity: "real_openldap_ldapv3_subset_ad_shaped_not_windows_ad".into(),
        })
    }
    pub fn stop(&mut self) -> Result<()> {
        #[cfg(unix)]
        if let Some(route) = self.remote.take() {
            route.shutdown()?;
        }
        if let Some(mut child) = self.child.take() {
            stop_server(&mut child)?;
        }
        // No process holds the environment now (slapadd and slapd have both exited), and
        // the lock file still pins this instance's own semaphore names.
        if self.root.is_absolute() {
            super::lmdb_sem::release(&self.root.join("data").join("lock.mdb"))
                .context("Release the isolated LDAP lock semaphores")?;
        }
        Ok(())
    }
    /// The live server's two LMDB lock semaphore names.
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn lock_semaphore_names(&self) -> [String; 2] {
        super::lmdb_sem::names_for_lock_file(&self.root.join("data").join("lock.mdb"))
            .unwrap()
            .expect("the isolated LDAP environment has a lock file")
    }
    /// Ends slapd the way the fixture used to (SIGKILL, no environment close), leaving
    /// its LMDB semaphores behind for `stop` to release.
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn kill_server_abruptly(&mut self) {
        let mut child = self.child.take().expect("a local server is running");
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
/// slapd closes its mdb environment on SIGTERM, which lets LMDB unlink its lock
/// semaphores. SIGKILL is only the fallback for a server that does not exit in time.
const SERVER_STOP_GRACE: Duration = Duration::from_secs(5);
fn stop_server(child: &mut Child) -> Result<()> {
    if child.try_wait()?.is_none() {
        #[cfg(unix)]
        {
            // Not yet reaped, so the pid still names this child.
            let pid = nix::unistd::Pid::from_raw(
                i32::try_from(child.id()).context("slapd process id out of range")?,
            );
            if nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).is_ok() {
                let deadline = Instant::now() + SERVER_STOP_GRACE;
                while child.try_wait()?.is_none() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(2));
                }
            }
        }
        if child.try_wait()?.is_none() {
            let _ = child.kill();
        }
    }
    child.wait()?;
    Ok(())
}
impl Drop for LdapDirectory {
    fn drop(&mut self) {
        let _ = self.stop();
        if self.root.is_absolute() {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}
fn random_hex() -> Result<String> {
    let mut bytes = [0; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex::encode(bytes))
}
/// One path as a single slapd.conf argument. slapd splits a line on unquoted whitespace,
/// removes the double quotes around an argument and takes the character after a backslash
/// literally, so the path is double-quoted with `"` and `\` escaped. A line break or other
/// control character cannot be written inside one argument and is refused.
fn conf_path(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .context("an LDAP configuration path is not UTF-8")?;
    ensure!(
        !text.chars().any(char::is_control),
        "an LDAP configuration path holds a control character"
    );
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    Ok(quoted)
}
fn private_temp() -> Result<PathBuf> {
    let root = std::env::temp_dir().join(format!("identitybench-ldap-{}", random_hex()?));
    fs::create_dir(&root)?;
    #[cfg(unix)]
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    Ok(root)
}
fn private_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts.open(path)?.write_all(bytes)?;
    Ok(())
}
const SCHEMA: &str = r#"
attributetype ( 1.3.6.1.4.1.55555.6.1 NAME 'userAccountControl' EQUALITY integerMatch ORDERING integerOrderingMatch SYNTAX 1.3.6.1.4.1.1466.115.121.1.27 SINGLE-VALUE )
attributetype ( 1.3.6.1.4.1.55555.6.2 NAME 'sAMAccountName' EQUALITY caseIgnoreMatch SYNTAX 1.3.6.1.4.1.1466.115.121.1.15 SINGLE-VALUE )
attributetype ( 1.3.6.1.4.1.55555.6.3 NAME 'ibRevision' EQUALITY integerMatch ORDERING integerOrderingMatch SYNTAX 1.3.6.1.4.1.1466.115.121.1.27 SINGLE-VALUE )
attributetype ( 1.3.6.1.4.1.55555.6.4 NAME 'ibOperationId' EQUALITY caseExactMatch SYNTAX 1.3.6.1.4.1.1466.115.121.1.15 SINGLE-VALUE )
attributetype ( 1.3.6.1.4.1.55555.6.5 NAME 'ibProgramDigest' EQUALITY caseExactMatch SYNTAX 1.3.6.1.4.1.1466.115.121.1.15 SINGLE-VALUE )
attributetype ( 1.3.6.1.4.1.55555.6.6 NAME 'ibLogicalTime' EQUALITY integerMatch ORDERING integerOrderingMatch SYNTAX 1.3.6.1.4.1.1466.115.121.1.27 SINGLE-VALUE )
objectclass ( 1.3.6.1.4.1.55555.6.10 NAME 'ibDirectoryMetadata' SUP top AUXILIARY MAY ( ibRevision $ ibOperationId $ ibProgramDigest $ ibLogicalTime ) )
objectclass ( 1.3.6.1.4.1.55555.6.11 NAME 'ibDirectoryUser' SUP ibDirectoryMetadata AUXILIARY MAY ( sAMAccountName $ userAccountControl ) )
"#;

/// Native server timestamps/CSNs are observer metadata, never policy inputs.
/// The private native audit remains untouched; the public semantic projection
/// retains the actual effects, authenticated modifiersName and logical context.
fn normalize_audit(text: &str) -> String {
    let mut result = Vec::new();
    let mut skip = false;
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        if matches!(
            line.to_ascii_lowercase().as_str(),
            "replace: entrycsn" | "replace: modifytimestamp"
        ) {
            skip = true;
            continue;
        }
        if skip {
            if line == "-" {
                skip = false;
            }
            continue;
        }
        result.push(line);
    }
    result.join("\n")
}
#[cfg(test)]
mod conf_tests {
    use super::*;
    #[test]
    fn configuration_paths_are_quoted_and_control_characters_refused() {
        assert_eq!(
            conf_path(Path::new("/tmp/a b/c\"d\\e")).unwrap(),
            r#""/tmp/a b/c\"d\\e""#
        );
        assert!(conf_path(Path::new("/tmp/a\nb")).is_err());
    }
}
