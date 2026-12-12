//! Public synthetic native payload authoring. This changes issuer wire records,
//! not canonical identities, declared replay roles, connector scope or outcomes.
use anyhow::{Context, Result, bail, ensure};
use ib_v6::companies::{self, DevCompany, PublicSource};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
enum Model {
    Partner,
    Ciam,
    DualRegistrar,
    ServiceInventory,
}
impl Model {
    fn parse(family: &str) -> Result<Self> {
        Ok(match family {
            "partner" => Self::Partner,
            "ciam" => Self::Ciam,
            "dual_registrar" => Self::DualRegistrar,
            "service_inventory" => Self::ServiceInventory,
            _ => bail!("unknown synthetic native fixture family"),
        })
    }
    fn paths(self) -> Paths {
        match self {
            Self::Partner => Paths {
                id: "/directoryEntry/entryUUID",
                keys: "/directoryEntry/anchors",
                person: "/directoryEntry/personLink",
                attributes: "/membership/profile",
                effective: "/membershipClock/fromTick",
                sequence: "/membershipClock/changeNumber",
                ends: "/membershipClock/until",
                facts: "/delegationContext/facts",
                details: "/directoryEntry/sourceDetails",
            },
            Self::Ciam => Paths {
                id: "/account/uuid",
                keys: "/account/subjectIds",
                person: "/account/linkedPerson",
                attributes: "/account/claims",
                effective: "/lifecycle/effectiveTick",
                sequence: "/lifecycle/version",
                ends: "/lifecycle/validUntil",
                facts: "/authorizationContext",
                details: "/account/profile",
            },
            Self::DualRegistrar => Paths {
                id: "/enrollment/registrationNumber",
                keys: "/enrollment/registrarKeys",
                person: "/enrollment/personReference",
                attributes: "/enrollment/standing",
                effective: "/ledger/validFrom",
                sequence: "/ledger/amendment",
                ends: "/ledger/validThrough",
                facts: "/decisionInputs",
                details: "/enrollment/registrarData",
            },
            Self::ServiceInventory => Paths {
                id: "/asset/inventoryId",
                keys: "/asset/ownershipBindings",
                person: "/asset/ownerIdentity",
                attributes: "/asset/tags",
                effective: "/observed/atTick",
                sequence: "/observed/generation",
                ends: "/observed/retireAt",
                facts: "/attestation/context",
                details: "/asset/sourceAnnotations",
            },
        }
    }
    fn alias(self, name: &str) -> String {
        match (self, name) {
            (Self::Partner, "status") => "memberState".into(),
            (Self::Partner, "department") => "owningUnit".into(),
            (Self::Ciam, "status") => "enabled".into(),
            (Self::Ciam, "department") => "realmGroup".into(),
            (Self::DualRegistrar, "status") => "registrationStanding".into(),
            (Self::DualRegistrar, "department") => "facultyDivision".into(),
            (Self::ServiceInventory, "status") => "operationalState".into(),
            (Self::ServiceInventory, "department") => "supportTeam".into(),
            (Self::Partner, _) => format!("partner_{name}"),
            (Self::Ciam, _) => format!("claim_{name}"),
            (Self::DualRegistrar, _) => format!("datum_{name}"),
            (Self::ServiceInventory, _) => format!("annotation_{name}"),
        }
    }
    fn keys(self, values: &[Value], root: &str) -> (Value, Vec<String>) {
        match self {
            Self::Partner => (
                Value::Object(
                    values
                        .iter()
                        .enumerate()
                        .map(|(i, v)| (format!("component_{i}"), v.clone()))
                        .collect(),
                ),
                (0..values.len())
                    .map(|i| format!("{root}/component_{i}"))
                    .collect(),
            ),
            Self::Ciam => (
                json!(values),
                (0..values.len()).map(|i| format!("{root}/{i}")).collect(),
            ),
            Self::DualRegistrar => (
                json!(
                    values
                        .iter()
                        .map(|v| json!({"registrationKey":v}))
                        .collect::<Vec<_>>()
                ),
                (0..values.len())
                    .map(|i| format!("{root}/{i}/registrationKey"))
                    .collect(),
            ),
            Self::ServiceInventory => (
                Value::Object(
                    values
                        .iter()
                        .enumerate()
                        .map(|(i, v)| (format!("issuerLocal{i}"), v.clone()))
                        .collect(),
                ),
                (0..values.len())
                    .map(|i| format!("{root}/issuerLocal{i}"))
                    .collect(),
            ),
        }
    }
}
struct Paths {
    id: &'static str,
    keys: &'static str,
    person: &'static str,
    attributes: &'static str,
    effective: &'static str,
    sequence: &'static str,
    ends: &'static str,
    facts: &'static str,
    details: &'static str,
}
fn escape(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}
fn put(root: &mut Value, path: &str, value: Value) -> Result<()> {
    let fields = path
        .strip_prefix('/')
        .context("native field selector requires absolute path")?
        .split('/')
        .map(|p| p.replace("~1", "/").replace("~0", "~"))
        .collect::<Vec<_>>();
    let mut current = root;
    for field in &fields[..fields.len() - 1] {
        current = current
            .as_object_mut()
            .context("native record path overlaps scalar")?
            .entry(field.clone())
            .or_insert_with(|| json!({}));
    }
    current
        .as_object_mut()
        .context("native record field parent is not an object")?
        .insert(fields.last().context("empty native field")?.clone(), value);
    Ok(())
}

