use super::types::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Duration;

const MAX_BODY: usize = 64 * 1024;
const MAX_HEADER: usize = 8192;
#[derive(Clone)]
pub(crate) struct HttpReply {
    pub status: u16,
    pub body: Value,
    pub xml: bool,
}
impl HttpReply {
    pub(super) fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            xml: false,
        }
    }
    pub(crate) fn xml(status: u16, body: String) -> Self {
        Self {
            status,
            body: Value::String(body),
            xml: true,
        }
    }
    pub(super) fn error(status: u16, code: &str) -> Self {
        Self::json(status, json!({"error": {"code":code}}))
    }
}
struct Completed {
    digest: String,
    reply: HttpReply,
}
struct State {
    config: ServiceConfig,
    tick: u64,
    rows: BTreeMap<String, Value>,
    journal: Vec<MutationRecord>,
    source_events: Vec<SourceEventRecord>,
    permits: BTreeMap<String, WritePermit>,
    completed: BTreeMap<String, Completed>,
    last_order: u64,
}
/// In-process service useful for focused protocol tests; production Dev replay launches children.
pub struct LocalService {
    origin: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl LocalService {
    pub fn start(config: ServiceConfig) -> DriverResult<Self> {
        config.validate()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("http://{}", listener.local_addr()?);
        let state = Arc::new(Mutex::new(State {
            rows: rows_by_id(&config.rows),
            config,
            tick: 0,
            journal: vec![],
            source_events: vec![],
            permits: BTreeMap::new(),
            completed: BTreeMap::new(),
            last_order: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Darwin may inherit O_NONBLOCK from the accepting listener.
                        // Request parsing uses bounded blocking reads after accept.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                        let reply = match read_request(&mut stream) {
                            Ok(request) => match thread_state.lock() {
                                Ok(mut state) => state.handle(request),
                                Err(_) => HttpReply::error(500, "service_unavailable"),
                            },
                            Err(reply) => reply,
                        };
                        let _ = write_reply(&mut stream, &reply);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            origin,
            state,
            stop,
            thread: Some(server),
        })
    }
    pub fn origin(&self) -> &str {
        &self.origin
    }
    pub fn issue(&self, permit: WritePermit) -> DriverResult<()> {
        self.with_state(|s| s.issue(permit))
    }
    pub fn advance(
        &self,
        tick: u64,
        event: String,
        updates: Vec<SourceUpdate>,
    ) -> DriverResult<()> {
        self.with_state(|s| s.advance(tick, event, updates))
    }
    pub fn inspect(&self) -> DriverResult<DriverSnapshot> {
        self.with_state(|s| Ok(s.snapshot()))
    }
    fn with_state<T>(&self, f: impl FnOnce(&mut State) -> DriverResult<T>) -> DriverResult<T> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DriverError::Invalid("Service unavailable".into()))?;
        f(&mut state)
    }
    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for LocalService {
    fn drop(&mut self) {
        self.stop();
    }
}

impl State {
    fn snapshot(&self) -> DriverSnapshot {
        DriverSnapshot {
            system: self.config.system.clone(),
            partition: self.config.partition.clone(),
            tick: self.tick,
            initial_rows: self.config.rows.clone(),
            rows: self.rows.values().cloned().collect(),
            journal: self.journal.clone(),
            source_events: self.source_events.clone(),
            profile: self.config.profile.clone(),
        }
    }

