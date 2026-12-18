//! Mapping of a scoped HTTP connector's native record into the replay engine's identity model.
pub(crate) mod live;

use super::{CompanyError, DevCompany, PublicSource};
use crate::drivers;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordProjection {
    id: String,
    key: Vec<String>,
    namespace: String,
    affiliation: String,
    effective_at: String,
    sequence: String,
    attributes: BTreeMap<String, String>,
    #[serde(default)]
    optional_attributes: BTreeMap<String, String>,
    #[serde(default)]
    ends_at: Option<String>,
    #[serde(default)]
    values: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    person: Option<String>,
    #[serde(default)]
    decision_facts: Option<String>,
}

fn error(reason: &str) -> CompanyError {
    CompanyError(format!("invalid operator record projection: {reason}"))
}

impl RecordProjection {
    fn from_inventory(
        company: &DevCompany,
        source: &PublicSource,
    ) -> Result<Option<Self>, CompanyError> {
        let Some(authorities) = company.topology["authorities"].as_array() else {
            return Err(error("missing authority inventory"));
        };
        let mut matches = authorities.iter().filter(|a| a["id"] == source.system_id);
        let Some(authority) = matches.next() else {
            if crate::governance::signal_signed_sources::registered_source(company, source) {
                return Ok(None);
            }
            return Err(error("unknown system"));
        };
        if matches.next().is_some() {
            return Err(error("ambiguous system"));
        }
        let Some(value) = authority.get("record_projection") else {
            return Ok(None);
        };
        if source.profile == "jdbc" || source.collection == "crosswalk" {
            return Err(error(
                "typed JDBC and verified crosswalk sources require their own record schema",
            ));
        }
        let projection: Self = serde_json::from_value(value.clone())
            .map_err(|_| error("invalid field declaration"))?;
        let selectors = [
            &projection.id,
            &projection.effective_at,
            &projection.sequence,
        ]
        .into_iter()
        .chain(&projection.key)
        .chain(projection.attributes.values())
        .chain(projection.optional_attributes.values())
        .chain(&projection.ends_at)
        .chain(&projection.person)
        .chain(&projection.decision_facts);
        if selectors.into_iter().any(|p| !valid_pointer(p))
            || projection.namespace.trim().is_empty()
            || projection.affiliation.trim().is_empty()
            || projection.key.is_empty()
            || projection.key.iter().collect::<BTreeSet<_>>().len() != projection.key.len()
            || projection.attributes.is_empty()
            || projection
                .attributes
                .keys()
                .chain(projection.optional_attributes.keys())
                .any(|k| k.trim().is_empty())
            || projection
                .optional_attributes
                .keys()
                .any(|k| projection.attributes.contains_key(k))
            || projection.values.iter().any(|(key, values)| {
                !(projection.attributes.contains_key(key)
                    || projection.optional_attributes.contains_key(key))
                    || values.is_empty()
                    || values.values().any(|v| v.trim().is_empty())
            })
        {
            return Err(error("invalid selector, identity scope, or code table"));
        }
        Ok(Some(projection))
    }

    fn project(&self, source: &PublicSource, raw: &Value) -> Result<Value, CompanyError> {
        let text = |selector: &str| {
            raw.pointer(selector)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| error("identity fields require nonempty strings"))
        };
        let mut attributes = BTreeMap::new();
        for (name, selector) in self.attributes.iter().chain(&self.optional_attributes) {
            let Some(value) = raw.pointer(selector) else {
                if self.optional_attributes.contains_key(name) {
                    continue;
                }
                return Err(error("attribute is missing"));
            };
            let spelling = match value {
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                _ => return Err(error("expected string or boolean attribute")),
            };
            let result = match self.values.get(name) {
                Some(table) => table
                    .get(&spelling)
                    .ok_or_else(|| error("unmapped attribute code"))?
                    .clone(),
                None => spelling,
            };
            attributes.insert(name, result);
        }
        let key = self
            .key
            .iter()
            .map(|path| text(path))
            .collect::<Result<Vec<_>, _>>()?;
        let effective = raw
            .pointer(&self.effective_at)
            .and_then(Value::as_i64)
            .ok_or_else(|| error("invalid effective tick"))?;
        let sequence = raw
            .pointer(&self.sequence)
            .and_then(Value::as_u64)
            .ok_or_else(|| error("invalid sequence"))?;
        let id = text(&self.id)?;
        if raw
            .get("id")
            .is_some_and(|existing| existing.as_str() != Some(id))
        {
            return Err(error("transport ID conflicts with projected ID"));
        }
        let mut row = json!({"id":id,"source":source.system_id,"namespace":self.namespace,"affiliation":self.affiliation,
                            "key":key,"effective_at":effective,"sequence":sequence,"attributes":attributes});
        if let Some(end) = self.ends_at.as_ref().and_then(|path| raw.pointer(path)) {
            if !(end.is_string() || end.is_i64() || end.is_null()) {
                return Err(error("invalid end timestamp"));
            }
            row["ends_at"] = end.clone();
        }
        if let Some(path) = self
            .person
            .as_ref()
            .filter(|path| raw.pointer(path).is_some())
        {
            row["person"] = json!(text(path)?);
        }
        if let Some(facts) = self
            .decision_facts
            .as_ref()
            .and_then(|path| raw.pointer(path))
        {
            if !facts
                .as_object()
                .is_some_and(|m| m.values().all(Value::is_string))
            {
                return Err(error("decision facts require a string map"));
            }
            row["decision_facts"] = facts.clone();
        }
        Ok(row)
    }
}

