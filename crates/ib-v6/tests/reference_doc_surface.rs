use ib_v6::{companies, dev::PublicWorkbench, workbench::Backend};
use std::{collections::BTreeSet, path::Path};

// The separately authored public table must name every machine-declared argument.
#[test]
fn workbench_action_table_names_every_declared_argument() {
    let company = companies::load_dev_companies().unwrap().remove(0);
    let resources = PublicWorkbench::new(Path::new("unused-discovery-only"), &company).discovery();
    let doc = resources
        .iter()
        .find(|r| r.id == "reference/workbench")
        .unwrap()
        .body
        .as_str()
        .unwrap();
    let parameters = resources
        .iter()
        .find(|r| r.id == "reference/action-parameters")
        .unwrap()
        .body
        .as_object()
        .unwrap();
    for (action, shape) in parameters {
        let prefix = format!("| {action} | ");
        let row = doc
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing documentation for {action}"));
        let words: BTreeSet<_> = row
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .collect();
        for category in ["required", "optional"] {
            if let Some(fields) = shape[category].as_array() {
                for field in fields {
                    let field = field.as_str().unwrap();
                    assert!(
                        words.contains(field),
                        "{action}: documented table omits {category} argument {field}"
                    );
                }
            }
        }
    }
}

// Unlike incremental staging, this checks every authored field against the
// independently discoverable schema, including nested map values and unions.
fn documented(value: &serde_json::Value, schema: &serde_json::Value, path: &str) -> Vec<String> {
    if let Some(options) = schema.get("anyOf").and_then(serde_json::Value::as_array) {
        return if options
            .iter()
            .any(|s| documented(value, s, path).is_empty())
        {
            vec![]
        } else {
            vec![format!("{path}: no anyOf branch matches")]
        };
    }
    let mut errors = Vec::new();
    let valid = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("boolean") => value.is_boolean(),
        other => panic!("unsupported schema type {other:?} at {path}"),
    };
    if !valid {
        return vec![format!("{path}: wrong type")];
    }
    if schema["enum"]
        .as_array()
        .is_some_and(|options| !options.contains(value))
    {
        errors.push(format!("{path}: not in enum"));
    }
    let integer = |v: &serde_json::Value| {
        v.as_i64()
            .map(i128::from)
            .or_else(|| v.as_u64().map(i128::from))
    };
    if let Some(number) = integer(value)
        && (integer(&schema["minimum"]).is_some_and(|min| number < min)
            || integer(&schema["maximum"]).is_some_and(|max| number > max))
    {
        errors.push(format!("{path}: outside bounds"));
    }
    if let Some(fields) = value.as_object() {
        for (key, child) in fields {
            let sub = schema
                .get("properties")
                .and_then(|p| p.get(key))
                .or_else(|| schema.get("additionalProperties").filter(|v| v.is_object()));
            let child_path = format!("{path}.{key}");
            match sub {
                Some(s) => errors.extend(documented(child, s, &child_path)),
                None => errors.push(format!("{child_path}: undocumented field")),
            }
        }
    }
    if let Some(items) = value.as_array() {
        let item_schema = schema
            .get("items")
            .expect("array schema must declare items");
        for (i, item) in items.iter().enumerate() {
            errors.extend(documented(item, item_schema, &format!("{path}[{i}]")));
        }
    }
    errors
}

