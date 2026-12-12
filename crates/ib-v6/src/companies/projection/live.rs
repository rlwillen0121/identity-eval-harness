//! Scoped runtime reads and reversible event projection for native HTTP sources.
use super::{CompanyError, DevCompany, PublicSource, RecordProjection, Value, error};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn raw_source<'a>(company: &'a DevCompany, source: &PublicSource) -> Option<&'a PublicSource> {
    company
        .operator_sources
        .as_ref()?
        .iter()
        .find(|raw| raw.system_id == source.system_id)
}

/// Preserve native rows in the target service, adding only the scoped driver's
/// required physical transport ID. The native issuer's fields remain intact.
pub(crate) fn runtime_source(
    company: &DevCompany,
    source: &PublicSource,
) -> Result<PublicSource, CompanyError> {
    let Some(raw) = raw_source(company, source) else {
        return Ok(source.clone());
    };
    let Some(projection) = RecordProjection::from_inventory(company, raw)? else {
        return Ok(source.clone());
    };
    let mut result = raw.clone();
    for row in &mut result.rows {
        let id = projection.project(raw, row)?["id"].clone();
        row.as_object_mut()
            .ok_or_else(|| error("expected native object"))?
            .insert("id".into(), id);
    }
    Ok(result)
}

pub(crate) fn is_projected(
    company: &DevCompany,
    source: &PublicSource,
) -> Result<bool, CompanyError> {
    Ok(RecordProjection::from_inventory(company, source)?.is_some())
}

/// Map only after an actual scoped HTTP read. Callers retain the raw driver
/// snapshot/readback separately as evidence.
pub(crate) fn project_rows(
    company: &DevCompany,
    source: &PublicSource,
    rows: &[Value],
) -> Result<Vec<Value>, CompanyError> {
    let Some(projection) = RecordProjection::from_inventory(company, source)? else {
        return Ok(rows.to_vec());
    };
    rows.iter()
        .map(|row| projection.project(source, row))
        .collect()
}

fn field_path<'a>(projection: &'a RecordProjection, name: &str) -> Result<&'a str, CompanyError> {
    projection
        .attributes
        .get(name)
        .or_else(|| projection.optional_attributes.get(name))
        .map(String::as_str)
        .ok_or_else(|| error("scheduled event requires declared attribute selector"))
}

fn encode(
    projection: &RecordProjection,
    source: &PublicSource,
    name: &str,
    canonical: &str,
) -> Result<Value, CompanyError> {
    let path = field_path(projection, name)?;
    let original_type = source
        .rows
        .iter()
        .filter_map(|row| row.pointer(path))
        .find(|value| !value.is_null())
        .ok_or_else(|| error("scheduled attribute has no native type witness"))?;
    if source
        .rows
        .iter()
        .filter_map(|row| row.pointer(path))
        .filter(|value| !value.is_null())
        .any(|value| {
            !matches!(
                (original_type, value),
                (Value::String(_), Value::String(_)) | (Value::Bool(_), Value::Bool(_))
            )
        })
    {
        return Err(error("scheduled attribute has ambiguous native types"));
    }
    let spelling = if let Some(table) = projection.values.get(name) {
        let matches: Vec<_> = table
            .iter()
            .filter(|(_, result)| result.as_str() == canonical)
            .collect();
        if matches.len() != 1 {
            return Err(error("scheduled attribute code is missing or ambiguous"));
        }
        matches[0].0.clone()
    } else {
        canonical.to_owned()
    };
    match original_type {
        Value::String(_) => Ok(json!(spelling)),
        Value::Bool(_) => match spelling.as_str() {
            "true" => Ok(json!(true)),
            "false" => Ok(json!(false)),
            _ => Err(error("scheduled boolean code is invalid")),
        },
        _ => Err(error("scheduled attribute has unsupported native type")),
    }
}

fn set(row: &mut Value, selector: &str, value: Value) -> Result<(), CompanyError> {
    if let Some(slot) = row.pointer_mut(selector) {
        *slot = value;
        return Ok(());
    }
    let (parent, field) = selector
        .rsplit_once('/')
        .ok_or_else(|| error("invalid event selector"))?;
    let field = field.replace("~1", "/").replace("~0", "~");
    let object = if parent.is_empty() {
        row.as_object_mut()
    } else {
        row.pointer_mut(parent).and_then(Value::as_object_mut)
    }
    .ok_or_else(|| error("scheduled selector parent is unavailable"))?;
    object.insert(field, value);
    Ok(())
}

fn remove(row: &mut Value, selector: &str) {
    if let Some((parent, field)) = selector.rsplit_once('/') {
        let field = field.replace("~1", "/").replace("~0", "~");
        let object = if parent.is_empty() {
            row.as_object_mut()
        } else {
            row.pointer_mut(parent).and_then(Value::as_object_mut)
        };
        if let Some(object) = object {
            object.remove(&field);
        }
    }
}

