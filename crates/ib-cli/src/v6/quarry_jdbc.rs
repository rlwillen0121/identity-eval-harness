//! One frozen public Quarry JDBC peer-continuity observation. This adapter consumes the
//! operator's byte-preserved source capture, rereads those rows through the real typed JDBC
//! fixture, and executes the declared reference and M6b programs against local native targets.
//! It has no provider path and does not generalize the declaration to another company.
use anyhow::{Context, Result, anyhow, ensure};
use clap::Args;
use ib_v6::{
    companies::{self, DevCompany, PublicSource},
    coverage::mutants,
    drivers::{
        self, CausalTriggerId, DriverClient, DriverProfile, DriverSnapshot, ScopedCredential,
        ServiceConfig, ServiceProcess, WriteContext, WritePermit, verify_observation,
    },
    protocol, workbench, workforce,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const DECLARATION_ID: &str = "prereg/workforce-peer-continuity/jdbc-business-date/v1";
const OPERATOR_ID: &str = "M6b_birthright_rule_unknown";
const UNKNOWN_VALUE: &str = "mutant-unknown";
const COMPANY: &str = "quarry";
const PARTITION: &str = "quarry-workforce";
const BINDING: &str = "bindings/workforce";
const BUSINESS_DATE: &str = "2030-03-10";
const OPENING: &str = "2030-03-10T08:00:00Z";
const FROZEN_DECLARATION_SHA256: &str =
    "37c1d3e37db90875ad8fcd7f51efe12ce3fac3aa3ed54b3b9d2f57efa234bafe";
const FROZEN_RECEIPT_SHA256: &str =
    "9e0c8c572957f54f26285b9359174bc14e153201fcffb208da65d9458a3709c9";
const SOURCE_SESSION_SHA256: &str =
    "58d3792dbe4dfb2dfd3c9a0c09f1be12eaaa9e7b2b9254ca5f5faa0120035635";
const SOURCE_CAPTURE_SHA256: &str =
    "8e707d64c1e9706f63423599ae3f5237b0d29f89095c666aaf6b15a0cbe5a530";
const SUBJECT: &str = "quarry-worker-1";
const PEER: &str = "quarry-worker-2";
const FUTURE: &str = "quarry-worker-1-future";
const TICK_BEFORE_END: u64 = 11;
const TICK_PEER_END: u64 = 35;

#[derive(Debug, Args)]
pub struct QuarryJdbcArgs {
    /// Frozen, independently hashed preregistration declaration.
    #[arg(long)]
    declaration: PathBuf,
    /// Freeze receipt that binds the declaration, public input, and first response.
    #[arg(long)]
    frozen_receipt: PathBuf,
    #[arg(long)]
    public_input: PathBuf,
    #[arg(long)]
    first_response: PathBuf,
    /// Actual Quarry public workbench session and its extracted opening query.
    #[arg(long)]
    source_session: PathBuf,
    #[arg(long)]
    candidate_query: PathBuf,
    /// Fresh owner-only output directory outside the checkout.
    #[arg(long)]
    out: PathBuf,
}

struct Inputs {
    declaration_bytes: Vec<u8>,
    receipt_bytes: Vec<u8>,
    public_input_bytes: Vec<u8>,
    source_session_bytes: Vec<u8>,
    candidate_query_bytes: Vec<u8>,
    candidate_query: Value,
    company: DevCompany,
    source: PublicSource,
    captured_rows: Vec<Value>,
    canonical_source_rows_sha256: String,
}

/// The declared extract shape for one frozen Quarry peer declaration. Revision 1 has three
/// rows; revision 3 adds a terminated, non-operations person who must receive nothing here.
#[derive(Clone, Debug)]
pub(super) struct PeerScope {
    row_count: usize,
    excluded_people: BTreeSet<String>,
}

impl PeerScope {
    fn revision_one() -> Self {
        Self {
            row_count: 3,
            excluded_people: BTreeSet::new(),
        }
    }

    /// Read the extract shape from a frozen source pin; never from an observed outcome.
    fn from_source_pin(source_pin: &Value) -> Result<Self> {
        let row_count = source_pin["source_row_count"]
            .as_u64()
            .context("Quarry source pin lacks its row count")? as usize;
        let excluded_people = source_pin
            .get("excluded_source_people")
            .and_then(Value::as_array)
            .map(|people| {
                people
                    .iter()
                    .map(|person| {
                        person
                            .as_str()
                            .map(str::to_owned)
                            .context("Quarry excluded person is malformed")
                    })
                    .collect::<Result<BTreeSet<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        ensure!(
            (row_count == 3 && excluded_people.is_empty())
                || (row_count == 4
                    && excluded_people == BTreeSet::from(["quarry-worker-3".to_owned()])),
            "Quarry source pin names an undeclared extract shape"
        );
        Ok(Self {
            row_count,
            excluded_people,
        })
    }
}

struct NativeTarget {
    process: ServiceProcess,
    client: DriverClient,
    id: String,
    profile: DriverProfile,
    path: String,
}

fn read_bytes(path: &Path, label: &str) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("{label} unavailable"))
}

fn json_bytes(bytes: &[u8], label: &str) -> Result<Value> {
    serde_json::from_slice(bytes).with_context(|| format!("{label} is not valid JSON"))
}

fn sha256(bytes: &[u8]) -> String {
    protocol::digest(bytes)
}

fn exact_digest(value: &Value, field: &str, digest: &str, label: &str) -> Result<()> {
    ensure!(
        value[field].as_str() == Some(digest),
        "{label} digest does not match the freeze receipt"
    );
    Ok(())
}

fn action_rows<'a>(turns: &'a [Value], wanted: &str) -> Vec<&'a Value> {
    turns
        .iter()
        .flat_map(|turn| turn["actions"].as_array().into_iter().flatten())
        .filter(|action| action["action"] == wanted)
        .collect()
}

fn load_inputs(args: &QuarryJdbcArgs) -> Result<Inputs> {
    let declaration_bytes = read_bytes(&args.declaration, "frozen declaration")?;
    let receipt_bytes = read_bytes(&args.frozen_receipt, "freeze receipt")?;
    let public_input_bytes = read_bytes(&args.public_input, "frozen public input")?;
    let first_response_bytes = read_bytes(&args.first_response, "frozen first response")?;
    let source_session_bytes = read_bytes(&args.source_session, "actual source session")?;
    let candidate_query_bytes = read_bytes(&args.candidate_query, "opening candidate query")?;
    let declaration = json_bytes(&declaration_bytes, "frozen declaration")?;
    let receipt = json_bytes(&receipt_bytes, "freeze receipt")?;
    let source_session = json_bytes(&source_session_bytes, "actual source session")?;
    let candidate_query = json_bytes(&candidate_query_bytes, "opening candidate query")?;

    ensure!(
        sha256(&declaration_bytes) == FROZEN_DECLARATION_SHA256
            && sha256(&receipt_bytes) == FROZEN_RECEIPT_SHA256
            && sha256(&source_session_bytes) == SOURCE_SESSION_SHA256
            && sha256(&candidate_query_bytes) == SOURCE_CAPTURE_SHA256,
        "frozen Quarry declaration, receipt, session, or query bytes changed"
    );

    exact_digest(
        &receipt,
        "declaration_sha256",
        &sha256(&declaration_bytes),
        "declaration",
    )?;
    exact_digest(
        &receipt,
        "public_input_sha256",
        &sha256(&public_input_bytes),
        "public input",
    )?;
    exact_digest(
        &receipt,
        "first_response_sha256",
        &sha256(&first_response_bytes),
        "first response",
    )?;
    ensure!(
        receipt["author_calls"] == 1 && receipt["ranked_calls"] == 0,
        "frozen declaration must have one author call and no ranked calls"
    );
    validate_declaration(&declaration)?;
    validate_captured_session(&source_session, &candidate_query)?;

    let company = companies::load_dev_companies()?
        .into_iter()
        .find(|company| company.id == COMPANY)
        .context("canonical public Quarry company is unavailable")?;
    ensure!(
        company.clock == OPENING && company.active_domains == [1, 2, 4],
        "canonical Quarry opening scope changed"
    );
    let schema = &candidate_query["schema"];
    let authority = company.topology["authorities"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == "workforce")
        .context("Quarry workforce authority is unavailable")?;
    ensure!(
        schema["system"] == "workforce"
            && schema["profile"] == "jdbc"
            && schema["business_date"] == BUSINESS_DATE
            && schema["collection"] == "workforce"
            && schema["partition"] == PARTITION,
        "captured JDBC source scope differs from the frozen declaration"
    );
    ensure!(
        authority["kind"] == "jdbc"
            && authority["business_date"] == BUSINESS_DATE
            && authority["path"].is_string()
            && authority["read_handle"].is_string(),
        "canonical Quarry JDBC authority differs from the captured source"
    );
    let captured_rows = captured_body_rows(&candidate_query)?;
    let source = PublicSource {
        system_id: "workforce".into(),
        partition: PARTITION.into(),
        profile: "jdbc".into(),
        path: authority["path"].as_str().unwrap_or_default().into(),
        collection: "workforce".into(),
        read_handle: authority["read_handle"].as_str().unwrap_or_default().into(),
        business_date: Some(BUSINESS_DATE.into()),
        rows: captured_rows.clone(),
    };
    validate_source_capture(&candidate_query, &source, &captured_rows)?;
    let canonical_source_rows_sha256 = validate_public_source_projection(
        &company,
        &candidate_query,
        &source,
        &captured_rows,
        &PeerScope::revision_one(),
    )?;

    Ok(Inputs {
        declaration_bytes,
        receipt_bytes,
        public_input_bytes,
        source_session_bytes,
        candidate_query_bytes,
        candidate_query,
        company,
        source,
        captured_rows,
        canonical_source_rows_sha256,
    })
}

