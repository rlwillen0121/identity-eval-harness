//! Public workbench resource shapes and incremental structural validation.
//! Schemas describe types, not expected decisions, source rows, or sealed answers.
use crate::{
    companies::DevCompany,
    workbench::{Candidate, Diagnostic, Resource, ResourceKind},
};
use serde_json::{Value, json};

fn string() -> Value {
    json!({"type":"string"})
}
fn boolean() -> Value {
    json!({"type":"boolean"})
}
fn integer() -> Value {
    json!({"type":"integer"})
}
fn strings() -> Value {
    json!({"type":"array","items":{"type":"string"}})
}
fn object(fields: &[(&str, Value)]) -> Value {
    json!({"type":"object","properties":fields.iter().map(|(k,v)|((*k).to_owned(),v.clone())).collect::<serde_json::Map<String,Value>>()})
}
fn array(item: Value) -> Value {
    json!({"type":"array","items":item})
}
fn map(item: Value) -> Value {
    json!({"type":"object","additionalProperties":item})
}
fn review_remediation() -> Value {
    json!({
        "type":"array",
        "description":"Candidate-owned execution of accepted access-review findings from company/handbook.access_review_policy. Each revoke entry authorizes disabling only the reviewed subject's own grant on that target/resource at the review deadline. Missing or empty performs no remediation write.",
        "items":{
            "type":"object",
            "additionalProperties":false,
            "required":["target","resource","decision"],
            "properties":{
                "target":{"type":"string"},
                "resource":{"type":"string"},
                "decision":{"type":"string","enum":["revoke","retain"]}
            }
        }
    })
}
fn binding() -> Value {
    let response_pointer = json!({"type":"string","format":"json-pointer"});
    object(&[
        ("system", string()),
        ("partition", string()),
        ("path", string()),
        ("credential_handle", string()),
        ("collection", string()),
        ("driver", string()),
        ("protocol", string()),
        (
            "synchronization",
            object(&[
                ("snapshot_path", string()),
                ("changes_path", string()),
                ("records_path", response_pointer.clone()),
                ("continuation_path", response_pointer.clone()),
                ("checkpoint_path", response_pointer),
            ]),
        ),
        ("base_dn", string()),
        ("group_dn", string()),
        (
            "fields",
            map(json!({"anyOf":[{"type":"string"},{"type":"array","items":{"type":"string"}}]})),
        ),
    ])
}
fn correlation() -> Value {
    object(&[
        (
            "crosswalk",
            array(object(&[
                ("namespace", string()),
                ("key", strings()),
                ("person", string()),
            ])),
        ),
        ("authority", map(strings())),
        (
            "end_handling",
            json!({"type":"string","enum":["clock","event_only"]}),
        ),
        (
            "effective_dates",
            json!({"type":"string","enum":["enforce","ignore"]}),
        ),
        (
            "version_order",
            json!({"type":"string","enum":["effective_time","delivery_order"]}),
        ),
        (
            "match_attribute",
            json!({"type":"string","enum":["crosswalk","email"]}),
        ),
    ])
}
fn rules() -> Value {
    object(&[
        ("revoke_removed", boolean()),
        (
            "unmatched_accounts",
            json!({"type":"string","enum":["preserve","disable"]}),
        ),
        (
            "rules",
            array(object(&[
                ("source", string()),
                ("attribute", string()),
                ("equals", string()),
                ("target", string()),
                ("resource", string()),
            ])),
        ),
    ])
}
fn workforce() -> Value {
    object(&[
        (
            "request_default",
            json!({"type":"string","enum":["evaluate","allow","deny"]}),
        ),
        (
            "recheck_authority_on_fulfillment",
            json!({"type":"boolean","default":true,"description":"Recheck authoritative sponsor status at ordinary request fulfillment."}),
        ),
        (
            "approved_fulfillment",
            json!({"type":"array","description":"Optional allowlist of resource-scoped target operations for approved requests. Omit for legacy stored-program behavior; an explicit empty list denies approved fulfillment.","items":{"type":"object","properties":{"target":{"type":"string"},"resource":{"type":"string"},"allowed_operations":{"type":"array","items":{"type":"string"}}}}}),
        ),
        (
            "eligible_approval_reviewers",
            json!({"type":"array","description":"Required allowlist of independent approver identity handles from company/handbook.approval_policy. Missing or empty denies approval; for example forge-reviewer-1.","items":{"type":"string"}}),
        ),
        (
            "conflicted_approval_reviewers",
            json!({"type":"array","description":"Required current conflict inventory from company/handbook.approval_policy. Missing denies approval; explicit empty means no known conflicts. A handle with the privileged target grant, such as forge-worker-2, must remain pending.","items":{"type":"string"}}),
        ),
        ("review_remediation", review_remediation()),
        ("eligible_resources", strings()),
        ("prohibited_resources", strings()),
        ("approval_resources", strings()),
        ("reviewers", strings()),
        ("duty_resources", strings()),
        (
            "mining_threshold_bps",
            json!({"type":"integer","minimum":0,"maximum":10000}),
        ),
        ("lease_duration", integer()),
        ("required_context", map(string())),
    ])
}
fn predicate() -> Value {
    let leaf = object(&[("attribute", string()), ("equals", string())]);
    object(&[
        ("attribute", string()),
        ("equals", string()),
        ("allow_all", boolean()),
        ("all_of", array(leaf.clone())),
        ("deny_if", leaf),
    ])
}
fn key_windows() -> Value {
    array(object(&[
        ("key", string()),
        ("from", integer()),
        ("until", integer()),
    ]))
}
fn federation() -> Value {
    object(&[
        ("protocol", json!({"type":"string","enum":["saml","oidc"]})),
        ("issuer", string()),
        ("tenant", string()),
        ("application", string()),
        ("audience", string()),
        ("namespace", string()),
        ("subject_claim", string()),
        ("keys", key_windows()),
        ("require_managed_device", boolean()),
        ("require_mfa", boolean()),
        ("max_assertion_lifetime", integer()),
        ("allowed_clock_skew", integer()),
    ])
}
fn oauth() -> Value {
    object(&[
        ("issuer", string()),
        ("tenant", string()),
        ("client", string()),
        ("resource_audience", string()),
        ("required_scope", string()),
        ("keys", key_windows()),
    ])
}
fn cloud() -> Value {
    let stmt = object(&[
        ("principal", string()),
        ("action", string()),
        ("resource", string()),
        ("allow", boolean()),
    ]);
    object(&[
        ("role_trust", map(strings())),
        ("inherited_roles", map(strings())),
        ("identity_grants", array(stmt.clone())),
        ("resource_grants", array(stmt)),
    ])
}
fn cutover() -> Value {
    let phase = object(&[
        ("id", string()),
        ("depends_on", strings()),
        ("source_binding", string()),
        ("target_binding", string()),
        ("writer", string()),
    ]);
    let bps = json!({"type":"integer","minimum":0,"maximum":10000});
    object(&[
        ("phases", array(phase)),
        ("rollback_revision", string()),
        ("rollback_writer", string()),
        ("pilot_phase", string()),
        ("retirement_phase", string()),
        ("rollback_phase", string()),
        ("pilot_threshold_bps", bps.clone()),
        ("observation_threshold_bps", bps),
        ("observation_start", integer()),
        ("observation_end", integer()),
        ("recovery_deadline", integer()),
        ("retirement_deadline", integer()),
        ("permitted_readers", strings()),
    ])
}
fn tenant_policy() -> Value {
    let mode = json!({"type":"string","enum":["block","continue"]});
    object(&[
        ("hook_failure_mode", mode.clone()),
        ("sandbox_fallback_policy", mode),
    ])
}
fn a2a_route() -> Value {
    object(&[
        ("receiver_id", string()),
        ("interface_url", string()),
        ("skill_id", string()),
        ("operation", string()),
    ])
}
fn governance() -> Value {
    object(&[
        ("gateway_module", string()),
        ("harness_module", string()),
        (
            "hooks",
            object(&[("gateway", string()), ("harness", string())]),
        ),
        ("tenant_policy", tenant_policy()),
        ("a2a_route", a2a_route()),
    ])
}
fn security_hold_policy() -> Value {
    object(&[
        ("source_binding", string()),
        ("target_binding", string()),
        ("resource", string()),
        ("status_field", string()),
        ("block_value", string()),
        ("clear_value", string()),
    ])
}
fn reconciliation() -> Value {
    json!({"type":"object","required":["targets"],"properties":{"targets":{"type":"array","items":{"type":"object","required":["binding","resources"],"properties":{"binding":{"type":"string"},"resources":{"type":"array","items":{"type":"string"}}},"additionalProperties":false}}},"additionalProperties":false})
}
fn shape(id: &str, kind: ResourceKind) -> Value {
    match id {
        "workforce/correlation" => correlation(),
        "workforce/rules" => rules(),
        "workforce_policy" => workforce(),
        "policies/company" | "company_policy" => predicate(),
        "federation_policy" | "oidc_policy" => federation(),
        "oauth_policy" => oauth(),
        "cloud_policy" => cloud(),
        "cutover_plan" => cutover(),
        "governance" => governance(),
        "routes/a2a_receiver" => a2a_route(),
        "policies/agent_tenant" => tenant_policy(),
        "eligible_resources"
        | "prohibited_resources"
        | "approval_resources"
        | "reviewers"
        | "eligible_approval_reviewers"
        | "conflicted_approval_reviewers"
        | "duty_resources" => strings(),
        "mining_threshold_bps" => json!({"type":"integer","minimum":0,"maximum":10000}),
        "lease_duration" => integer(),
        "required_context" => map(string()),
        _ => match kind {
            ResourceKind::ConnectorBinding => binding(),
            ResourceKind::CorrelationRule => correlation(),
            ResourceKind::GatewayModule | ResourceKind::HarnessModule => {
                object(&[("source", string())])
            }
            ResourceKind::HookRegistration => {
                object(&[("gateway", string()), ("harness", string())])
            }
            _ => json!({"type":"object"}),
        },
    }
}
fn descriptors() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        ("connector_binding", "bindings/<system>", binding()),
        ("correlation", "workforce/correlation", correlation()),
        ("workforce_rules", "workforce/rules", rules()),
        ("workforce_policy", "workforce_policy", workforce()),
        ("company_policy", "policies/company", predicate()),
        ("federation_policy", "federation_policy", federation()),
        ("oidc_policy", "oidc_policy", federation()),
        ("oauth_policy", "oauth_policy", oauth()),
        ("cloud_policy", "cloud_policy", cloud()),
        ("cutover_plan", "cutover_plan", cutover()),
        ("governance", "governance", governance()),
        ("a2a_route", "routes/a2a_receiver", a2a_route()),
        ("module", "modules/<name>", object(&[("source", string())])),
        (
            "agent_tenant_policy",
            "policies/agent_tenant",
            tenant_policy(),
        ),
        (
            "agent_hooks",
            "hooks/agent",
            object(&[("gateway", string()), ("harness", string())]),
        ),
    ]
}
fn descriptors_for(company: &DevCompany) -> Vec<(&'static str, &'static str, Value)> {
    let mut descriptors = descriptors();
    if company.topology["security_hold_publication"]["version"] == "cedar-security-hold/2" {
        descriptors.push((
            "security_hold_policy",
            "policies/security_hold",
            security_hold_policy(),
        ));
    }
    if company.d1_reconciliation_version.is_scoped() {
        descriptors.push((
            "d1_reconciliation",
            "workforce/reconciliation",
            reconciliation(),
        ));
    }
    descriptors
}
/// Public type catalog; placeholders are schema types rather than a solution.
pub fn reference(company: &DevCompany) -> Value {
    let mut body = json!({"company":company.id,"format":"incremental_resource_types_v1","description":"Editable shapes. Missing fields are allowed while staging; completion and operational outcomes are evaluated separately.","resources":descriptors_for(company).into_iter().map(|(_,id,shape)|(id.to_owned(),shape)).collect::<serde_json::Map<String,Value>>()});
    if company.d1_reconciliation_version.is_scoped() {
        body["source_content_version"] = json!("scoped/1");
    }
    body
}
/// Compact discovery index. Full editable shapes remain individually readable
/// through their `schemas/<kind>` artifacts and are charged there exactly once.
pub fn discovery_index(company: &DevCompany) -> Value {
    let resources = descriptors_for(company)
        .into_iter()
        .map(|(name, resource, _)| (resource.to_owned(), json!(format!("schemas/{name}"))))
        .collect::<serde_json::Map<String, Value>>();
    let mut body = json!({
        "company":company.id,
        "format":"incremental_resource_type_index_v1",
        "description":"Map each editable resource ID to its individually readable shape in schemas/<kind>.",
        "resources":resources
    });
    if company.d1_reconciliation_version.is_scoped() {
        body["source_content_version"] = json!("scoped/1");
    }
    body
}
/// Small individually readable views of the exact same public type catalog.
pub fn schema_references() -> Vec<(String, Value)> {
    descriptors().into_iter().map(|(name, resource, shape)| {
        (format!("schemas/{name}"), json!({"resource":resource,"shape":shape,"runtime_abi":if matches!(name,"module"|"agent_hooks"|"agent_tenant_policy"|"a2a_route"|"governance") {Some("reference/agent-runtime")} else {None}}))
    }).collect()
}
pub fn schema_references_for(company: &DevCompany) -> Vec<(String, Value)> {
    descriptors_for(company).into_iter().map(|(name, resource, shape)| {
        (format!("schemas/{name}"), json!({"resource":resource,"shape":shape,"runtime_abi":if matches!(name,"module"|"agent_hooks"|"agent_tenant_policy"|"a2a_route"|"governance") {Some("reference/agent-runtime")} else {None}}))
    }).collect()
}
fn check(id: &str, path: &str, value: &Value, schema: &Value, out: &mut Vec<Diagnostic>) {
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        if options.iter().any(|option| {
            let mut errors = Vec::new();
            check(id, path, value, option, &mut errors);
            errors.is_empty()
        }) {
            return;
        }
        out.push(Diagnostic {
            resource: id.into(),
            field: path.into(),
            code: "invalid_type".into(),
            message: "value does not match any documented type".into(),
        });
        return;
    }
    let typ = schema["type"].as_str().unwrap_or("");
    let valid = match typ {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        _ => true,
    };
    if !valid {
        out.push(Diagnostic {
            resource: id.into(),
            field: path.into(),
            code: "invalid_type".into(),
            message: format!("expected {typ}"),
        });
        return;
    }
    if let Some(options) = schema["enum"].as_array()
        && !options.contains(value)
    {
        out.push(Diagnostic {
            resource: id.into(),
            field: path.into(),
            code: "invalid_value".into(),
            message: "value is not one of the documented options".into(),
        });
    }
    if let Some(number) = value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
    {
        let min = schema["minimum"].as_i64().map(i128::from);
        let max = schema["maximum"].as_i64().map(i128::from);
        if min.is_some_and(|x| number < x) || max.is_some_and(|x| number > x) {
            out.push(Diagnostic {
                resource: id.into(),
                field: path.into(),
                code: "out_of_range".into(),
                message: "value is outside the documented range".into(),
            });
        }
    }
    if let (Some(required), Some(map)) = (
        schema.get("required").and_then(Value::as_array),
        value.as_object(),
    ) {
        for field in required.iter().filter_map(Value::as_str) {
            if !map.contains_key(field) {
                out.push(Diagnostic {
                    resource: id.into(),
                    field: if path.is_empty() {
                        field.to_owned()
                    } else {
                        format!("{path}.{field}")
                    },
                    code: "missing_required".into(),
                    message: "required field is missing".into(),
                });
            }
        }
    }
    if let Some(map) = value.as_object() {
        for (key, child) in map {
            let next = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            if let Some(sub) = schema.get("properties").and_then(|p| p.get(key)) {
                check(id, &next, child, sub, out);
            } else if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                out.push(Diagnostic {
                    resource: id.into(),
                    field: next,
                    code: "additional_property".into(),
                    message: "additional property is not allowed".into(),
                });
            } else if let Some(sub) = schema.get("additionalProperties") {
                check(id, &next, child, sub, out);
            }
        }
    }
    if let (Some(values), Some(item)) = (value.as_array(), schema.get("items")) {
        for (index, child) in values.iter().enumerate() {
            check(id, &format!("{path}[{index}]"), child, item, out);
        }
    }
}
/// Validate fields that exist. Empty objects and arrays remain structurally valid,
/// so an in-progress configuration or intentional ablation can be inspected.
pub fn validate(id: &str, resource: &Resource, _candidate: &Candidate) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    check(id, "", &resource.body, &shape(id, resource.kind), &mut out);
    if matches!(
        resource.kind,
        ResourceKind::GatewayModule | ResourceKind::HarnessModule
    ) && let Some(source) = resource.body.get("source").and_then(Value::as_str)
        && let Err(error) = crate::governance::validate_module(source)
    {
        out.push(Diagnostic {
            resource: id.into(),
            field: "source".into(),
            code: "starlark_compile_error".into(),
            message: error,
        });
    }
    out
}

