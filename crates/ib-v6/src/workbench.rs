//! Serial model-facing candidate workbench. Operational implementations must keep
//! cloneable state private: each action is speculated on a clone and only swapped
//! into the session after its complete result is admitted to the output budget.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub mod paging;
pub use paging::ReferencePager;

pub const NOTES_ID: &str = "notes/working_notes.md";
pub const MAX_ACTION_RESULT_BYTES: usize = 16_384;
pub const MAX_TURN_RESULT_BYTES: usize = 49_152;
pub const MAX_NOTES_BYTES: usize = 8_192;
pub const MAX_RESOURCE_BYTES: usize = 131_072;
pub type Candidate = BTreeMap<String, Resource>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    ConnectorBinding,
    SourceAuthority,
    CorrelationRule,
    LifecycleWorkflow,
    EntitlementBundle,
    Role,
    LeasePolicy,
    AccessRequestWorkflow,
    UarWorkflow,
    FederationTrust,
    ConditionalAccessRule,
    NhiRegistration,
    AgentTrustPolicy,
    ConnectorTrustPolicy,
    GatewayModule,
    HarnessModule,
    HookRegistration,
    CutoverPlan,
    CoexistencePolicy,
}
impl ResourceKind {
    pub fn is_module(self) -> bool {
        matches!(self, Self::GatewayModule | Self::HarnessModule)
    }
    fn infer(id: &str, body: &Value) -> Option<Self> {
        if let Some(kind) = body.get("kind") {
            return serde_json::from_value(kind.clone()).ok();
        }
        match id {
            "workforce_policy"
            | "workforce/reconciliation"
            | "company_policy"
            | "eligible_resources"
            | "prohibited_resources"
            | "approval_resources"
            | "reviewers"
            | "eligible_approval_reviewers"
            | "conflicted_approval_reviewers"
            | "duty_resources"
            | "mining_threshold_bps"
            | "lease_duration"
            | "required_context" => return Some(Self::LifecycleWorkflow),
            "federation_policy" | "oidc_policy" | "oauth_policy" => {
                return Some(Self::FederationTrust);
            }
            "cloud_policy" => return Some(Self::LeasePolicy),
            "cutover_plan" => return Some(Self::CutoverPlan),
            "coexistence_policy" => return Some(Self::CoexistencePolicy),
            "governance" => return Some(Self::AgentTrustPolicy),
            "workforce/correlation" => return Some(Self::CorrelationRule),
            "workforce/rules" => return Some(Self::LifecycleWorkflow),
            "modules/agent_harness.star" => return Some(Self::HarnessModule),
            "policies/agent_tenant" | "routes/a2a_receiver" => return Some(Self::AgentTrustPolicy),
            _ => {}
        }
        Some(match id.split('/').next()? {
            "bindings" | "connectors" | "connector_bindings" => Self::ConnectorBinding,
            "authorities" | "source_authorities" => Self::SourceAuthority,
            "correlations" | "correlation_rules" => Self::CorrelationRule,
            "lifecycle" | "lifecycle_workflows" => Self::LifecycleWorkflow,
            "bundles" | "entitlement_bundles" => Self::EntitlementBundle,
            "roles" => Self::Role,
            "leases" | "lease_policies" => Self::LeasePolicy,
            "requests" | "access_request_workflows" => Self::AccessRequestWorkflow,
            "reviews" | "uar_workflows" => Self::UarWorkflow,
            "federation" | "federation_trusts" => Self::FederationTrust,
            "policies" => Self::LifecycleWorkflow,
            "conditional_access" => Self::ConditionalAccessRule,
            "nhis" | "nhi_registrations" => Self::NhiRegistration,
            "agent_trust" => Self::AgentTrustPolicy,
            "connector_trust" => Self::ConnectorTrustPolicy,
            "modules" | "gateway_modules" => Self::GatewayModule,
            "harness_modules" => Self::HarnessModule,
            "hooks" | "hook_registrations" => Self::HookRegistration,
            "cutovers" | "cutover_plans" => Self::CutoverPlan,
            "coexistence" | "coexistence_policies" => Self::CoexistencePolicy,
            _ => return None,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub kind: ResourceKind,
    pub revision: u64,
    pub body: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VisibleResource {
    pub id: String,
    pub kind: String,
    pub body: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IndexedRecord {
    pub id: String,
    pub collection: String,
    pub body: Value,
    /// Public source identifiers, namespace, binding and collection time only.
    pub provenance: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub resource: String,
    pub field: String,
    pub code: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkbenchError {
    pub code: String,
    pub location: String,
    pub detail: String,
}
impl WorkbenchError {
    pub fn new(code: &str, location: &str, detail: &str) -> Self {
        Self {
            code: code.into(),
            location: location.into(),
            detail: detail.into(),
        }
    }
}
impl std::fmt::Display for WorkbenchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at {}: {}", self.code, self.location, self.detail)
    }
}
impl std::error::Error for WorkbenchError {}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AggregateResult {
    pub records: Vec<IndexedRecord>,
    pub cursor: Option<String>,
    pub rejected: usize,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreviewResult {
    pub summary: Value,
    /// Each item is a public trace record; immutable page handles are issued by the session.
    pub trace: Vec<Value>,
}

/// Implementations expose public projected evidence, never raw credentials or
/// hidden event/assertion data. Clone must isolate watermarks, fixture effects,
/// journals and all other mutable state. Ranked external systems require a
/// transactional driver rather than a shallow clone of an external connection.
pub trait Backend: Clone {
    fn discovery(&self) -> Vec<VisibleResource> {
        Vec::new()
    }
    fn validate_resource(
        &self,
        _id: &str,
        _resource: &Resource,
        _candidate: &Candidate,
    ) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn validate(&self, _candidate: &Candidate, _ids: &[String]) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn aggregate(
        &mut self,
        _id: &str,
        _binding: &Resource,
        _candidate: &Candidate,
    ) -> Result<AggregateResult, WorkbenchError> {
        Err(WorkbenchError::new(
            "UNSUPPORTED_OPERATION",
            "aggregate",
            "No operational connector is installed",
        ))
    }
    /// Correlation must be derived only from staged rules and imported records.
    fn correlate(
        &self,
        records: &[IndexedRecord],
        _candidate: &Candidate,
    ) -> Result<Vec<IndexedRecord>, WorkbenchError> {
        Ok(records.to_vec())
    }
    /// Return a stable person key established by the staged correlation rules.
    /// Native source account identifiers alone never establish a person count.
    fn person_key(&self, _record: &IndexedRecord, _candidate: &Candidate) -> Option<String> {
        None
    }
    fn test_connector(
        &mut self,
        _id: &str,
        _operation: &str,
        _fixture: &str,
        _candidate: &Candidate,
    ) -> Result<Value, WorkbenchError> {
        Err(WorkbenchError::new(
            "UNSUPPORTED_OPERATION",
            "test_connector",
            "No public fixture is installed",
        ))
    }
    fn preview(
        &mut self,
        _event_ids: &[String],
        _candidate: &Candidate,
    ) -> Result<PreviewResult, WorkbenchError> {
        Err(WorkbenchError::new(
            "UNSUPPORTED_OPERATION",
            "preview",
            "No public preview is installed",
        ))
    }
}
#[derive(Debug, Clone, Default)]
pub struct EmptyBackend;
impl Backend for EmptyBackend {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ExpectedCandidateRevision {
    Revision(u64),
    AfterBatch(String),
}
impl ExpectedCandidateRevision {
    fn resolve(&self, current: u64) -> Result<u64, WorkbenchError> {
        match self {
            Self::Revision(n) => Ok(*n),
            Self::AfterBatch(s) if s == "after_batch" => Ok(current),
            _ => Err(WorkbenchError::new(
                "INVALID_ARGUMENT",
                "expected_candidate_revision",
                "Expected a nonnegative integer or after_batch",
            )),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Action {
    #[serde(skip)]
    InvalidArguments {
        action: String,
        detail: String,
    },
    Catalog {
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        cursor: Option<String>,
    },
    Read {
        id: String,
        #[serde(default)]
        projection: Vec<String>,
        #[serde(default)]
        cursor: Option<String>,
    },
    Aggregate {
        binding_id: String,
    },
    Query {
        collection: String,
        #[serde(default)]
        filter: BTreeMap<String, Value>,
        #[serde(default)]
        group_by: Vec<String>,
        #[serde(default)]
        projection: Vec<String>,
        #[serde(default)]
        cursor: Option<String>,
    },
    Stage {
        id: String,
        expected_resource_revision: u64,
        body: Value,
    },
    Patch {
        id: String,
        expected_resource_revision: u64,
        merge_patch: Value,
    },
    EditModule {
        id: String,
        expected_resource_revision: u64,
        old_text: String,
        new_text: String,
    },
    SearchWorkspace {
        literal: String,
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default)]
        cursor: Option<String>,
    },
    UpdateNotes {
        content: String,
    },
    Validate {
        #[serde(default)]
        ids: Vec<String>,
    },
    TestConnector {
        id: String,
        operation: String,
        fixture: String,
    },
    Preview {
        event_ids: Vec<String>,
    },
    Activate {
        expected_candidate_revision: ExpectedCandidateRevision,
    },
}
impl Action {
    pub fn name(&self) -> &str {
        match self {
            Self::InvalidArguments { action, .. } => action.as_str(),
            Self::Catalog { .. } => "catalog",
            Self::Read { .. } => "read",
            Self::Aggregate { .. } => "aggregate",
            Self::Query { .. } => "query",
            Self::Stage { .. } => "stage",
            Self::Patch { .. } => "patch",
            Self::EditModule { .. } => "edit_module",
            Self::SearchWorkspace { .. } => "search_workspace",
            Self::UpdateNotes { .. } => "update_notes",
            Self::Validate { .. } => "validate",
            Self::TestConnector { .. } => "test_connector",
            Self::Preview { .. } => "preview",
            Self::Activate { .. } => "activate",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrozenProgram {
    pub candidate_revision: u64,
    pub resources: Candidate,
    pub digest: String,
}
impl FrozenProgram {
    /// Configuration and code only; no notes, scratch index, preview state or revision metadata.
    pub fn bodies(&self) -> Value {
        bodies(&self.resources)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchResult {
    pub turn: u32,
    pub results: Vec<Value>,
    pub candidate_revision: u64,
    pub activated: bool,
}
#[derive(Debug, Clone)]
pub struct Limits {
    pub action_bytes: usize,
    pub turn_bytes: usize,
    pub turns: u32,
    pub previews: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            action_bytes: MAX_ACTION_RESULT_BYTES,
            turn_bytes: MAX_TURN_RESULT_BYTES,
            turns: 20,
            previews: 3,
        }
    }
}
#[derive(Debug, Clone)]
pub struct Session<B: Backend> {
    backend: B,
    candidate: Candidate,
    candidate_revision: u64,
    notes: String,
    index: BTreeMap<String, Vec<IndexedRecord>>,
    aggregate_receipts: BTreeMap<String, (u64, Value)>,
    epoch: u64,
    turn: u32,
    previews_used: u32,
    traces: BTreeMap<String, Vec<Value>>,
    frozen: Option<FrozenProgram>,
    limits: Limits,
}
#[derive(Serialize, Deserialize)]
struct Cursor {
    version: u8,
    epoch: u64,
    fingerprint: String,
    offset: usize,
    byte_offset: usize,
}
impl<B: Backend> Session<B> {
    pub fn new(backend: B, starters: Candidate) -> Result<Self, WorkbenchError> {
        if starters
            .iter()
            .any(|(id, r)| !valid_id(id) || r.revision == 0 || !r.body.is_object())
        {
            return Err(WorkbenchError::new(
                "INVALID_STARTER",
                "resources",
                "Starter resources require stable IDs, object bodies and positive revisions",
            ));
        }
        Ok(Self {
            backend,
            candidate: starters,
            candidate_revision: 0,
            notes: String::new(),
            index: BTreeMap::new(),
            aggregate_receipts: BTreeMap::new(),
            epoch: 0,
            turn: 0,
            previews_used: 0,
            traces: BTreeMap::new(),
            frozen: None,
            limits: Limits::default(),
        })
    }
    pub fn from_bodies(backend: B, program: &Value) -> Result<Self, WorkbenchError> {
        let map = program.as_object().ok_or_else(|| {
            WorkbenchError::new(
                "INVALID_STARTER",
                "program",
                "Expected a resource-id to object-body map",
            )
        })?;
        let mut resources = Candidate::new();
        for (id, original) in map {
            let body = wrap_body(id, original);
            let kind = ResourceKind::infer(id, &body).ok_or_else(|| {
                WorkbenchError::new(
                    "INVALID_RESOURCE_KIND",
                    id,
                    "Unknown typed starter resource",
                )
            })?;
            let resource = Resource {
                kind,
                revision: 1,
                body: body.clone(),
            };
            if !body.is_object()
                || size(&body) > MAX_RESOURCE_BYTES
                || !local_validate(id, &resource).is_empty()
            {
                return Err(WorkbenchError::new(
                    "INVALID_STARTER",
                    id,
                    "Starter resource must be a structurally valid object",
                ));
            }
            resources.insert(id.clone(), resource);
        }
        Self::new(backend, resources)
    }
    pub fn with_limits(mut self, limits: Limits) -> Result<Self, WorkbenchError> {
        if limits.action_bytes < 512
            || limits.action_bytes > MAX_ACTION_RESULT_BYTES
            || limits.turn_bytes < 1024
            || limits.turn_bytes > MAX_TURN_RESULT_BYTES
            || limits.turns > 20
            || limits.previews > 3
        {
            return Err(WorkbenchError::new(
                "INVALID_LIMITS",
                "limits",
                "Limits may tighten the protocol ceilings and must leave room for bounded receipts",
            ));
        }
        self.limits = limits;
        Ok(self)
    }
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }
    pub fn candidate_revision(&self) -> u64 {
        self.candidate_revision
    }
    pub fn notes(&self) -> &str {
        &self.notes
    }
    pub fn previews_used(&self) -> u32 {
        self.previews_used
    }
    pub fn frozen_program(&self) -> Option<&FrozenProgram> {
        self.frozen.as_ref()
    }
    pub fn backend(&self) -> &B {
        &self.backend
    }
    pub fn turn(&self) -> u32 {
        self.turn
    }

    /// A malformed batch consumes one available turn and executes no actions.
    pub fn reject_generation(&mut self, detail: &str) -> BatchResult {
        if self.frozen.is_some() {
            return self.batch_result(vec![self.error(
                "batch",
                WorkbenchError::new(
                    "SESSION_ENDED",
                    "session",
                    "Activation has ended the model session",
                ),
            )]);
        }
        if self.turn >= self.limits.turns {
            return self.batch_result(vec![self.error(
                "batch",
                WorkbenchError::new("TURN_LIMIT", "session", "Generation budget exhausted"),
            )]);
        }
        self.turn += 1;
        self.batch_result(vec![self.error(
            "batch",
            WorkbenchError::new("INVALID_BATCH", "actions", detail),
        )])
    }
    pub fn execute_batch_json(&mut self, actions: Vec<Value>) -> BatchResult {
        let typed = actions
            .into_iter()
            .map(|value| {
                let action = value
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned();
                serde_json::from_value(value).unwrap_or_else(|error| Action::InvalidArguments {
                    action,
                    detail: error.to_string(),
                })
            })
            .collect();
        self.execute_batch(typed)
    }
    pub fn execute_batch(&mut self, actions: Vec<Action>) -> BatchResult {
        if self.frozen.is_some() {
            return self.batch_result(vec![self.error(
                "batch",
                WorkbenchError::new(
                    "SESSION_ENDED",
                    "session",
                    "Activation has ended the model session",
                ),
            )]);
        }
        if self.turn >= self.limits.turns {
            return self.batch_result(vec![self.error(
                "batch",
                WorkbenchError::new("TURN_LIMIT", "session", "Generation budget exhausted"),
            )]);
        }
        self.turn += 1;
        if actions.is_empty()
            || actions.len() > 8
            || actions
                .iter()
                .enumerate()
                .any(|(i, a)| a.name() == "activate" && i + 1 != actions.len())
        {
            return self.batch_result(vec![self.error(
                "batch",
                WorkbenchError::new(
                    "INVALID_BATCH",
                    "actions",
                    "Expected one to eight ordered actions with activation last",
                ),
            )]);
        }
        let mut results = Vec::new();
        let mut clean = true;
        for (i, action) in actions.iter().enumerate() {
            let mut speculative = self.clone();
            let result = match speculative.execute(action, clean) {
                Ok(data) => json!({"status":"OK", "action":action.name(), "data":data}),
                Err(error) => {
                    speculative = self.clone();
                    self.error(action.name(), error)
                }
            };
            if size(&result) > self.limits.action_bytes {
                // Result builders are bounded. Crossing this boundary is a harness
                // fault, not a model error, and no speculative effect is committed.
                let fault = self.error(
                    action.name(),
                    WorkbenchError::new(
                        "HARNESS_INTEGRITY",
                        "result",
                        "Action produced an unbounded result",
                    ),
                );
                let mut prospective = results.clone();
                prospective.push(fault.clone());
                prospective.extend((i + 1..actions.len()).map(|_| deferred()));
                if size(&prospective) <= self.limits.turn_bytes {
                    results.push(fault);
                } else {
                    results.push(deferred());
                }
                results.extend((i + 1..actions.len()).map(|_| deferred()));
                break;
            }
            let mut prospective = results.clone();
            prospective.push(result.clone());
            prospective.extend((i + 1..actions.len()).map(|_| deferred()));
            if size(&prospective) > self.limits.turn_bytes {
                results.extend((i..actions.len()).map(|_| deferred()));
                break;
            }
            clean &= result["status"] == "OK";
            *self = speculative;
            results.push(result);
        }
        self.batch_result(results)
    }
    fn batch_result(&self, results: Vec<Value>) -> BatchResult {
        BatchResult {
            turn: self.turn,
            results,
            candidate_revision: self.candidate_revision,
            activated: self.frozen.is_some(),
        }
    }
    fn error(&self, action: &str, error: WorkbenchError) -> Value {
        json!({"status":"ERROR", "action":action,"code":clip(&error.code,96),"location":clip(&error.location,192),"detail":clip(&error.detail,256),"candidate_revision":self.candidate_revision})
    }
    fn execute(&mut self, action: &Action, clean: bool) -> Result<Value, WorkbenchError> {
        match action {
            Action::InvalidArguments { detail, .. } => {
                Err(WorkbenchError::new("SCHEMA_ERROR", "arguments", detail))
            }
            Action::Catalog { kind, cursor } => {
                let mut rows: Vec<Value> = self
                    .visible_resources()
                    .into_iter()
                    .filter(|r| kind.as_ref().is_none_or(|k| &r.kind == k))
                    .map(|r| {
                        let revision = self.candidate.get(&r.id).map(|resource| resource.revision);
                        json!({"id":r.id,"kind":r.kind,"resource_revision":revision})
                    })
                    .collect();
                rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
                self.page(rows, &json!(["catalog", kind]), cursor.as_deref())
            }
            Action::Read {
                id,
                projection,
                cursor,
            } => {
                if let Some(trace) = self.traces.get(id) {
                    return self.page(
                        trace.clone(),
                        &json!(["trace", id, projection]),
                        cursor.as_deref(),
                    );
                }
                let row = self
                    .visible_resources()
                    .into_iter()
                    .find(|r| &r.id == id)
                    .ok_or_else(|| {
                        WorkbenchError::new("NOT_FOUND", "id", "Resource is not readable")
                    })?;
                let body = project(&row.body, projection)?;
                self.read_value(id, body, projection, cursor.as_deref())
            }
            Action::Stage {
                id,
                expected_resource_revision,
                body,
            } => self.write(id, *expected_resource_revision, body.clone()),
            Action::Patch {
                id,
                expected_resource_revision,
                merge_patch,
            } => {
                self.check_revision(id, *expected_resource_revision)?;
                if !merge_patch.is_object() || size(merge_patch) > MAX_RESOURCE_BYTES {
                    return Err(WorkbenchError::new(
                        "INVALID_PATCH",
                        "merge_patch",
                        "Merge patch must be an object within the resource byte limit",
                    ));
                }
                let mut body = self
                    .candidate
                    .get(id)
                    .ok_or_else(|| {
                        WorkbenchError::new(
                            "NOT_FOUND",
                            "id",
                            "Patch requires an existing resource",
                        )
                    })?
                    .body
                    .clone();
                merge(&mut body, merge_patch);
                self.write(id, *expected_resource_revision, body)
            }
            Action::EditModule {
                id,
                expected_resource_revision,
                old_text,
                new_text,
            } => {
                self.check_revision(id, *expected_resource_revision)?;
                let resource = self.candidate.get(id).ok_or_else(|| {
                    WorkbenchError::new("NOT_FOUND", "id", "Module does not exist")
                })?;
                if !resource.kind.is_module() {
                    return Err(WorkbenchError::new(
                        "INVALID_RESOURCE",
                        "id",
                        "Resource is not an editable module",
                    ));
                }
                let source = resource
                    .body
                    .get("source")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        WorkbenchError::new(
                            "INVALID_RESOURCE",
                            "source",
                            "Module has no source text",
                        )
                    })?;
                if old_text.is_empty()
                    || source
                        .char_indices()
                        .filter(|(i, _)| source[*i..].starts_with(old_text))
                        .count()
                        != 1
                {
                    return Err(WorkbenchError::new(
                        "EDIT_CONFLICT",
                        "old_text",
                        "Expected exactly one nonempty literal match",
                    ));
                }
                let mut body = resource.body.clone();
                body["source"] = Value::String(source.replacen(old_text, new_text, 1));
                self.write(id, *expected_resource_revision, body)
            }
            Action::UpdateNotes { content } => {
                if content.len() > MAX_NOTES_BYTES {
                    return Err(WorkbenchError::new(
                        "NOTES_TOO_LARGE",
                        "content",
                        "Working notes exceed 8192 UTF-8 bytes",
                    ));
                }
                self.notes.clone_from(content);
                self.epoch += 1;
                Ok(json!({"id":NOTES_ID,"bytes":content.len(),"digest":digest(content.as_bytes())}))
            }
            Action::SearchWorkspace {
                literal,
                scope,
                cursor,
            } => {
                if literal.is_empty() {
                    return Err(WorkbenchError::new(
                        "INVALID_ARGUMENT",
                        "literal",
                        "Search literal must not be empty",
                    ));
                }
                let mut rows = Vec::new();
                for resource in self.visible_resources() {
                    if !scope.is_empty() && !scope.iter().any(|s| resource.id.starts_with(s)) {
                        continue;
                    }
                    let searchable = if self
                        .candidate
                        .get(&resource.id)
                        .is_some_and(|r| r.kind.is_module())
                    {
                        resource.body.get("source").unwrap_or(&resource.body)
                    } else {
                        &resource.body
                    };
                    let text = searchable.as_str().map(str::to_owned).unwrap_or_else(|| {
                        serde_json::to_string_pretty(searchable).expect("JSON value")
                    });
                    for (line_index, line) in text.lines().enumerate() {
                        for (byte, _) in line.match_indices(literal) {
                            rows.push(json!({"id":resource.id,"line":line_index+1,"byte":byte,"excerpt":excerpt(line,byte,180)}));
                        }
                    }
                }
                rows.sort_by(|a, b| {
                    a["id"]
                        .as_str()
                        .cmp(&b["id"].as_str())
                        .then(a["line"].as_u64().cmp(&b["line"].as_u64()))
                        .then(a["byte"].as_u64().cmp(&b["byte"].as_u64()))
                });
                self.page(
                    rows,
                    &json!(["search_workspace", literal, scope]),
                    cursor.as_deref(),
                )
            }
            Action::Aggregate { binding_id } => {
                let binding = self
                    .candidate
                    .get(binding_id)
                    .ok_or_else(|| {
                        WorkbenchError::new("NOT_FOUND", "binding_id", "Binding is absent")
                    })?
                    .clone();
                if binding.kind != ResourceKind::ConnectorBinding {
                    return Err(WorkbenchError::new(
                        "INVALID_RESOURCE",
                        "binding_id",
                        "Resource is not a connector binding",
                    ));
                }
                if let Some((revision, receipt)) = self.aggregate_receipts.get(binding_id)
                    && *revision == binding.revision
                {
                    return Ok(receipt.clone());
                }
                let result = self
                    .backend
                    .aggregate(binding_id, &binding, &self.candidate)?;
                if result.records.iter().any(|r| {
                    !valid_id(&r.id)
                        || r.collection.is_empty()
                        || !r.body.is_object()
                        || !r.provenance.is_object()
                }) {
                    return Err(WorkbenchError::new(
                        "HARNESS_INTEGRITY",
                        "aggregate.records",
                        "Connector returned malformed projected records",
                    ));
                }
                let receipt = json!({"binding_id":binding_id,"binding_revision":binding.revision,"partition":binding.body.get("partition"),"cursor":result.cursor,"accepted":result.records.len(),"rejected":result.rejected});
                self.index.insert(binding_id.clone(), result.records);
                self.aggregate_receipts
                    .insert(binding_id.clone(), (binding.revision, receipt.clone()));
                self.epoch += 1;
                Ok(receipt)
            }
            Action::Query {
                collection,
                filter,
                group_by,
                projection,
                cursor,
            } => {
                for (path, predicate) in filter {
                    validate_query_predicate(path, predicate)?;
                }
                let records: Vec<_> = self
                    .index
                    .values()
                    .flatten()
                    .filter(|r| &r.collection == collection)
                    .cloned()
                    .collect();
                let records = self.backend.correlate(&records, &self.candidate)?;
                let records: Vec<_> = records
                    .into_iter()
                    .filter(|r| {
                        filter
                            .iter()
                            .all(|(k, v)| query_matches(field(&r.body, k), v))
                    })
                    .collect();
                let rows = if group_by.is_empty() {
                    records.into_iter().map(|r| Ok(json!({"id":r.id,"body":project(&r.body,projection)?,"provenance":r.provenance}))).collect::<Result<Vec<_>,WorkbenchError>>()?
                } else {
                    let mut groups: BTreeMap<String, (Vec<Value>, usize, BTreeSet<String>, usize)> =
                        BTreeMap::new();
                    for r in records {
                        let keys: Vec<Value> = group_by
                            .iter()
                            .map(|k| field(&r.body, k).cloned().unwrap_or(Value::Null))
                            .collect();
                        let key = serde_json::to_string(&keys).expect("JSON value");
                        let entry = groups.entry(key).or_insert((keys, 0, BTreeSet::new(), 0));
                        entry.1 += 1;
                        if let Some(person) = self.backend.person_key(&r, &self.candidate) {
                            if person.is_empty() {
                                entry.3 += 1;
                            } else {
                                entry.2.insert(person);
                            }
                        } else {
                            entry.3 += 1;
                        }
                    }
                    groups.into_values().map(|(keys,count,people,unknown)| json!({"keys":keys,"source_account_count":count,"uncorrelated_account_count":unknown,"distinct_person_count":if unknown>0 {Value::Null}else{json!(people.len())}})).collect()
                };
                self.page(
                    rows,
                    &json!(["query", collection, filter, group_by, projection]),
                    cursor.as_deref(),
                )
            }
            Action::Validate { ids } => {
                let errors = self.validate(ids);
                if errors.is_empty() {
                    Ok(
                        json!({"valid":true,"candidate_revision":self.candidate_revision,"errors":[]}),
                    )
                } else {
                    Err(self.validation_error(&errors))
                }
            }
            Action::TestConnector {
                id,
                operation,
                fixture,
            } => {
                let result =
                    self.backend
                        .test_connector(id, operation, fixture, &self.candidate)?;
                if self.fits_data("test_connector", &result) {
                    return Ok(result);
                }
                let handle = format!("fixtures/{}/result", self.traces.len() + 1);
                let bytes = serde_json::to_vec(&result).expect("JSON fixture");
                self.traces.insert(handle.clone(), vec![result]);
                Ok(json!({"result_handle":handle,"bytes":bytes.len(),"digest":digest(&bytes)}))
            }
            Action::Preview { event_ids } => {
                if self.previews_used >= self.limits.previews {
                    return Err(WorkbenchError::new(
                        "PREVIEW_LIMIT",
                        "preview",
                        "Public preview budget exhausted",
                    ));
                }
                let preview = self.backend.preview(event_ids, &self.candidate)?;
                let handle = format!("previews/{}/trace", self.previews_used + 1);
                self.traces.insert(handle.clone(), preview.trace);
                self.previews_used += 1;
                let mut summary = preview.summary;
                let proposed = json!({"preview":self.previews_used,"remaining":self.limits.previews-self.previews_used,"summary":summary,"trace_handle":handle});
                if !self.fits_data("preview", &proposed) {
                    let summary_handle = format!("previews/{}/summary", self.previews_used);
                    let bytes = serde_json::to_vec(&summary).expect("JSON preview");
                    self.traces.insert(summary_handle.clone(), vec![summary]);
                    summary = json!({"handle":summary_handle,"bytes":bytes.len(),"digest":digest(&bytes)});
                }
                Ok(
                    json!({"preview":self.previews_used,"remaining":self.limits.previews-self.previews_used,"summary":summary,"trace_handle":handle}),
                )
            }
            Action::Activate {
                expected_candidate_revision,
            } => {
                if !clean {
                    return Err(WorkbenchError::new(
                        "BATCH_PRECONDITION_FAILED",
                        "activate",
                        "Every preceding action in the batch must succeed",
                    ));
                }
                let expected = expected_candidate_revision.resolve(self.candidate_revision)?;
                if expected != self.candidate_revision {
                    return Err(WorkbenchError::new(
                        "REVISION_CONFLICT",
                        "expected_candidate_revision",
                        "Candidate revision does not match",
                    ));
                }
                let errors = self.validate(&[]);
                if !errors.is_empty() {
                    return Err(self.validation_error(&errors));
                }
                let bytes =
                    serde_json::to_vec(&canonical(&bodies(&self.candidate))).expect("JSON value");
                let frozen = FrozenProgram {
                    candidate_revision: self.candidate_revision,
                    resources: self.candidate.clone(),
                    digest: digest(&bytes),
                };
                let receipt = json!({"candidate_revision":frozen.candidate_revision,"program_digest":frozen.digest});
                self.frozen = Some(frozen);
                Ok(receipt)
            }
        }
    }
    fn check_revision(&self, id: &str, expected: u64) -> Result<(), WorkbenchError> {
        let current = self.candidate.get(id).map_or(0, |r| r.revision);
        if current != expected {
            return Err(WorkbenchError::new(
                "REVISION_CONFLICT",
                id,
                &format!(
                    "Resource revision is {current}; candidate revision is {}",
                    self.candidate_revision
                ),
            ));
        }
        Ok(())
    }
    fn write(&mut self, id: &str, expected: u64, body: Value) -> Result<Value, WorkbenchError> {
        self.check_revision(id, expected)?;
        if !valid_id(id)
            || id == NOTES_ID
            || id.starts_with("previews/")
            || id.starts_with("fixtures/")
            || self.index.values().flatten().any(|record| record.id == id)
            || self.backend.discovery().iter().any(|r| r.id == id)
        {
            return Err(WorkbenchError::new(
                "INVALID_RESOURCE",
                "id",
                "ID is reserved or is not a stable candidate resource ID",
            ));
        }
        if !body.is_object() || size(&body) > MAX_RESOURCE_BYTES {
            return Err(WorkbenchError::new(
                "INVALID_RESOURCE",
                "body",
                "Resource must be an object within the resource byte limit",
            ));
        }
        let kind = self
            .candidate
            .get(id)
            .map(|r| r.kind)
            .or_else(|| ResourceKind::infer(id, &body))
            .ok_or_else(|| {
                WorkbenchError::new(
                    "INVALID_RESOURCE_KIND",
                    "body.kind",
                    "Declare a supported typed resource kind",
                )
            })?;
        if let Some(declared) = body.get("kind")
            && serde_json::from_value::<ResourceKind>(declared.clone()).ok() != Some(kind)
        {
            return Err(WorkbenchError::new(
                "INVALID_RESOURCE_KIND",
                "body.kind",
                "Resource kind cannot change",
            ));
        }
        let revision = expected.checked_add(1).ok_or_else(|| {
            WorkbenchError::new("REVISION_OVERFLOW", id, "Resource revision overflow")
        })?;
        let next_candidate = self.candidate_revision.checked_add(1).ok_or_else(|| {
            WorkbenchError::new("REVISION_OVERFLOW", id, "Candidate revision overflow")
        })?;
        let resource = Resource {
            kind,
            revision,
            body,
        };
        let mut candidate = self.candidate.clone();
        candidate.insert(id.into(), resource.clone());
        let mut errors = local_validate(id, &resource);
        errors.extend(self.backend.validate_resource(id, &resource, &candidate));
        if !errors.is_empty() {
            return Err(self.validation_error(&errors));
        }
        self.candidate = candidate;
        self.candidate_revision = next_candidate;
        self.epoch += 1;
        if kind == ResourceKind::ConnectorBinding {
            self.index.remove(id);
            self.aggregate_receipts.remove(id);
        }
        Ok(json!({"id":id,"resource_revision":revision,"candidate_revision":next_candidate}))
    }
    fn validate(&self, ids: &[String]) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        for id in ids {
            if !self.candidate.contains_key(id) {
                errors.push(Diagnostic {
                    resource: id.clone(),
                    field: "id".into(),
                    code: "NOT_FOUND".into(),
                    message: "Candidate resource does not exist".into(),
                });
            }
        }
        for (id, resource) in &self.candidate {
            if ids.is_empty() || ids.contains(id) {
                errors.extend(local_validate(id, resource));
                errors.extend(
                    self.backend
                        .validate_resource(id, resource, &self.candidate),
                );
            }
        }
        errors.extend(self.backend.validate(&self.candidate, ids));
        errors
    }
    fn validation_error(&self, errors: &[Diagnostic]) -> WorkbenchError {
        let first = &errors[0];
        WorkbenchError::new(
            "VALIDATION_FAILED",
            &format!("{}.{}", first.resource, first.field),
            &format!(
                "{}: {} ({} diagnostic(s))",
                first.code,
                first.message,
                errors.len()
            ),
        )
    }
    fn visible_resources(&self) -> Vec<VisibleResource> {
        let mut visible: BTreeMap<String, VisibleResource> = self
            .backend
            .discovery()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        for (id, r) in &self.candidate {
            visible.insert(
                id.clone(),
                VisibleResource {
                    id: id.clone(),
                    kind: serde_json::to_value(r.kind)
                        .expect("kind")
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    body: r.body.clone(),
                },
            );
        }
        visible.insert(
            NOTES_ID.into(),
            VisibleResource {
                id: NOTES_ID.into(),
                kind: "notes".into(),
                body: Value::String(self.notes.clone()),
            },
        );
        for records in self.index.values() {
            for record in records {
                visible.insert(
                    record.id.clone(),
                    VisibleResource {
                        id: record.id.clone(),
                        kind: record.collection.clone(),
                        body: json!({"body":record.body,"provenance":record.provenance}),
                    },
                );
            }
        }
        visible.into_values().collect()
    }
    fn cursor(&self, fingerprint: &str, offset: usize, byte_offset: usize) -> String {
        serde_json::to_string(&Cursor {
            version: 1,
            epoch: self.epoch,
            fingerprint: fingerprint.into(),
            offset,
            byte_offset,
        })
        .expect("cursor serialization")
    }
    fn parse_cursor(
        &self,
        raw: Option<&str>,
        fingerprint: &str,
    ) -> Result<(usize, usize), WorkbenchError> {
        let Some(raw) = raw else {
            return Ok((0, 0));
        };
        if raw.len() > 512 {
            return Err(WorkbenchError::new(
                "INVALID_CURSOR",
                "cursor",
                "Cursor is too long",
            ));
        }
        let c: Cursor = serde_json::from_str(raw).map_err(|_| {
            WorkbenchError::new("INVALID_CURSOR", "cursor", "Malformed continuation")
        })?;
        if c.version != 1 || c.epoch != self.epoch || c.fingerprint != fingerprint {
            return Err(WorkbenchError::new(
                "STALE_CURSOR",
                "cursor",
                "Continuation does not match the current workspace and request",
            ));
        }
        Ok((c.offset, c.byte_offset))
    }
    fn read_value(
        &self,
        id: &str,
        body: Value,
        projection: &[String],
        cursor: Option<&str>,
    ) -> Result<Value, WorkbenchError> {
        let fingerprint =
            digest(&serde_json::to_vec(&json!(["read", id, projection])).expect("JSON"));
        let (_, offset) = self.parse_cursor(cursor, &fingerprint)?;
        let revision = self.candidate.get(id).map(|r| r.revision);
        let complete = json!({"id":id,"body":body,"resource_revision":revision,"candidate_revision":self.candidate_revision,"next_cursor":null});
        if cursor.is_none() && self.fits_data("read", &complete) {
            return Ok(complete);
        }
        let encoded = serde_json::to_string(&body).expect("JSON");
        if offset > encoded.len() || !encoded.is_char_boundary(offset) {
            return Err(WorkbenchError::new(
                "INVALID_CURSOR",
                "cursor",
                "Continuation offset is invalid",
            ));
        }
        self.chunk(&encoded,offset,|end,chunk|json!({"id":id,"encoding":"utf8-json","byte_offset":offset,"total_bytes":encoded.len(),"chunk":chunk,"resource_revision":revision,"candidate_revision":self.candidate_revision,"next_cursor":if end<encoded.len(){Some(self.cursor(&fingerprint,0,end))}else{None}}),"read")
    }
    fn page(
        &self,
        rows: Vec<Value>,
        request: &Value,
        cursor: Option<&str>,
    ) -> Result<Value, WorkbenchError> {
        let fingerprint = digest(&serde_json::to_vec(request).expect("JSON"));
        let (offset, byte_offset) = self.parse_cursor(cursor, &fingerprint)?;
        if offset > rows.len() {
            return Err(WorkbenchError::new(
                "INVALID_CURSOR",
                "cursor",
                "Continuation offset is invalid",
            ));
        }
        let action = match request[0].as_str().unwrap_or("read") {
            "trace" => "read",
            name => name,
        };
        let mut records = Vec::new();
        for (i, row) in rows.iter().enumerate().skip(offset) {
            let mut proposed = records.clone();
            proposed.push(row.clone());
            let next = (i + 1 < rows.len()).then(|| self.cursor(&fingerprint, i + 1, 0));
            let data = json!({"records":proposed,"next_cursor":next,"candidate_revision":self.candidate_revision});
            if byte_offset == 0 && self.fits_data(action, &data) {
                records.push(row.clone());
                continue;
            }
            if records.is_empty() {
                let encoded = serde_json::to_string(row).expect("JSON");
                if byte_offset > encoded.len() || !encoded.is_char_boundary(byte_offset) {
                    return Err(WorkbenchError::new(
                        "INVALID_CURSOR",
                        "cursor",
                        "Continuation byte offset is invalid",
                    ));
                }
                return self.chunk(&encoded,byte_offset,|end,chunk|json!({"records":[],"continuation":{"encoding":"utf8-json","record_offset":i,"byte_offset":byte_offset,"total_bytes":encoded.len(),"chunk":chunk},"next_cursor":if end<encoded.len(){Some(self.cursor(&fingerprint,i,end))}else if i+1<rows.len(){Some(self.cursor(&fingerprint,i+1,0))}else{None},"candidate_revision":self.candidate_revision}),action);
            }
            return Ok(
                json!({"records":records,"next_cursor":self.cursor(&fingerprint,i,0),"candidate_revision":self.candidate_revision}),
            );
        }
        Ok(
            json!({"records":records,"next_cursor":null,"candidate_revision":self.candidate_revision}),
        )
    }
    fn fits_data(&self, action: &str, data: &Value) -> bool {
        size(&json!({"status":"OK","action":action,"data":data})) <= self.limits.action_bytes
    }
    fn chunk<F: Fn(usize, &str) -> Value>(
        &self,
        text: &str,
        offset: usize,
        build: F,
        action: &str,
    ) -> Result<Value, WorkbenchError> {
        let mut boundaries: Vec<usize> = text[offset..]
            .char_indices()
            .map(|(at, _)| offset + at)
            .take_while(|at| *at <= offset + self.limits.action_bytes)
            .collect();
        if text.len() <= offset + self.limits.action_bytes {
            boundaries.push(text.len());
        }
        if boundaries.is_empty() {
            boundaries.push(offset);
        }
        let mut low = 0;
        let mut high = boundaries.len();
        let mut best = None;
        while low < high {
            let mid = low + (high - low) / 2;
            let end = boundaries[mid];
            let value = build(end, &text[offset..end]);
            if self.fits_data(action, &value) {
                best = Some(value);
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        best.ok_or_else(|| {
            WorkbenchError::new(
                "HARNESS_INTEGRITY",
                "result",
                "Continuation envelope exceeds the action result cap",
            )
        })
    }
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 192
        && !id.starts_with('/')
        && id
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
        && !id.chars().any(char::is_control)
}
fn local_validate(id: &str, resource: &Resource) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    if !resource.body.is_object() {
        errors.push(Diagnostic {
            resource: id.into(),
            field: "body".into(),
            code: "TYPE_ERROR".into(),
            message: "Expected an object".into(),
        });
    }
    if resource.kind.is_module()
        && resource
            .body
            .get("source")
            .and_then(Value::as_str)
            .is_none()
    {
        errors.push(Diagnostic {
            resource: id.into(),
            field: "source".into(),
            code: "TYPE_ERROR".into(),
            message: "Expected UTF-8 Starlark source".into(),
        });
    }
    errors
}
fn merge(target: &mut Value, patch: &Value) {
    if let Value::Object(patch) = patch {
        if !target.is_object() {
            *target = json!({});
        }
        let target = target.as_object_mut().expect("object");
        for (key, value) in patch {
            if value.is_null() {
                target.remove(key);
            } else {
                merge(target.entry(key.clone()).or_insert(Value::Null), value);
            }
        }
    } else {
        *target = patch.clone();
    }
}
fn field<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |v, k| v.get(k))
}
fn validate_query_predicate(path: &str, predicate: &Value) -> Result<(), WorkbenchError> {
    let Some(map) = predicate
        .as_object()
        .filter(|m| m.keys().any(|k| k.starts_with('$')))
    else {
        return Ok(());
    };
    let valid = !map.is_empty()
        && map.iter().all(|(key, value)| match key.as_str() {
            "$eq" => true,
            "$exists" => value.is_boolean(),
            "$gt" | "$gte" | "$lt" | "$lte" => value.is_number() || value.is_string(),
            _ => false,
        })
        && (!map.contains_key("$exists") || map.len() == 1);
    if valid {
        Ok(())
    } else {
        Err(WorkbenchError::new(
            "INVALID_FILTER",
            path,
            "Use $eq, $exists alone, or numeric/string $gt/$gte/$lt/$lte",
        ))
    }
}
fn query_matches(actual: Option<&Value>, predicate: &Value) -> bool {
    let Some(map) = predicate
        .as_object()
        .filter(|m| m.keys().any(|k| k.starts_with('$')))
    else {
        return actual == Some(predicate);
    };
    map.iter()
        .all(|(operator, expected)| match operator.as_str() {
            "$exists" => actual.is_some() == expected.as_bool().unwrap_or(false),
            "$eq" => actual == Some(expected),
            "$gt" | "$gte" | "$lt" | "$lte" => {
                let order = actual.and_then(|value| query_order(value, expected));
                match operator.as_str() {
                    "$gt" => order == Some(std::cmp::Ordering::Greater),
                    "$gte" => matches!(
                        order,
                        Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                    ),
                    "$lt" => order == Some(std::cmp::Ordering::Less),
                    _ => matches!(
                        order,
                        Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                    ),
                }
            }
            _ => false,
        })
}
fn query_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    if let (Some(a), Some(b)) = (a.as_str(), b.as_str()) {
        return Some(a.cmp(b));
    }
    let integer = |v: &Value| {
        v.as_i64()
            .map(i128::from)
            .or_else(|| v.as_u64().map(i128::from))
    };
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => Some(a.cmp(&b)),
        (Some(a), None) => Some(compare_integer_float(a, b.as_f64()?)),
        (None, Some(b)) => Some(compare_integer_float(b, a.as_f64()?).reverse()),
        (None, None) => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}
fn compare_integer_float(integer: i128, float: f64) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Equal, Greater, Less};
    // JSON integer values are limited to i64/u64. These bounds are exactly
    // representable in f64, so the cast below is safe and loses no ordering.
    if float >= 18_446_744_073_709_551_616.0 {
        return Less;
    }
    if float < -9_223_372_036_854_775_808.0 {
        return Greater;
    }
    match integer.cmp(&(float.trunc() as i128)) {
        Equal if float.fract() > 0.0 => Less,
        Equal if float.fract() < 0.0 => Greater,
        order => order,
    }
}
fn project(body: &Value, projection: &[String]) -> Result<Value, WorkbenchError> {
    if projection.is_empty() {
        return Ok(body.clone());
    }
    let mut result = serde_json::Map::new();
    for path in projection {
        let value = field(body, path).ok_or_else(|| {
            WorkbenchError::new("UNKNOWN_FIELD", path, "Projected field does not exist")
        })?;
        result.insert(path.clone(), value.clone());
    }
    Ok(Value::Object(result))
}
fn size(value: &impl Serialize) -> usize {
    serde_json::to_vec(value)
        .expect("serializable workbench value")
        .len()
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn clip(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].into()
}
fn excerpt(text: &str, at: usize, max: usize) -> String {
    let mut start = at.saturating_sub(max / 3);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    clip(&text[start..], max)
}
fn deferred() -> Value {
    json!({"status":"DEFERRED","reason":"TURN_OUTPUT_CAP","detail":"re-issue next turn"})
}
/// Reversible wire wrappers for the finite legacy Dev resource vocabulary.
/// New resource kinds must use object bodies directly.
pub fn wrap_body(id: &str, value: &Value) -> Value {
    if value.is_object() {
        return value.clone();
    }
    if (id.starts_with("modules/")
        || id.starts_with("gateway_modules/")
        || id.starts_with("harness_modules/"))
        && value.is_string()
    {
        return json!({"source":value});
    }
    if id == "workforce/rules" && value.is_array() {
        return json!({"rules":value});
    }
    if matches!(
        id,
        "eligible_resources"
            | "prohibited_resources"
            | "approval_resources"
            | "reviewers"
            | "eligible_approval_reviewers"
            | "conflicted_approval_reviewers"
            | "duty_resources"
    ) && value.is_array()
    {
        return json!({"items":value});
    }
    if matches!(id, "mining_threshold_bps" | "lease_duration") && value.is_number() {
        return json!({"value":value});
    }
    value.clone()
}
fn unwrap_body(id: &str, value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return value.clone();
    };
    if map.len() != 1 {
        return value.clone();
    }
    if (id.starts_with("modules/")
        || id.starts_with("gateway_modules/")
        || id.starts_with("harness_modules/"))
        && map.get("source").is_some_and(Value::is_string)
    {
        return map["source"].clone();
    }
    if id == "workforce/rules" && map.get("rules").is_some_and(Value::is_array) {
        return map["rules"].clone();
    }
    if matches!(
        id,
        "eligible_resources"
            | "prohibited_resources"
            | "approval_resources"
            | "reviewers"
            | "eligible_approval_reviewers"
            | "conflicted_approval_reviewers"
            | "duty_resources"
    ) && map.get("items").is_some_and(Value::is_array)
    {
        return map["items"].clone();
    }
    if matches!(id, "mining_threshold_bps" | "lease_duration")
        && map.get("value").is_some_and(Value::is_number)
    {
        return map["value"].clone();
    }
    value.clone()
}
/// Canonical replay representation shared by activation and independent replay.
pub fn canonical_program_bodies(program: &Value) -> Value {
    match program.as_object() {
        Some(map) => canonical(&Value::Object(
            map.iter()
                .map(|(id, value)| (id.clone(), unwrap_body(id, &wrap_body(id, value))))
                .collect(),
        )),
        None => canonical(program),
    }
}
pub fn program_digest(program: &Value) -> String {
    digest(&serde_json::to_vec(&canonical_program_bodies(program)).expect("JSON program"))
}
fn bodies(candidate: &Candidate) -> Value {
    canonical_program_bodies(&Value::Object(
        candidate
            .iter()
            .map(|(id, r)| (id.clone(), r.body.clone()))
            .collect(),
    ))
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), canonical(v)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
        _ => value.clone(),
    }
}
#[cfg(test)]
#[path = "workbench/tests.rs"]
mod tests;