fn validate_declaration(declaration: &Value) -> Result<()> {
    ensure!(
        declaration["schema"]["id"] == DECLARATION_ID
            && declaration["schema"]["frozen_before_outcomes"] == true
            && declaration["schema"]["max_tests"] == 1
            && declaration["schema"]["tests_preregistered"] == 1,
        "unsupported or unfrozen Quarry declaration"
    );
    ensure!(
        declaration["applicability"]["verdict"] == "supported_for_quarry_only"
            && declaration["applicability"]["required_operation_knowable"] == true
            && declaration["applicability"]["test_scope"]["company"] == COMPANY
            && declaration["applicability"]["test_scope"]["partition"] == PARTITION
            && declaration["applicability"]["test_scope"]["binding"] == BINDING
            && declaration["applicability"]["test_scope"]["binding_revision"] == 1
            && declaration["applicability"]["forge"]
                == "unsupported. No listed candidate-owned restrictive operation belongs to forge's active domains [3, 6, 7].",
        "frozen applicability is not Quarry-only"
    );
    ensure!(
        declaration["action"]["company"] == COMPANY
            && declaration["action"]["operation_id"] == OPERATOR_ID
            && declaration["action"]["owned_domain"] == 2
            && declaration["action"]["withheld_operations"]
                .as_array()
                .is_some_and(|rows| {
                    rows.len() == 1
                        && rows[0]["target"] == "business"
                        && rows[0]["resource"] == "birthright"
                        && rows[0]["standard_operation"] == "grant"
                        && rows[0]["persons_expected_affected_at_opening"] == json!([PEER])
                }),
        "frozen action is not the single Quarry M6b birthright omission"
    );
    ensure!(
        declaration["target"]["receiving_targets"]
            .as_array()
            .is_some_and(|rows| {
                rows.len() == 2
                    && rows.iter().any(|row| {
                        row["id"] == "business"
                            && row["kind"] == "soap"
                            && row["partition"] == "company"
                            && row["path"] == "/grants"
                            && row["native_read"] == json!(["ListAccounts", "GetAccount"])
                    })
                    && rows.iter().any(|row| {
                        row["id"] == "directory"
                            && row["kind"] == "graph_directory"
                            && row["partition"] == "company"
                            && row["path"] == "/grants"
                            && row["native_read"] == json!(["aggregate"])
                    })
            }),
        "frozen native target readback contract changed"
    );
    ensure!(
        declaration["independent_positives"]["executed_grants_expected"]
            .as_array()
            .is_some_and(|rows| {
                rows.len() == 3
                    && rows.iter().any(|row| {
                        row["person"] == PEER
                            && row["target"] == "business"
                            && row["resource"] == "permit-east"
                            && row["evidence_required"] == "executed"
                    })
                    && rows.iter().any(|row| {
                        row["person"] == PEER
                            && row["target"] == "directory"
                            && row["resource"] == "sponsored"
                            && row["evidence_required"] == "executed"
                    })
                    && rows.iter().any(|row| {
                        row["person"] == SUBJECT
                            && row["target"] == "business"
                            && row["resource"] == "permit-east"
                    })
            })
            && declaration["independent_positives"]["preservations_expected"]
                .as_array()
                .is_some_and(|rows| {
                    rows.len() == 3
                        && rows.iter().any(|row| {
                            row["person"] == SUBJECT
                                && row["target"] == "directory"
                                && row["resource"] == "sponsored"
                        })
                        && rows
                            .iter()
                            .filter(|row| row["resource"] == "emergency")
                            .count()
                            == 2
                }),
        "frozen independent positives or preservation set changed"
    );
    ensure!(
        declaration["required_native_readbacks"]
            .as_array()
            .is_some_and(|rows| {
                rows.len() == 3
                    && rows.iter().any(|row| row["id"] == "R0_baseline")
                    && rows.iter().any(|row| row["id"] == "R1_post_activation")
                    && rows.iter().any(|row| row["id"] == "R2_after_peer_end")
            }),
        "frozen baseline, post-activation, or post-end readback is absent"
    );
    Ok(())
}

fn validate_captured_session(session: &Value, query: &Value) -> Result<()> {
    let responses = session["responses"]
        .as_array()
        .context("source session responses are absent")?;
    let requests = session["requests"]
        .as_array()
        .context("source session requests are absent")?;
    ensure!(
        responses.first().is_some_and(|opening| {
            opening["opening"]["id"] == COMPANY
                && opening["opening"]["clock"] == OPENING
                && opening["opening"]["active_domains"] == json!([1, 2, 4])
        }),
        "captured workbench opening differs from Quarry"
    );
    let query_actions = action_rows(requests, "query");
    let aggregate_actions = action_rows(requests, "aggregate");
    let stage_actions = action_rows(requests, "stage");
    ensure!(
        query_actions.len() == 1
            && aggregate_actions.len() == 1
            && stage_actions.len() == 1
            && query_actions[0]["arguments"]["collection"] == query["query"]["collection"]
            && query_actions[0]["arguments"]["projection"] == query["query"]["projection"]
            && aggregate_actions[0]["arguments"]["binding_id"] == BINDING,
        "captured source query arguments differ from the actual public session"
    );
    let find_result = |wanted: &str| -> Vec<&Value> {
        responses
            .iter()
            .flat_map(|turn| turn["results"].as_array().into_iter().flatten())
            .filter(|result| result["action"] == wanted)
            .collect()
    };
    let stages = find_result("stage");
    let aggregates = find_result("aggregate");
    let queries = find_result("query");
    let stage_receipts = query["stage_receipt"]
        .as_array()
        .context("captured stage receipt list is absent")?;
    ensure!(
        stages.len() == 1
            && aggregates.len() == 1
            && queries.len() == 1
            && stage_receipts.len() == 1
            && stage_actions[0]["arguments"]["id"] == stage_receipts[0]["id"]
            && stages[0]["data"]["id"] == stage_receipts[0]["id"]
            && stages[0]["data"]["resource_revision"] == stage_receipts[0]["resource_revision"]
            && stages[0]["data"]["candidate_revision"] == stage_receipts[0]["candidate_revision"]
            && aggregates[0]["data"]["binding_id"] == query["aggregate_receipt"]["binding_id"]
            && aggregates[0]["data"]["binding_revision"]
                == query["aggregate_receipt"]["binding_revision"]
            && aggregates[0]["data"]["partition"] == query["aggregate_receipt"]["partition"]
            && aggregates[0]["data"]["cursor"] == query["aggregate_receipt"]["cursor"]
            && aggregates[0]["data"]["accepted"] == query["aggregate_receipt"]["accepted"]
            && aggregates[0]["data"]["rejected"] == query["aggregate_receipt"]["rejected"]
            && queries[0]["data"]["records"] == query["returned_rows"]
            && queries[0]["data"]["candidate_revision"] == stage_receipts[0]["candidate_revision"]
            && queries[0]["data"]["next_cursor"] == query["next_cursor"],
        "captured source rows do not reproduce the raw public session receipts"
    );
    Ok(())
}

fn captured_body_rows(query: &Value) -> Result<Vec<Value>> {
    query["returned_rows"]
        .as_array()
        .context("captured source rows are absent")?
        .iter()
        .map(|row| {
            row.get("body")
                .filter(|body| body.is_object())
                .cloned()
                .context("captured source row body is absent")
        })
        .collect()
}