pub fn validate_for(
    company: &DevCompany,
    id: &str,
    resource: &Resource,
    candidate: &Candidate,
) -> Vec<Diagnostic> {
    if id == "policies/security_hold"
        && company.topology["security_hold_publication"]["version"] == "cedar-security-hold/2"
    {
        let mut diagnostics = Vec::new();
        check(
            id,
            "",
            &resource.body,
            &security_hold_policy(),
            &mut diagnostics,
        );
        return diagnostics;
    }
    if id != "workforce/reconciliation" {
        return validate(id, resource, candidate);
    }
    if !company.d1_reconciliation_version.is_scoped() {
        return vec![Diagnostic {
            resource: id.into(),
            field: "source_content_version".into(),
            code: "unsupported_version".into(),
            message: "this source pack does not declare scoped/1 reconciliation".into(),
        }];
    }
    let mut diagnostics = Vec::new();
    check(id, "", &resource.body, &reconciliation(), &mut diagnostics);
    diagnostics.extend(validate_reconciliation_targets(
        company,
        candidate,
        &resource.body,
    ));
    diagnostics
}

fn validate_reconciliation_targets(
    company: &DevCompany,
    candidate: &Candidate,
    body: &Value,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if let Err(error) = crate::companies::d1_reconciliation_entitlements(company) {
        return vec![Diagnostic {
            resource: "workforce/reconciliation".into(),
            field: "source_content_version".into(),
            code: "invalid_source_contract".into(),
            message: error.to_string(),
        }];
    }
    let declared: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = company
        .topology["resource_catalog"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((
                entry["target"].as_str()?.to_owned(),
                entry["resource"].as_str()?.to_owned(),
            ))
        })
        .fold(
            std::collections::BTreeMap::new(),
            |mut map, (target, resource)| {
                map.entry(target)
                    .or_insert_with(std::collections::BTreeSet::new)
                    .insert(resource);
                map
            },
        );
    let mut seen_bindings = std::collections::BTreeSet::new();
    let mut seen_pairs = std::collections::BTreeSet::new();
    for (index, target) in body["targets"].as_array().into_iter().flatten().enumerate() {
        let binding = target["binding"].as_str().unwrap_or_default();
        let Some(target_id) = binding.strip_prefix("bindings/") else {
            diagnostics.push(Diagnostic {
                resource: "workforce/reconciliation".into(),
                field: format!("targets[{index}].binding"),
                code: "binding_out_of_scope".into(),
                message: "target binding must name a declared target connector".into(),
            });
            continue;
        };
        let target_info = company.topology["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|target| target["id"] == target_id);
        if !["business", "directory"].contains(&target_id)
            || target_info.is_none()
            || !declared.contains_key(target_id)
        {
            diagnostics.push(Diagnostic {
                resource: "workforce/reconciliation".into(),
                field: format!("targets[{index}].binding"),
                code: "binding_out_of_scope".into(),
                message: "binding does not name a supported native D1 target".into(),
            });
        } else if let Some(target_info) = target_info {
            let installed = candidate.get(binding).is_some_and(|resource| {
                resource.kind == ResourceKind::ConnectorBinding
                    && resource.body["system"] == target_id
                    && resource.body["partition"] == target_info["partition"]
                    && resource.body["path"] == target_info["path"]
                    && resource.body["credential_handle"] == target_info["credential_handle"]
            });
            if !installed {
                diagnostics.push(Diagnostic {
                    resource: "workforce/reconciliation".into(),
                    field: format!("targets[{index}].binding"),
                    code: "binding_not_installed".into(),
                    message: "target binding must be present and match the installed target".into(),
                });
            }
        }
        if !seen_bindings.insert(binding.to_owned()) {
            diagnostics.push(Diagnostic {
                resource: "workforce/reconciliation".into(),
                field: format!("targets[{index}].binding"),
                code: "duplicate_binding".into(),
                message: "each target binding may appear only once".into(),
            });
        }
        for (resource_index, resource) in target["resources"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let name = resource.as_str().unwrap_or_default();
            let pair = (target_id.to_owned(), name.to_owned());
            if !declared
                .get(target_id)
                .is_some_and(|resources| resources.contains(name))
            {
                diagnostics.push(Diagnostic {
                    resource: "workforce/reconciliation".into(),
                    field: format!("targets[{index}].resources[{resource_index}]"),
                    code: "resource_out_of_scope".into(),
                    message: "resource is not in the declared D1 entitlement catalog".into(),
                });
            }
            if !seen_pairs.insert(pair) {
                diagnostics.push(Diagnostic {
                    resource: "workforce/reconciliation".into(),
                    field: format!("targets[{index}].resources[{resource_index}]"),
                    code: "duplicate_resource".into(),
                    message: "a target resource may appear only once".into(),
                });
            }
        }
    }
    diagnostics
}

