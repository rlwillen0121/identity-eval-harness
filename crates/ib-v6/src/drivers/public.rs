//! Profile dispatch for ordinary public Dev imports; no transport fallback.
use super::*;
use crate::companies::PublicSource;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub fn profile_from_name(name: &str) -> DriverResult<DriverProfile> {
    match name {
        "paginated_rest" => Ok(DriverProfile::PaginatedRest),
        "scim" => Ok(DriverProfile::Scim),
        "graph_directory" => Ok(DriverProfile::GraphDirectory),
        "ciam" => Ok(DriverProfile::Ciam),
        "soap" => Ok(DriverProfile::Soap),
        _ => Err(DriverError::Invalid(format!(
            "Unsupported native HTTP driver profile: {name}"
        ))),
    }
}
/// Read using the named real local transport and declared partition. JDBC requires
/// IDENTITYBENCH_H2_JAR; missing tooling is an error, never an HTTP substitution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicSourceRead {
    pub rows: Vec<Value>,
    pub evidence: Value,
}
pub fn read_public_source(executable: &Path, source: &PublicSource) -> DriverResult<Vec<Value>> {
    Ok(read_public_source_observed(executable, source)?.rows)
}
pub fn read_public_source_observed(
    executable: &Path,
    source: &PublicSource,
) -> DriverResult<PublicSourceRead> {
    read_source_with_mapping(executable, source, None)
}
pub fn read_public_source_sync_observed(
    executable: &Path,
    source: &PublicSource,
    mapping: &super::source_sync::SyncMapping,
) -> DriverResult<PublicSourceRead> {
    read_source_with_mapping(executable, source, Some(mapping))
}
fn read_source_with_mapping(
    executable: &Path,
    source: &PublicSource,
    mapping: Option<&super::source_sync::SyncMapping>,
) -> DriverResult<PublicSourceRead> {
    if source.partition.is_empty() || source.read_handle.is_empty() {
        return Err(DriverError::Invalid("Missing public source scope".into()));
    }
    if source.profile == "jdbc" {
        if let Some(mapping) = mapping {
            return read_jdbc_source_sync(source, mapping);
        }
        return read_jdbc_source(source);
    }
    let profile = profile_from_name(&source.profile)?;
    let mut secret = [0u8; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| DriverError::Invalid("Driver entropy unavailable".into()))?;
    let bearer = hex::encode(secret);
    let config = ServiceConfig {
        system: source.system_id.clone(),
        partition: source.partition.clone(),
        profile: profile.clone(),
        path: source.path.clone(),
        rows: source.rows.clone(),
        credentials: vec![ScopedCredential {
            bearer: bearer.clone(),
            partition: source.partition.clone(),
            read: true,
            write: false,
            identity: source.read_handle.clone(),
        }],
        page_size: 2,
        source_only: true,
        protected_read: None,
    };
    let mut process = ServiceProcess::launch(executable, &["v6", "target-service"], config)?;
    let client = process.client(&bearer)?;
    let synchronized = mapping
        .map(|mapping| {
            super::source_sync::SyncConsumer::default().read_bound(
                &client,
                mapping,
                &source.system_id,
                &source.partition,
            )
        })
        .transpose()?;
    let rows = if let Some(read) = &synchronized {
        read.rows.clone()
    } else {
        read_all(&client, &profile, &source.path)?
    };
    let snapshot = process.inspect()?;
    let observation = verify_observation(&snapshot)?;
    verify_source_readback(source, &snapshot, &rows)?;
    if !snapshot.source_events.is_empty() {
        return Err(DriverError::Invalid(
            "Public source import differs from independent immutable readback".into(),
        ));
    }
    process.stop()?;
    let evidence = json!({"system":source.system_id,"partition":source.partition,"profile":source.profile,"path":source.path,"collection":source.collection,"fidelity":profile.fidelity(),"read_handle":source.read_handle,"row_count":rows.len(),"readback_verified":true,"scope":{"system":source.system_id,"partition":source.partition,"profile":source.profile,"path":source.path,"collection":source.collection,"read_handle":source.read_handle,"business_date":source.business_date},"observation":observation,"source_sync":synchronized.map(|read|read.evidence)});
    Ok(PublicSourceRead { rows, evidence })
}
fn read_jdbc_source_sync(
    source: &PublicSource,
    mapping: &super::source_sync::SyncMapping,
) -> DriverResult<PublicSourceRead> {
    let mut feed = super::source_sync::JdbcSourceFeed::start(source)?;
    let mut read = feed.read(mapping)?;
    let observation = feed.observe()?;
    read.evidence["native_jdbc_observation"] = serde_json::to_value(observation)?;
    Ok(read)
}
/// Match the ordinary connector read against the independent service snapshot.
pub(crate) fn verify_source_readback(
    source: &PublicSource,
    snapshot: &DriverSnapshot,
    rows: &[Value],
) -> DriverResult<()> {
    if snapshot.system != source.system_id
        || snapshot.partition != source.partition
        || !snapshot.journal.is_empty()
        || rows.len() != snapshot.rows.len()
        || super::types::rows_by_id(rows) != super::types::rows_by_id(&snapshot.rows)
    {
        return Err(DriverError::Invalid(
            "Scoped source import differs from independent readback".into(),
        ));
    }
    Ok(())
}

