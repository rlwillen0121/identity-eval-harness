//! Target-owned authorization for an exact synthetic resource read.
use super::{
    DriverError, DriverProfile, DriverResponse, DriverResult, DriverSnapshot, ServiceConfig,
    server::HttpReply, soap, types::valid_id, verify_observation,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedReadRequest {
    pub person: String,
    pub account: String,
    pub operation: String,
    pub resource: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedReadScope {
    pub path: String,
    pub caller: String,
    pub grant_id: String,
    pub request: ProtectedReadRequest,
    pub protected_resource: ProtectedResource,
}

impl ProtectedReadScope {
    pub(super) fn validate(&self, config: &ServiceConfig) -> DriverResult<()> {
        let valid_path = self
            .path
            .strip_prefix('/')
            .is_some_and(|path| path.split('/').all(valid_id))
            && self.path != config.path
            && !self.path.starts_with(&format!("{}/", config.path));
        let caller_count = config
            .credentials
            .iter()
            .filter(|credential| credential.identity == self.caller)
            .count();
        let scoped_caller = config.credentials.iter().any(|credential| {
            credential.identity == self.caller
                && credential.read
                && !credential.write
                && config
                    .credentials
                    .iter()
                    .filter(|other| other.bearer == credential.bearer)
                    .count()
                    == 1
        });
        if config.source_only
            || !matches!(
                config.profile,
                DriverProfile::PaginatedRest | DriverProfile::Soap
            )
            || !valid_path
            || !valid_id(&self.grant_id)
            || caller_count != 1
            || !scoped_caller
            || self.protected_resource.account != self.request.account
            || self.protected_resource.resource != self.request.resource
            || self.protected_resource.data.is_null()
            || [
                &self.request.person,
                &self.request.account,
                &self.request.operation,
                &self.request.resource,
            ]
            .iter()
            .any(|value| value.trim().is_empty() || value.chars().any(char::is_control))
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn wire_request(&self, profile: &DriverProfile) -> Value {
        if *profile == DriverProfile::Soap {
            let fields = BTreeMap::from([
                ("person".into(), self.request.person.clone()),
                ("account".into(), self.request.account.clone()),
                ("operation".into(), self.request.operation.clone()),
                ("resource".into(), self.request.resource.clone()),
            ]);
            soap::soap_request("ReadProtectedResource", &fields)
        } else {
            json!(self.request)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedReadReceipt {
    pub system: String,
    pub partition: String,
    pub tick: u64,
    pub caller: String,
    pub request: ProtectedReadRequest,
    pub grant_id: String,
    pub target_sha256: String,
    pub record: Option<ProtectedResource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedResource {
    pub account: String,
    pub resource: String,
    pub data: Value,
}

fn invalid() -> DriverError {
    DriverError::Invalid("Invalid protected target read evidence".into())
}

fn receipt(
    scope: &ProtectedReadScope,
    snapshot: &DriverSnapshot,
) -> DriverResult<ProtectedReadReceipt> {
    let observation = verify_observation(snapshot)?;
    let request = &scope.request;
    let matching_grant = snapshot.rows.iter().any(|row| {
        row["id"] == scope.grant_id
            && row["person"] == request.person
            && row["account"] == request.account
            && row["target"] == snapshot.system
            && row["operation"] == request.operation
            && row["resource"] == request.resource
            && row["enabled"] == true
    });
    Ok(ProtectedReadReceipt {
        system: snapshot.system.clone(),
        partition: snapshot.partition.clone(),
        tick: snapshot.tick,
        caller: scope.caller.clone(),
        request: request.clone(),
        grant_id: scope.grant_id.clone(),
        target_sha256: observation.snapshot_digest,
        record: matching_grant.then(|| scope.protected_resource.clone()),
    })
}

pub(super) fn serve(
    scope: &ProtectedReadScope,
    snapshot: &DriverSnapshot,
    body: &Value,
) -> HttpReply {
    let request = if snapshot.profile == DriverProfile::Soap {
        soap::protected_read_request(body).ok()
    } else {
        serde_json::from_value(body.clone()).ok()
    };
    if request.as_ref() != Some(&scope.request) {
        return HttpReply::error(403, "protected_read_scope_mismatch");
    }
    let Ok(evidence) = receipt(scope, snapshot) else {
        return HttpReply::error(500, "invalid_target_state");
    };
    let status = if evidence.record.is_some() { 200 } else { 403 };
    let body = json!(evidence);
    if snapshot.profile == DriverProfile::Soap {
        soap::protected_read_reply(status, &body)
    } else {
        HttpReply::json(status, body)
    }
}

/// Verify the scoped caller's native response against an independent same-tick
/// target observation. The caller binds any matching grant journal to its
/// installed candidate, causal input and operation.
pub fn verify_protected_read(
    scope: &ProtectedReadScope,
    snapshot: &DriverSnapshot,
    response: &DriverResponse,
) -> DriverResult<ProtectedReadReceipt> {
    let body = if snapshot.profile == DriverProfile::Soap {
        soap::parse_protected_read_reply(&response.body).map_err(|_| invalid())?
    } else {
        response.body.clone()
    };
    let observed: ProtectedReadReceipt = serde_json::from_value(body)?;
    let expected = receipt(scope, snapshot)?;
    let status = if expected.record.is_some() { 200 } else { 403 };
    if observed != expected || response.status != status {
        return Err(invalid());
    }
    Ok(observed)
}
