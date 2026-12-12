use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("driver I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("driver JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
}
pub type DriverResult<T> = Result<T, DriverError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DriverProfile {
    PaginatedRest,
    Scim,
    /// Microsoft Graph shaped JSON; this profile does not implement LDAP or AD.
    GraphDirectory,
    Ciam,
    Soap,
}
impl DriverProfile {
    pub fn fidelity(&self) -> &'static str {
        match self {
            Self::PaginatedRest => "http_json_offset_paging",
            Self::Scim => "scim_users_subset_rfc7644",
            Self::GraphDirectory => "graph_json_subset_not_ad_ldap",
            Self::Ciam => "tenant_partitioned_http_json_not_oidc",
            Self::Soap => "soap_1_1_named_operation_subset",
        }
    }
}

/// Opaque runtime secret. Intentionally has no Debug implementation.
#[derive(Clone, Serialize, Deserialize)]
pub struct ScopedCredential {
    pub bearer: String,
    pub partition: String,
    pub read: bool,
    pub write: bool,
    /// Opaque public identity recorded at the enforcement point, never the bearer.
    pub identity: String,
}

/// Trusted endpoints on the same native target. The singleton uses the original
/// object encoding. An array requires a reader that understands multiple scopes.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProtectedReadScopes {
    Single(Box<super::ProtectedReadScope>),
    Multiple(Vec<super::ProtectedReadScope>),
}
impl ProtectedReadScopes {
    pub fn as_slice(&self) -> &[super::ProtectedReadScope] {
        match self {
            Self::Single(scope) => std::slice::from_ref(scope.as_ref()),
            Self::Multiple(scopes) => scopes,
        }
    }
}
impl From<super::ProtectedReadScope> for ProtectedReadScopes {
    fn from(scope: super::ProtectedReadScope) -> Self {
        Self::Single(Box::new(scope))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ServiceConfig {
    pub system: String,
    pub partition: String,
    pub profile: DriverProfile,
    pub path: String,
    pub rows: Vec<Value>,
    pub credentials: Vec<ScopedCredential>,
    #[serde(default = "default_page_size")]
    pub page_size: usize,
    #[serde(default)]
    pub source_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected_read: Option<ProtectedReadScopes>,
}
fn default_page_size() -> usize {
    2
}
impl ServiceConfig {
    pub fn validate(&self) -> DriverResult<()> {
        if self.system.is_empty()
            || self.partition.is_empty()
            || !self.path.starts_with('/')
            || self.path.contains(['?', '#', '\r', '\n'])
            || self.path.ends_with('/')
            || self.page_size == 0
            || self.page_size > 100
        {
            return Err(DriverError::Invalid("Invalid service configuration".into()));
        }
        let mut ids = std::collections::BTreeSet::new();
        for row in &self.rows {
            let id = row
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| valid_id(s))
                .ok_or_else(|| {
                    DriverError::Invalid("Every driver row requires a stable string id".into())
                })?;
            if !row.is_object() || !ids.insert(id) {
                return Err(DriverError::Invalid("Duplicate or invalid row id".into()));
            }
        }
        for credential in &self.credentials {
            if credential.bearer.is_empty()
                || credential.bearer.contains(['\r', '\n'])
                || credential.identity.is_empty()
                || credential.partition != self.partition
            {
                return Err(DriverError::Invalid("Invalid scoped credential".into()));
            }
        }
        if let Some(scopes) = &self.protected_read {
            let invalid = || DriverError::Invalid("Invalid protected read scopes".into());
            if matches!(scopes, ProtectedReadScopes::Multiple(entries) if entries.len() < 2) {
                return Err(invalid());
            }
            let mut paths = std::collections::BTreeSet::new();
            let mut callers = std::collections::BTreeSet::new();
            let mut grant_ids = std::collections::BTreeSet::new();
            for scope in scopes.as_slice() {
                scope.validate(self)?;
                if !paths.insert(&scope.path)
                    || !callers.insert(&scope.caller)
                    || !grant_ids.insert(&scope.grant_id)
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@'))
}

/// Trusted causal identity, deliberately independent of sync and operation IDs.
/// IDs name immutable scheduler inputs or predeclared baseline/timer obligations.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum CausalTriggerId {
    InputEvent(String),
    Baseline(String),
    Expiry(String),
}
impl CausalTriggerId {
    pub fn id(&self) -> &str {
        match self {
            Self::InputEvent(id) | Self::Baseline(id) | Self::Expiry(id) => id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WriteContext {
    pub program_digest: String,
    pub run: String,
    pub branch: String,
    pub causal_input: String,
    pub causal_trigger_id: CausalTriggerId,
    pub writer: String,
    pub sync: String,
    pub operation_id: String,
    /// Assigned by the trusted replay scheduler across all service processes.
    pub order: u64,
    pub tick: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WritePermit {
    pub context: WriteContext,
    pub method: String,
    /// Absolute path without query; exact request binding is enforced.
    pub path: String,
    /// For SOAP, this is a JSON string containing the exact XML request bytes.
    pub body: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MutationRecord {
    pub system: String,
    pub partition: String,
    pub sequence: u64,
    pub context: WriteContext,
    pub credential_identity: String,
    pub method: String,
    pub path: String,
    pub request_digest: String,
    pub principal: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub authorization: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceUpdate {
    pub id: String,
    /// Full replacement record; null removes a source record.
    pub record: Option<Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceEventRecord {
    pub tick: u64,
    pub event: String,
    pub updates: Vec<SourceUpdate>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverSnapshot {
    pub system: String,
    pub partition: String,
    pub tick: u64,
    pub initial_rows: Vec<Value>,
    pub rows: Vec<Value>,
    pub journal: Vec<MutationRecord>,
    pub source_events: Vec<SourceEventRecord>,
    pub profile: DriverProfile,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlRequest {
    Start {
        config: ServiceConfig,
    },
    Issue {
        permit: WritePermit,
    },
    Advance {
        tick: u64,
        event: String,
        #[serde(default)]
        updates: Vec<SourceUpdate>,
    },
    Inspect,
    Shutdown,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlReply {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub(crate) fn rows_by_id(rows: &[Value]) -> BTreeMap<String, Value> {
    rows.iter()
        .map(|row| (row["id"].as_str().unwrap_or_default().into(), row.clone()))
        .collect()
}
pub(crate) fn request_digest(method: &str, path: &str, body: &Value) -> String {
    use sha2::{Digest, Sha256};
    // serde_json maps preserve input order in this workspace: canonicalize recursively.
    fn canonical(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let sorted: BTreeMap<_, _> = map.iter().map(|(k, v)| (k, canonical(v))).collect();
                serde_json::to_value(sorted).expect("JSON values serialize")
            }
            Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
            other => other.clone(),
        }
    }
    hex::encode(Sha256::digest(format!(
        "{method}\n{path}\n{}",
        canonical(body)
    )))
}