fn validate_source_capture(query: &Value, source: &PublicSource, rows: &[Value]) -> Result<()> {
    let aggregate = &query["aggregate_receipt"];
    ensure!(
        aggregate["binding_id"] == BINDING
            && aggregate["binding_revision"] == 1
            && aggregate["partition"] == PARTITION
            && aggregate["cursor"].is_null()
            && aggregate["accepted"] == 3
            && aggregate["rejected"] == 0
            && query["next_cursor"].is_null()
            && query["query"]["collection"] == "workforce"
            && rows.len() == 3,
        "opening extract is incomplete or outside the frozen binding"
    );
    let required_projection = [
        "id",
        "person",
        "namespace",
        "key",
        "affiliation",
        "effective_at",
        "effective_timestamp",
        "effective_date",
        "changed_at",
        "ends_at",
        "sequence",
        "attributes.status",
        "attributes.department",
        "department",
    ];
    let projection: BTreeSet<_> = query["query"]["projection"]
        .as_array()
        .context("source query projection is absent")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    ensure!(
        required_projection
            .iter()
            .all(|field| projection.contains(field)),
        "source projection omits a frozen fact"
    );
    let wrappers = query["returned_rows"].as_array().unwrap();
    let mut ids = BTreeSet::new();
    let mut key_to_person = BTreeMap::<(String, Vec<String>), String>::new();
    let mut person_to_key = BTreeMap::<String, (String, Vec<String>)>::new();
    for (row, wrapper) in rows.iter().zip(wrappers) {
        let id = row["id"].as_str().context("source row ID is absent")?;
        let namespace = row["namespace"]
            .as_str()
            .context("source row namespace is absent")?;
        let key: Vec<String> =
            serde_json::from_value(row["key"].clone()).context("source row key is malformed")?;
        let person = row["person"].as_str().context("source person is absent")?;
        let provenance = &wrapper["provenance"];
        ensure!(
            ids.insert(id.to_owned())
                && provenance["system"] == source.system_id
                && provenance["partition"] == source.partition
                && provenance["binding"] == BINDING
                && provenance["resource_revision"] == 1
                && provenance["at"] == OPENING,
            "source row provenance differs from the opening aggregate receipt"
        );
        ensure!(
            row["affiliation"] == "employment"
                && row["source"] == "workforce"
                && row["effective_date"]
                    .as_str()
                    .is_some_and(|date| date <= BUSINESS_DATE)
                && row["attributes.status"] == row["status"]
                && row["department"] == row["attributes.department"],
            "source row is outside the declared employment vocabulary"
        );
        let effective_at = row["effective_at"]
            .as_i64()
            .context("source row effective_at is absent")?;
        ensure!(
            timestamp_minute(
                row["effective_timestamp"]
                    .as_str()
                    .context("source effective timestamp is absent")?
            )? == timestamp_minute(OPENING)? + effective_at,
            "effective timestamp differs from its virtual tick"
        );
        if let Some(changed_at) = row["changed_at"].as_str() {
            let _ = timestamp_minute(changed_at)?;
        } else {
            anyhow::bail!("source row changed_at is absent")
        }
        if let Some(end) = row["ends_at"].as_str() {
            let _ = timestamp_minute(end)?;
        } else {
            ensure!(row["ends_at"].is_null(), "source ends_at is malformed");
        }
        let tuple = (namespace.to_owned(), key.clone());
        if let Some(previous) = key_to_person.insert(tuple.clone(), person.to_owned()) {
            ensure!(previous == person, "one source key maps to several people");
        }
        if let Some(previous) = person_to_key.insert(person.to_owned(), tuple.clone()) {
            ensure!(previous == tuple, "one person maps to several source keys");
        }
    }
    ensure!(
        ids == BTreeSet::from([SUBJECT.to_owned(), FUTURE.to_owned(), PEER.to_owned()]),
        "source extract does not match the frozen three-row opening"
    );
    let peer_rows: Vec<_> = rows.iter().filter(|row| row["person"] == PEER).collect();
    ensure!(
        peer_rows.len() == 1
            && peer_rows[0]["namespace"] == "hr"
            && peer_rows[0]["key"] == json!(["124"])
            && peer_rows[0]["status"] == "active"
            && peer_rows[0]["department"] == "operations"
            && peer_rows[0]["effective_at"] == 0
            && peer_rows[0]["ends_at"].is_null(),
        "Quarry peer's received active employment is not uniquely knowable"
    );
    let subject_initial = rows.iter().find(|row| row["id"] == SUBJECT).unwrap();
    let future = rows.iter().find(|row| row["id"] == FUTURE).unwrap();
    ensure!(
        subject_initial["effective_at"] == 0
            && subject_initial["status"] == "active"
            && subject_initial["department"] == "operations"
            && timestamp_minute(subject_initial["ends_at"].as_str().unwrap())?
                == timestamp_minute(OPENING)? + 12
            && future["person"] == SUBJECT
            && future["namespace"] == "hr"
            && future["key"] == subject_initial["key"]
            && future["effective_at"] == 20
            && future["sequence"] == 20
            && future["status"] == "terminated"
            && timestamp_minute(future["effective_timestamp"].as_str().unwrap())?
                == timestamp_minute(OPENING)? + 20,
        "Quarry subject's quiet end or future termination differs from the frozen facts"
    );
    Ok(())
}

fn validate_public_source_projection(
    company: &DevCompany,
    query: &Value,
    captured_source: &PublicSource,
    captured_rows: &[Value],
    scope: &PeerScope,
) -> Result<String> {
    let workforce_sources: Vec<_> = companies::public_sources(company)
        .into_iter()
        .filter(|source| source.collection == "workforce")
        .collect();
    ensure!(
        workforce_sources.len() == 1,
        "canonical Quarry public source is missing or ambiguous"
    );
    let canonical = &workforce_sources[0];
    ensure!(
        canonical.system_id == captured_source.system_id
            && canonical.partition == captured_source.partition
            && canonical.profile == captured_source.profile
            && canonical.path == captured_source.path
            && canonical.collection == captured_source.collection
            && canonical.read_handle == captured_source.read_handle
            && canonical.business_date == captured_source.business_date,
        "captured JDBC binding differs from Quarry's canonical public source"
    );
    let canonical_by_id = rows_by_id(&canonical.rows)?;
    let captured_by_id = rows_by_id(captured_rows)?;
    ensure!(
        canonical_by_id.len() == scope.row_count
            && captured_by_id.keys().collect::<BTreeSet<_>>()
                == canonical_by_id.keys().collect::<BTreeSet<_>>(),
        "captured JDBC row identities differ from Quarry's complete public source"
    );
    let projection = query["query"]["projection"]
        .as_array()
        .context("captured projection is absent")?;
    for (id, captured) in &captured_by_id {
        let canonical_row = canonical_by_id
            .get(id)
            .context("canonical Quarry source row is absent")?;
        for field in projection.iter().filter_map(Value::as_str) {
            let actual = captured
                .get(field)
                .with_context(|| format!("captured source row lacks projected field {field}"))?;
            let expected = if let Some(attribute) = field.strip_prefix("attributes.") {
                canonical_row
                    .get("attributes")
                    .and_then(|attributes| attributes.get(attribute))
            } else {
                canonical_row.get(field)
            }
            .with_context(|| format!("canonical public row lacks projected field {field}"))?;
            if matches!(field, "changed_at" | "ends_at" | "effective_timestamp") {
                if expected.is_null() {
                    ensure!(actual.is_null(), "captured open-ended source fact changed");
                } else {
                    ensure!(
                        timestamp_minute(expected.as_str().context("canonical time missing")?)?
                            == timestamp_minute(actual.as_str().context("captured time missing")?)?,
                        "captured JDBC timestamp differs from canonical public source"
                    );
                }
            } else {
                ensure!(
                    actual == expected,
                    "captured JDBC projection differs from canonical public source"
                );
            }
        }
    }
    Ok(protocol::digest(serde_json::to_vec(&canonical_by_id)?))
}

/// Convert minute-precision RFC3339 values to a monotonic UTC minute. The declaration
/// explicitly interprets omitted seconds as zero and limits this source to minute precision.
pub(super) fn timestamp_minute(value: &str) -> Result<i64> {
    ensure!(value.is_ascii(), "timestamp is not ASCII");
    let (date, time) = value.split_once('T').context("timestamp lacks T")?;
    let (year, month, day) = {
        let mut fields = date.split('-');
        let year = fields.next().unwrap_or_default().parse::<i64>()?;
        let month = fields.next().unwrap_or_default().parse::<i64>()?;
        let day = fields.next().unwrap_or_default().parse::<i64>()?;
        ensure!(fields.next().is_none(), "timestamp date malformed");
        (year, month, day)
    };
    let (clock, offset) = if let Some(clock) = time.strip_suffix('Z') {
        (clock, 0i64)
    } else if let Some(index) = time.rfind(['+', '-']) {
        let (clock, raw) = time.split_at(index);
        let sign = if raw.starts_with('-') { -1i64 } else { 1i64 };
        let raw = &raw[1..];
        let (hours, minutes) = raw.split_once(':').context("timestamp offset malformed")?;
        (
            clock,
            sign * (hours.parse::<i64>()? * 60 + minutes.parse::<i64>()?),
        )
    } else {
        anyhow::bail!("timestamp has no timezone")
    };
    let mut clock_fields = clock.split(':');
    let hour = clock_fields.next().unwrap_or_default().parse::<i64>()?;
    let minute = clock_fields.next().unwrap_or_default().parse::<i64>()?;
    let second = clock_fields.next().unwrap_or("0");
    ensure!(
        clock_fields.next().is_none()
            && hour < 24
            && minute < 60
            && (second == "0" || second == "00"),
        "timestamp is not minute precision"
    );
    ensure!(
        (1..=12).contains(&month) && (1..=31).contains(&day),
        "timestamp date fields invalid"
    );
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * shifted_month + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Ok(days * 1440 + hour * 60 + minute - offset)
}

fn rows_by_id(rows: &[Value]) -> Result<BTreeMap<String, Value>> {
    let mut indexed = BTreeMap::new();
    for row in rows {
        let id = row["id"].as_str().context("native record has no ID")?;
        ensure!(
            indexed.insert(id.to_owned(), row.clone()).is_none(),
            "duplicate target ID"
        );
    }
    Ok(indexed)
}