/// Consume every page of the exact declared HTTP profile through its real listener.
pub fn read_all(
    client: &DriverClient,
    profile: &DriverProfile,
    path: &str,
) -> DriverResult<Vec<Value>> {
    let mut rows = vec![];
    let mut cursor = Some(path.to_owned());
    let mut soap_offset = 0;
    let mut seen = std::collections::BTreeSet::new();
    while let Some(current) = cursor.take() {
        if !seen.insert(current.clone()) {
            return Err(DriverError::Invalid("Driver cursor cycle".into()));
        }
        if seen.len() > 10000 {
            return Err(DriverError::Invalid("Driver page limit".into()));
        }
        let response = if *profile == DriverProfile::Soap {
            let body = soap_request(
                "ListAccounts",
                &BTreeMap::from([("offset".into(), soap_offset.to_string())]),
            );
            client.request("POST", path, Some(&body), None)?
        } else {
            client.request("GET", &current, None, None)?
        };
        if response.status != 200 {
            return Err(DriverError::Invalid(format!(
                "Driver read rejected with status {}",
                response.status
            )));
        }
        if *profile == DriverProfile::Soap {
            let (page, next) = super::soap::parse_records(
                response
                    .body
                    .as_str()
                    .ok_or_else(|| DriverError::Invalid("Expected SOAP XML response".into()))?,
            )?;
            rows.extend(page);
            if let Some(next) = next {
                soap_offset = next;
                cursor = Some(format!("{path}?offset={next}"));
            }
        } else {
            let key = if *profile == DriverProfile::Scim {
                "Resources"
            } else if *profile == DriverProfile::GraphDirectory {
                "value"
            } else {
                "records"
            };
            let page = response.body[key].as_array().ok_or_else(|| {
                DriverError::Invalid("Driver projection lacks record page".into())
            })?;
            rows.extend(page.iter().cloned());
            cursor = if *profile == DriverProfile::Scim {
                let start = response.body["startIndex"]
                    .as_u64()
                    .ok_or_else(|| DriverError::Invalid("Invalid SCIM cursor".into()))?;
                let total = response.body["totalResults"]
                    .as_u64()
                    .ok_or_else(|| DriverError::Invalid("Invalid SCIM total".into()))?;
                if !page.is_empty() && start + page.len() as u64 <= total {
                    Some(format!("{path}?startIndex={}", start + page.len() as u64))
                } else {
                    None
                }
            } else {
                response.body[if *profile == DriverProfile::GraphDirectory {
                    "@odata.nextLink"
                } else {
                    "next"
                }]
                .as_str()
                .map(str::to_owned)
            };
        }
    }
    Ok(rows)
}
fn read_jdbc_source(source: &PublicSource) -> DriverResult<PublicSourceRead> {
    let mut companion = JdbcCompanion::launch_fixture(false, &source.rows)?;
    let mut rows = vec![];
    let mut after_time = "0001-01-01T00:00:00Z".to_owned();
    let mut after_id = String::new();
    loop {
        // The public JDBC Dev grammar pins this disclosed business day at DST.
        let business_date = source.business_date.as_deref().ok_or_else(|| {
            DriverError::Invalid("JDBC source requires disclosed business_date".into())
        })?;
        let page = companion.page(business_date, &after_time, &after_id, 2)?;
        if page.is_empty() {
            break;
        }
        let last = page.last().expect("nonempty page");
        after_time = last["changed_at"]
            .as_str()
            .ok_or_else(|| DriverError::Invalid("JDBC watermark missing".into()))?
            .into();
        after_id = last["id"]
            .as_str()
            .ok_or_else(|| DriverError::Invalid("JDBC tie-breaker missing".into()))?
            .into();
        rows.extend(page);
        if rows.len() > 100000 {
            return Err(DriverError::Invalid("JDBC source row limit".into()));
        }
    }
    let observation = companion.observe()?;
    observation.verify()?;
    let business_date = source.business_date.as_deref().ok_or_else(|| {
        DriverError::Invalid("JDBC source requires disclosed business_date".into())
    })?;
    let expected: Vec<_> = observation
        .source_rows
        .iter()
        .filter(|row| {
            row["effective_date"]
                .as_str()
                .is_some_and(|date| date <= business_date)
        })
        .cloned()
        .collect();
    if super::types::rows_by_id(&rows) != super::types::rows_by_id(&expected)
        || rows.len() != expected.len()
        || !observation.journal.is_empty()
    {
        return Err(DriverError::Invalid(
            "JDBC source import differs from independent typed database readback".into(),
        ));
    }
    let evidence = json!({"system":source.system_id,"partition":source.partition,"profile":"jdbc","path":source.path,"collection":source.collection,"fidelity":"real_h2_jdbc_typed_parameters","read_handle":source.read_handle,"business_date":source.business_date,"row_count":rows.len(),"readback_verified":true,"scope":{"system":source.system_id,"partition":source.partition,"profile":"jdbc","path":source.path,"collection":source.collection,"read_handle":source.read_handle,"business_date":source.business_date},"fingerprint":companion.fingerprint,"query_trace":observation.read_trace,"target_observation":observation,"raw_jdbc_wire_bytes":Value::Null});
    Ok(PublicSourceRead { rows, evidence })
}