pub(crate) struct Event<'a> {
    pub id: &'a str,
    pub effective: i64,
    pub sequence: u64,
    pub status: Option<&'a str>,
    pub department: Option<&'a str>,
    pub facts: Option<&'a BTreeMap<String, String>>,
}

pub(crate) fn event_record(
    company: &DevCompany,
    source: &PublicSource,
    seed: &Value,
    event: &Event<'_>,
) -> Result<Value, CompanyError> {
    let projection = RecordProjection::from_inventory(company, source)?
        .ok_or_else(|| error("native projection missing"))?;
    let mut row = seed.clone();
    set(&mut row, &projection.id, json!(event.id))?;
    // The driver ID is separate transport metadata; retain native spelling too.
    row.as_object_mut()
        .ok_or_else(|| error("expected native object"))?
        .insert("id".into(), json!(event.id));
    set(&mut row, &projection.effective_at, json!(event.effective))?;
    set(&mut row, &projection.sequence, json!(event.sequence))?;
    if let Some(status) = event.status {
        set(
            &mut row,
            field_path(&projection, "status")?,
            encode(&projection, source, "status", status)?,
        )?;
    }
    if let Some(department) = event.department {
        set(
            &mut row,
            field_path(&projection, "department")?,
            encode(&projection, source, "department", department)?,
        )?;
    }
    if let Some(facts) = event.facts {
        let selector = projection
            .decision_facts
            .as_deref()
            .ok_or_else(|| error("decision facts selector missing"))?;
        set(&mut row, selector, json!(facts))?;
    }
    projection.project(source, &row)?;
    Ok(row)
}

/// Update policy context on the existing lifecycle record without manufacturing a
/// new employment-effective version. The driver's source event still authenticates
/// this delivery and advances its committed change position.
pub(crate) fn context_record(
    company: &DevCompany,
    source: &PublicSource,
    seed: &Value,
    id: &str,
    facts: &BTreeMap<String, String>,
) -> Result<Value, CompanyError> {
    let mut row = seed.clone();
    if let Some(projection) = RecordProjection::from_inventory(company, source)? {
        if seed["id"] != id {
            return Err(error("context update changed lifecycle identity"));
        }
        let projected_id = projection.project(source, seed)?["id"].clone();
        let selector = projection
            .decision_facts
            .as_deref()
            .ok_or_else(|| error("decision facts selector missing"))?;
        set(
            &mut row,
            selector,
            serde_json::to_value(facts).expect("string map serializes"),
        )?;
        if projection.project(source, &row)?["id"] != projected_id {
            return Err(error("context update changed projected identity"));
        }
    } else {
        if seed["id"] != id {
            return Err(error("context update changed lifecycle identity"));
        }
        row["decision_facts"] = serde_json::to_value(facts).expect("string map serializes");
    }
    Ok(row)
}

