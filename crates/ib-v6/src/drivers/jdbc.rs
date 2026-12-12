//! Genuine JDBC is supplied by a pinned local JVM companion, never emulated with JSON SQL.
#[cfg(unix)]
use super::transport::{DriverTransport, JdbcRoute};
use super::{DriverError, DriverResult, SourceUpdate, WriteContext, source_sync::Checkpoint};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
pub const H2_VERSION: &str = "2.3.232";
pub const H2_SHA256: &str = "8dae62d22db8982c3dcb3826edb9c727c5d302063a67eef7d63d82de401f07d3";
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdbcFingerprint {
    pub jar_sha256: String,
    pub source_sha256: String,
    pub jdk_sha256: String,
    pub classes_sha256: String,
    pub metadata: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JdbcSourceConfig {
    pub system: String,
    pub partition: String,
    pub business_date: String,
    pub epoch: String,
}
/// Measured operator startup timing; excluded from deterministic fingerprints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdbcStartupTiming {
    pub cache_hit: bool,
    pub compilation_us: u64,
    pub jvm_and_database_us: u64,
    pub total_us: u64,
}
struct PrivateDirectory {
    path: PathBuf,
}
impl PrivateDirectory {
    fn new() -> DriverResult<Self> {
        let mut random = [0u8; 16];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| DriverError::Invalid("JDBC cache entropy unavailable".into()))?;
        let path = std::env::temp_dir().join(format!(
            "identitybench-jdbc-classes-{}-{}",
            std::process::id(),
            hex::encode(random)
        ));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self { path })
    }
}
impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
struct Jdk {
    java: PathBuf,
    javac: PathBuf,
    digest: String,
}
impl Jdk {
    fn resolve(requested: &Path) -> DriverResult<Self> {
        let output = Command::new(requested)
            .args(["-XshowSettings:properties", "-version"])
            .env_clear()
            .output()
            .map_err(|_| {
                DriverError::Invalid(
                    "Cannot launch JDBC JDK; set IDENTITYBENCH_JAVA to a JDK java executable"
                        .into(),
                )
            })?;
        if !output.status.success() {
            return Err(DriverError::Invalid(
                "JDBC JDK identification failed".into(),
            ));
        }
        let properties = String::from_utf8(output.stderr)
            .map_err(|_| DriverError::Invalid("Invalid JDK identity output".into()))?;
        let home = properties
            .lines()
            .find_map(|line| line.trim().strip_prefix("java.home = "))
            .ok_or_else(|| {
                DriverError::Invalid("JDBC requires a JDK reporting java.home".into())
            })?;
        let home = Path::new(home).canonicalize()?;
        let java = home.join("bin/java").canonicalize()?;
        let javac = home
            .join("bin/javac")
            .canonicalize()
            .map_err(|_| DriverError::Invalid("JDBC requires a full JDK with javac".into()))?;
        let mut hash = Sha256::new();
        hash.update(java.as_os_str().as_encoded_bytes());
        hash.update(std::fs::read(&java)?);
        hash.update(javac.as_os_str().as_encoded_bytes());
        hash.update(std::fs::read(&javac)?);
        hash.update(std::fs::read(home.join("release"))?);
        for line in properties.lines().filter(|line| {
            [
                "java.runtime.version =",
                "java.vm.version =",
                "java.class.version =",
            ]
            .iter()
            .any(|prefix| line.trim().starts_with(prefix))
        }) {
            hash.update(line.trim().as_bytes());
        }
        Ok(Self {
            java,
            javac,
            digest: hex::encode(hash.finalize()),
        })
    }
}
struct CompiledHelper {
    classes: BTreeMap<String, Vec<u8>>,
    digest: String,
}
static COMPILED: OnceLock<Mutex<BTreeMap<String, Arc<CompiledHelper>>>> = OnceLock::new();
fn compiled_helper(
    jdk: &Jdk,
    source: &[u8],
    source_digest: &str,
    jar: &[u8],
    jar_digest: &str,
) -> DriverResult<(Arc<CompiledHelper>, bool)> {
    let key = format!("{}:{source_digest}:{jar_digest}", jdk.digest);
    let mut cache = COMPILED
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .map_err(|_| DriverError::Invalid("JDBC compiler cache unavailable".into()))?;
    if let Some(compiled) = cache.get(&key) {
        return Ok((Arc::clone(compiled), true));
    }
    let directory = PrivateDirectory::new()?;
    let java_source = directory.path.join("JdbcCompanion.java");
    std::fs::write(&java_source, source)?;
    let jar_path = directory.path.join("h2-2.3.232.jar");
    std::fs::write(&jar_path, jar)?;
    let result = Command::new(&jdk.javac)
        .arg("-encoding")
        .arg("UTF-8")
        .arg("--class-path")
        .arg(&jar_path)
        .arg("-d")
        .arg(&directory.path)
        .arg(&java_source)
        .env_clear()
        .output()?;
    if !result.status.success() {
        return Err(DriverError::Invalid(
            "Trusted JDBC companion compilation failed".into(),
        ));
    }
    let mut classes = BTreeMap::new();
    for entry in std::fs::read_dir(&directory.path)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "class") {
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| DriverError::Invalid("Invalid JDBC class artifact".into()))?;
            if name != "JdbcCompanion.class" && name != "JdbcCompanion$Json.class" {
                return Err(DriverError::Invalid(
                    "Unexpected trusted JDBC class artifact".into(),
                ));
            }
            classes.insert(name, std::fs::read(path)?);
        }
    }
    if classes.len() != 2 {
        return Err(DriverError::Invalid(
            "Incomplete JDBC compiler output".into(),
        ));
    }
    let mut hash = Sha256::new();
    for (name, bytes) in &classes {
        hash.update(name.as_bytes());
        hash.update(bytes);
    }
    let compiled = Arc::new(CompiledHelper {
        classes,
        digest: hex::encode(hash.finalize()),
    });
    cache.insert(key, Arc::clone(&compiled));
    Ok((compiled, false))
}
fn canonical_metadata(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<_, _> = map
                .into_iter()
                .map(|(key, value)| (key, canonical_metadata(value)))
                .collect();
            serde_json::to_value(sorted).expect("JSON values serialize")
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical_metadata).collect()),
        other => other,
    }
}
/// Typed companion operations. The same shapes cross the private stdio pipe and
/// the operator-only role transport; no arbitrary SQL or JDBC URL is accepted.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum JdbcCall {
    Page {
        as_of: String,
        after_time: String,
        after_id: String,
        count: u32,
    },
    Upsert {
        context: Box<WriteContext>,
        account: Value,
    },
    SourceAdvance {
        tick: u64,
        event: String,
        updates: Vec<SourceUpdate>,
    },
    SourceSnapshot {
        business_date: String,
        after_time: String,
        after_id: String,
        through: Option<Checkpoint>,
        count: u32,
    },
    SourceChanges {
        after: Checkpoint,
        through: Option<Checkpoint>,
        after_position: Option<u64>,
        count: u32,
    },
}
/// The inherited stdio pipe is broker-only; no arbitrary SQL or JDBC URL is accepted.
pub struct JdbcCompanion {
    backend: Backend,
    pub fingerprint: JdbcFingerprint,
    pub startup: JdbcStartupTiming,
}
enum Backend {
    Child(Box<ChildCompanion>),
    #[cfg(unix)]
    Transport(JdbcRoute),
}
struct ChildCompanion {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    // Only trusted bytecode and the pinned public driver; never company records.
    _runtime_directory: PrivateDirectory,
    // Fixed companion source and the disposable fixture database, when owned here.
    _fixture_directory: Option<PrivateDirectory>,
}
impl ChildCompanion {
    fn call(&mut self, value: Value) -> DriverResult<Value> {
        serde_json::to_writer(&mut self.input, &value)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        let mut line = String::new();
        if self.output.read_line(&mut line)? == 0 || line.len() > 1024 * 1024 {
            return Err(DriverError::Invalid("JDBC companion unavailable".into()));
        }
        let reply: Value = serde_json::from_str(&line)?;
        if reply["ok"] != true {
            return Err(DriverError::Invalid("JDBC operation rejected".into()));
        }
        Ok(reply["result"].clone())
    }
}
impl Drop for ChildCompanion {
    fn drop(&mut self) {
        let _ = self.call(json!({"op":"close"}));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl JdbcCompanion {
    pub fn launch(
        java: &Path,
        source: &Path,
        jar: &Path,
        database: &Path,
        write: bool,
    ) -> DriverResult<Self> {
        Self::launch_internal(java, source, jar, database, write, None, None)
    }
    pub fn launch_with_rows(
        java: &Path,
        source: &Path,
        jar: &Path,
        database: &Path,
        write: bool,
        rows: &[Value],
    ) -> DriverResult<Self> {
        Self::launch_internal(java, source, jar, database, write, Some(rows), None)
    }
    /// Starts the fixed public fixture companion. With the role transport configured the
    /// JVM, driver and database live with the target role; the caller holds no local helper.
    pub fn launch_fixture(write: bool, rows: &[Value]) -> DriverResult<Self> {
        #[cfg(unix)]
        if let Some(transport) = DriverTransport::configured()? {
            let (route, fingerprint, startup) = transport.launch_jdbc(write, rows, None)?;
            return Ok(Self {
                backend: Backend::Transport(route),
                fingerprint,
                startup,
            });
        }
        Self::launch_fixture_local(write, rows)
    }
    pub(crate) fn launch_source_fixture(
        source: &JdbcSourceConfig,
        rows: &[Value],
    ) -> DriverResult<Self> {
        #[cfg(unix)]
        if let Some(transport) = DriverTransport::configured()? {
            let (route, fingerprint, startup) = transport.launch_jdbc(false, rows, Some(source))?;
            return Ok(Self {
                backend: Backend::Transport(route),
                fingerprint,
                startup,
            });
        }
        Self::launch_source_fixture_local(source, rows)
    }
    pub(crate) fn launch_fixture_local(write: bool, rows: &[Value]) -> DriverResult<Self> {
        let jar=std::env::var_os("IDENTITYBENCH_H2_JAR").ok_or_else(||DriverError::Invalid("JDBC source requires IDENTITYBENCH_H2_JAR pointing to pinned H2 2.3.232; run examples/v6/drivers/fetch-h2.sh".into()))?;
        let java = std::env::var_os("IDENTITYBENCH_JAVA").unwrap_or_else(|| "/usr/bin/java".into());
        let fixture = PrivateDirectory::new()?;
        let source = fixture.path.join("JdbcCompanion.java");
        std::fs::write(
            &source,
            include_str!("../../../../examples/v6/drivers/JdbcCompanion.java"),
        )?;
        let mut companion = Self::launch_internal(
            Path::new(&java),
            &source,
            Path::new(&jar),
            &fixture.path.join("fixture"),
            write,
            Some(rows),
            None,
        )?;
        if let Backend::Child(child) = &mut companion.backend {
            child._fixture_directory = Some(fixture);
        }
        Ok(companion)
    }
    pub(crate) fn launch_source_fixture_local(
        source: &JdbcSourceConfig,
        rows: &[Value],
    ) -> DriverResult<Self> {
        let jar = std::env::var_os("IDENTITYBENCH_H2_JAR").ok_or_else(|| {
            DriverError::Invalid(
                "JDBC source requires IDENTITYBENCH_H2_JAR pointing to pinned H2 2.3.232; run examples/v6/drivers/fetch-h2.sh".into(),
            )
        })?;
        let java = std::env::var_os("IDENTITYBENCH_JAVA").unwrap_or_else(|| "/usr/bin/java".into());
        let fixture = PrivateDirectory::new()?;
        let source_path = fixture.path.join("JdbcCompanion.java");
        std::fs::write(
            &source_path,
            include_str!("../../../../examples/v6/drivers/JdbcCompanion.java"),
        )?;
        let mut companion = Self::launch_internal(
            Path::new(&java),
            &source_path,
            Path::new(&jar),
            &fixture.path.join("fixture"),
            false,
            Some(rows),
            Some(source),
        )?;
        if let Backend::Child(child) = &mut companion.backend {
            child._fixture_directory = Some(fixture);
        }
        Ok(companion)
    }
    fn launch_internal(
        java: &Path,
        source: &Path,
        jar: &Path,
        database: &Path,
        write: bool,
        rows: Option<&[Value]>,
        source_config: Option<&JdbcSourceConfig>,
    ) -> DriverResult<Self> {
        let startup_started = Instant::now();
        if database.with_extension("mv.db").exists() {
            return Err(DriverError::Invalid(
                "JDBC fixture requires a fresh database path".into(),
            ));
        }
        let jar_bytes=std::fs::read(jar).map_err(|_|DriverError::Invalid("Cannot read IDENTITYBENCH_H2_JAR; fetch the pinned jar with examples/v6/drivers/fetch-h2.sh".into()))?;
        let jar_digest = hex::encode(Sha256::digest(&jar_bytes));
        if jar_digest != H2_SHA256 {
            return Err(DriverError::Invalid(
                "JDBC jar SHA-256 does not match pinned H2 2.3.232; fetch a verified copy with examples/v6/drivers/fetch-h2.sh".into(),
            ));
        }
        let source_bytes = std::fs::read(source)?;
        let source_digest = hex::encode(Sha256::digest(&source_bytes));
        if source_bytes != include_bytes!("../../../../examples/v6/drivers/JdbcCompanion.java") {
            return Err(DriverError::Invalid(
                "JDBC source must match the fixed checked-in trusted companion".into(),
            ));
        }
        let jdk = Jdk::resolve(java)?;
        let preparation_started = Instant::now();
        let (compiled, cache_hit) =
            compiled_helper(&jdk, &source_bytes, &source_digest, &jar_bytes, &jar_digest)?;
        let compilation_us = preparation_started.elapsed().as_micros() as u64;
        let runtime_directory = PrivateDirectory::new()?;
        for (name, bytes) in &compiled.classes {
            std::fs::write(runtime_directory.path.join(name), bytes)?;
        }
        let runtime_jar = runtime_directory.path.join("h2-2.3.232.jar");
        // Each launch re-verifies the caller's jar, then executes precisely those bytes.
        std::fs::write(&runtime_jar, &jar_bytes)?;
        let classpath =
            std::env::join_paths([runtime_directory.path.as_path(), runtime_jar.as_path()])
                .map_err(|_| DriverError::Invalid("Invalid private JDBC classpath".into()))?;
        let launch_started = Instant::now();
        let mut child = Command::new(&jdk.java)
            .arg("-Duser.timezone=America/Chicago")
            .arg("--class-path")
            .arg(classpath)
            .arg("JdbcCompanion")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| DriverError::Invalid("Missing JDBC input".into()))?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| DriverError::Invalid("Missing JDBC output".into()))?,
        );
        let mut companion = Self {
            backend: Backend::Child(Box::new(ChildCompanion {
                child,
                input,
                output,
                _runtime_directory: runtime_directory,
                _fixture_directory: None,
            })),
            fingerprint: JdbcFingerprint {
                jar_sha256: jar_digest,
                source_sha256: source_digest,
                jdk_sha256: jdk.digest,
                classes_sha256: compiled.digest.clone(),
                metadata: Value::Null,
            },
            startup: JdbcStartupTiming {
                cache_hit,
                compilation_us,
                jvm_and_database_us: 0,
                total_us: 0,
            },
        };
        let mut start = json!({"op":"start","database":database,"write":write});
        if let Some(rows) = rows {
            start["rows"] = serde_json::to_value(rows)?;
        }
        if let Some(source) = source_config {
            start["source"] = serde_json::to_value(source)?;
        }
        companion.fingerprint.metadata = canonical_metadata(companion.call(start)?);
        companion.startup.jvm_and_database_us = launch_started.elapsed().as_micros() as u64;
        companion.startup.total_us = startup_started.elapsed().as_micros() as u64;
        Ok(companion)
    }
    pub fn page(
        &mut self,
        as_of: &str,
        after_time: &str,
        after_id: &str,
        count: u32,
    ) -> DriverResult<Vec<Value>> {
        Ok(serde_json::from_value(self.invoke(JdbcCall::Page {
            as_of: as_of.into(),
            after_time: after_time.into(),
            after_id: after_id.into(),
            count,
        })?)?)
    }
    pub fn upsert(&mut self, context: &WriteContext, account: &Value) -> DriverResult<Value> {
        self.invoke(JdbcCall::Upsert {
            context: Box::new(context.clone()),
            account: account.clone(),
        })
    }
    pub(crate) fn source_advance(
        &mut self,
        tick: u64,
        event: &str,
        updates: &[SourceUpdate],
    ) -> DriverResult<()> {
        self.invoke(JdbcCall::SourceAdvance {
            tick,
            event: event.to_owned(),
            updates: updates.to_vec(),
        })?;
        Ok(())
    }
    pub(crate) fn source_snapshot(
        &mut self,
        business_date: &str,
        after_time: &str,
        after_id: &str,
        through: Option<Checkpoint>,
        count: u32,
    ) -> DriverResult<Value> {
        self.invoke(JdbcCall::SourceSnapshot {
            business_date: business_date.to_owned(),
            after_time: after_time.to_owned(),
            after_id: after_id.to_owned(),
            through,
            count,
        })
    }
    pub(crate) fn source_changes(
        &mut self,
        after: Checkpoint,
        through: Option<Checkpoint>,
        after_position: Option<u64>,
        count: u32,
    ) -> DriverResult<Value> {
        self.invoke(JdbcCall::SourceChanges {
            after,
            through,
            after_position,
            count,
        })
    }
    /// Independent typed readback. Over the role transport this uses the observer
    /// capability, never the scheduler channel that carried the operations.
    pub fn observe(&mut self) -> DriverResult<JdbcObservation> {
        match &mut self.backend {
            Backend::Child(child) => Ok(serde_json::from_value(
                child.call(json!({"op":"observe"}))?,
            )?),
            #[cfg(unix)]
            Backend::Transport(route) => route.observe(),
        }
    }
    pub(crate) fn invoke(&mut self, call: JdbcCall) -> DriverResult<Value> {
        match &mut self.backend {
            Backend::Child(child) => child.call(serde_json::to_value(call)?),
            #[cfg(unix)]
            Backend::Transport(route) => route.call(call),
        }
    }
    fn call(&mut self, value: Value) -> DriverResult<Value> {
        match &mut self.backend {
            Backend::Child(child) => child.call(value),
            #[cfg(unix)]
            Backend::Transport(_) => Err(DriverError::Invalid(
                "Untyped JDBC companion call is local-only".into(),
            )),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdbcMutation {
    pub sequence: u64,
    pub operation_id: String,
    pub context: WriteContext,
    pub before: Option<Value>,
    pub after: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdbcObservation {
    #[serde(default)]
    pub source_rows: Vec<Value>,
    #[serde(default)]
    pub read_trace: Vec<Value>,
    #[serde(default)]
    pub source_events: Vec<Value>,
    #[serde(default)]
    pub source_checkpoint: Option<Checkpoint>,
    pub accounts: Vec<Value>,
    pub journal: Vec<JdbcMutation>,
}
impl JdbcObservation {
    pub fn verify(&self) -> DriverResult<()> {
        let mut reconstructed = BTreeMap::new();
        let mut last_order = 0;
        let mut last_tick = 0;
        for (index, entry) in self.journal.iter().enumerate() {
            let id = entry.after["id"]
                .as_str()
                .ok_or_else(|| DriverError::Invalid("JDBC journal identity missing".into()))?;
            if entry.sequence != index as u64 + 1
                || entry.context.operation_id != entry.operation_id
                || entry.context.order <= last_order
                || entry.context.tick < last_tick
                || reconstructed.get(id) != entry.before.as_ref()
            {
                return Err(DriverError::Invalid(
                    "JDBC journal continuity failed".into(),
                ));
            }
            reconstructed.insert(id.to_string(), entry.after.clone());
            last_order = entry.context.order;
            last_tick = entry.context.tick;
        }
        if reconstructed != super::types::rows_by_id(&self.accounts) {
            return Err(DriverError::Invalid(
                "JDBC independent readback mismatch".into(),
            ));
        }
        Ok(())
    }
}