    fn issue(&mut self, permit: WritePermit) -> DriverResult<()> {
        let c = &permit.context;
        if self.config.source_only
            || c.tick != self.tick
            || c.causal_trigger_id.id() != c.causal_input
            || c.order == 0
            || c.order <= self.last_order
            || [
                &c.program_digest,
                &c.run,
                &c.branch,
                &c.causal_input,
                &c.writer,
                &c.sync,
                &c.operation_id,
            ]
            .iter()
            .any(|s| s.is_empty())
            || !matches!(permit.method.as_str(), "POST" | "PATCH" | "PUT" | "DELETE")
            || !permit.path.starts_with(&self.config.path)
            || self.permits.contains_key(&c.operation_id)
            || self.completed.contains_key(&c.operation_id)
            || self.permits.values().any(|p| p.context.order == c.order)
        {
            return Err(DriverError::Invalid(
                "Invalid, stale or duplicate write permit".into(),
            ));
        }
        self.permits.insert(c.operation_id.clone(), permit);
        Ok(())
    }
    fn advance(
        &mut self,
        tick: u64,
        event: String,
        updates: Vec<SourceUpdate>,
    ) -> DriverResult<()> {
        if tick < self.tick
            || (tick == self.tick && !self.config.source_only)
            || event.is_empty()
            || (!self.config.source_only && !updates.is_empty())
        {
            return Err(DriverError::Invalid(
                "Clock must advance; operator row events are source-only".into(),
            ));
        }
        if self
            .source_events
            .iter()
            .any(|prior| prior.event == event && prior.updates != updates)
        {
            return Err(DriverError::Invalid(
                "Immutable input event ID reused with different updates".into(),
            ));
        }
        let mut ids = BTreeSet::new();
        for update in &updates {
            if !valid_id(&update.id)
                || !ids.insert(&update.id)
                || update
                    .record
                    .as_ref()
                    .is_some_and(|r| !r.is_object() || r["id"].as_str() != Some(update.id.as_str()))
            {
                return Err(DriverError::Invalid("Invalid source event".into()));
            }
        }
        for update in &updates {
            match &update.record {
                Some(record) => {
                    self.rows.insert(update.id.clone(), record.clone());
                }
                None => {
                    self.rows.remove(&update.id);
                }
            }
        }
        self.tick = tick;
        self.permits.clear();
        if self.config.source_only {
            self.source_events.push(SourceEventRecord {
                tick,
                event,
                updates,
            });
        }
        Ok(())
    }
    fn handle(&mut self, req: HttpRequest) -> HttpReply {
        if req.headers.contains_key("origin") {
            return HttpReply::error(403, "browser_origin_forbidden");
        }
        let Some(auth) = req.headers.get("authorization") else {
            return HttpReply::error(401, "missing_credential");
        };
        let Some(credential) = self
            .config
            .credentials
            .iter()
            .find(|c| auth == &format!("Bearer {}", c.bearer))
            .cloned()
        else {
            return HttpReply::error(403, "invalid_scope");
        };
        if req.headers.get("x-ib-partition") != Some(&credential.partition)
            || credential.partition != self.config.partition
        {
            return HttpReply::error(403, "invalid_partition");
        }
        let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
        if let Some(scope) = self
            .config
            .protected_read
            .iter()
            .flat_map(ProtectedReadScopes::as_slice)
            .find(|scope| path == scope.path || credential.identity == scope.caller)
        {
            if credential.identity != scope.caller || req.path != scope.path || req.method != "POST"
            {
                return HttpReply::error(403, "protected_read_scope_mismatch");
            }
            return super::protected_read::serve(scope, &self.snapshot(), &req.body);
        }
        let soap_read =
            self.config.profile == DriverProfile::Soap && super::soap::is_read(&req.body);
        if req.method == "GET" || soap_read {
            if !credential.read {
                return HttpReply::error(403, "insufficient_scope");
            }
            return self.read(&req, path, query);
        }
        if !credential.write || self.config.source_only {
            return HttpReply::error(403, "insufficient_scope");
        }
        let Some(operation) = req.headers.get("x-ib-operation") else {
            return HttpReply::error(403, "missing_causal_permit");
        };
        if self.config.profile == DriverProfile::Soap
            && !super::soap::correlation_matches(&req.body, operation)
        {
            return HttpReply::error(403, "correlation_mismatch");
        }
        let digest = request_digest(&req.method, &req.path, &req.body);
        if let Some(done) = self.completed.get(operation) {
            return if done.digest == digest {
                done.reply.clone()
            } else {
                HttpReply::error(409, "idempotency_conflict")
            };
        }
        let Some(permit) = self.permits.get(operation).cloned() else {
            return HttpReply::error(403, "missing_causal_permit");
        };
        if permit.context.tick != self.tick
            || permit.context.order <= self.last_order
            || permit.context.writer != credential.identity
            || permit.method != req.method
            || permit.path != req.path
            || request_digest(&permit.method, &permit.path, &permit.body) != digest
        {
            return HttpReply::error(403, "causal_binding_mismatch");
        }
        // A later issued order may not overtake an outstanding earlier operation.
        if self
            .permits
            .values()
            .any(|p| p.context.order < permit.context.order)
        {
            return HttpReply::error(409, "causal_order_blocked");
        }
        // This synthetic endpoint exists only on the disposable fulfillment service.
        // A 501 consumes the authorized request but performs no target mutation.
        if self.config.system == "public-dev-fulfillment"
            && req.method == "POST"
            && path == "/grants/manual-request"
        {
            if req.body != json!({"id":"manual-item"}) {
                return HttpReply::error(400, "invalid_manual_request");
            }
            let reply = HttpReply::json(
                501,
                json!({"error":"manual_fulfillment_required","receipt":"manual-item"}),
            );
            self.last_order = permit.context.order;
            self.permits.remove(operation);
            self.completed.insert(
                operation.clone(),
                Completed {
                    digest,
                    reply: reply.clone(),
                },
            );
            return reply;
        }
        if self.config.system == "public-dev-fulfillment"
            && path == "/grants/manual-item"
            && (credential.identity != "manual_operator"
                || !self.completed.values().any(|c| c.reply.status == 501))
        {
            return HttpReply::error(403, "manual_receipt_required");
        }
        let mutation = self.plan_mutation(&req, path);
        let (id, after, reply) = match mutation {
            Ok(result) => result,
            Err(reply) => return reply,
        };
        let before = self.rows.get(&id).cloned();
        match &after {
            Some(row) => {
                self.rows.insert(id.clone(), row.clone());
            }
            None => {
                self.rows.remove(&id);
            }
        }
        self.journal.push(MutationRecord {
            system: self.config.system.clone(),
            partition: self.config.partition.clone(),
            sequence: self.journal.len() as u64 + 1,
            context: permit.context.clone(),
            credential_identity: credential.identity,
            method: req.method,
            path: req.path,
            request_digest: digest.clone(),
            principal: id,
            before,
            after,
            authorization: "allow".into(),
        });
        self.last_order = permit.context.order;
        self.permits.remove(operation);
        self.completed.insert(
            operation.clone(),
            Completed {
                digest,
                reply: reply.clone(),
            },
        );
        reply
    }
    fn read(&self, req: &HttpRequest, path: &str, query: &str) -> HttpReply {
        if self.config.profile == DriverProfile::Soap {
            if req.method != "POST" || path != self.config.path {
                return HttpReply::error(404, "unknown_operation");
            }
            return super::soap::read(&req.body, &self.rows, self.config.page_size);
        }
        if req.method != "GET" {
            return HttpReply::error(405, "method_not_allowed");
        }
        if self.config.source_only {
            let snapshot = self.snapshot();
            if let Some(result) = super::source_sync::response(
                &snapshot,
                &self.config.path,
                self.config.page_size,
                path,
                query,
            ) {
                return match result {
                    Ok(body) => HttpReply::json(200, body),
                    Err(_) => HttpReply::error(400, "invalid_source_cursor"),
                };
            }
        }
        if path == self.config.path {
            let params: BTreeMap<_, _> = query
                .split('&')
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.split_once('='))
                .collect();
            let offset_key = if self.config.profile == DriverProfile::Scim {
                "startIndex"
            } else if self.config.profile == DriverProfile::GraphDirectory {
                "$skiptoken"
            } else {
                "offset"
            };
            let start = match params.get(offset_key) {
                None => {
                    if self.config.profile == DriverProfile::Scim {
                        1
                    } else {
                        0
                    }
                }
                Some(raw) => match raw.parse::<usize>() {
                    Ok(value) => value,
                    Err(_) => return HttpReply::error(400, "invalid_cursor"),
                },
            };
            let offset = if self.config.profile == DriverProfile::Scim {
                if start == 0 {
                    return HttpReply::error(400, "invalid_cursor");
                }
                start - 1
            } else {
                start
            };
            if offset > self.rows.len() {
                return HttpReply::error(400, "invalid_cursor");
            }
            let rows: Vec<_> = self
                .rows
                .values()
                .skip(offset)
                .take(self.config.page_size)
                .cloned()
                .collect();
            let next = if offset + rows.len() < self.rows.len() {
                Some(format!(
                    "{}?{}={}",
                    self.config.path,
                    offset_key,
                    offset + rows.len() + usize::from(self.config.profile == DriverProfile::Scim)
                ))
            } else {
                None
            };
            let body = match self.config.profile {
                DriverProfile::Scim => {
                    json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:ListResponse"],"startIndex":start,"itemsPerPage":rows.len(),"totalResults":self.rows.len(),"Resources":rows})
                }
                DriverProfile::GraphDirectory => {
                    let mut v = json!({"value":rows});
                    if let Some(next) = next {
                        v["@odata.nextLink"] = json!(next);
                    }
                    v
                }
                _ => json!({"records":rows,"offset":offset,"total":self.rows.len(),"next":next}),
            };
            HttpReply::json(200, body)
        } else if let Some(id) = path.strip_prefix(&format!("{}/", self.config.path)) {
            self.rows
                .get(id)
                .map(|r| HttpReply::json(200, r.clone()))
                .unwrap_or_else(|| HttpReply::error(404, "not_found"))
        } else {
            HttpReply::error(404, "unknown_operation")
        }
    }
    fn plan_mutation(
        &self,
        req: &HttpRequest,
        path: &str,
    ) -> Result<(String, Option<Value>, HttpReply), HttpReply> {
        if self.config.profile == DriverProfile::Soap {
            if req.method != "POST" || path != self.config.path {
                return Err(HttpReply::error(404, "unknown_operation"));
            }
            return super::soap::mutation(
                &req.body,
                &self.rows,
                self.config.protected_read.is_some(),
            );
        }
        if self.config.system == "public-dev-fulfillment"
            && req.method == "POST"
            && path == "/grants/batch"
        {
            let items = req.body["items"]
                .as_array()
                .ok_or_else(|| HttpReply::error(400, "invalid_batch"))?;
            if items.len() != 2
                || items[0]["id"] != "connected-item"
                || items[1]["id"] != "locked-item"
                || !items.iter().all(|item| item["enabled"] == true)
            {
                return Err(HttpReply::error(400, "invalid_batch"));
            }
            let mut row = self
                .rows
                .get("connected-item")
                .cloned()
                .ok_or_else(|| HttpReply::error(404, "not_found"))?;
            row["enabled"] = json!(true);
            return Ok((
                "connected-item".into(),
                Some(row),
                HttpReply::json(
                    207,
                    json!({"results":[{"id":"connected-item","status":200},{"id":"locked-item","status":409,"error":"role_locked"}]}),
                ),
            ));
        }
        if req.method == "POST" && path == self.config.path {
            let mut row = req.body.clone();
            let Some(id) = row
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| valid_id(s))
                .map(str::to_owned)
                .or_else(|| {
                    (self.config.profile == DriverProfile::Scim)
                        .then(|| format!("account-{}", self.journal.len() + 1))
                })
            else {
                return Err(HttpReply::error(400, "missing_stable_id"));
            };
            if !row.is_object() {
                return Err(HttpReply::error(400, "invalid_record"));
            }
            row["id"] = json!(id);
            if self.rows.contains_key(&id)
                || self.rows.values().any(|other| {
                    ["externalId", "userName"]
                        .iter()
                        .any(|key| row.get(key).is_some() && row.get(key) == other.get(key))
                })
            {
                return Err(HttpReply::error(409, "duplicate_account"));
            }
            if self.config.profile == DriverProfile::Scim
                && (!valid_scim(&row) || row["active"].as_bool().is_none())
            {
                return Err(HttpReply::error(400, "invalid_scim_user"));
            }
            return Ok((id, Some(row.clone()), HttpReply::json(201, row)));
        }
        let Some(id) = path
            .strip_prefix(&format!("{}/", self.config.path))
            .filter(|id| valid_id(id))
        else {
            return Err(HttpReply::error(404, "unknown_operation"));
        };
        let Some(existing) = self.rows.get(id) else {
            if req.method == "PUT"
                && self.config.profile != DriverProfile::Scim
                && req.body.is_object()
                && req.body["id"] == json!(id)
            {
                return Ok((
                    id.into(),
                    Some(req.body.clone()),
                    HttpReply::json(201, req.body.clone()),
                ));
            }
            return Err(HttpReply::error(404, "not_found"));
        };
        if req.method == "DELETE" {
            return Ok((id.into(), None, HttpReply::json(204, Value::Null)));
        }
        let mut row = existing.clone();
        if self.config.profile == DriverProfile::Scim {
            if req.method != "PATCH"
                || req.body["schemas"] != json!(["urn:ietf:params:scim:api:messages:2.0:PatchOp"])
            {
                return Err(HttpReply::error(400, "invalid_scim_patch"));
            }
            let Some(ops) = req.body["Operations"]
                .as_array()
                .filter(|ops| ops.len() == 1)
            else {
                return Err(HttpReply::error(400, "invalid_scim_patch"));
            };
            if !ops[0]["op"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("replace"))
                || ops[0]["path"] != "active"
                || !ops[0]["value"].is_boolean()
            {
                return Err(HttpReply::error(400, "invalid_scim_patch"));
            }
            row["active"] = ops[0]["value"].clone();
        } else {
            if !matches!(req.method.as_str(), "PUT" | "PATCH") {
                return Err(HttpReply::error(405, "method_not_allowed"));
            }
            let Some(fields) = req.body.as_object() else {
                return Err(HttpReply::error(400, "invalid_record"));
            };
            if fields.contains_key("id") && fields["id"] != json!(id) {
                return Err(HttpReply::error(400, "immutable_id"));
            }
            for (key, value) in fields {
                row[key] = value.clone();
            }
        }
        Ok((id.into(), Some(row.clone()), HttpReply::json(200, row)))
    }
}
fn valid_scim(row: &Value) -> bool {
    row["schemas"]
        .as_array()
        .is_some_and(|a| a.contains(&json!("urn:ietf:params:scim:schemas:core:2.0:User")))
        && row["userName"].as_str().is_some()
        && row["externalId"].as_str().is_some()
}