/// Fail preflight for unrepresentable event codes and selectors that mutate
/// identity, version fields, or unrelated attributes through aliasing.
pub(crate) fn validate_runtime(
    company: &DevCompany,
    sources: &[PublicSource],
) -> Result<(), CompanyError> {
    let roles = crate::companies::replay_source_bindings(company, sources)?;
    for (role, lifecycle) in std::iter::once((&roles.lifecycle, true))
        .chain(roles.sponsorship.iter().map(|role| (role, false)))
    {
        let canonical = role
            .source(sources)
            .ok_or_else(|| error("scheduled source missing"))?;
        let raw = runtime_source(company, canonical)?;
        let Some(projection) = RecordProjection::from_inventory(company, &raw)? else {
            continue;
        };
        let status = field_path(&projection, "status")?;
        let mut changed = vec![
            projection.id.as_str(),
            projection.effective_at.as_str(),
            projection.sequence.as_str(),
            status,
        ];
        if lifecycle {
            changed.push(field_path(&projection, "department")?);
            changed.push(
                projection
                    .decision_facts
                    .as_deref()
                    .ok_or_else(|| error("decision facts selector missing"))?,
            );
            for code in ["active", "terminated"] {
                encode(&projection, &raw, "status", code)?;
            }
            for code in ["operations", "west", "none"] {
                encode(&projection, &raw, "department", code)?;
            }
        } else {
            let mut statuses = BTreeSet::new();
            if let Some(value) = company.scheduled_context.get("sponsor_status") {
                statuses.insert(value.as_str());
            }
            if let Some(value) = roles
                .lifecycle
                .subject(sources)
                .and_then(|row| row["decision_facts"]["sponsor_status"].as_str())
            {
                statuses.insert(value);
            }
            if company.witness.attribute == "sponsor_status" {
                statuses.insert(company.witness.base.as_str());
                statuses.insert(company.witness.changed.as_str());
            }
            for code in statuses {
                encode(&projection, &raw, "status", code)?;
            }
        }
        let fixed: Vec<_> = projection
            .key
            .iter()
            .map(String::as_str)
            .chain(projection.person.as_deref())
            .chain(projection.ends_at.as_deref())
            .chain(if lifecycle {
                None
            } else {
                projection.decision_facts.as_deref()
            })
            .chain(
                projection
                    .attributes
                    .iter()
                    .chain(&projection.optional_attributes)
                    .filter(|(name, _)| {
                        name.as_str() != "status" && (!lifecycle || name.as_str() != "department")
                    })
                    .map(|(_, path)| path.as_str()),
            )
            .collect();
        let overlaps = |a: &str, b: &str| {
            a == b
                || a.strip_prefix(b).is_some_and(|tail| tail.starts_with('/'))
                || b.strip_prefix(a).is_some_and(|tail| tail.starts_with('/'))
        };
        for (i, path) in changed.iter().enumerate() {
            if changed
                .iter()
                .skip(i + 1)
                .any(|other| overlaps(path, other))
                || fixed.iter().any(|other| overlaps(path, other))
            {
                return Err(error(
                    "scheduled selectors alias protected identity or each other",
                ));
            }
        }
        let seed = raw
            .rows
            .iter()
            .find(|row| row["id"] == role.subject_record)
            .ok_or_else(|| error("native scheduled subject missing"))?;
        let projected = projection.project(&raw, seed)?;
        if projected["id"] != role.subject_record {
            return Err(error("native subject identity mismatch"));
        }
        let facts = BTreeMap::new();
        let event = Event {
            id: &role.subject_record,
            effective: 16,
            sequence: 16,
            status: if lifecycle { Some("active") } else { None },
            department: if lifecycle { Some("west") } else { None },
            facts: if lifecycle { Some(&facts) } else { None },
        };
        event_record(company, &raw, seed, &event)?;
    }
    Ok(())
}