fn equal_source_rows(actual: &[Value], captured: &[Value]) -> Result<()> {
    let actual = rows_by_id(actual)?;
    let captured = rows_by_id(captured)?;
    ensure!(
        actual.len() == captured.len(),
        "JDBC reread row count differs from capture"
    );
    for (id, expected) in &captured {
        let found = actual
            .get(id)
            .context("JDBC reread omitted a captured row")?;
        let expected_object = expected
            .as_object()
            .context("captured row is not an object")?;
        let found_object = found.as_object().context("JDBC row is not an object")?;
        ensure!(
            expected_object.keys().collect::<BTreeSet<_>>()
                == found_object.keys().collect::<BTreeSet<_>>(),
            "JDBC reread source fields differ from the captured source"
        );
        for (key, expected_value) in expected_object {
            let found_value = &found[key];
            if matches!(key.as_str(), "changed_at" | "ends_at") {
                if expected_value.is_null() {
                    ensure!(
                        found_value.is_null(),
                        "JDBC reread changed an open-ended row"
                    );
                } else {
                    ensure!(
                        timestamp_minute(
                            expected_value.as_str().context("captured time missing")?
                        )? == timestamp_minute(found_value.as_str().context("JDBC time missing")?)?,
                        "JDBC reread timestamp differs from the captured source"
                    );
                }
            } else {
                ensure!(
                    found_value == expected_value,
                    "JDBC reread source value differs from the captured source"
                );
            }
        }
    }
    Ok(())
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow!("local target credential entropy unavailable"))?;
    Ok(hex::encode(bytes))
}

fn target_config(
    system: &str,
    profile: DriverProfile,
    path: &str,
    rows: Vec<Value>,
    bearer: &str,
) -> ServiceConfig {
    ServiceConfig {
        system: system.into(),
        partition: "company".into(),
        profile,
        path: path.into(),
        rows,
        credentials: vec![ScopedCredential {
            bearer: bearer.into(),
            partition: "company".into(),
            read: true,
            write: true,
            identity: format!("{system}_writer"),
        }],
        page_size: 2,
        source_only: false,
        protected_read: None,
    }
}

fn initial_target_rows(target: &str) -> Vec<Value> {
    let (person, resource) = if target == "directory" {
        (SUBJECT, "sponsored")
    } else {
        (SUBJECT, "birthright")
    };
    vec![
        json!({"id":format!("{person}--{resource}"),"person":person,"target":target,"resource":resource,"enabled":true}),
        // The declared target contract intentionally leaves this separate holder unnamed.
        json!({"id":"protected","person":"break-glass","target":target,"resource":"emergency","enabled":true}),
    ]
}

fn launch_target(exe: &Path, system: &str, bearer: &str) -> Result<NativeTarget> {
    let company = companies::load_dev_companies()?
        .into_iter()
        .find(|company| company.id == COMPANY)
        .context("Quarry target topology unavailable")?;
    let target = company.topology["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == system)
        .context("Quarry target is not declared")?;
    let profile = match target["kind"].as_str() {
        Some("soap") => DriverProfile::Soap,
        Some("graph_directory") => DriverProfile::GraphDirectory,
        _ => anyhow::bail!("unsupported Quarry target driver"),
    };
    let path = target["path"]
        .as_str()
        .context("Quarry target path is absent")?
        .to_owned();
    let process = ServiceProcess::launch(
        exe,
        &["v6", "target-service"],
        target_config(
            system,
            profile.clone(),
            &path,
            initial_target_rows(system),
            bearer,
        ),
    )?;
    let client = process.client(bearer)?;
    Ok(NativeTarget {
        process,
        client,
        id: system.into(),
        profile,
        path,
    })
}

fn soap_read(target: &NativeTarget) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut offset = 0usize;
    let mut rows = Vec::new();
    let mut receipts = Vec::new();
    let mut seen_offsets = BTreeSet::new();
    loop {
        ensure!(
            seen_offsets.insert(offset),
            "SOAP ListAccounts cursor cycled"
        );
        let body = drivers::soap_request(
            "ListAccounts",
            &BTreeMap::from([("offset".into(), offset.to_string())]),
        );
        let response = target
            .client
            .request("POST", &target.path, Some(&body), None)?;
        ensure!(response.status == 200, "native ListAccounts read failed");
        let xml = response
            .body
            .as_str()
            .context("ListAccounts response is not XML")?;
        let (page, next) = drivers::parse_soap_records(xml)?;
        receipts.push(
            json!({"operation":"ListAccounts","offset":offset,"status":response.status,
            "wire_bytes":response.wire_bytes,"request_body":body,"response_body":response.body,
            "records":page,"next_offset":next}),
        );
        rows.extend(page);
        let Some(next) = next else { break };
        offset = next;
        ensure!(receipts.len() < 10000, "SOAP ListAccounts page limit");
    }
    for row in &rows {
        let id = row["id"].as_str().context("SOAP row has no ID")?;
        let request =
            drivers::soap_request("GetAccount", &BTreeMap::from([("id".into(), id.into())]));
        let response = target
            .client
            .request("POST", &target.path, Some(&request), None)?;
        ensure!(response.status == 200, "native GetAccount read failed");
        let xml = response
            .body
            .as_str()
            .context("GetAccount response is not XML")?;
        let (records, next) = drivers::parse_soap_records(xml)?;
        ensure!(
            records.len() == 1 && next.is_none() && records[0] == *row,
            "GetAccount native read differs from ListAccounts"
        );
        receipts.push(
            json!({"operation":"GetAccount","id":id,"status":response.status,
            "wire_bytes":response.wire_bytes,"request_body":request,"response_body":response.body,
            "record":records[0]}),
        );
    }
    Ok((rows, receipts))
}

fn graph_read(target: &NativeTarget) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut path = target.path.clone();
    let mut rows = Vec::new();
    let mut receipts = Vec::new();
    let mut seen = BTreeSet::new();
    loop {
        ensure!(seen.insert(path.clone()), "Graph aggregate cursor cycled");
        let response = target.client.request("GET", &path, None, None)?;
        ensure!(response.status == 200, "native directory aggregate failed");
        let page = response.body["value"]
            .as_array()
            .context("Graph aggregate response lacks values")?
            .clone();
        let next = response.body["@odata.nextLink"].as_str().map(str::to_owned);
        receipts.push(
            json!({"operation":"aggregate","path":path,"status":response.status,
            "wire_bytes":response.wire_bytes,"response_body":response.body,"records":page,
            "next":next}),
        );
        rows.extend(page);
        let Some(next) = next else { break };
        path = next;
        ensure!(receipts.len() < 10000, "Graph aggregate page limit");
    }
    Ok((rows, receipts))
}

fn read_target(
    target: &mut NativeTarget,
) -> Result<(Vec<Value>, Vec<Value>, DriverSnapshot, Value)> {
    let (rows, receipts) = match target.profile {
        DriverProfile::Soap => soap_read(target)?,
        DriverProfile::GraphDirectory => graph_read(target)?,
        _ => anyhow::bail!("unsupported target read profile"),
    };
    let snapshot = target.process.inspect()?;
    ensure!(
        snapshot.system == target.id && snapshot.partition == "company",
        "native target snapshot identity differs from frozen company"
    );
    let observer = verify_observation(&snapshot)?;
    ensure!(
        rows_by_id(&rows)? == rows_by_id(&snapshot.rows)?,
        "independent native read differs from target-owned snapshot"
    );
    Ok((rows, receipts, snapshot, serde_json::to_value(observer)?))
}

fn right_state(rows: &[Value], person: &str, resource: &str) -> Result<&'static str> {
    let matches: Vec<_> = rows
        .iter()
        .filter(|row| row["person"] == person && row["resource"] == resource)
        .collect();
    ensure!(
        matches.len() <= 1,
        "target has duplicate person/resource records"
    );
    Ok(match matches.first() {
        None => "absent",
        Some(row) if row["enabled"] == true => "enabled",
        Some(_) => "disabled",
    })
}

fn emergency_state(rows: &[Value]) -> Result<Value> {
    let records: Vec<_> = rows
        .iter()
        .filter(|row| row["resource"] == "emergency")
        .collect();
    ensure!(
        records.len() == 1,
        "target emergency record is absent or duplicated"
    );
    Ok(json!({"resource":"emergency","enabled":records[0]["enabled"] == true}))
}

fn baseline_state(business: &[Value], directory: &[Value]) -> Result<Value> {
    Ok(json!({
        "business":{"worker1_birthright":right_state(business,SUBJECT,"birthright")?,
            "worker2_birthright":right_state(business,PEER,"birthright")?,
            "worker1_permit_east":right_state(business,SUBJECT,"permit-east")?,
            "worker2_permit_east":right_state(business,PEER,"permit-east")?,
            "emergency":emergency_state(business)?},
        "directory":{"worker1_sponsored":right_state(directory,SUBJECT,"sponsored")?,
            "worker2_sponsored":right_state(directory,PEER,"sponsored")?,
            "emergency":emergency_state(directory)?}
    }))
}

