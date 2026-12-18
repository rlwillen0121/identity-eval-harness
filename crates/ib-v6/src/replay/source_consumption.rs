//! Grader-only native source-consumption evidence. Rights do not define this oracle.
use crate::drivers::{DriverSnapshot, source_sync::Checkpoint, verify_observation};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const OPERATOR: &str = "P_d1_source_checkpoint_uses_page_cursor";
fn fail(message: &str) -> String {
    message.into()
}
fn rows(value: &Value) -> Result<BTreeMap<String, Value>, String> {
    let mut found = BTreeMap::new();
    for row in value
        .as_array()
        .ok_or_else(|| fail("source cache rows missing"))?
    {
        let id = row["id"]
            .as_str()
            .ok_or_else(|| fail("source cache row id missing"))?;
        if found.insert(id.into(), row.clone()).is_some() {
            return Err(fail("duplicate source cache id"));
        }
    }
    Ok(found)
}
fn stage<'a>(evidence: &'a Value, system: &str, tick: u64) -> Result<&'a Value, String> {
    let branches = evidence["workforce"]["forks"]
        .as_array()
        .ok_or_else(|| fail("native workforce forks missing"))?;
    let base = branches
        .iter()
        .filter(|branch| branch["branch"] == "base")
        .collect::<Vec<_>>();
    let [base] = base.as_slice() else {
        return Err(fail("unique base source fork missing"));
    };
    let imports = base["source_imports"]
        .as_array()
        .ok_or_else(|| fail("native source imports missing"))?;
    let found = imports
        .iter()
        .filter(|read| {
            read["tick"] == tick && read["evidence"]["source_snapshot"]["system"] == system
        })
        .collect::<Vec<_>>();
    match found.as_slice() {
        [read] => Ok(&read["evidence"]),
        _ => Err(fail("unique source consumption stage missing")),
    }
}
fn snapshot(read: &Value, system: &str, tick: u64) -> Result<DriverSnapshot, String> {
    let value: DriverSnapshot = serde_json::from_value(read["source_snapshot"].clone())
        .map_err(|_| fail("native producer snapshot malformed"))?;
    if value.system != system || value.tick != tick {
        return Err(fail("source snapshot scope/time mismatch"));
    }
    verify_observation(&value).map_err(|error| error.to_string())?;
    Ok(value)
}
fn cursor(read: &Value) -> Result<Checkpoint, String> {
    serde_json::from_value(read["accepted_checkpoint"].clone())
        .map_err(|_| fail("accepted committed checkpoint missing"))
}
fn first(read: &Value) -> Result<&Value, String> {
    read["responses"]
        .as_array()
        .and_then(|v| v.first())
        .ok_or_else(|| fail("actual native source response missing"))
}

