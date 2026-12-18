# Native v6 Dev drivers

`ib_v6::drivers` provides independent source and target processes. The hidden
`identitybench v6 target-service` command accepts newline JSON on inherited stdin
and returns newline JSON on stdout. `ServiceProcess` privately launches it, issues
write permits, advances the virtual clock, and observes its owned state. This is
local Dev protocol evidence. It does not establish ranked process/network isolation.

The HTTP data plane binds `127.0.0.1` on a fresh port. Credentials are delivered over
the private pipe, require an exact `X-IB-Partition`, and independently grant read
and write. An HTTP request cannot inject source events, inspect a journal, reset
state, or issue a write permit. The client pins a numeric loopback destination,
does not follow redirects, and uses bounded request and response bodies.

Each write requires `X-IB-Operation` matching a scheduler-issued `WritePermit`.
The permit binds method, path, canonical request body, program digest, run, branch,
causal input, authenticated writer, sync, global order and virtual tick. A pending
earlier operation fences later writes. Advancing time invalidates pending permits.
An exact retry returns its stored response with one journal entry; a changed
payload under the same operation returns 409. The trusted scheduler must check
global order and issuance across processes. The observer independently reconstructs
every target from its initial records plus append-only mutation records and compares
that reconstruction with service-owned readback. This Dev implementation commits
in memory; it does not claim crash-durable storage.

| Profile | Exercised contract | Explicit boundary |
| --- | --- | --- |
| `paginated_rest` | HTTP JSON GET, offset paging, keyed GET, POST, PUT upsert, PATCH, DELETE | Synthetic documented API, not a vendor adapter |
| `scim` | SCIM ListResponse, 1-based paging, create User, replace `active` PatchOp | Subset of RFC 7644, not complete SCIM conformance |
| `graph_directory` | JSON `value`, `$skiptoken`, `@odata.nextLink`, scoped updates | Graph-shaped HTTP JSON; **not AD/LDAP** |
| `ciam` | HTTP JSON records isolated by tenant partition and scoped credentials | **Not an OIDC issuer or CIAM authentication implementation** |
| `soap` | SOAP 1.1 XML envelopes, named ListAccounts/GetAccount/SetAccountActive, typed boolean and correlation ID | IdentityBench contract; not a Workday or scheduling vendor WSDL |
| JDBC companion | Real pinned H2 JDBC driver, typed parameterized SQL, independent database readback | H2 fixture; no PeopleSoft, Oracle or PostgreSQL fidelity claim |

All profiles document bounded errors. REST errors use
`{"error":{"code":"invalid_partition"}}` with 403; absent credentials return 401,
invalid paging returns 400, an absent account returns 404, and an idempotency
conflict returns 409. SOAP application faults use a SOAP Fault envelope with 500.

A REST success fixture is GET `/records?offset=0`, returning
`{"records":[{"id":"a","active":false}],"offset":0,"total":1,"next":null}`.
SCIM GET `/records?startIndex=1` returns `schemas`, `Resources`, `startIndex`,
`itemsPerPage` and `totalResults`. A SOAP read body is:

```xml
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body><ListAccounts xmlns="urn:identitybench:v6:directory"><offset>0</offset></ListAccounts></s:Body>
</s:Envelope>
```

`SetAccountActive` takes `id`, `active` (`true`/`false`) and `correlationId`.
The response contains typed `<Field name="…" type="boolean|string|number|null|json">`
values. The actual XML parser rejects DTDs, entity declarations and unsupported
mixed content. Use `soap_request` to build the documented request safely.

## Real JDBC proof

The Java companion uses the public H2 2.3.232 driver from Maven Central, SHA-256
`8dae62d22db8982c3dcb3826edb9c727c5d302063a67eef7d63d82de401f07d3`.
It is optional local tooling, not a bundled JAR. Install a JDK supporting Java source
launch (Java 21 was exercised), then run from the repository root:

```sh
IDENTITYBENCH_H2_JAR="$(examples/v6/drivers/fetch-h2.sh)" \
  cargo test -p ib-v6 drivers::tests::real_jdbc_typed_boundary_paging_resume_and_atomic_write \
  --locked -- --ignored --exact
```

Set `IDENTITYBENCH_JAVA` to an absolute Java path when `/usr/bin/java` is not the JDK.
`JdbcCompanion::launch` verifies the JAR bytes before starting Java, fixes
`America/Chicago`, and fingerprints the companion source, JDBC/DB versions, query
and keyset paging contract. Its private stdio operations expose a fixed query and
fixed typed writes; they do not accept arbitrary SQL or remote JDBC URLs.

The fixture crosses the 2030-03-10 daylight-saving boundary with typed `DATE` and
`TIMESTAMP WITH TIME ZONE`, a NULL open-ended interval, equal-watermark rows with
an ID tie-breaker, a future effective date, a one-row page and a resumed delta.
A target `MERGE` and its append-only idempotency journal commit in one database
transaction. An observer uses a separate JDBC connection to query the real target
and journal tables. A scoped read-only bridge rejects writes. No secret is needed
for this isolated disposable H2 database.

H2's [typed JDBC documentation](https://h2database.com/html/datatypes.html)
describes the DATE and offset timestamp mappings used here.