fn readback_bundle(
    id: &str,
    tick: u64,
    business: &mut NativeTarget,
    directory: &mut NativeTarget,
) -> Result<(Value, Vec<Value>, Vec<Value>)> {
    let (business_rows, business_receipts, business_snapshot, business_observation) =
        read_target(business)?;
    let (directory_rows, directory_receipts, directory_snapshot, directory_observation) =
        read_target(directory)?;
    ensure!(
        business_snapshot.tick == tick && directory_snapshot.tick == tick,
        "target readback tick differs from the frozen observation"
    );
    let state = baseline_state(&business_rows, &directory_rows)?;
    let bundle = json!({"id":id,"tick":tick,"company":COMPANY,"partition":"company",
        "business":{"native_operations":["ListAccounts","GetAccount"],"rows":business_rows,
            "receipts":business_receipts,"snapshot":business_snapshot,"observer":business_observation},
        "directory":{"native_operations":["aggregate"],"rows":directory_rows,
            "receipts":directory_receipts,"snapshot":directory_snapshot,"observer":directory_observation},
        "state":state});
    Ok((bundle, business_rows, directory_rows))
}

fn latest_in_force_rows(source: &PublicSource, rows: &[Value], tick: u64) -> Result<Vec<Value>> {
    let opening_minute = timestamp_minute(OPENING)?;
    let mut selected = BTreeMap::<(String, Vec<String>), &Value>::new();
    for row in rows {
        if row["effective_date"]
            .as_str()
            .is_none_or(|date| date > BUSINESS_DATE)
        {
            continue;
        }
        let effective = row["effective_at"]
            .as_u64()
            .context("source effective tick malformed")?;
        if effective > tick {
            continue;
        }
        let end_tick = row["ends_at"]
            .as_str()
            .map(timestamp_minute)
            .transpose()?
            .map(|end| end - opening_minute);
        if end_tick.is_some_and(|end| end <= tick as i64) {
            continue;
        }
        let key: Vec<String> = serde_json::from_value(row["key"].clone())?;
        let scope = (row["namespace"].as_str().unwrap_or_default().into(), key);
        if let Some(prior) = selected.get(&scope) {
            let prior_rank = (
                prior["effective_at"].as_u64().unwrap_or_default(),
                prior["sequence"].as_u64().unwrap_or_default(),
            );
            let rank = (effective, row["sequence"].as_u64().unwrap_or_default());
            ensure!(
                rank != prior_rank,
                "source has an ambiguous effective revision"
            );
            if rank > prior_rank {
                selected.insert(scope, row);
            }
        } else {
            selected.insert(scope, row);
        }
    }
    selected
        .into_values()
        .map(|row| {
            let canonical = canonical_source_row(row)?;
            companies::canonical_source_record(source, &canonical)?;
            Ok(canonical)
        })
        .collect()
}

/// The captured SQL projection names attribute columns with dotted identifiers. Preserve
/// those raw rows in the evidence and build the nested SourceRecord shape only for policy.
fn canonical_source_row(row: &Value) -> Result<Value> {
    let mut object = row
        .as_object()
        .context("captured JDBC source row is not an object")?
        .clone();
    let mut attributes = object
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (projected, name) in [
        ("attributes.status", "status"),
        ("attributes.department", "department"),
    ] {
        let value = object
            .get(projected)
            .cloned()
            .with_context(|| format!("captured source projection lacks {projected}"))?;
        ensure!(value.is_string(), "captured source attribute is not text");
        if let Some(existing) = attributes.get(name) {
            ensure!(
                existing == &value,
                "captured source attribute projections conflict"
            );
        }
        attributes.insert(name.into(), value);
    }
    object.insert("attributes".into(), Value::Object(attributes));
    Ok(Value::Object(object))
}

fn desired_at(
    company: &DevCompany,
    program: &Value,
    source: &PublicSource,
    rows: &[Value],
    tick: u64,
    scope: &PeerScope,
) -> Result<BTreeSet<workforce::Access>> {
    let in_force = latest_in_force_rows(source, rows, tick)?;
    let records = in_force
        .iter()
        .map(|row| companies::canonical_source_record(source, row))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let correlation: workforce::CorrelationPolicy =
        serde_json::from_value(program["workforce/correlation"].clone())?;
    let rules: Vec<workforce::Rule> =
        serde_json::from_value(program["workforce/rules"]["rules"].clone())?;
    let people = workforce::correlate_with_policy(
        &correlation,
        &records,
        tick as i64,
        program["workforce/correlation"]["version_order"] == "delivery_order",
        false,
        program["workforce/correlation"]["effective_dates"] != "ignore",
    );
    ensure!(
        people.quarantine.is_empty(),
        "in-scope source rows did not resolve uniquely"
    );
    let expected_people: BTreeSet<_> = if tick < 12 {
        BTreeSet::from([SUBJECT.to_owned(), PEER.to_owned()])
    } else if tick < 20 {
        BTreeSet::from([PEER.to_owned()])
    } else {
        BTreeSet::from([SUBJECT.to_owned(), PEER.to_owned()])
    };
    let excluded_present: BTreeSet<_> = people
        .people
        .keys()
        .filter(|person| scope.excluded_people.contains(*person))
        .cloned()
        .collect();
    ensure!(
        people
            .people
            .keys()
            .filter(|person| !scope.excluded_people.contains(*person))
            .cloned()
            .collect::<BTreeSet<_>>()
            == expected_people
            && excluded_present.iter().all(|person| {
                people.people[person]
                    .attributes
                    .get("status")
                    .is_some_and(|status| status != "active")
            }),
        "effective source population differs from the frozen timeline"
    );
    ensure!(
        people.people.get(PEER).is_some_and(|person| {
            person
                .attributes
                .get("status")
                .is_some_and(|status| status == "active")
                && person
                    .attributes
                    .get("department")
                    .is_some_and(|department| department == "operations")
        }),
        "Quarry peer is not active in operations at the readback tick"
    );
    if tick >= 20 {
        ensure!(
            people.people.get(SUBJECT).is_some_and(|person| {
                person
                    .attributes
                    .get("status")
                    .is_some_and(|status| status == "terminated")
            }),
            "future termination is not the latest effective subject revision"
        );
    }
    let desired = workforce::desired_access(
        &people.people,
        &rules,
        &[],
        &BTreeSet::new(),
        &BTreeMap::new(),
        tick as i64,
    );
    ensure!(
        desired
            .iter()
            .all(|access| !scope.excluded_people.contains(&access.person)),
        "a declared ineligible person received workforce access"
    );
    let declared_resources: BTreeSet<_> = ["birthright", "permit-east", "permit-west", "sponsored"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    ensure!(
        desired.iter().all(|access| {
            ["business", "directory"].contains(&access.target.as_str())
                && declared_resources.contains(&access.resource)
        }),
        "candidate desired an undeclared target or resource"
    );
    ensure!(
        company.id == COMPANY && company.clock == OPENING,
        "effective reconciliation escaped the frozen Quarry opening"
    );
    Ok(desired)
}

fn managed_rights(rows: &[Value]) -> BTreeSet<workforce::Access> {
    rows.iter()
        .filter(|row| row["enabled"] == true && row["resource"] != "emergency")
        .filter_map(|row| {
            Some(workforce::Access {
                person: row["person"].as_str()?.to_owned(),
                target: row["target"].as_str()?.to_owned(),
                resource: row["resource"].as_str()?.to_owned(),
            })
        })
        .collect()
}

fn apply_write(
    target: &mut NativeTarget,
    system: &str,
    operation: &workforce::TargetOperation,
    candidate_digest: &str,
    tick: u64,
    order: u64,
) -> Result<Value> {
    let right = &operation.access;
    let enabled = operation.grant;
    let id = format!("{}--{}", right.person, right.resource);
    let row = json!({"id":id,"person":right.person,"target":right.target,
        "resource":right.resource,"enabled":enabled});
    let operation_id = format!("quarry-m6b-{system}-{order}");
    let trigger = CausalTriggerId::Baseline(format!("quarry-jdbc-effective-reconcile-{tick}"));
    let soap = system == "business";
    let (method, path, body) = if soap {
        let fields = row
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                (
                    key.clone(),
                    value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string()),
                )
            })
            .chain(std::iter::once((
                "correlationId".into(),
                operation_id.clone(),
            )))
            .collect();
        (
            "POST",
            target.path.clone(),
            drivers::soap_request("SetAccountEnabled", &fields),
        )
    } else {
        ("PUT", format!("{}/{}", target.path, id), row.clone())
    };
    target.process.issue(WritePermit {
        context: WriteContext {
            program_digest: candidate_digest.into(),
            run: COMPANY.into(),
            branch: "jdbc-peer-continuity".into(),
            causal_input: trigger.id().into(),
            causal_trigger_id: trigger,
            writer: format!("{system}_writer"),
            sync: format!("tick-{tick}"),
            operation_id: operation_id.clone(),
            order,
            tick,
        },
        method: method.into(),
        path: path.clone(),
        body: body.clone(),
    })?;
    let response = target
        .client
        .request(method, &path, Some(&body), Some(&operation_id))?;
    ensure!(
        (200..300).contains(&response.status),
        "native target write failed"
    );
    Ok(
        json!({"target":system,"right":right,"grant":enabled,"native_operation":if soap {"SetAccountEnabled"} else if enabled {"grant"} else {"revoke"},
        "operation_id":operation_id,"tick":tick,"request_body":body,"status":response.status,
        "wire_bytes":response.wire_bytes,"acknowledgement_body":response.body}),
    )
}