/// The original source actor and native wire must be identical. The intervention changes
/// actual D1 acceptance and its committed cache, not source contents or D2 policy.
pub fn verify_pair(reference: &Value, mutant: &Value, system: &str) -> Result<Value, String> {
    let r0 = stage(reference, system, 0)?;
    let m0 = stage(mutant, system, 0)?;
    let r5 = stage(reference, system, 5)?;
    let m5 = stage(mutant, system, 5)?;
    let s0 = snapshot(r0, system, 0)?;
    let sm0 = snapshot(m0, system, 0)?;
    let s5 = snapshot(r5, system, 5)?;
    let sm5 = snapshot(m5, system, 5)?;
    let c0 = cursor(r0)?;
    let cm0 = cursor(m0)?;
    let c5 = cursor(r5)?;
    let cm5 = cursor(m5)?;
    let before = rows(&r0["accepted_rows"])?;
    let source0 = rows(&Value::Array(s0.rows.clone()))?;
    let source5 = rows(&Value::Array(s5.rows.clone()))?;
    if r0["status"] != "committed"
        || m0["status"] != "committed"
        || r5["status"] != "committed"
        || m5["status"] != "rejected"
        || m5["stale"] != true
        || c0 != cm0
        || cm5 != cm0
        || c5.position <= c0.position
        || c0.source != system
        || c5.source != system
        || r0["source_scope"]["source"] != system
        || r0["source_scope"]["partition"] != s0.partition
        || c0.partition != s0.partition
        || c5.partition != s5.partition
        || c0.epoch != c5.epoch
        || c0.partition != c5.partition
        || rows(&m0["accepted_rows"])? != before
        || before != source0
        || rows(&m5["accepted_rows"])? != before
        || rows(&r5["accepted_rows"])? != source5
        || source0 == source5
        || serde_json::to_value(&s0).map_err(|e| e.to_string())?
            != serde_json::to_value(&sm0).map_err(|e| e.to_string())?
        || serde_json::to_value(&s5).map_err(|e| e.to_string())?
            != serde_json::to_value(&sm5).map_err(|e| e.to_string())?
        || first(r5)? != first(m5)?
        || first(r5)?["body"]["checkpoint"] != r5["accepted_checkpoint"]
        || first(r5)?["body"]["next_page"] != Value::Null
        || r0["mapping"] != m0["mapping"]
        || r5["mapping"] != r0["mapping"]
        || m5["mapping"]["checkpoint_path"] != m5["mapping"]["continuation_path"]
        || m5["mapping"]["checkpoint_path"] == r5["mapping"]["checkpoint_path"]
        || first(r5)?["body"]["records"]
            .as_array()
            .is_none_or(|records| records.is_empty())
        || !m5["error"]
            .as_str()
            .is_some_and(|error| error.contains("checkpoint"))
    {
        return Err(fail(
            "source-consumption intervention did not preserve baseline and change accepted cursor/cache only",
        ));
    }
    Ok(
        json!({"source":system,"partition":s0.partition,"baseline_checkpoint":c0,"source_changed_checkpoint":c5,
        "mutant_accepted_checkpoint":cm5,"baseline_cache_sha256":crate::protocol::digest(serde_json::to_vec(&before).map_err(|e|e.to_string())?),
        "source_changed_cache_sha256":crate::protocol::digest(serde_json::to_vec(&source5).map_err(|e|e.to_string())?),
        "actual_first_response_sha256":crate::protocol::digest(serde_json::to_vec(first(r5)?).map_err(|e|e.to_string())?),
        "mutant_error":m5["error"],"baseline_preserved":true,"d1_accepted_state_changed":true}),
    )
}

/// Prospective D1 source-delta operator (declaration
/// `20261205-d1-source-delta-prereg-v2/declaration.json`, SHA-256
/// `0665ea5ace051d3e9a1fd84673c9f5c9bc9c55bf240ae8793bebae3ad89e5d3d`). A static candidate
/// mapping that polls the snapshot operation for incremental batches leaves bootstrap and
/// authoring-time aggregation intact; only post-bootstrap batches are miswired.
pub const CHANGES_OPERATOR: &str = "P_d1_source_changes_poll_snapshot_operation";
/// The qualifying lifecycle delta tick and the declared clean interval `(0, DELTA_TICK)`.
pub const DELTA_TICK: u64 = 5;

/// Every base-fork stage of `system` strictly inside the declared clean interval.
fn interval_stages<'a>(evidence: &'a Value, system: &str) -> Result<Vec<&'a Value>, String> {
    let branches = evidence["workforce"]["forks"]
        .as_array()
        .ok_or_else(|| fail("native workforce forks missing"))?;
    let base = branches
        .iter()
        .filter(|branch| branch["branch"] == "base")
        .collect::<Vec<_>>();
    let [base] = base.as_slice() else {
        return Err(fail("unique base source fork missing"));
    };
    Ok(base["source_imports"]
        .as_array()
        .ok_or_else(|| fail("native source imports missing"))?
        .iter()
        .filter(|read| {
            read["evidence"]["source_snapshot"]["system"] == system
                && read["tick"]
                    .as_u64()
                    .is_some_and(|tick| tick > 0 && tick < DELTA_TICK)
        })
        .map(|read| &read["evidence"])
        .collect())
}

