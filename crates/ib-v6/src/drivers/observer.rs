use super::types::*;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub system: String,
    pub partition: String,
    pub mutation_count: usize,
    pub last_order: u64,
    pub snapshot_digest: String,
}
/// Reconstruct effects from service-owned journal and compare independent readback.
/// Cross-process replay must additionally check scheduler issuance and global order uniqueness.
pub fn verify_observation(snapshot: &DriverSnapshot) -> DriverResult<Observation> {
    let fail = || DriverError::Invalid("Driver journal or independent snapshot mismatch".into());
    let mut rows = rows_by_id(&snapshot.initial_rows);
    if rows.len() != snapshot.initial_rows.len()
        || rows_by_id(&snapshot.rows).len() != snapshot.rows.len()
    {
        return Err(fail());
    }
    let mut last_order = 0;
    let mut last_tick = 0;
    if !snapshot.source_events.is_empty() && !snapshot.journal.is_empty() {
        return Err(fail());
    }
    let mut input_events = std::collections::BTreeMap::new();
    for event in &snapshot.source_events {
        if let Some(previous) = input_events.insert(&event.event, &event.updates)
            && previous != &event.updates
        {
            return Err(fail());
        }
        if event.tick < last_tick || event.tick > snapshot.tick {
            return Err(fail());
        }
        last_tick = event.tick;
        for update in &event.updates {
            match &update.record {
                Some(record) => {
                    if record["id"].as_str() != Some(update.id.as_str()) {
                        return Err(fail());
                    }
                    rows.insert(update.id.clone(), record.clone());
                }
                None => {
                    rows.remove(&update.id);
                }
            }
        }
    }
    for (index, record) in snapshot.journal.iter().enumerate() {
        if record.sequence != index as u64 + 1
            || record.system != snapshot.system
            || record.partition != snapshot.partition
            || record.context.causal_trigger_id.id().is_empty()
            || record.context.causal_trigger_id.id() != record.context.causal_input
            || record.context.order <= last_order
            || record.context.tick > snapshot.tick
            || record.context.tick < last_tick
            || record.authorization != "allow"
            || record.context.writer != record.credential_identity
            || rows.get(&record.principal) != record.before.as_ref()
            || record
                .after
                .as_ref()
                .is_some_and(|r| r["id"].as_str() != Some(record.principal.as_str()))
        {
            return Err(fail());
        }
        match &record.after {
            Some(row) => {
                rows.insert(record.principal.clone(), row.clone());
            }
            None => {
                rows.remove(&record.principal);
            }
        }
        last_order = record.context.order;
        last_tick = record.context.tick;
    }
    if rows != rows_by_id(&snapshot.rows) {
        return Err(fail());
    }
    let value = serde_json::to_value(&rows)?;
    Ok(Observation {
        system: snapshot.system.clone(),
        partition: snapshot.partition.clone(),
        mutation_count: snapshot.journal.len(),
        last_order,
        snapshot_digest: request_digest("SNAPSHOT", &snapshot.partition, &value),
    })
}