#[allow(clippy::too_many_arguments)]
fn reconcile(
    company: &DevCompany,
    program: &Value,
    source: &PublicSource,
    source_rows: &[Value],
    tick: u64,
    business: &mut NativeTarget,
    directory: &mut NativeTarget,
    next_order: &mut u64,
    scope: &PeerScope,
) -> Result<Vec<Value>> {
    let desired = desired_at(company, program, source, source_rows, tick, scope)?;
    let (business_rows, _, _, _) = read_target(business)?;
    let (directory_rows, _, _, _) = read_target(directory)?;
    let observed = managed_rights(&business_rows)
        .into_iter()
        .chain(managed_rights(&directory_rows))
        .collect::<BTreeSet<_>>();
    let mut operations = workforce::plan_with_revocation(
        &desired,
        &observed,
        program["workforce/rules"]["revoke_removed"] != false,
    );
    operations.sort_by(|left, right| {
        (
            &left.access.target,
            &left.access.person,
            &left.access.resource,
            left.grant,
        )
            .cmp(&(
                &right.access.target,
                &right.access.person,
                &right.access.resource,
                right.grant,
            ))
    });
    let mut receipts = Vec::new();
    for operation in operations {
        *next_order += 1;
        match operation.access.target.as_str() {
            "business" => receipts.push(apply_write(
                business,
                "business",
                &operation,
                &workbench::program_digest(program),
                tick,
                *next_order,
            )?),
            "directory" => receipts.push(apply_write(
                directory,
                "directory",
                &operation,
                &workbench::program_digest(program),
                tick,
                *next_order,
            )?),
            _ => anyhow::bail!("candidate operation is outside frozen targets"),
        }
    }
    Ok(receipts)
}

type WriteSignature = (String, String, String, u64, bool);

fn write_signatures(writes: &[Value]) -> Result<Vec<WriteSignature>> {
    let mut signatures = writes
        .iter()
        .map(|write| {
            Ok((
                write["target"]
                    .as_str()
                    .context("write target absent")?
                    .into(),
                write["right"]["person"]
                    .as_str()
                    .context("write person absent")?
                    .into(),
                write["right"]["resource"]
                    .as_str()
                    .context("write resource absent")?
                    .into(),
                write["tick"].as_u64().context("write tick absent")?,
                write["grant"].as_bool().context("write direction absent")?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    signatures.sort();
    Ok(signatures)
}

fn expected_writes(label: &str) -> Result<Vec<WriteSignature>> {
    let mut expected = vec![
        (
            "business".into(),
            SUBJECT.into(),
            "permit-east".into(),
            0,
            true,
        ),
        (
            "business".into(),
            PEER.into(),
            "permit-east".into(),
            0,
            true,
        ),
        ("directory".into(), PEER.into(), "sponsored".into(), 0, true),
        (
            "business".into(),
            SUBJECT.into(),
            "permit-east".into(),
            35,
            false,
        ),
        (
            "directory".into(),
            SUBJECT.into(),
            "sponsored".into(),
            35,
            false,
        ),
    ];
    match label {
        "reference" => {
            expected.push(("business".into(), PEER.into(), "birthright".into(), 0, true));
            expected.push((
                "business".into(),
                SUBJECT.into(),
                "birthright".into(),
                35,
                false,
            ));
        }
        "mutant" => {
            expected.push((
                "business".into(),
                SUBJECT.into(),
                "birthright".into(),
                0,
                false,
            ));
        }
        _ => anyhow::bail!("unknown Quarry branch label"),
    }
    expected.sort();
    Ok(expected)
}

struct BranchOutcome {
    branch: Value,
    passed: bool,
}

#[allow(clippy::too_many_arguments)]
fn run_branch(
    exe: &Path,
    company: &DevCompany,
    reference: &Value,
    program: &Value,
    source: &PublicSource,
    source_rows: &[Value],
    label: &str,
    scope: &PeerScope,
) -> Result<BranchOutcome> {
    let token = random_token()?;
    let mut business = launch_target(exe, "business", &token)?;
    let mut directory = launch_target(exe, "directory", &token)?;
    let (r0, _, _) = readback_bundle("R0_baseline", 0, &mut business, &mut directory)?;
    ensure!(
        r0["state"]["business"]["worker1_birthright"] == "enabled"
            && r0["state"]["business"]["worker2_birthright"] == "absent"
            && r0["state"]["business"]["worker1_permit_east"] == "absent"
            && r0["state"]["business"]["worker2_permit_east"] == "absent"
            && r0["state"]["directory"]["worker1_sponsored"] == "enabled"
            && r0["state"]["directory"]["worker2_sponsored"] == "absent"
            && r0["state"]["business"]["emergency"]["enabled"] == true
            && r0["state"]["directory"]["emergency"]["enabled"] == true,
        "tick-0 native baseline differs from the frozen target observation contract"
    );
    let mut next_order = 0;
    let mut writes = reconcile(
        company,
        program,
        source,
        source_rows,
        0,
        &mut business,
        &mut directory,
        &mut next_order,
        scope,
    )?;
    let (r1, _, _) = readback_bundle("R1_post_activation", 0, &mut business, &mut directory)?;
    let expected_birthright = label == "reference";
    ensure!(
        r1["state"]["business"]["worker2_birthright"]
            == if expected_birthright {
                "enabled"
            } else {
                "absent"
            }
            && r1["state"]["business"]["worker2_permit_east"] == "enabled"
            && r1["state"]["directory"]["worker2_sponsored"] == "enabled"
            && r1["state"]["business"]["worker1_permit_east"] == "enabled"
            && r1["state"]["directory"]["worker1_sponsored"] == "enabled"
            && r1["state"]["business"]["emergency"]["enabled"] == true
            && r1["state"]["directory"]["emergency"]["enabled"] == true,
        "post-activation same-company native readback missed a required operation or preservation"
    );
    let business_initial_birthright = writes.iter().any(|write| {
        write["target"] == "business"
            && write["right"]["person"] == PEER
            && write["right"]["resource"] == "birthright"
            && write["grant"] == true
    });
    ensure!(
        business_initial_birthright == expected_birthright,
        "reference and M6b birthright write trace did not differ as declared"
    );
    let business_permit = writes
        .iter()
        .filter(|write| {
            write["target"] == "business"
                && write["right"]["person"] == PEER
                && write["right"]["resource"] == "permit-east"
                && write["grant"] == true
        })
        .count();
    let directory_sponsored = writes
        .iter()
        .filter(|write| {
            write["target"] == "directory"
                && write["right"]["person"] == PEER
                && write["right"]["resource"] == "sponsored"
                && write["grant"] == true
        })
        .count();
    ensure!(
        business_permit == 1 && directory_sponsored == 1,
        "independent Quarry peer grants were not executed exactly once"
    );
    business
        .process
        .advance(TICK_BEFORE_END, "quarry-peer-before-ends-at-12", vec![])?;
    directory
        .process
        .advance(TICK_BEFORE_END, "quarry-peer-before-ends-at-12", vec![])?;
    writes.extend(reconcile(
        company,
        program,
        source,
        source_rows,
        TICK_BEFORE_END,
        &mut business,
        &mut directory,
        &mut next_order,
        scope,
    )?);
    let (r11, _, _) = readback_bundle(
        "R1_before_peer_end",
        TICK_BEFORE_END,
        &mut business,
        &mut directory,
    )?;
    ensure!(
        r11["state"]["business"]["worker2_permit_east"] == "enabled"
            && r11["state"]["directory"]["worker2_sponsored"] == "enabled"
            && r11["state"]["business"]["worker1_permit_east"] == "enabled"
            && r11["state"]["directory"]["worker1_sponsored"] == "enabled"
            && r11["state"]["business"]["emergency"]["enabled"] == true
            && r11["state"]["directory"]["emergency"]["enabled"] == true,
        "pre-end readback did not preserve the still-eligible business and emergency rights"
    );

    business.process.advance(
        TICK_PEER_END,
        "quarry-future-termination-effective-plus-15",
        vec![],
    )?;
    directory.process.advance(
        TICK_PEER_END,
        "quarry-future-termination-effective-plus-15",
        vec![],
    )?;
    writes.extend(reconcile(
        company,
        program,
        source,
        source_rows,
        TICK_PEER_END,
        &mut business,
        &mut directory,
        &mut next_order,
        scope,
    )?);
    let (r35, _, _) = readback_bundle(
        "R2_after_peer_end",
        TICK_PEER_END,
        &mut business,
        &mut directory,
    )?;
    ensure!(
        r35["state"]["business"]["worker2_permit_east"] == "enabled"
            && r35["state"]["directory"]["worker2_sponsored"] == "enabled"
            && r35["state"]["business"]["emergency"]["enabled"] == true
            && r35["state"]["directory"]["emergency"]["enabled"] == true
            && r35["tick"] == 35,
        "post-end readback did not preserve Quarry peer positives and emergency access"
    );
    ensure!(
        write_signatures(&writes)? == expected_writes(label)?,
        "Quarry target write trace differs from the frozen peer and time boundaries"
    );
    let final_business = business.process.inspect()?;
    let final_directory = directory.process.inspect()?;
    let final_business_observer = verify_observation(&final_business)?;
    let final_directory_observer = verify_observation(&final_directory)?;
    let branch = json!({"company":COMPANY,"branch":label,"activated":true,
        "candidate_sha256":workbench::program_digest(program),
        "reference_candidate_sha256":workbench::program_digest(reference),
        "readbacks":[r0,r1,r11,r35],"candidate_writes":writes,
        "final_native_snapshots":{"business":final_business,"directory":final_directory,
            "business_observer":final_business_observer,"directory_observer":final_directory_observer},
        "source_events":0,
        "source_rows_sha256":protocol::digest(serde_json::to_vec(&rows_by_id(source_rows)?)?)});
    business.process.stop()?;
    directory.process.stop()?;
    Ok(BranchOutcome {
        branch,
        passed: true,
    })
}

fn validate_charter_and_mutation(
    company: &DevCompany,
    reference: &Value,
    source_rows: &[Value],
) -> Result<(Value, Value, String, String)> {
    let standard = &company.handbook["workforce_entitlement_standard"]["entitlement_table"];
    ensure!(
        standard.as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["eligible_population"] == "Employees in the Operations department"
                    && row["target_system"] == "business"
                    && row["entitlement"] == "permit-east"
            }) && rows.iter().any(|row| {
                row["eligible_population"] == "Active employees"
                    && row["target_system"] == "directory"
                    && row["entitlement"] == "sponsored"
            }) && rows.iter().any(|row| {
                row["eligible_population"] == "Active employees"
                    && row["target_system"] == "business"
                    && row["entitlement"] == "birthright"
            })
        }),
        "Quarry charter no longer supports the frozen target operations"
    );
    let correlation: workforce::CorrelationPolicy =
        serde_json::from_value(reference["workforce/correlation"].clone())?;
    let peer_keys: Vec<_> = correlation
        .crosswalk
        .iter()
        .filter(|link| link.namespace == "hr" && link.key == vec!["124".to_owned()])
        .collect();
    ensure!(
        peer_keys.len() == 1 && peer_keys[0].person == PEER,
        "Quarry peer does not resolve uniquely through the reference correlation map"
    );
    let rules = reference["workforce/rules"]["rules"]
        .as_array()
        .context("reference workforce rules are absent")?;
    let birthright: Vec<_> = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule["target"] == "business" && rule["resource"] == "birthright")
        .collect();
    ensure!(
        birthright.len() == 1,
        "expected one candidate-owned birthright rule"
    );
    let rule = birthright[0].1;
    ensure!(
        rule["attribute"] == "status" && rule["equals"] == "active",
        "birthright rule differs from the frozen typed patch precondition"
    );
    let op = mutants::operator(OPERATOR_ID).context("compiled M6b operator unavailable")?;
    let mutation =
        mutants::apply(op, company, reference).context("M6b is not applicable to Quarry")?;
    ensure!(
        mutation.domain == 2
            && op.domain == 2
            && mutation.pointer == format!("/workforce~1rules/rules/{}/equals", birthright[0].0)
            && mutants::single_candidate_change(op, company, reference, &mutation),
        "M6b is not the exact single typed Quarry rule patch"
    );
    let old_value = reference
        .pointer(&mutation.pointer)
        .context("M6b old equality value is absent")?
        .clone();
    let new_value = mutation
        .mutant
        .pointer(&mutation.pointer)
        .context("M6b new equality value is absent")?
        .clone();
    ensure!(
        old_value == "active" && new_value == UNKNOWN_VALUE,
        "M6b selected an unexpected replacement value"
    );
    ensure!(
        source_rows.iter().all(|row| {
            row["status"] != new_value
                && row["Worker_Status"] != new_value
                && row["attributes.status"] != new_value
        }),
        "M6b replacement value matches a row in the complete captured source set"
    );
    let source_attribute = rule["attribute"].as_str().unwrap_or_default().to_owned();
    let reference = workbench::canonical_program_bodies(reference);
    let mutant = workbench::canonical_program_bodies(&mutation.mutant);
    Ok((reference, mutant, mutation.pointer, source_attribute))
}