// These are the identity, business-context and deadline inputs consumed by the
// replay model. Legacy duplicate wire aliases are retained as native details,
// not silently promoted into authoritative canonical attributes.
const CANONICAL_FIELDS: &[&str] = &[
    "id",
    "source",
    "namespace",
    "affiliation",
    "key",
    "effective_at",
    "sequence",
    "attributes",
    "person",
    "decision_facts",
    "ends_at",
];
fn semantic_row(row: &Value) -> Value {
    let object = row.as_object().expect("source object");
    if object.contains_key("attributes") && object.contains_key("source") {
        Value::Object(
            object
                .iter()
                .filter(|(key, _)| CANONICAL_FIELDS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    } else {
        Value::Object(
            object
                .iter()
                .filter(|(key, _)| key.as_str() != "native_record")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    }
}
fn semantic_sources(sources: &[PublicSource]) -> Result<Value> {
    let mut sources = sources.to_vec();
    for source in &mut sources {
        source.rows = source.rows.iter().map(semantic_row).collect();
    }
    Ok(serde_json::to_value(sources)?)
}

/// Supported families: partner, ciam, dual_registrar, service_inventory. Sources
/// must already be explicitly supplied by the synthetic author. JDBC and verified
/// crosswalks retain their own native schema; HTTP sources receive real nested
/// issuer payloads and a declared, reversible status/department vocabulary.
pub(super) fn project_authorities(company: &mut DevCompany, family: &str) -> Result<()> {
    let model = Model::parse(family)?;
    ensure!(
        company.operator_sources.is_some(),
        "native fixture requires prepared operator sources"
    );
    companies::validate_operator_sources(company)?;
    let before = companies::public_sources(company);
    let roles = companies::replay_source_bindings(company, &before)?;
    let mut sponsor_statuses = BTreeSet::<String>::new();
    if let Some(value) = company.source_facts.get("sponsor_status") {
        sponsor_statuses.insert(value.clone());
    }
    if let Some(value) = company.scheduled_context.get("sponsor_status") {
        sponsor_statuses.insert(value.clone());
    }
    if let Some(value) = roles
        .lifecycle
        .subject(&before)
        .and_then(|row| row["decision_facts"]["sponsor_status"].as_str())
    {
        sponsor_statuses.insert(value.into());
    }
    if company.witness.attribute == "sponsor_status" {
        sponsor_statuses.extend([
            company.witness.base.clone(),
            company.witness.changed.clone(),
        ]);
    }
    let mut next = company.clone();
    let mut sources = before.clone();
    let authorities = next.topology["authorities"]
        .as_array_mut()
        .context("native fixture authority inventory missing")?;
    for source in &mut sources {
        if source.profile == "jdbc" || source.collection == "crosswalk" || source.rows.is_empty() {
            continue;
        }
        let extra_status = if roles
            .sponsorship
            .as_ref()
            .is_some_and(|role| role.system == source.system_id)
        {
            sponsor_statuses.clone()
        } else {
            BTreeSet::new()
        };
        let (rows, projection) = transform(
            source,
            model,
            family,
            &extra_status,
            source.system_id == roles.lifecycle.system,
        )?;
        let matching = authorities
            .iter()
            .enumerate()
            .filter(|(_, a)| a["id"] == source.system_id)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        ensure!(
            matching.len() == 1,
            "native fixture authority must be uniquely declared"
        );
        authorities[matching[0]]["record_projection"] = projection;
        authorities[matching[0]]["native_model"] = json!(family);
        source.rows = rows;
    }
    let mut role_map = Map::new();
    role_map.insert("lifecycle".into(),json!({"system":roles.lifecycle.system,"subject_record":roles.lifecycle.subject_record,"peer_record":roles.lifecycle.peer_record}));
    if let Some(role) = roles.sponsorship {
        role_map.insert("sponsorship".into(),json!({"system":role.system,"subject_record":role.subject_record,"peer_record":role.peer_record}));
    }
    next.topology["replay_sources"] = Value::Object(role_map);
    next.operator_sources = Some(sources);
    companies::validate_operator_sources(&next).context("native fixture projection is invalid")?;
    let after = companies::public_sources(&next);
    ensure!(
        semantic_sources(&before)? == semantic_sources(&after)?,
        "native fixture changed canonical source semantics"
    );
    *company = next;
    Ok(())
}

fn transform(
    source: &PublicSource,
    model: Model,
    family: &str,
    extra_status: &BTreeSet<String>,
    lifecycle: bool,
) -> Result<(Vec<Value>, Value)> {
    let paths = model.paths();
    let first = source.rows.first().context("native source empty")?;
    let namespace = first["namespace"]
        .as_str()
        .context("canonical namespace missing")?;
    let affiliation = first["affiliation"]
        .as_str()
        .context("canonical affiliation missing")?;
    let arity = first["key"]
        .as_array()
        .context("canonical key missing")?
        .len();
    ensure!(arity > 0, "canonical compound key empty");
    let mut names = BTreeSet::from(["status".to_owned(), "department".to_owned()]);
    let mut seen_values: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in &source.rows {
        ensure!(
            row["namespace"] == namespace && row["affiliation"] == affiliation,
            "native projection requires one scoped namespace and affiliation per connector"
        );
        ensure!(
            row["key"].as_array().is_some_and(|key| key.len() == arity),
            "native projection requires a consistent compound key shape"
        );
        for (name, value) in row["attributes"]
            .as_object()
            .context("canonical attributes missing")?
        {
            names.insert(name.clone());
            seen_values.entry(name.clone()).or_default().insert(
                value
                    .as_str()
                    .context("canonical attribute must be string")?
                    .into(),
            );
        }
    }
    seen_values
        .entry("status".into())
        .or_default()
        .extend(["active".into(), "terminated".into()]);
    seen_values.entry("department".into()).or_default().extend([
        "operations".into(),
        "west".into(),
        "none".into(),
    ]);
    seen_values
        .entry("status".into())
        .or_default()
        .extend(extra_status.iter().cloned());
    let boolean_status = matches!(model, Model::Ciam)
        && seen_values["status"]
            .iter()
            .all(|v| matches!(v.as_str(), "active" | "terminated"));
    let mut books = BTreeMap::<String, BTreeMap<String, String>>::new();
    for name in ["status", "department"] {
        let mut table = BTreeMap::new();
        for (index, value) in seen_values[name].iter().enumerate() {
            let code = if boolean_status && name == "status" && value == "active" {
                "true".into()
            } else if boolean_status && name == "status" && value == "terminated" {
                "false".into()
            } else {
                format!("{family}-{}-{index:03}", model.alias(name))
            };
            ensure!(
                table.insert(code, value.clone()).is_none(),
                "native code collision"
            );
        }
        books.insert(name.into(), table);
    }
    let mut required = Map::new();
    let mut optional = Map::new();
    for name in &names {
        let selector = json!(format!(
            "{}/{}",
            paths.attributes,
            escape(&model.alias(name))
        ));
        if source
            .rows
            .iter()
            .all(|row| row["attributes"].get(name).is_some())
        {
            required.insert(name.clone(), selector);
        } else {
            optional.insert(name.clone(), selector);
        }
    }
    let dummy = vec![json!("unused"); arity];
    let (_, key_selectors) = model.keys(&dummy, paths.keys);
    let mut projection = json!({"id":paths.id,"key":key_selectors,"namespace":namespace,"affiliation":affiliation,"effective_at":paths.effective,"sequence":paths.sequence,"attributes":required,"optional_attributes":optional,"values":books});
    if source.rows.iter().any(|r| r.get("person").is_some()) {
        projection["person"] = json!(paths.person);
    }
    if lifecycle
        || source
            .rows
            .iter()
            .any(|r| r.get("decision_facts").is_some())
    {
        projection["decision_facts"] = json!(paths.facts);
    }
    if source.rows.iter().any(|r| r.get("ends_at").is_some()) {
        projection["ends_at"] = json!(paths.ends);
    }
    let mut rows = Vec::new();
    for row in &source.rows {
        let mut raw = json!({});
        let details = row
            .as_object()
            .context("canonical source object missing")?
            .iter()
            .filter(|(key, _)| !CANONICAL_FIELDS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Map<_, _>>();
        if !details.is_empty() {
            put(&mut raw, paths.details, Value::Object(details))?;
        }
        if projection.get("decision_facts").is_some()
            && let Some((parent, _)) = paths.facts.rsplit_once('/')
            && !parent.is_empty()
        {
            put(&mut raw, parent, json!({}))?;
        }
        put(&mut raw, paths.id, row["id"].clone())?;
        put(
            &mut raw,
            paths.keys,
            model.keys(row["key"].as_array().unwrap(), paths.keys).0,
        )?;
        put(&mut raw, paths.effective, row["effective_at"].clone())?;
        put(&mut raw, paths.sequence, row["sequence"].clone())?;
        for (canonical, native) in [
            ("person", paths.person),
            ("decision_facts", paths.facts),
            ("ends_at", paths.ends),
        ] {
            if let Some(value) = row.get(canonical) {
                put(&mut raw, native, value.clone())?;
            }
        }
        for (name, value) in row["attributes"].as_object().unwrap() {
            let encoded = if let Some(book) = books.get(name) {
                let original = value.as_str().unwrap();
                let code = book
                    .iter()
                    .find_map(|(code, canonical)| (canonical == original).then_some(code))
                    .context("native code unavailable")?;
                if boolean_status && name == "status" && matches!(code.as_str(), "true" | "false") {
                    json!(code == "true")
                } else {
                    json!(code)
                }
            } else {
                value.clone()
            };
            put(
                &mut raw,
                &format!("{}/{}", paths.attributes, escape(&model.alias(name))),
                encoded,
            )?;
        }
        rows.push(raw);
    }
    Ok((rows, projection))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prepared_http() -> DevCompany {
        let mut company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| {
                companies::public_sources(company)
                    .iter()
                    .any(|s| s.profile != "jdbc" && s.collection != "crosswalk")
            })
            .unwrap();
        company.operator_sources = Some(companies::public_sources(&company));
        company
    }
    fn prepare_distinct_primary(company: &mut DevCompany, family: &str) {
        let canonical = companies::public_sources(company);
        let roles = companies::replay_source_bindings(company, &canonical).unwrap();
        let old_system = roles.lifecycle.system.clone();
        let new_system = format!("{family}_primary_directory");
        let profile = match family {
            "partner" => "scim",
            "ciam" => "ciam",
            "dual_registrar" => "paginated_rest",
            "service_inventory" => "graph_directory",
            _ => unreachable!(),
        };
        let source = company
            .operator_sources
            .as_mut()
            .unwrap()
            .iter_mut()
            .find(|s| s.system_id == old_system)
            .unwrap();
        assert_ne!(source.profile, "jdbc");
        source.system_id = new_system.clone();
        source.profile = profile.into();
        let mut ids = BTreeMap::new();
        for (index, row) in source.rows.iter_mut().enumerate() {
            let old = row["id"].as_str().unwrap().to_owned();
            let id = format!("{family}-record-anchor-{index:02}");
            ids.insert(old, id.clone());
            row["id"] = json!(id);
            row["source"] = json!(new_system);
            row["attributes"]["display_name"] = json!("Shared synthetic name");
        }
        source.rows.reverse();
        let authority = company.topology["authorities"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|a| a["id"] == old_system)
            .unwrap();
        authority["id"] = json!(new_system);
        authority["kind"] = json!(profile);
        let mut bindings = json!({"lifecycle":{"system":new_system,"subject_record":ids[&roles.lifecycle.subject_record],"peer_record":ids[roles.lifecycle.peer_record.as_ref().unwrap()]}});
        if let Some(role) = roles.sponsorship {
            bindings["sponsorship"] = json!({"system":role.system,"subject_record":role.subject_record,"peer_record":role.peer_record});
        }
        company.topology["replay_sources"] = bindings;
        companies::validate_operator_sources(company).unwrap();
    }
    #[test]
    fn four_native_models_roundtrip_scoped_rows_sparse_attributes_and_optional_fields() {
        let mut signatures = BTreeSet::new();
        for family in ["partner", "ciam", "dual_registrar", "service_inventory"] {
            let mut company = prepared_http();
            prepare_distinct_primary(&mut company, family);
            let source = company
                .operator_sources
                .as_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s.profile != "jdbc" && s.collection != "crosswalk")
                .unwrap();
            source.rows[0]["attributes"]["optional/email~field"] =
                json!("public-person@example.invalid");
            source.rows[0]["ends_at"] = json!(11);
            if source.rows.len() > 1 {
                source.rows[1].as_object_mut().unwrap().remove("person");
                source.rows[1].as_object_mut().unwrap().remove("ends_at");
            }
            let before = companies::public_sources(&company);
            let declared_roles = company.topology["replay_sources"].clone();
            project_authorities(&mut company, family).unwrap();
            assert_eq!(
                semantic_sources(&companies::public_sources(&company)).unwrap(),
                semantic_sources(&before).unwrap()
            );
            let source = company
                .operator_sources
                .as_ref()
                .unwrap()
                .iter()
                .find(|s| s.profile != "jdbc" && s.collection != "crosswalk")
                .unwrap();
            assert!(source.rows[0].get("attributes").is_none());
            signatures.insert(
                source.rows[0]
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            let authority = company.topology["authorities"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == source.system_id)
                .unwrap();
            let p = &authority["record_projection"];
            if family == "ciam" {
                let selector = p["attributes"]["status"]
                    .as_str()
                    .or_else(|| p["optional_attributes"]["status"].as_str())
                    .unwrap();
                assert!(
                    source
                        .rows
                        .iter()
                        .any(|row| row.pointer(selector).is_some_and(Value::is_boolean))
                );
            }
            for (attribute, required) in [
                ("status", vec!["active", "terminated"]),
                ("department", vec!["operations", "west", "none"]),
            ] {
                let values = p["values"][attribute]
                    .as_object()
                    .unwrap()
                    .values()
                    .filter_map(Value::as_str)
                    .collect::<BTreeSet<_>>();
                assert!(required.iter().all(|value| values.contains(value)));
            }
            assert_eq!(
                company.topology["replay_sources"]["lifecycle"],
                declared_roles["lifecycle"]
            );
            assert_eq!(
                company.topology["replay_sources"]["lifecycle"]["system"],
                before[0].system_id
            );
            if let Some(driver) = std::env::var_os("IDENTITYBENCH_NATIVE_FIXTURE_DRIVER") {
                let observed = ib_v6::baselines::observe_public_sources(
                    std::path::Path::new(&driver),
                    &company,
                )
                .unwrap();
                let canonical = companies::public_sources(&company)
                    .into_iter()
                    .flat_map(|s| s.rows)
                    .collect::<Vec<_>>();
                let sort = |rows: Vec<Value>| {
                    let mut rows = rows
                        .into_iter()
                        .map(|r| serde_json::to_string(&r).unwrap())
                        .collect::<Vec<_>>();
                    rows.sort();
                    rows
                };
                assert_eq!(
                    sort(observed.rows.iter().map(semantic_row).collect()),
                    sort(canonical.iter().map(semantic_row).collect())
                );
                for observed in &observed.rows {
                    let Some(source) = company
                        .operator_sources
                        .as_ref()
                        .unwrap()
                        .iter()
                        .find(|source| observed["source"] == source.system_id)
                    else {
                        continue;
                    };
                    let authority = company.topology["authorities"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|a| a["id"] == source.system_id)
                        .unwrap();
                    let Some(selector) = authority["record_projection"]["id"].as_str() else {
                        continue;
                    };
                    let mut expected = source
                        .rows
                        .iter()
                        .find(|raw| raw.pointer(selector) == observed.get("id"))
                        .unwrap()
                        .clone();
                    expected["id"] = observed["id"].clone();
                    assert_eq!(
                        observed["native_record"], expected,
                        "actual native HTTP payload must be independently exposed"
                    );
                }
            }
        }
        assert_eq!(signatures.len(), 4);
    }
    #[test]
    fn ciam_multistate_sponsor_uses_one_string_type_and_complete_declared_codes() {
        let mut company = prepared_http();
        company
            .scheduled_context
            .insert("sponsor_status".into(), "withdrawn".into());
        let before = companies::public_sources(&company);
        let roles = companies::replay_source_bindings(&company, &before).unwrap();
        let sponsor = roles.sponsorship.unwrap();
        project_authorities(&mut company, "ciam").unwrap();
        let source = company
            .operator_sources
            .as_ref()
            .unwrap()
            .iter()
            .find(|s| s.system_id == sponsor.system)
            .unwrap();
        let authority = company.topology["authorities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == source.system_id)
            .unwrap();
        let projection = &authority["record_projection"];
        let selector = projection["attributes"]["status"].as_str().unwrap();
        assert!(
            source
                .rows
                .iter()
                .all(|row| row.pointer(selector).is_some_and(Value::is_string))
        );
        let table = projection["values"]["status"].as_object().unwrap();
        for status in ["active", "terminated", "withdrawn"] {
            assert_eq!(
                table
                    .values()
                    .filter(|value| value.as_str() == Some(status))
                    .count(),
                1
            );
        }
        assert_eq!(
            semantic_sources(&companies::public_sources(&company)).unwrap(),
            semantic_sources(&before).unwrap()
        );
    }
    #[test]
    fn native_jdbc_and_crosswalk_rows_are_not_relabelled_or_projected() {
        let mut company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| {
                companies::public_sources(c)
                    .iter()
                    .any(|s| s.profile == "jdbc")
            })
            .unwrap();
        company.operator_sources = Some(companies::public_sources(&company));
        let before = company.operator_sources.clone().unwrap();
        project_authorities(&mut company, "service_inventory").unwrap();
        for source in before
            .iter()
            .filter(|s| s.profile == "jdbc" || s.collection == "crosswalk")
        {
            let after = company
                .operator_sources
                .as_ref()
                .unwrap()
                .iter()
                .find(|s| s.system_id == source.system_id)
                .unwrap();
            assert_eq!(
                serde_json::to_value(source).unwrap(),
                serde_json::to_value(after).unwrap()
            );
        }
    }
    #[test]
    fn invalid_family_or_inexpressible_identity_shape_fails_without_partial_mutation() {
        let mut company = prepared_http();
        let before = serde_json::to_value(&company).unwrap();
        assert!(project_authorities(&mut company, "unknown").is_err());
        assert_eq!(serde_json::to_value(&company).unwrap(), before);
        let source = company
            .operator_sources
            .as_mut()
            .unwrap()
            .iter_mut()
            .find(|s| s.profile != "jdbc" && s.collection != "crosswalk")
            .unwrap();
        source.rows[0]["key"] = json!(["local", "compound"]);
        let before = serde_json::to_value(&company).unwrap();
        assert!(project_authorities(&mut company, "partner").is_err());
        assert_eq!(serde_json::to_value(&company).unwrap(), before);
    }
}