pub fn validate_explicit_reconciliation_reference(
    company: &DevCompany,
    reference: &Value,
) -> Result<(), String> {
    let Some(body) = reference.get("workforce/reconciliation") else {
        return Err("explicit scoped/1 operator reference omits workforce/reconciliation".into());
    };
    let mut candidate = Candidate::new();
    for (id, body) in reference.as_object().into_iter().flatten() {
        if id.starts_with("bindings/") {
            candidate.insert(
                id.clone(),
                Resource {
                    kind: ResourceKind::ConnectorBinding,
                    revision: 0,
                    body: body.clone(),
                },
            );
        }
    }
    let mut diagnostics = Vec::new();
    check(
        "workforce/reconciliation",
        "",
        body,
        &reconciliation(),
        &mut diagnostics,
    );
    diagnostics.extend(validate_reconciliation_targets(company, &candidate, body));
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics
            .into_iter()
            .map(|diagnostic| format!("{}: {}", diagnostic.field, diagnostic.message))
            .collect::<Vec<_>>()
            .join("; "))
    }
}

/// Check complete source-binding scope using the public inventory. Incomplete
/// bindings remain stageable and will receive import diagnostics when exercised.
pub fn validate_deployment(company: &DevCompany, candidate: &Candidate) -> Vec<Diagnostic> {
    let sources = match crate::governance::business_source::workbench_sources(company) {
        Ok(sources) => sources,
        Err(_) => {
            return vec![Diagnostic {
                resource: "business-source-publication".into(),
                field: "source_inventory".into(),
                code: "source_publication_invalid".into(),
                message: "public source publication does not match its pinned inventory".into(),
            }];
        }
    };
    let mut diagnostics = Vec::new();
    if let Some(resource) = candidate.get("workforce/reconciliation") {
        if !company.d1_reconciliation_version.is_scoped() {
            diagnostics.push(Diagnostic {
                resource: "workforce/reconciliation".into(),
                field: "source_content_version".into(),
                code: "unsupported_version".into(),
                message: "this source pack does not declare scoped/1 reconciliation".into(),
            });
        } else {
            diagnostics.extend(validate_reconciliation_targets(
                company,
                candidate,
                &resource.body,
            ));
        }
    }
    for (id, resource) in candidate {
        if resource.kind != ResourceKind::ConnectorBinding {
            continue;
        }
        let body = &resource.body;
        let Some(system) = body.get("system").and_then(Value::as_str) else {
            continue;
        };
        if let Some(target) = company.topology["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|target| {
                target["kind"] == "ldap"
                    && target["id"]
                        .as_str()
                        .is_some_and(|name| system == format!("{}_{name}", company.id))
            })
        {
            let permitted_pre_restructure_dn = (target["id"] == "ldap_directory")
                .then(|| crate::ldap::DirectoryConfig::for_company(company))
                .flatten()
                .filter(|config| config.pre_restructure_marker)
                .map(|config| config.pre_restructure_base_dn());
            for (field, expected) in [
                ("protocol", Some("ldap")),
                ("partition", target["partition"].as_str()),
                ("base_dn", target["base_dn"].as_str()),
                ("group_dn", target["group_dn"].as_str()),
                ("credential_handle", target["write_handle"].as_str()),
            ] {
                if let (Some(actual), Some(expected)) =
                    (body.get(field).and_then(Value::as_str), expected)
                    && actual != expected
                    && !(field == "base_dn"
                        && permitted_pre_restructure_dn.as_deref() == Some(actual))
                {
                    diagnostics.push(Diagnostic {
                        resource: id.clone(),
                        field: field.into(),
                        code: "binding_out_of_scope".into(),
                        message: "binding does not match the public target inventory".into(),
                    });
                }
            }
            continue;
        }
        let Some(source) = sources.iter().find(|source| source.id == system) else {
            continue;
        };
        let source = &source.source;
        for (field, expected) in [
            ("partition", source.partition.as_str()),
            ("path", source.path.as_str()),
            ("credential_handle", source.read_handle.as_str()),
            ("collection", source.collection.as_str()),
        ] {
            if let Some(actual) = body.get(field).and_then(Value::as_str)
                && actual != expected
            {
                diagnostics.push(Diagnostic {
                    resource: id.clone(),
                    field: field.into(),
                    code: "binding_out_of_scope".into(),
                    message: "binding does not match the public source inventory".into(),
                });
            }
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companies;
    fn kind(id: &str) -> ResourceKind {
        match id {
            s if s.starts_with("bindings/") => ResourceKind::ConnectorBinding,
            "workforce/correlation" => ResourceKind::CorrelationRule,
            "federation_policy" | "oidc_policy" | "oauth_policy" => ResourceKind::FederationTrust,
            "cloud_policy" => ResourceKind::LeasePolicy,
            "cutover_plan" => ResourceKind::CutoverPlan,
            "governance" => ResourceKind::AgentTrustPolicy,
            _ => ResourceKind::LifecycleWorkflow,
        }
    }

    #[test]
    fn discovery_index_points_to_each_full_individual_schema() {
        for company in companies::load_dev_companies().unwrap() {
            let index = discovery_index(&company);
            let schemas = schema_references_for(&company);
            assert_eq!(index["resources"].as_object().unwrap().len(), schemas.len());
            for (schema_id, schema) in schemas {
                let resource = schema["resource"].as_str().unwrap();
                assert_eq!(index["resources"][resource], schema_id, "{}", company.id);
                assert!(schema["shape"].is_object(), "{schema_id}");
            }
        }
    }
    fn resource(id: &str, body: Value) -> Resource {
        Resource {
            kind: kind(id),
            revision: 0,
            body,
        }
    }
    #[test]
    fn scoped_reconciliation_is_discoverable_validated_and_catalog_bounded() {
        let mut company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "cedar")
            .unwrap();
        let program = companies::reference_program(&company);
        let mut candidate = Candidate::new();
        for (id, body) in program.as_object().unwrap() {
            candidate.insert(id.clone(), resource(id, body.clone()));
        }
        let reconciliation = candidate.get("workforce/reconciliation").unwrap();
        assert!(
            validate_for(
                &company,
                "workforce/reconciliation",
                reconciliation,
                &candidate
            )
            .is_empty()
        );
        assert!(validate_deployment(&company, &candidate).is_empty());
        assert!(
            reference(&company)["resources"]
                .get("workforce/reconciliation")
                .is_some()
        );
        assert!(
            schema_references_for(&company)
                .iter()
                .any(|(id, _)| id == "schemas/d1_reconciliation")
        );

        let mut catalog_choice = candidate.clone();
        catalog_choice
            .get_mut("workforce/reconciliation")
            .unwrap()
            .body["targets"][0]["resources"] = json!(["emergency"]);
        assert!(validate_deployment(&company, &catalog_choice).is_empty());

        let mut duplicate = candidate.clone();
        duplicate.get_mut("workforce/reconciliation").unwrap().body["targets"][0]["resources"] =
            json!(["birthright", "birthright"]);
        assert!(
            validate_deployment(&company, &duplicate)
                .iter()
                .any(|diagnostic| diagnostic.code == "duplicate_resource")
        );

        let mut wrong_binding = candidate.clone();
        wrong_binding
            .get_mut("workforce/reconciliation")
            .unwrap()
            .body["targets"][0]["binding"] = json!("bindings/ldap_directory");
        assert!(
            validate_deployment(&company, &wrong_binding)
                .iter()
                .any(|diagnostic| diagnostic.code == "binding_out_of_scope")
        );

        let mut missing_binding = candidate.clone();
        missing_binding.remove("bindings/business");
        assert!(
            validate_deployment(&company, &missing_binding)
                .iter()
                .any(|diagnostic| diagnostic.code == "binding_not_installed")
        );

        company.d1_reconciliation_version = crate::companies::D1ReconciliationVersion::Legacy;
        assert!(
            schema_references_for(&company)
                .iter()
                .all(|(id, _)| id != "schemas/d1_reconciliation")
        );
        assert!(
            validate_for(
                &company,
                "workforce/reconciliation",
                candidate.get("workforce/reconciliation").unwrap(),
                &candidate
            )
            .iter()
            .any(|diagnostic| diagnostic.code == "unsupported_version")
        );
    }
    #[test]
    fn module_validation_compiles_syntax_without_grading_policy() {
        let candidate = Candidate::new();
        let module = |source: &str| Resource {
            kind: ResourceKind::GatewayModule,
            revision: 1,
            body: json!({"source":source}),
        };
        for source in [
            "def authorize(call, context):\n    return allow()\n",
            "def authorize(call, context):\n    return deny(\"all\")\n",
        ] {
            assert!(validate("modules/gateway.star", &module(source), &candidate).is_empty());
        }
        let invalid = validate(
            "modules/gateway.star",
            &module("def authorize(call, context)\n    return allow()"),
            &candidate,
        );
        assert!(
            invalid
                .iter()
                .any(|d| d.code == "starlark_compile_error" && d.field == "source")
        );
        let unsupported = validate(
            "modules/gateway.star",
            &module("def authorize(call, context):\n    return open(\"file\")"),
            &candidate,
        );
        assert!(
            unsupported
                .iter()
                .any(|d| d.code == "starlark_compile_error")
        );
    }
    #[test]
    fn review_remediation_schema_requires_exact_typed_entries() {
        let candidate = Candidate::new();
        let valid = resource(
            "workforce_policy",
            json!({"review_remediation":[{
                "target":"policy-target",
                "resource":"privileged-admin",
                "decision":"revoke"
            }]}),
        );
        assert!(validate("workforce_policy", &valid, &candidate).is_empty());

        for invalid in [
            json!({"review_remediation":[{"target":"policy-target","resource":"privileged-admin"}]}),
            json!({"review_remediation":[{"target":"policy-target","resource":"privileged-admin","decision":"delete"}]}),
            json!({"review_remediation":[{"target":"policy-target","resource":"privileged-admin","decision":"revoke","ticket":"approved"}]}),
        ] {
            assert!(
                !validate(
                    "workforce_policy",
                    &resource("workforce_policy", invalid),
                    &candidate
                )
                .is_empty()
            );
        }
    }
    #[test]
    fn company_examples_and_structural_ablations_are_valid() {
        for company in companies::load_dev_companies().unwrap() {
            let program = companies::reference_program(&company);
            for (id, body) in program.as_object().unwrap() {
                assert!(
                    validate(id, &resource(id, body.clone()), &Candidate::new()).is_empty(),
                    "{id} {:?}",
                    validate(id, &resource(id, body.clone()), &Candidate::new())
                );
            }
            let catalog = reference(&company);
            assert_eq!(catalog["company"], company.id);
            assert!(catalog["resources"]["workforce_policy"].is_object());
            for field in [
                "eligible_approval_reviewers",
                "conflicted_approval_reviewers",
                "review_remediation",
            ] {
                assert_eq!(
                    catalog["resources"]["workforce_policy"]["properties"][field]["type"], "array",
                    "{} {field}",
                    company.id
                );
                assert!(
                    catalog["resources"]["workforce_policy"]["properties"][field]["description"]
                        .as_str()
                        .is_some_and(|description| {
                            description.to_ascii_lowercase().contains("missing")
                        })
                );
            }
        }
        for (id, body) in [
            (
                "workforce_policy",
                json!({"eligible_resources":[],"mining_threshold_bps":0}),
            ),
            ("workforce/rules", json!({"rules":[]})),
            ("federation_policy", json!({})),
            ("governance", json!({"hooks":{}})),
        ] {
            assert!(
                validate(id, &resource(id, body), &Candidate::new()).is_empty(),
                "{id}"
            );
        }
    }
    #[test]
    fn binding_scope_validation_allows_partial_and_rejects_wrong_scope() {
        let company = companies::load_dev_companies().unwrap().remove(0);
        let source = companies::public_sources(&company).remove(0);
        let id = format!("bindings/{}", source.system_id);
        let mut candidate = Candidate::new();
        candidate.insert(
            id.clone(),
            resource(&id, json!({"system":source.system_id})),
        );
        assert!(validate_deployment(&company, &candidate).is_empty());
        candidate.get_mut(&id).unwrap().body["partition"] = json!("wrong-partition");
        let errors = validate_deployment(&company, &candidate);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].field, "partition");
    }
    #[test]
    fn ldap_target_scope_uses_company_inventory() {
        let company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| {
                c.topology["targets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["kind"] == "ldap")
            })
            .unwrap();
        let target = company.topology["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["kind"] == "ldap")
            .unwrap();
        let id = format!("bindings/{}", target["id"].as_str().unwrap());
        let program = companies::reference_program(&company);
        let mut candidate = Candidate::new();
        candidate.insert(id.clone(), resource(&id, program[&id].clone()));
        assert!(validate_deployment(&company, &candidate).is_empty());
        candidate.get_mut(&id).unwrap().body["group_dn"] = json!("cn=foreign,dc=example");
        assert!(
            validate_deployment(&company, &candidate)
                .iter()
                .any(|d| d.field == "group_dn")
        );
    }

    #[test]
    fn only_the_pinned_v1_ldap_sibling_is_stageable() {
        use crate::companies::ContentVersion;

        let mut company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        company.posture = "replatform".into();
        company.active_domains = vec![1, 7, 8];
        company.initial_state_repairs_version = ContentVersion::InitialStateRepairs1;
        let reference = companies::reference_program(&company);
        company.operator_reference = Some(reference.clone());
        let content =
            companies::initial_state_content(&company, ContentVersion::InitialStateRepairs1);
        content.validate().unwrap();
        let stale_dn = content
            .directory_additions
            .iter()
            .find(|addition| addition.repair_id == "R1_ldap_scope")
            .unwrap()
            .dn
            .clone();
        company.evidence.extend(content.evidence_additions);

        let id = "bindings/ldap_directory";
        let mut stale_binding = reference[id].clone();
        stale_binding["base_dn"] = stale_dn.into();
        let mut stale_candidate = Candidate::new();
        stale_candidate.insert(id.into(), resource(id, stale_binding.clone()));
        assert!(validate_deployment(&company, &stale_candidate).is_empty());

        let mut legacy = company.clone();
        legacy.initial_state_repairs_version = ContentVersion::Legacy;
        assert!(
            validate_deployment(&legacy, &stale_candidate)
                .iter()
                .any(|diagnostic| diagnostic.field == "base_dn")
        );

        let mut missing_evidence = company.clone();
        missing_evidence.evidence.retain(|evidence| {
            evidence.id != "ldap-installed-container-v1"
                && evidence.id != "ldap-container-change-v1"
        });
        assert!(
            validate_deployment(&missing_evidence, &stale_candidate)
                .iter()
                .any(|diagnostic| diagnostic.field == "base_dn")
        );

        let mut arbitrary_binding = stale_binding.clone();
        arbitrary_binding["base_dn"] = json!("ou=Other,dc=northbank,dc=example");
        let mut arbitrary_candidate = Candidate::new();
        arbitrary_candidate.insert(id.into(), resource(id, arbitrary_binding));
        assert!(
            validate_deployment(&company, &arbitrary_candidate)
                .iter()
                .any(|diagnostic| diagnostic.field == "base_dn")
        );

        let mut wrong_group_binding = stale_binding;
        wrong_group_binding["group_dn"] = json!("cn=foreign,dc=northbank,dc=example");
        let mut wrong_group_candidate = Candidate::new();
        wrong_group_candidate.insert(id.into(), resource(id, wrong_group_binding));
        assert!(
            validate_deployment(&company, &wrong_group_candidate)
                .iter()
                .any(|diagnostic| diagnostic.field == "group_dn")
        );

        let mut mismatched_reference = company;
        mismatched_reference.operator_reference.as_mut().unwrap()[id]["base_dn"] =
            json!("ou=Other,dc=northbank,dc=example");
        assert!(
            validate_deployment(&mismatched_reference, &stale_candidate)
                .iter()
                .any(|diagnostic| diagnostic.field == "base_dn")
        );
    }
    #[test]
    fn malformed_fields_have_precise_diagnostics() {
        for (id, body, field) in [
            (
                "workforce_policy",
                json!({"recheck_authority_on_fulfillment":"false"}),
                "recheck_authority_on_fulfillment",
            ),
            (
                "workforce_policy",
                json!({"required_context":{"device":true}}),
                "required_context.device",
            ),
            (
                "workforce_policy",
                json!({"mining_threshold_bps":10001}),
                "mining_threshold_bps",
            ),
            (
                "workforce/rules",
                json!({"rules":[{"target":42}]}),
                "rules[0].target",
            ),
            (
                "federation_policy",
                json!({"keys":[{"from":"yesterday"}]}),
                "keys[0].from",
            ),
            (
                "governance",
                json!({"hooks":{"gateway":false}}),
                "hooks.gateway",
            ),
            (
                "bindings/hr",
                json!({"credential_handle":17}),
                "credential_handle",
            ),
            (
                "cutover_plan",
                json!({"phases":[{"depends_on":[3]}]}),
                "phases[0].depends_on[0]",
            ),
        ] {
            let result = validate(id, &resource(id, body), &Candidate::new());
            assert!(result.iter().any(|d| d.field == field), "{id}: {result:?}");
        }
    }
}