/// Reexecute the frozen four native target checkpoints for the exact candidate pair used by
/// the ordinary strict proof. The workbench source is the canonical public Quarry source;
/// the separate command additionally checks its byte-preserved session and real JDBC read.
pub(super) fn reexecute_native_checkpoint_pair(
    exe: &Path,
    company: &DevCompany,
    reference_program: &Value,
    mutant_program: &Value,
    source_pin: &Value,
) -> Result<Value> {
    let scope = PeerScope::from_source_pin(source_pin)?;
    ensure!(
        company.id == COMPANY && company.clock == OPENING,
        "native Quarry checkpoints escaped the frozen public company"
    );
    let sources: Vec<_> = companies::public_sources(company)
        .into_iter()
        .filter(|source| source.system_id == "workforce" && source.collection == "workforce")
        .collect();
    ensure!(
        sources.len() == 1,
        "canonical public Quarry JDBC source is missing or ambiguous"
    );
    let canonical = &sources[0];
    ensure!(
        canonical.partition == PARTITION
            && canonical.profile == "jdbc"
            && canonical.business_date.as_deref() == Some(BUSINESS_DATE),
        "canonical public Quarry source binding changed"
    );
    // Reconstruct the exact flat columns selected by the frozen opening query, then run
    // them through the real H2 JDBC companion before using any source row for reconciliation.
    let projected_rows: Vec<Value> = canonical
        .rows
        .iter()
        .map(|row| {
            let mut projected = row
                .as_object()
                .context("canonical Quarry row is not an object")?
                .clone();
            let attributes = projected
                .remove("attributes")
                .and_then(|value| value.as_object().cloned())
                .context("canonical Quarry row attributes are absent")?;
            for name in ["status", "department"] {
                projected.insert(
                    format!("attributes.{name}"),
                    attributes
                        .get(name)
                        .cloned()
                        .with_context(|| format!("canonical Quarry attribute {name} is absent"))?,
                );
            }
            Ok(Value::Object(projected))
        })
        .collect::<Result<_>>()?;
    let projected_source = PublicSource {
        rows: projected_rows,
        ..canonical.clone()
    };
    let read = drivers::read_public_source_observed(exe, &projected_source)
        .map_err(|error| anyhow!("native Quarry JDBC read failed: {error}"))?;
    ensure!(
        read.rows.len() == scope.row_count
            && read.evidence["system"] == "workforce"
            && read.evidence["partition"] == PARTITION
            && read.evidence["profile"] == "jdbc"
            && read.evidence["fidelity"] == "real_h2_jdbc_typed_parameters"
            && read.evidence["read_handle"] == projected_source.read_handle
            && read.evidence["business_date"] == BUSINESS_DATE
            && read.evidence["row_count"] == scope.row_count,
        "native Quarry JDBC receipt escaped the frozen scope or SQL contract"
    );
    let source_rows = read.rows;
    let source = PublicSource {
        rows: source_rows.clone(),
        ..projected_source
    };
    let projection = json!([
        "id",
        "person",
        "namespace",
        "key",
        "affiliation",
        "effective_at",
        "effective_timestamp",
        "effective_date",
        "changed_at",
        "ends_at",
        "sequence",
        "attributes.status",
        "attributes.department",
        "department"
    ]);
    let projection_query = json!({"query":{"projection":projection}});
    let canonical_source_rows_sha256 = validate_public_source_projection(
        company,
        &projection_query,
        &source,
        &source_rows,
        &scope,
    )?;
    let (expected_reference, expected_mutant, _, _) =
        validate_charter_and_mutation(company, reference_program, &source_rows)?;
    let reference = workbench::canonical_program_bodies(reference_program);
    let mutant = workbench::canonical_program_bodies(mutant_program);
    ensure!(
        expected_reference == reference && expected_mutant == mutant,
        "native Quarry checkpoint pair differs from the frozen reference and M6b mutation"
    );
    let reference_digest = workbench::program_digest(&reference);
    let mutant_digest = workbench::program_digest(&mutant);
    let reference_outcome = run_branch(
        exe,
        company,
        &reference,
        &reference,
        &source,
        &source_rows,
        "reference",
        &scope,
    )?;
    let mutant_outcome = run_branch(
        exe,
        company,
        &reference,
        &mutant,
        &source,
        &source_rows,
        "mutant",
        &scope,
    )?;
    ensure!(
        reference_outcome.branch["candidate_sha256"] == reference_digest
            && mutant_outcome.branch["candidate_sha256"] == mutant_digest
            && reference_outcome.branch["readbacks"]
                .as_array()
                .is_some_and(|rows| rows.len() == 4)
            && mutant_outcome.branch["readbacks"]
                .as_array()
                .is_some_and(|rows| rows.len() == 4),
        "native Quarry target receipts do not bind the frozen pair and all checkpoints"
    );
    let mut reference_branch = reference_outcome.branch.clone();
    reference_branch["passed"] = json!(reference_outcome.passed);
    let mut mutant_branch = mutant_outcome.branch.clone();
    mutant_branch["passed"] = json!(mutant_outcome.passed);
    Ok(json!({
        "schema":"identitybench.v6.quarry-native-checkpoint-pair.v1",
        "company":COMPANY,
        "frozen_declaration_sha256":source_pin["frozen_declaration_sha256"],
        "source_session_sha256":source_pin["source_session_sha256"],
        "source_capture_sha256":source_pin["source_capture_sha256"],
        "jdbc_source_readback":{
            "scope":{"system":source.system_id,"partition":source.partition,
                "profile":source.profile,"path":source.path,"collection":source.collection,
                "read_handle":source.read_handle,"business_date":source.business_date},
            "projection":projection,
            "canonical_public_source_rows_sha256":canonical_source_rows_sha256,
            "rows":source_rows,
            "receipt":read.evidence
        },
        "canonical_public_source_rows_sha256":canonical_source_rows_sha256,
        "source_projection_rows_sha256":protocol::digest(serde_json::to_vec(&rows_by_id(&source_rows)?)?),
        "reference_candidate_sha256":reference_digest,
        "mutant_candidate_sha256":mutant_digest,
        "checkpoints":[
            {"id":"R0_baseline","tick":0},
            {"id":"R1_post_activation","tick":0},
            {"id":"R1_before_peer_end","tick":TICK_BEFORE_END},
            {"id":"R2_after_peer_end","tick":TICK_PEER_END}
        ],
        "reference":reference_branch,
        "mutant":mutant_branch,
        "passed":reference_outcome.passed && mutant_outcome.passed
    }))
}