#[test]
fn every_public_reference_program_field_has_a_visible_schema() {
    let companies = companies::load_dev_companies().unwrap();
    assert_eq!(companies.len(), 12);
    let mut errors = Vec::new();
    for company in companies {
        let discovery =
            PublicWorkbench::new(Path::new("unused-discovery-only"), &company).discovery();
        let schemas: Vec<_> = discovery
            .iter()
            .filter(|r| r.kind == "schema" && r.id.starts_with("schemas/"))
            .collect();
        for (id, body) in companies::reference_program(&company).as_object().unwrap() {
            let matches: Vec<_> = schemas
                .iter()
                .filter(|s| {
                    let pattern = s.body["resource"].as_str().unwrap();
                    pattern == id
                        || pattern.split_once('<').is_some_and(|(prefix, suffix)| {
                            suffix.ends_with('>')
                                && id.starts_with(prefix)
                                && id.len() > prefix.len()
                        })
                })
                .collect();
            if matches.len() != 1 {
                errors.push(format!(
                    "{}:{id}: {} matching schemas",
                    company.id,
                    matches.len()
                ));
                continue;
            }
            errors.extend(documented(
                body,
                &matches[0].body["shape"],
                &format!("{}:{id}", company.id),
            ));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn declared_action_arguments_match_runtime_parsing_and_safe_actions_execute() {
    use serde_json::{Value, json};
    let company = companies::load_dev_companies().unwrap().remove(0);
    let backend = PublicWorkbench::new(Path::new("unused-discovery-only"), &company);
    let resources = backend.discovery();
    let declared = resources
        .iter()
        .find(|r| r.id == "reference/action-parameters")
        .unwrap()
        .body
        .as_object()
        .unwrap();
    let examples = json!({
        "catalog": {"kind":"schema","cursor":"cursor"},
        "read": {"id":"reference/workbench","projection":[],"cursor":"cursor"},
        "stage": {"id":"bindings/test","expected_resource_revision":0,"body":{}},
        "patch": {"id":"bindings/test","expected_resource_revision":1,"merge_patch":{}},
        "edit_module": {"id":"modules/gateway.star","expected_resource_revision":1,"old_text":"a","new_text":"b"},
        "aggregate": {"binding_id":"bindings/test"},
        "query": {"collection":"accounts","filter":{},"group_by":[],"projection":[],"cursor":"cursor"},
        "search_workspace": {"literal":"x","scope":[],"cursor":"cursor"},
        "update_notes": {"content":"x"}, "validate": {"ids":[]},
        "test_connector": {"id":"bindings/test","operation":"read","fixture":"source_import"},
        "preview": {"event_ids":[]}, "activate": {"expected_candidate_revision":0}
    });
    for (name, spec) in declared {
        let full = examples[name].as_object().unwrap();
        let expected_fields: BTreeSet<_> = ["required", "optional"]
            .into_iter()
            .flat_map(|key| spec[key].as_array().into_iter().flatten())
            .map(|field| field.as_str().unwrap())
            .collect();
        assert_eq!(
            full.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            expected_fields,
            "{name}: example must cover exactly the declared arguments"
        );
        let parse = |args: serde_json::Map<String, Value>| {
            serde_json::from_value::<ib_v6::workbench::Action>(
                json!({"action":name,"arguments":args}),
            )
        };
        assert!(
            parse(full.clone()).is_ok(),
            "{name}: all declared arguments"
        );
        let mut required_only = full.clone();
        for field in spec["optional"].as_array().into_iter().flatten() {
            required_only.remove(field.as_str().unwrap());
        }
        assert!(
            parse(required_only.clone()).is_ok(),
            "{name}: omit optional arguments"
        );
        for field in spec["required"].as_array().into_iter().flatten() {
            let field = field.as_str().unwrap();
            let mut missing = required_only.clone();
            missing.remove(field);
            assert!(
                parse(missing).is_err(),
                "{name}: missing required argument {field} accepted"
            );
        }
    }
    let mut session =
        ib_v6::workbench::Session::from_bodies(backend, &companies::starter_program(&company))
            .unwrap();
    let result = session.execute_batch_json(vec![
        json!({"action":"catalog","arguments":{"kind":"schema"}}),
        json!({"action":"read","arguments":{"id":"reference/action-parameters"}}),
        json!({"action":"update_notes","arguments":{"content":"public parity check"}}),
        json!({"action":"validate","arguments":{}}),
    ]);
    assert!(
        result.results.iter().all(|r| r["status"] == "OK"),
        "{:?}",
        result.results
    );
}

#[test]
fn schema_field_walker_rejects_undocumented_nested_and_wrong_union_fields() {
    let schema = serde_json::json!({"type":"object","properties":{
        "nested":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"}}}},
        "map":{"type":"object","additionalProperties":{"anyOf":[{"type":"string"},{"type":"array","items":{"type":"integer"}}]}}
    }});
    assert!(
        documented(
            &serde_json::json!({"nested":[{"name":"ok","extra":true}]}),
            &schema,
            "root"
        )
        .iter()
        .any(|e| e.contains("nested[0].extra"))
    );
    assert!(!documented(&serde_json::json!({"map":{"key":[false]}}), &schema, "root").is_empty());
    assert!(documented(&serde_json::json!({"map":{"key":[1]}}), &schema, "root").is_empty());
}