struct HttpRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}
fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, HttpReply> {
    let stage = std::cell::Cell::new("invalid_http_request_line");
    let fail = || HttpReply::error(400, stage.get());
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).map_err(|_| fail())?;
    if first.len() > 2048 {
        return Err(fail());
    }
    let words: Vec<_> = first.split_whitespace().collect();
    if words.len() != 3
        || words[2] != "HTTP/1.1"
        || !words[1].starts_with('/')
        || words[1].starts_with("//")
        || words[1].contains(['#', '\\'])
    {
        return Err(fail());
    }
    stage.set("invalid_http_headers");
    let method = words[0].to_string();
    let path = words[1].to_string();
    let mut headers = BTreeMap::new();
    let mut total = first.len();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|_| fail())?;
        total += line.len();
        if total > MAX_HEADER || line.is_empty() {
            return Err(fail());
        }
        if line == "\r\n" {
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(fail());
        };
        let key = key.to_ascii_lowercase();
        if headers.insert(key, value.trim().to_string()).is_some() {
            return Err(fail());
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err(fail());
    }
    let length = match headers.get("content-length") {
        Some(value) => value.parse::<usize>().map_err(|_| fail())?,
        None => 0,
    };
    if length > MAX_BODY {
        return Err(HttpReply::error(413, "body_limit"));
    }
    stage.set("invalid_http_body");
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).map_err(|_| fail())?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        match headers.get("content-type").map(String::as_str) {
            Some(s)
                if s.starts_with("application/json") || s.starts_with("application/scim+json") =>
            {
                serde_json::from_slice(&bytes).map_err(|_| HttpReply::error(400, "invalid_json"))?
            }
            Some(s) if s.starts_with("text/xml") => {
                Value::String(String::from_utf8(bytes).map_err(|_| fail())?)
            }
            _ => return Err(HttpReply::error(415, "unsupported_content_type")),
        }
    };
    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}