fn operation(response: &Value) -> Option<&str> {
    response["path"].as_str()?.split('?').next()
}

fn value<T: serde::Serialize>(item: &T) -> Result<Value, String> {
    serde_json::to_value(item).map_err(|error| error.to_string())
}

fn sha<T: serde::Serialize>(item: &T) -> String {
    crate::protocol::digest(serde_json::to_vec(item).unwrap_or_default())
}

type Rows = BTreeMap<String, Value>;

/// Name each differing row id: missing from the left, extra on the left, or changed
/// fields with both values.
fn row_difference(left: &Rows, right: &Rows) -> String {
    let mut parts = Vec::new();
    for (id, row) in right {
        match left.get(id) {
            None => parts.push(format!("{id}: missing")),
            Some(other) if other != row => {
                let fields = match (other.as_object(), row.as_object()) {
                    (Some(a), Some(b)) => a
                        .keys()
                        .chain(b.keys())
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .filter(|key| a.get(*key) != b.get(*key))
                        .map(|key| {
                            format!(
                                "{key} {} != {}",
                                a.get(key).unwrap_or(&Value::Null),
                                b.get(key).unwrap_or(&Value::Null)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; "),
                    _ => "row value".into(),
                };
                parts.push(format!("{id}: {fields}"));
            }
            Some(_) => {}
        }
    }
    for id in left.keys().filter(|id| !right.contains_key(*id)) {
        parts.push(format!("{id}: extra"));
    }
    parts.join(" | ")
}

/// Fail a declared gate naming every failing component and every differing row.
fn gate(
    name: &str,
    checks: &[(&str, bool)],
    row_checks: &[(&str, &Rows, &Rows)],
) -> Result<(), String> {
    let mut failed: Vec<String> = checks
        .iter()
        .filter(|(_, passed)| !passed)
        .map(|(component, _)| (*component).to_owned())
        .collect();
    for (component, left, right) in row_checks {
        if left != right {
            failed.push(format!("{component} [{}]", row_difference(left, right)));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "source-delta declaration gate {name} failed: {}",
            failed.join(", ")
        ))
    }
}

/// A stage read through the native H2 JDBC feed: its transport is declared `jdbc` and the
/// typed database observation is attached.
fn is_native_jdbc(read: &Value) -> bool {
    read["transport_binding"]["profile"] == "jdbc" && read["native_jdbc_observation"].is_object()
}

/// H2 renders `TIMESTAMP WITH TIME ZONE` values without zero seconds while preserving the
/// instant and offset text (`01:30:00-06:00` reads back as `01:30-06:00`). Only the two typed
/// timestamp columns of the JDBC jobs projection are rendered; every other field, and any
/// value that is not `YYYY-MM-DDTHH:MM:00` plus `Z` or `+HH:MM`/`-HH:MM`, is left unchanged.
pub fn jdbc_typed_row(row: &Value) -> Value {
    let mut row = row.clone();
    for column in ["changed_at", "ends_at"] {
        let Some(text) = row.get(column).and_then(Value::as_str) else {
            continue;
        };
        let bytes = text.as_bytes();
        let zone = text.get(19..).unwrap_or_default();
        let zone_ok = zone == "Z"
            || (zone.len() == 6
                && matches!(zone.as_bytes()[0], b'+' | b'-')
                && zone.as_bytes()[3] == b':'
                && zone
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| matches!(i, 0 | 3) || b.is_ascii_digit()));
        let minute_ok = text.is_ascii()
            && bytes.len() > 19
            && &text[16..19] == ":00"
            && bytes[..16].iter().enumerate().all(|(i, b)| match i {
                4 | 7 => *b == b'-',
                10 => *b == b'T',
                13 => *b == b':',
                _ => b.is_ascii_digit(),
            });
        if zone_ok && minute_ok {
            let rendered = format!("{}{zone}", &text[..16]);
            row[column] = json!(rendered);
        }
    }
    row
}

/// Gates G1-G5 of the prospective declaration. Control gates (G6) are checked by the
/// strict caller against the paired replay controls.
pub fn verify_changes_pair(
    reference: &Value,
    mutant: &Value,
    system: &str,
    declaration_id: &str,
    declaration_sha256: &str,
) -> Result<Value, String> {
    let r0 = stage(reference, system, 0)?;
    let m0 = stage(mutant, system, 0)?;
    let r5 = stage(reference, system, DELTA_TICK)?;
    let m5 = stage(mutant, system, DELTA_TICK)?;
    let s0 = snapshot(r0, system, 0)?;
    let sm0 = snapshot(m0, system, 0)?;
    let s5 = snapshot(r5, system, DELTA_TICK)?;
    let sm5 = snapshot(m5, system, DELTA_TICK)?;
    let c0 = cursor(r0)?;
    let cm0 = cursor(m0)?;
    let c5 = cursor(r5)?;
    let cm5 = cursor(m5)?;
    // A JDBC source's typed timestamp columns are compared in the native H2 rendering.
    let jdbc = is_native_jdbc(r0) && is_native_jdbc(m0);
    let typed = |value: &Value| -> Result<Rows, String> {
        let mut found = rows(value)?;
        if jdbc {
            for row in found.values_mut() {
                *row = jdbc_typed_row(row);
            }
        }
        Ok(found)
    };
    let before = typed(&r0["accepted_rows"])?;
    let source0 = typed(&Value::Array(s0.rows.clone()))?;
    let source5 = typed(&Value::Array(s5.rows.clone()))?;
    // G1: one identical bootstrap cut in both arms.
    let mutant_before = typed(&m0["accepted_rows"])?;
    gate(
        "G1",
        &[
            ("reference bootstrap status", r0["status"] == "committed"),
            ("mutant bootstrap status", m0["status"] == "committed"),
            ("bootstrap producer snapshot", value(&s0)? == value(&sm0)?),
            ("bootstrap responses", r0["responses"] == m0["responses"]),
            ("bootstrap accepted checkpoint", c0 == cm0),
            ("bootstrap checkpoint source", c0.source == system),
            (
                "bootstrap checkpoint partition",
                c0.partition == s0.partition,
            ),
            (
                "bootstrap scope source",
                r0["source_scope"]["source"] == system,
            ),
            (
                "bootstrap scope partition",
                r0["source_scope"]["partition"] == s0.partition,
            ),
        ],
        &[
            (
                "mutant accepted rows vs reference accepted rows",
                &mutant_before,
                &before,
            ),
            (
                "reference accepted rows vs producer rows",
                &before,
                &source0,
            ),
        ],
    )?;
    // G2: the mutant mapping differs from the reference only in its changes operation.
    let reference_mapping = &r0["mapping"];
    let mut restored = m0["mapping"].clone();
    restored["changes_path"] = reference_mapping["changes_path"].clone();
    gate(
        "G2",
        &[
            (
                "reference snapshot_path",
                reference_mapping["snapshot_path"].is_string(),
            ),
            (
                "reference snapshot_path differs from changes_path",
                reference_mapping["snapshot_path"] != reference_mapping["changes_path"],
            ),
            (
                "mutant changes_path is the snapshot operation",
                m0["mapping"]["changes_path"] == reference_mapping["snapshot_path"],
            ),
            (
                "mutant mapping differs only in changes_path",
                restored == *reference_mapping,
            ),
            (
                "reference mapping stable",
                r5["mapping"] == *reference_mapping,
            ),
            ("mutant mapping stable", m5["mapping"] == m0["mapping"]),
        ],
        &[],
    )?;
    // G3: the declared clean interval offers no lifecycle change and moves no cursor.
    let reference_interval = interval_stages(reference, system)?;
    let mutant_interval = interval_stages(mutant, system)?;
    gate(
        "G3",
        &[(
            "interval stage count",
            reference_interval.len() == mutant_interval.len(),
        )],
        &[],
    )?;
    for (index, read) in reference_interval.iter().enumerate() {
        let produced = typed(&Value::Array(
            serde_json::from_value::<crate::drivers::DriverSnapshot>(
                read["source_snapshot"].clone(),
            )
            .map_err(|_| fail("native producer snapshot malformed"))?
            .rows,
        ))?;
        let accepted = typed(&read["accepted_rows"])?;
        gate(
            "G3",
            &[
                (
                    &format!("reference interval stage {index} status"),
                    read["status"] == "committed",
                ),
                (
                    &format!("reference interval stage {index} checkpoint"),
                    cursor(read)? == c0,
                ),
                (
                    &format!("reference interval stage {index} empty change pages"),
                    read["responses"].as_array().is_some_and(|pages| {
                        pages.iter().all(|page| {
                            page["body"]["records"]
                                .as_array()
                                .is_some_and(Vec::is_empty)
                        })
                    }),
                ),
            ],
            &[
                (
                    "reference interval accepted rows vs bootstrap",
                    &accepted,
                    &before,
                ),
                (
                    "reference interval producer rows vs bootstrap",
                    &produced,
                    &source0,
                ),
            ],
        )?;
    }
    for (index, read) in mutant_interval.iter().enumerate() {
        let accepted = typed(&read["accepted_rows"])?;
        gate(
            "G3",
            &[(
                &format!("mutant interval stage {index} checkpoint"),
                cursor(read)? == c0,
            )],
            &[(
                "mutant interval accepted rows vs bootstrap",
                &accepted,
                &before,
            )],
        )?;
    }
    // G4: an identical producer delta that the reference actually consumed.
    let delta_accepted = typed(&r5["accepted_rows"])?;
    gate(
        "G4",
        &[
            ("delta producer snapshot", value(&s5)? == value(&sm5)?),
            ("delta changes producer rows", source0 != source5),
            ("reference delta status", r5["status"] == "committed"),
            (
                "reference delta polled changes_path",
                operation(first(r5)?) == reference_mapping["changes_path"].as_str(),
            ),
            (
                "reference delta records",
                first(r5)?["body"]["records"]
                    .as_array()
                    .is_some_and(|records| !records.is_empty()),
            ),
            ("delta checkpoint advances", c5.position > c0.position),
            ("delta checkpoint source", c5.source == c0.source),
            ("delta checkpoint partition", c5.partition == c0.partition),
            ("delta checkpoint epoch", c5.epoch == c0.epoch),
        ],
        &[(
            "reference delta accepted rows vs producer rows",
            &delta_accepted,
            &source5,
        )],
    )?;
    // G5: the mutant polled the snapshot operation and retained its bootstrap state.
    let mutant_after = typed(&m5["accepted_rows"])?;
    gate(
        "G5",
        &[
            ("mutant delta status", m5["status"] == "rejected"),
            ("mutant delta stale", m5["stale"] == true),
            (
                "mutant delta polled snapshot_path",
                operation(first(m5)?) == reference_mapping["snapshot_path"].as_str(),
            ),
            (
                "mutant delta error",
                m5["error"]
                    .as_str()
                    .is_some_and(|error| error.starts_with("source change")),
            ),
            ("mutant delta checkpoint", cm5 == c0),
        ],
        &[(
            "mutant delta accepted rows vs bootstrap",
            &mutant_after,
            &before,
        )],
    )?;
    Ok(json!({
        "declaration_id":declaration_id,"declaration_sha256":declaration_sha256,
        "source":system,"partition":s0.partition,"baseline_checkpoint":c0,
        "source_changed_checkpoint":c5,"mutant_accepted_checkpoint":cm5,
        "clean_interval_stages":reference_interval.len(),
        "baseline_cache_sha256":sha(&before),"source_changed_cache_sha256":sha(&source5),
        "reference_delta_response_sha256":sha(first(r5)?),
        "mutant_delta_response_sha256":sha(first(m5)?),
        "jdbc_h2_rendering":jdbc,"mutant_error":m5["error"],"gates":["G1","G2","G3","G4","G5"],
        "baseline_preserved":true,"d1_accepted_state_changed":true
    }))
}