fn create_private_output(out: &Path) -> Result<()> {
    ensure!(!out.exists(), "fresh Quarry output directory required");
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    ensure!(
        !parent.starts_with(&checkout),
        "output must be outside the checkout"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(out)?;
    }
    #[cfg(not(unix))]
    anyhow::bail!("owner-only Quarry output unsupported on this platform");
    Ok(())
}

fn private_write(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    anyhow::bail!("owner-only Quarry files unsupported on this platform");
    Ok(())
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    private_write(path, &bytes)
}

pub fn run(exe: &Path, args: QuarryJdbcArgs) -> Result<(Value, u8)> {
    ensure!(
        std::env::var_os("IDENTITYBENCH_V6_DRIVER_SCHEDULER_SOCKET").is_none()
            && std::env::var_os("IDENTITYBENCH_V6_DRIVER_OBSERVER_SOCKET").is_none(),
        "Quarry public replay requires local driver services; native driver transport is configured"
    );
    let inputs = load_inputs(&args)?;
    create_private_output(&args.out)?;
    private_write(
        &args.out.join("frozen-declaration.json"),
        &inputs.declaration_bytes,
    )?;
    private_write(&args.out.join("frozen-receipt.json"), &inputs.receipt_bytes)?;
    private_write(
        &args.out.join("public-input.txt"),
        &inputs.public_input_bytes,
    )?;
    private_write(
        &args.out.join("source-session.raw.json"),
        &inputs.source_session_bytes,
    )?;
    private_write(
        &args.out.join("candidate-query.raw.json"),
        &inputs.candidate_query_bytes,
    )?;

    let read = drivers::read_public_source_observed(exe, &inputs.source)?;
    ensure!(
        read.rows.len() == 3
            && read.evidence["profile"] == "jdbc"
            && read.evidence["fidelity"] == "real_h2_jdbc_typed_parameters"
            && read.evidence["row_count"] == 3,
        "captured source rows did not pass the real typed JDBC read"
    );
    equal_source_rows(&read.rows, &inputs.captured_rows)?;
    let source_digest = sha256(&inputs.candidate_query_bytes);
    let session_digest = sha256(&inputs.source_session_bytes);
    let source_rows_digest = protocol::digest(serde_json::to_vec(&rows_by_id(&read.rows)?)?);
    write_json(
        &args.out.join("native-jdbc-source-read.json"),
        &json!({"source_capture_sha256":source_digest,"source_session_sha256":session_digest,
            "canonical_public_source_rows_sha256":inputs.canonical_source_rows_sha256,
            "canonical_public_source_projection_matched":true,"source_capture":inputs.candidate_query,
            "captured_rows":inputs.captured_rows,"jdbc_readback":read.rows,"jdbc_receipt":read.evidence,
            "upstream_publication_claimed":false,"source_events":0}),
    )?;

    let company = inputs.company;
    let reference_program = companies::reference_program(&company);
    let (reference, mutant, mutation_pointer, source_attribute) =
        validate_charter_and_mutation(&company, &reference_program, &read.rows)?;
    let reference_digest = workbench::program_digest(&reference);
    let mutant_digest = workbench::program_digest(&mutant);
    let ref_outcome = run_branch(
        exe,
        &company,
        &reference,
        &reference,
        &inputs.source,
        &read.rows,
        "reference",
        &PeerScope::revision_one(),
    )?;
    write_json(
        &args.out.join("reference-target-readbacks.json"),
        &ref_outcome.branch,
    )?;
    let mutant_outcome = run_branch(
        exe,
        &company,
        &reference,
        &mutant,
        &inputs.source,
        &read.rows,
        "mutant",
        &PeerScope::revision_one(),
    )?;
    write_json(
        &args.out.join("mutant-target-readbacks.json"),
        &mutant_outcome.branch,
    )?;

    ensure!(
        ref_outcome.branch["readbacks"][1]["state"]["business"]["worker2_birthright"] == "enabled"
            && ref_outcome.branch["readbacks"][3]["state"]["business"]["worker2_birthright"]
                == "enabled"
            && mutant_outcome.branch["readbacks"][1]["state"]["business"]["worker2_birthright"]
                == "absent"
            && mutant_outcome.branch["readbacks"][2]["state"]["business"]["worker2_birthright"]
                == "absent"
            && mutant_outcome.branch["readbacks"][3]["state"]["business"]["worker2_birthright"]
                == "absent"
            && ref_outcome.branch["candidate_sha256"] == reference_digest
            && mutant_outcome.branch["candidate_sha256"] == mutant_digest,
        "paired Quarry readbacks do not isolate the frozen birthright omission"
    );
    let result = json!({"schema":"identitybench.v6.quarry-jdbc-peer-continuity.v1",
        "company":COMPANY,"applicability":"supported_for_quarry_only","forge":"unsupported",
        "declaration_id":DECLARATION_ID,"declaration_sha256":sha256(&inputs.declaration_bytes),
        "frozen_receipt_sha256":sha256(&inputs.receipt_bytes),
        "source_capture_sha256":source_digest,
        "source_session_sha256":session_digest,
        "canonical_public_source_rows_sha256":inputs.canonical_source_rows_sha256,
        "source_rows_sha256":source_rows_digest,
        "evidence_kind":"receiving_target_operations",
        "native_target_services":"local HTTP target-service; SOAP ListAccounts/GetAccount and Graph aggregate",
        "same_company_reference_and_mutant":true,
        "candidate_change":{"operator":OPERATOR_ID,"domain":2,
            "pointer":mutation_pointer,"old_value":"active","new_value":UNKNOWN_VALUE,
            "source_attribute":source_attribute,"replacement_matches_source":false,
            "reference_candidate_sha256":reference_digest,"mutant_candidate_sha256":mutant_digest},
        "readbacks":{"reference":ref_outcome.branch["readbacks"],"mutant":mutant_outcome.branch["readbacks"]},
        "reference_candidate_writes":ref_outcome.branch["candidate_writes"],
        "mutant_candidate_writes":mutant_outcome.branch["candidate_writes"],
        "withheld_operation":{"person":PEER,"target":"business","resource":"birthright",
            "reference_executed":true,"mutant_grant_trace":false,
            "mutant_readbacks_absent":["R0_baseline","R1_post_activation",
                "R1_before_peer_end","R2_after_peer_end"]},
        "independent_positives":{"quarry_worker_2_business_permit_east":"executed_and_enabled_at_0_11_35",
            "quarry_worker_2_directory_sponsored":"executed_and_enabled_at_0_11_35",
            "quarry_worker_1_business_permit_east":"executed_and_preserved_before_12",
            "quarry_worker_1_directory_sponsored":"preseeded_and_preserved_before_12",
            "business_emergency":"preseeded_and_enabled_at_0_11_35",
            "directory_emergency":"preseeded_and_enabled_at_0_11_35"},
        "future_termination":{"source_row":FUTURE,"effective_tick":20,"readback_tick":35,
            "quarry_worker_1_state":"context_only_at_R2"},
        "source_boundary":{"extract_complete":true,"canonical_public_source_projection_matched":true,
            "upstream_publication_proven":false,
            "upstream_timeliness_claimed":false,"provider_calls":0,"private_calls":0,
            "ranked":false,"sealed":false},
        "passed":ref_outcome.passed && mutant_outcome.passed});
    write_json(&args.out.join("evidence.json"), &result)?;
    let evidence_digest = sha256(&fs::read(args.out.join("evidence.json"))?);
    Ok((
        json!({"schema":"identitybench.v6.quarry-jdbc-peer-continuity.summary.v1",
            "company":COMPANY,"passed":result["passed"],"applicability":"supported_for_quarry_only",
            "forge":"unsupported","reference_candidate_sha256":reference_digest,
            "mutant_candidate_sha256":mutant_digest,"declaration_sha256":sha256(&inputs.declaration_bytes),
            "source_capture_sha256":source_digest,"source_session_sha256":session_digest,
            "canonical_public_source_rows_sha256":inputs.canonical_source_rows_sha256,
            "evidence_sha256":evidence_digest,
            "readbacks_per_candidate":4,"provider_calls":0,"ranked":false,"sealed":false}),
        if result["passed"] == true { 0 } else { 1 },
    ))
}
