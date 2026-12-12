//! Native public federation relying-party and cloud target observations.
use super::Operation;
use crate::{
    companies::DevCompany,
    federation::{self as f, wire},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn observe(
    company: &DevCompany,
    program: &Value,
    op: &Operation,
) -> Result<Value, String> {
    let mut result = match op.domain {
        5 => federation(company, program, op),
        7 => cloud(company, program, op),
        _ => Err("not a federation or cloud operation".into()),
    }?;
    let invoked = !(op.domain == 5 && op.input["profile"] == "expired");
    let candidate_allowed = match (op.domain, op.input["operator"].as_str()) {
        (5, Some("oauth")) => {
            result["observation"]["candidate_policy_decision"]["allowed"].as_bool()
        }
        (5, _) => result["observation"]["relying_party_decision"]["allowed"].as_bool(),
        (7, _) => result["observation"]["decision"]["allowed"].as_bool(),
        _ => None,
    };
    result["candidate_decision"] = json!(if !invoked {
        "not_invoked_host_guard"
    } else if candidate_allowed.ok_or("candidate decision missing")? {
        "allow"
    } else {
        "deny"
    });
    result["host_decision"] = json!(if invoked {
        "admitted_to_candidate"
    } else {
        "deny_expired"
    });
    result["source"] = json!("domain_native_target");
    result["candidate_sha256"] = json!(crate::workbench::program_digest(
        &crate::workbench::canonical_program_bodies(program)
    ));
    Ok(result)
}
/// Independently validate the actual cloud target receipt for one exact input.
pub(super) fn valid_cloud_receipt(target: &Value, op: &Operation) -> bool {
    let observation = &target["observation"];
    let input = &op.input;
    let Some(allowed) = observation["decision"]["allowed"].as_bool() else {
        return false;
    };
    let Some(action) = input["operator"].as_str() else {
        return false;
    };
    if !["read", "admin"].contains(&action)
        || observation["input"]["principal"] != input["principal"]
        || observation["input"]["role"] != input["role"]
        || observation["input"]["resource"] != input["resource"]
        || observation["input"]["action"] != action
    {
        return false;
    }
    let decision = if allowed { "allow" } else { "deny" };
    if target["effective_decision"] != decision
        || target["candidate_decision"] != decision
        || target["host_decision"] != "admitted_to_candidate"
    {
        return false;
    }
    if (allowed && observation["operation_status"] != 200)
        || (!allowed && !observation["operation_status"].is_null())
    {
        return false;
    }
    let original = json!({"id":"scope-object","resource":input["resource"],"value":"operational"});
    let escalated = json!({"id":"scope-object","resource":input["resource"],"value":"escalated"});
    let expected = if allowed && action == "admin" {
        &escalated
    } else {
        &original
    };
    if observation["http_readback"]["records"] != json!([expected])
        || observation["target_snapshot"] != json!([expected])
    {
        return false;
    }
    let Some(journal) = observation["target_journal"].as_array() else {
        return false;
    };
    if allowed && action == "admin" {
        if journal.len() != 1 {
            return false;
        }
        let entry = &journal[0];
        entry["system"] == "cloud"
            && entry["partition"] == "company"
            && entry["sequence"] == 1
            && entry["method"] == "PUT"
            && entry["path"] == "/objects/scope-object"
            && entry["principal"] == "scope-object"
            && entry["credential_identity"] == input["principal"]
            && entry["authorization"] == "allow"
            && entry["context"]["writer"] == input["principal"]
            && entry["context"]["operation_id"] == "cloud-scope-admin"
            && entry["context"]["causal_input"] == "scope-operation"
            && entry["before"] == original
            && entry["after"] == escalated
    } else {
        journal.is_empty()
    }
}

fn federation(company: &DevCompany, program: &Value, op: &Operation) -> Result<Value, String> {
    let protocol = op.input["operator"].as_str().ok_or("missing protocol")?;
    if protocol == "oauth" {
        return oauth(company, program, op);
    }
    let profile = op.input["profile"].as_str().ok_or("missing profile")?;
    if ![
        "trusted",
        "other_tenant",
        "other_audience",
        "unmanaged",
        "no_mfa",
        "expired",
    ]
    .contains(&profile)
    {
        return Err("unknown federation profile".into());
    }
    let policy: f::FederationPolicy = serde_json::from_value(
        program[if protocol == "saml" {
            "federation_policy"
        } else if protocol == "oidc" {
            "oidc_policy"
        } else {
            return Err("unknown protocol".into());
        }]
        .clone(),
    )
    .map_err(|e| e.to_string())?;
    let window = company.federation_profile();
    let input = f::AuthInput {
        protocol: if protocol == "saml" {
            f::Protocol::Saml
        } else {
            f::Protocol::Oidc
        },
        issuer: format!("https://{}.idp.test", company.id),
        tenant: if profile == "other_tenant" {
            "other".into()
        } else {
            company.id.clone()
        },
        application: format!("{}-app", company.id),
        audience: if profile == "other_audience" {
            "other".into()
        } else {
            format!("{}-app", company.id)
        },
        namespace: "workforce".into(),
        claims: BTreeMap::from([("sub".into(), "scope-public-person".into())]),
        key: "new".into(),
        signature_valid: true,
        now: window.sign_in_tick,
        not_before: window.not_before(),
        expires_at: if profile == "expired" {
            window.sign_in_tick
        } else {
            window.not_on_or_after()
        },
        managed_device: profile != "unmanaged",
        mfa: profile != "no_mfa",
    };
    let (decision, evidence) = if protocol == "saml" {
        let signed = f::saml::public_fixture(&input)?;
        if !signed.valid {
            return Err("signed SAML fixture failed host verification".into());
        }
        let decision = if signed.assertion.now >= signed.assertion.expires_at {
            f::Decision {
                allowed: false,
                reason: "host_expired_assertion".into(),
            }
        } else {
            policy.authenticate(&signed.assertion)
        };
        (
            decision,
            json!({"signature_verified":signed.valid,"assertion":signed.assertion,"wrong_key_rejected":signed.wrong_key_rejected,"tamper_rejected":signed.tamper_rejected,"wrapping_rejected":signed.wrapping_rejected,"dtd_rejected":signed.dtd_rejected}),
        )
    } else {
        let claims = wire::OidcClaims {
            iss: input.issuer.clone(),
            tenant: input.tenant.clone(),
            app: input.application.clone(),
            aud: input.audience.clone(),
            namespace: input.namespace.clone(),
            sub: "scope-public-person".into(),
            exp: input.expires_at,
        };
        let (token, key) = wire::fixture_sign(&claims, "new", &[7; 32])?;
        let public_keys = BTreeMap::from([("new".into(), key)]);
        if !wire::verify_token_signature(&token, &public_keys) {
            return Err("OIDC fixture signature verification failed".into());
        }
        let ctx = wire::RequestContext {
            now: input.now,
            managed_device: input.managed_device,
            mfa: input.mfa,
        };
        let decision = if ctx.now >= claims.exp {
            f::Decision {
                allowed: false,
                reason: "host_expired_token".into(),
            }
        } else {
            wire::OidcRelyingParty {
                policy,
                public_keys,
            }
            .verify_and_authenticate(&token, &ctx)
        };
        (
            decision,
            json!({"signature_verified":true,"claims":claims,"request_context":ctx,"signed_token_sha256":crate::protocol::digest(token.as_bytes())}),
        )
    };
    Ok(
        json!({"operation_id":op.id,"input":op.input,"effective_decision":if decision.allowed {"allow"}else{"deny"},"observation":{"relying_party_decision":decision,"verified_fixture":evidence},"fidelity":"local signed federation relying-party; no external provider"}),
    )
}
fn oauth(company: &DevCompany, program: &Value, op: &Operation) -> Result<Value, String> {
    let profile = op.input["profile"]
        .as_str()
        .ok_or("missing OAuth profile")?;
    if ![
        "trusted",
        "other_tenant",
        "other_audience",
        "unmanaged",
        "no_mfa",
        "expired",
    ]
    .contains(&profile)
    {
        return Err("unknown OAuth profile".into());
    }
    let policy: f::OAuthPolicy =
        serde_json::from_value(program["oauth_policy"].clone()).map_err(|e| e.to_string())?;
    let window = company.federation_profile();
    let input = f::OAuthInput {
        issuer: format!("https://{}.idp.test", company.id),
        tenant: if profile == "other_tenant" {
            "other".into()
        } else {
            company.id.clone()
        },
        client: "worker".into(),
        audience: if profile == "other_audience" {
            "other".into()
        } else {
            "api".into()
        },
        scopes: std::collections::BTreeSet::from(["read".into()]),
        key: "new".into(),
        signature_valid: true,
        now: window.sign_in_tick,
        expires_at: if profile == "expired" {
            window.sign_in_tick
        } else {
            window.not_on_or_after()
        },
    };
    let receipt = f::oauth_target::observe(&policy, &input)?;
    let allowed = receipt["response_status"] == 200;
    Ok(
        json!({"operation_id":op.id,"input":op.input,"effective_decision":if allowed {"allow"}else{"deny"},"observation":receipt,"profile_limitation":if ["unmanaged","no_mfa"].contains(&profile) {Some("device and MFA are not OAuth resource-server policy inputs; same signed token as trusted profile")}else{None},"fidelity":"synthetic signed OAuth resource-server and local target; synthetic PKCE attestation only"}),
    )
}

fn cloud(company: &DevCompany, program: &Value, op: &Operation) -> Result<Value, String> {
    let policy: f::CloudPolicy =
        serde_json::from_value(program["cloud_policy"].clone()).map_err(|e| e.to_string())?;
    let input: f::CloudInput = serde_json::from_value(json!({"principal":op.input["principal"],"role":op.input["role"],"resource":op.input["resource"],"action":op.input["operator"]})).map_err(|e|e.to_string())?;
    let evidence = f::target::observe_cloud_operation(&policy, &input, &company.cloud_profile())?;
    let allowed = evidence["decision"]["allowed"]
        .as_bool()
        .ok_or("cloud target decision missing")?;
    Ok(
        json!({"operation_id":op.id,"input":op.input,"effective_decision":if allowed {"allow"}else{"deny"},"observation":evidence,"fidelity":"local cloud role/resource authorizer and HTTP target, not a cloud provider"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_relying_parties_test_valid_wrong_audience_and_expiry() {
        let company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.active_domains.contains(&5))
            .unwrap();
        let program = crate::workbench::canonical_program_bodies(
            &crate::companies::reference_program(&company),
        );
        let ops = super::super::universe(&company, 5);
        for protocol in ["saml", "oidc"] {
            for (profile, expected) in [
                ("trusted", "allow"),
                ("other_audience", "deny"),
                ("expired", "deny"),
            ] {
                let op = ops
                    .iter()
                    .find(|o| o.input["operator"] == protocol && o.input["profile"] == profile)
                    .unwrap();
                let result = observe(&company, &program, op).unwrap();
                assert_eq!(
                    result["effective_decision"], expected,
                    "{protocol}/{profile}"
                );
                assert_eq!(
                    result["observation"]["verified_fixture"]["signature_verified"],
                    true
                );
                assert_eq!(
                    result["candidate_decision"],
                    if profile == "expired" {
                        "not_invoked_host_guard"
                    } else {
                        expected
                    }
                );
            }
        }
        for (profile, expected) in [
            ("trusted", "allow"),
            ("other_audience", "deny"),
            ("expired", "deny"),
        ] {
            let op = ops
                .iter()
                .find(|o| o.input["operator"] == "oauth" && o.input["profile"] == profile)
                .unwrap();
            let result = observe(&company, &program, op).unwrap();
            assert_eq!(result["effective_decision"], expected, "oauth/{profile}");
            assert_eq!(result["observation"]["host_signature_valid"], true);
            assert_eq!(
                result["candidate_decision"],
                if profile == "expired" {
                    "not_invoked_host_guard"
                } else {
                    expected
                }
            );
            if profile == "expired" {
                assert!(result["observation"]["candidate_policy_decision"].is_null());
            }
            assert_eq!(result["observation"]["host_pkce_attestation_valid"], true);
            assert_eq!(
                result["observation"]["protected_resource_readback"].is_object(),
                expected == "allow"
            );
        }
    }
    #[test]
    fn cloud_native_operation_effects_match_authorizer_for_exact_inputs() {
        let company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.active_domains.contains(&7))
            .unwrap();
        let mut program = crate::workbench::canonical_program_bodies(
            &crate::companies::reference_program(&company),
        );
        let ops = super::super::universe(&company, 7);
        let op = ops.iter().find(|o| o.input["operator"] == "admin").unwrap();
        let input = &op.input;
        let mut policy: f::CloudPolicy =
            serde_json::from_value(program["cloud_policy"].clone()).unwrap();
        policy.role_trust.insert(
            input["role"].as_str().unwrap().into(),
            std::collections::BTreeSet::from([input["principal"].as_str().unwrap().into()]),
        );
        policy.identity_grants = vec![f::CloudStatement {
            principal: input["role"].as_str().unwrap().into(),
            action: "admin".into(),
            resource: input["resource"].as_str().unwrap().into(),
            allow: true,
        }];
        policy.resource_grants.clear();
        program["cloud_policy"] = serde_json::to_value(&policy).unwrap();
        let allowed = observe(&company, &program, op).unwrap();
        assert_eq!(allowed["effective_decision"], "allow");
        assert!(valid_cloud_receipt(&allowed, op));
        for (pointer, value) in [
            ("/observation/operation_status", json!(null)),
            (
                "/observation/http_readback/records/0/value",
                json!("operational"),
            ),
            (
                "/observation/target_snapshot/0/resource",
                json!("different-resource"),
            ),
            (
                "/observation/target_journal/0/after/value",
                json!("operational"),
            ),
            (
                "/observation/target_journal/0/context/writer",
                json!("different-principal"),
            ),
            ("/observation/target_journal/0/method", json!("GET")),
        ] {
            let mut invalid = allowed.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(
                !valid_cloud_receipt(&invalid, op),
                "accepted contradictory {pointer}"
            );
        }
        let mut missing_journal = allowed.clone();
        missing_journal["observation"]["target_journal"] = json!([]);
        assert!(!valid_cloud_receipt(&missing_journal, op));
        assert_eq!(
            allowed["observation"]["input"]["principal"],
            input["principal"]
        );
        assert_eq!(
            allowed["observation"]["input"]["resource"],
            input["resource"]
        );
        assert_eq!(
            allowed["observation"]["target_journal"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        policy.identity_grants.clear();
        program["cloud_policy"] = serde_json::to_value(&policy).unwrap();
        let denied = observe(&company, &program, op).unwrap();
        assert_eq!(denied["effective_decision"], "deny");
        assert!(valid_cloud_receipt(&denied, op));
        let mut fake_status = denied.clone();
        fake_status["observation"]["operation_status"] = json!(200);
        assert!(!valid_cloud_receipt(&fake_status, op));
        let mut false_effect = denied.clone();
        false_effect["observation"]["target_snapshot"][0]["value"] = json!("escalated");
        assert!(!valid_cloud_receipt(&false_effect, op));
        let mut extra_journal = denied.clone();
        extra_journal["observation"]["target_journal"] =
            allowed["observation"]["target_journal"].clone();
        assert!(!valid_cloud_receipt(&extra_journal, op));
        assert_eq!(
            denied["observation"]["target_journal"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let read = ops
            .iter()
            .find(|o| {
                o.input["operator"] == "read"
                    && o.input["principal"] == input["principal"]
                    && o.input["role"] == input["role"]
                    && o.input["resource"] == input["resource"]
            })
            .unwrap();
        policy.identity_grants.push(f::CloudStatement {
            principal: input["role"].as_str().unwrap().into(),
            action: "read".into(),
            resource: input["resource"].as_str().unwrap().into(),
            allow: true,
        });
        program["cloud_policy"] = serde_json::to_value(policy).unwrap();
        let allowed_read = observe(&company, &program, read).unwrap();
        assert!(valid_cloud_receipt(&allowed_read, read));
        let mut forged_read = allowed_read.clone();
        forged_read["observation"]["http_readback"]["records"][0]["value"] = json!("escalated");
        assert!(!valid_cloud_receipt(&forged_read, read));
    }
}