pub(crate) fn mask_focal(
    company: &DevCompany,
    source: &PublicSource,
    row: &mut Value,
    focal: &str,
    sponsor: bool,
) -> Result<(), CompanyError> {
    let Some(projection) = RecordProjection::from_inventory(company, source)? else {
        if let Some(facts) = row["decision_facts"].as_object_mut() {
            facts.remove(focal);
        }
        if sponsor {
            row.as_object_mut().map(|m| m.remove("status"));
            if let Some(attrs) = row["attributes"].as_object_mut() {
                attrs.remove("status");
            }
        }
        return Ok(());
    };
    if let Some(facts) = projection
        .decision_facts
        .as_deref()
        .and_then(|p| row.pointer_mut(p))
        .and_then(Value::as_object_mut)
    {
        facts.remove(focal);
    }
    if sponsor {
        remove(row, field_path(&projection, "status")?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (DevCompany, PublicSource) {
        let mut company = crate::companies::load_dev_companies().unwrap().remove(0);
        let mut source = crate::companies::public_sources(&company).remove(0);
        let ids = ["opaque-source-a", "opaque-source-b"];
        source.rows = source.rows.iter().zip(ids).map(|(row,id)| json!({
            "native":{"opaque":id,"key":row["key"][0],"person":row["person"],"tick":0,"version":1,
                "enabled":true,"dept":"OPS","facts":row["decision_facts"].as_object().cloned().unwrap_or_default(),"email":row["attributes"]["email"]},
            "opaque_extra":"preserve"
        })).collect();
        company.topology["authorities"][0]["record_projection"] = json!({
            "id":"/native/opaque","key":["/native/key"],"person":"/native/person",
            "namespace":"hr","affiliation":"employment","effective_at":"/native/tick","sequence":"/native/version",
            "attributes":{"status":"/native/enabled","department":"/native/dept","email":"/native/email"},
            "decision_facts":"/native/facts",
            "values":{"status":{"true":"active","false":"terminated"},"department":{"OPS":"operations","W":"west","N":"none"}}
        });
        company.topology["replay_sources"] = json!({"lifecycle":{"system":source.system_id,"subject_record":ids[0],"peer_record":ids[1]}});
        company.operator_sources = Some(vec![source.clone()]);
        (company, source)
    }

    #[test]
    fn raw_events_preserve_identity_and_invert_explicit_codes() {
        let (company, source) = fixture();
        let canonical = super::super::canonical_source(&company, &source).unwrap();
        validate_runtime(&company, &[canonical]).unwrap();
        let raw = runtime_source(&company, &source).unwrap();
        let seed = &raw.rows[0];
        let row = event_record(
            &company,
            &raw,
            seed,
            &Event {
                id: "opaque-source-a-late",
                effective: 10,
                sequence: 10,
                status: Some("terminated"),
                department: Some("none"),
                facts: None,
            },
        )
        .unwrap();
        assert_eq!(row["native"]["opaque"], "opaque-source-a-late");
        assert_eq!(row["id"], "opaque-source-a-late");
        assert_eq!(row["native"]["enabled"], false);
        assert_eq!(row["native"]["dept"], "N");
        assert_eq!(row["native"]["person"], seed["native"]["person"]);
        assert_eq!(row["native"]["key"], seed["native"]["key"]);
        assert_eq!(row["opaque_extra"], "preserve");
        let projected = project_rows(&company, &raw, &[row]).unwrap();
        assert_eq!(projected[0]["attributes"]["status"], "terminated");
        assert_eq!(projected[0]["attributes"]["department"], "none");
        assert_eq!(projected[0]["effective_at"], 10);
    }

    #[test]
    fn context_updates_preserve_lifecycle_version_fields() {
        let (company, source) = fixture();
        let raw = runtime_source(&company, &source).unwrap();
        let seed = &raw.rows[0];
        let facts = BTreeMap::from([("region".to_owned(), "west".to_owned())]);
        let row = context_record(&company, &raw, seed, "opaque-source-a", &facts).unwrap();
        for path in [
            "/native/opaque",
            "/native/key",
            "/native/person",
            "/native/tick",
            "/native/version",
            "/native/enabled",
            "/native/dept",
            "/native/email",
            "/opaque_extra",
        ] {
            assert_eq!(row.pointer(path), seed.pointer(path), "{path}");
        }
        assert_eq!(row["native"]["facts"], json!({"region":"west"}));
        let projected = project_rows(&company, &raw, &[row]).unwrap();
        let before = project_rows(&company, &raw, std::slice::from_ref(seed)).unwrap();
        assert_eq!(projected[0]["effective_at"], before[0]["effective_at"]);
        assert_eq!(projected[0]["sequence"], before[0]["sequence"]);
        assert_eq!(projected[0]["attributes"], before[0]["attributes"]);
        assert_eq!(projected[0]["decision_facts"], json!({"region":"west"}));
    }

    #[test]
    fn unprojected_context_updates_change_only_decision_facts() {
        let company = crate::companies::load_dev_companies().unwrap().remove(0);
        let source = crate::companies::public_sources(&company).remove(0);
        let seed = &source.rows[0];
        let facts = BTreeMap::from([("region".to_owned(), "west".to_owned())]);
        let row = context_record(
            &company,
            &source,
            seed,
            seed["id"].as_str().unwrap(),
            &facts,
        )
        .unwrap();
        let mut expected = seed.clone();
        expected["decision_facts"] = json!({"region":"west"});
        assert_eq!(row, expected);
    }

    #[test]
    fn preflight_rejects_missing_or_ambiguous_codes_and_aliased_fields() {
        let (mut company, source) = fixture();
        let canonical = super::super::canonical_source(&company, &source).unwrap();
        company.topology["authorities"][0]["record_projection"]["values"]["department"]["ALSO_WEST"] =
            json!("west");
        assert!(validate_runtime(&company, std::slice::from_ref(&canonical)).is_err());
        let (mut company, source) = fixture();
        let canonical = super::super::canonical_source(&company, &source).unwrap();
        company.topology["authorities"][0]["record_projection"]["values"]["department"]
            .as_object_mut()
            .unwrap()
            .remove("N");
        assert!(validate_runtime(&company, std::slice::from_ref(&canonical)).is_err());
        let (mut company, source) = fixture();
        let canonical = super::super::canonical_source(&company, &source).unwrap();
        company.topology["authorities"][0]["record_projection"]["attributes"]["email"] =
            json!("/native/enabled");
        assert!(validate_runtime(&company, std::slice::from_ref(&canonical)).is_err());
        let (company, mut source) = fixture();
        let canonical = super::super::canonical_source(&company, &source).unwrap();
        source.rows[1]["native"]["enabled"] = json!("true");
        let mut mixed = company;
        mixed.operator_sources = Some(vec![source]);
        assert!(validate_runtime(&mixed, std::slice::from_ref(&canonical)).is_err());
    }

    #[test]
    fn masking_preserves_other_native_fields() {
        let (company, source) = fixture();
        let mut row = runtime_source(&company, &source).unwrap().rows.remove(0);
        row["native"]["facts"] = json!({"focal":"one","other":"kept"});
        let mut other = row.clone();
        other["native"]["facts"]["focal"] = json!("two");
        mask_focal(&company, &source, &mut row, "focal", false).unwrap();
        mask_focal(&company, &source, &mut other, "focal", false).unwrap();
        assert_eq!(row, other);
        assert_eq!(row["native"]["facts"]["other"], "kept");
        other["opaque_extra"] = json!("changed");
        assert_ne!(row, other);
    }
}