fn write_reply(stream: &mut TcpStream, reply: &HttpReply) -> std::io::Result<()> {
    let body = if reply.status == 204 {
        String::new()
    } else if reply.xml {
        reply.body.as_str().unwrap_or_default().to_owned()
    } else {
        reply.body.to_string()
    };
    let kind = if reply.xml {
        "text/xml; charset=utf-8"
    } else {
        "application/json"
    };
    write!(
        stream,
        "HTTP/1.1 {} Result\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.status,
        kind,
        body.len(),
        body
    )?;
    stream.flush()
}

/// Hidden CLI entry point. Never expose this control pipe as an HTTP tool.
pub fn serve_stdio() -> DriverResult<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut service: Option<LocalService> = None;
    for line in stdin.lock().lines() {
        let line = line?;
        if line.len() > 1024 * 1024 {
            return Err(DriverError::Invalid("Control message limit".into()));
        }
        let request: ControlRequest = serde_json::from_str(&line)?;
        let shutdown = matches!(request, ControlRequest::Shutdown);
        let result: DriverResult<Value> = (|| match request {
            ControlRequest::Start { config } => {
                if service.is_some() {
                    return Err(DriverError::Invalid("Already started".into()));
                }
                let started = LocalService::start(config)?;
                let value = json!({"origin":started.origin()});
                service = Some(started);
                Ok(value)
            }
            ControlRequest::Issue { permit } => {
                service
                    .as_ref()
                    .ok_or_else(|| DriverError::Invalid("Not started".into()))?
                    .issue(permit)?;
                Ok(Value::Null)
            }
            ControlRequest::Advance {
                tick,
                event,
                updates,
            } => {
                service
                    .as_ref()
                    .ok_or_else(|| DriverError::Invalid("Not started".into()))?
                    .advance(tick, event, updates)?;
                Ok(json!({"tick":tick}))
            }
            ControlRequest::Inspect => Ok(serde_json::to_value(
                service
                    .as_ref()
                    .ok_or_else(|| DriverError::Invalid("Not started".into()))?
                    .inspect()?,
            )?),
            ControlRequest::Shutdown => Ok(Value::Null),
        })();
        let reply = match result {
            Ok(result) => ControlReply {
                ok: true,
                result: Some(result),
                error: None,
            },
            Err(_) => ControlReply {
                ok: false,
                result: None,
                error: Some("Driver control rejected".into()),
            },
        };
        serde_json::to_writer(&mut stdout, &reply)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
        if shutdown {
            break;
        }
    }
    Ok(())
}