fn valid_pointer(path: &str) -> bool {
    let mut chars = path.chars();
    if chars.next() != Some('/') || path.len() == 1 {
        return false;
    }
    while let Some(ch) = chars.next() {
        if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

pub(super) fn canonical_source(
    company: &DevCompany,
    source: &PublicSource,
) -> Result<PublicSource, CompanyError> {
    let Some(projection) = RecordProjection::from_inventory(company, source)? else {
        return Ok(source.clone());
    };
    let rows = source
        .rows
        .iter()
        .map(|r| projection.project(source, r))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PublicSource {
        rows,
        ..source.clone()
    })
}

/// Import the native payload with the declared, scoped connector, then project its
/// response. The stable transport ID permits native pagination without changing the issuer's key.
pub(crate) fn read_source(
    exe: &Path,
    company: &DevCompany,
    source: &PublicSource,
) -> anyhow::Result<Vec<Value>> {
    if company.operator_sources.is_none() {
        let rows = drivers::read_public_source(exe, source)?;
        crate::affiliation_source::verify_source_readback(company, source, &rows)
            .map_err(CompanyError)?;
        return Ok(rows);
    }
    let transport = live::runtime_source(company, source)?;
    let rows = drivers::read_public_source(exe, &transport)?;
    let Some(projection) = RecordProjection::from_inventory(company, &transport)? else {
        return Ok(rows);
    };
    rows.into_iter()
        .map(|raw| {
            let mut row = projection.project(&transport, &raw)?;
            row["native_record"] = raw;
            Ok(row)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> (DevCompany, PublicSource) {
        let mut company = super::super::load_dev_companies().unwrap().remove(0);
        let mut source = super::super::public_sources(&company).remove(0);
        source.profile = "ciam".into();
        source.rows = vec![
            json!({"subject":"account-17","tenant":"tenant-a","clock":0,"rev":1,"status":true}),
            json!({"subject":"account-18","tenant":"tenant-b","clock":0,"rev":2,"status":false,"expires":null,"label":"Alex"}),
        ];
        company.topology["authorities"] = json!([{"id":source.system_id,"record_projection":{
            "id":"/subject","key":["/tenant","/subject"],"namespace":"issuer","affiliation":"member","sequence":"/rev",
            "effective_at":"/clock","attributes":{"status":"/status"},"optional_attributes":{"name":"/label"},
            "values":{"status":{"true":"active","false":"terminated"}},"ends_at":"/expires"
        }}]);
        (company, source)
    }
    #[test]
    fn projects_scope_codes_and_optional_fields_without_replacing_missing_values() {
        let (company, source) = input();
        let canonical = canonical_source(&company, &source).unwrap();
        assert_eq!(canonical.rows[0]["key"], json!(["tenant-a", "account-17"]));
        assert_eq!(canonical.rows[0]["source"], source.system_id);
        assert_eq!(
            canonical.rows[1]["attributes"],
            json!({"status":"terminated","name":"Alex"})
        );
        assert!(canonical.rows[0].get("ends_at").is_none());
        assert_eq!(canonical.rows[1].get("ends_at"), Some(&Value::Null));
    }
    #[test]
    fn rejects_invalid_selectors_duplicate_systems_unmapped_codes_and_transport_id_conflicts() {
        let (company, source) = input();
        for (path, value) in [
            ("/key", json!(["/tenant", "/tenant"])),
            ("/id", json!("/bad~2")),
            ("/optional_attributes", json!({"status":"/label"})),
        ] {
            let mut invalid = company.clone();
            *invalid.topology["authorities"][0]["record_projection"]
                .pointer_mut(path)
                .unwrap() = value;
            assert!(canonical_source(&invalid, &source).is_err());
        }
        let mut duplicate = company.clone();
        let copy = duplicate.topology["authorities"][0].clone();
        duplicate.topology["authorities"]
            .as_array_mut()
            .unwrap()
            .push(copy);
        assert!(canonical_source(&duplicate, &source).is_err());
        for (field, value) in [
            ("status", json!("unknown")),
            ("rev", json!("2")),
            ("id", json!("different")),
        ] {
            let mut invalid = source.clone();
            invalid.rows[0][field] = value;
            assert!(canonical_source(&company, &invalid).is_err());
        }
    }
}
