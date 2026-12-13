//! A documented SOAP 1.1 subset; not a vendor WSDL compatibility claim.
use super::server::HttpReply;
use quick_xml::{Reader, XmlVersion, events::Event};
use serde_json::{Value, json};
use std::collections::BTreeMap;
const NS: &str = "urn:identitybench:v6:directory";
struct Operation {
    name: String,
    fields: BTreeMap<String, String>,
}
fn parse(body: &Value) -> Result<Operation, ()> {
    let xml = body.as_str().ok_or(())?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = vec![];
    let mut fields = BTreeMap::new();
    let mut name = None;
    let mut namespaces: Vec<BTreeMap<String, String>> = vec![];
    loop {
        match reader.read_event().map_err(|_| ())? {
            Event::Start(e) => {
                let local = String::from_utf8(e.local_name().as_ref().to_vec()).map_err(|_| ())?;
                let qualified = String::from_utf8(e.name().as_ref().to_vec()).map_err(|_| ())?;
                let mut bindings = namespaces.last().cloned().unwrap_or_default();
                for a in e.attributes() {
                    let a = a.map_err(|_| ())?;
                    let key = std::str::from_utf8(a.key.as_ref()).map_err(|_| ())?;
                    if key == "xmlns" {
                        bindings.insert(
                            String::new(),
                            a.normalized_value(XmlVersion::Implicit1_0)
                                .map_err(|_| ())?
                                .into_owned(),
                        );
                    } else if let Some(prefix) = key.strip_prefix("xmlns:") {
                        bindings.insert(
                            prefix.to_owned(),
                            a.normalized_value(XmlVersion::Implicit1_0)
                                .map_err(|_| ())?
                                .into_owned(),
                        );
                    } else {
                        return Err(());
                    }
                }
                let prefix = qualified.split_once(':').map(|(p, _)| p).unwrap_or("");
                let namespace = bindings.get(prefix).map(String::as_str).unwrap_or("");
                if namespace
                    != if stack.len() < 2 {
                        "http://schemas.xmlsoap.org/soap/envelope/"
                    } else {
                        NS
                    }
                {
                    return Err(());
                }
                if stack.len() == 3 {
                    let raw = reader
                        .read_text(e.name())
                        .map_err(|_| ())?
                        .decode()
                        .map_err(|_| ())?;
                    let text = quick_xml::escape::unescape(&raw)
                        .map_err(|_| ())?
                        .into_owned();
                    if fields.insert(local, text).is_some() {
                        return Err(());
                    }
                    continue;
                }
                namespaces.push(bindings);
                if stack.is_empty() && local != "Envelope" {
                    return Err(());
                }
                if stack.len() == 1 && local != "Body" {
                    return Err(());
                }
                if stack.len() == 2 {
                    if name.is_some() {
                        return Err(());
                    }
                    name = Some(local.clone());
                }
                if stack.len() > 3 {
                    return Err(());
                }
                stack.push(local);
            }
            Event::Text(t) => {
                if stack.len() == 4 {
                    let text = t.xml_content(XmlVersion::Explicit1_1).map_err(|_| ())?;
                    let text = quick_xml::escape::unescape(&text)
                        .map_err(|_| ())?
                        .into_owned();
                    let key = stack.last().ok_or(())?.clone();
                    if fields.insert(key, text).is_some() {
                        return Err(());
                    }
                } else if !t
                    .xml_content(XmlVersion::Explicit1_1)
                    .map_err(|_| ())?
                    .trim()
                    .is_empty()
                {
                    return Err(());
                }
            }
            Event::End(e) => {
                let local = String::from_utf8(e.local_name().as_ref().to_vec()).map_err(|_| ())?;
                namespaces.pop().ok_or(())?;
                if stack.pop().as_deref() != Some(local.as_str()) {
                    return Err(());
                }
            }
            Event::Decl(_) => {}
            Event::Eof => break,
            // DTDs, entities, comments, processing instructions and empty mixed schemas are rejected.
            _ => return Err(()),
        }
    }
    if !stack.is_empty() || !namespaces.is_empty() {
        return Err(());
    }
    Ok(Operation {
        name: name.ok_or(())?,
        fields,
    })
}
fn envelope(value: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body>{value}</s:Body></s:Envelope>"
    )
}
fn escape(value: &str) -> String {
    quick_xml::escape::escape(value).into_owned()
}
pub(super) fn protected_read_request(body: &Value) -> Result<super::ProtectedReadRequest, ()> {
    let op = parse(body)?;
    if op.name != "ReadProtectedResource" {
        return Err(());
    }
    serde_json::to_value(op.fields)
        .and_then(serde_json::from_value)
        .map_err(|_| ())
}

pub(super) fn protected_read_reply(status: u16, receipt: &Value) -> HttpReply {
    HttpReply::xml(
        status,
        envelope(&format!(
            "<ReadProtectedResourceResponse xmlns=\"{NS}\"><receipt>{}</receipt></ReadProtectedResourceResponse>",
            escape(&receipt.to_string())
        )),
    )
}

pub(super) fn parse_protected_read_reply(body: &Value) -> Result<Value, ()> {
    let op = parse(body)?;
    if op.name != "ReadProtectedResourceResponse" || op.fields.len() != 1 {
        return Err(());
    }
    serde_json::from_str(op.fields.get("receipt").ok_or(())?).map_err(|_| ())
}

fn fault(code: &str) -> HttpReply {
    HttpReply::xml(
        500,
        envelope(&format!(
            "<s:Fault><faultcode>s:Client</faultcode><faultstring>{}</faultstring></s:Fault>",
            escape(code)
        )),
    )
}
fn record_xml(row: &Value) -> String {
    let fields = row
        .as_object()
        .into_iter()
        .flat_map(|m| m.iter())
        .map(|(key, value)| {
            let (kind, text) = match value {
                Value::Null => ("null", String::new()),
                Value::Bool(v) => ("boolean", v.to_string()),
                Value::Number(v) => ("number", v.to_string()),
                Value::String(v) => ("string", v.clone()),
                _ => ("json", value.to_string()),
            };
            format!(
                "<Field name=\"{}\" type=\"{}\">{}</Field>",
                escape(key),
                kind,
                escape(&text)
            )
        })
        .collect::<String>();
    format!("<Account>{fields}</Account>")
}
pub(crate) fn is_read(body: &Value) -> bool {
    parse(body).is_ok_and(|op| matches!(op.name.as_str(), "ListAccounts" | "GetAccount"))
}
pub(crate) fn read(body: &Value, rows: &BTreeMap<String, Value>, page_size: usize) -> HttpReply {
    let Ok(op) = parse(body) else {
        return fault("Malformed SOAP envelope");
    };
    match op.name.as_str() {
        "ListAccounts" => {
            let offset = match op.fields.get("offset") {
                None => 0,
                Some(s) => match s.parse::<usize>() {
                    Ok(v) => v,
                    Err(_) => return fault("Invalid offset"),
                },
            };
            if offset > rows.len() {
                return fault("Invalid offset");
            }
            let selected = rows
                .values()
                .skip(offset)
                .take(page_size)
                .map(record_xml)
                .collect::<String>();
            let next = if offset + page_size < rows.len() {
                (offset + page_size).to_string()
            } else {
                String::new()
            };
            HttpReply::xml(
                200,
                envelope(&format!(
                    "<ListAccountsResponse xmlns=\"{NS}\"><total>{}</total><next>{next}</next>{selected}</ListAccountsResponse>",
                    rows.len()
                )),
            )
        }
        "GetAccount" => {
            let Some(row) = op.fields.get("id").and_then(|id| rows.get(id)) else {
                return fault("Account not found");
            };
            HttpReply::xml(
                200,
                envelope(&format!(
                    "<GetAccountResponse xmlns=\"{NS}\">{}</GetAccountResponse>",
                    record_xml(row)
                )),
            )
        }
        _ => fault("Unknown SOAP operation"),
    }
}
pub(crate) fn mutation(
    body: &Value,
    rows: &BTreeMap<String, Value>,
    scoped_grants: bool,
) -> Result<(String, Option<Value>, HttpReply), HttpReply> {
    let op = parse(body).map_err(|_| fault("Malformed SOAP envelope"))?;
    if op.name == "SetAccountEnabled" {
        let scoped = scoped_grants && op.fields.len() == 8;
        if op.fields.len() != 6 && !scoped {
            return Err(fault("Expected typed grant fields"));
        }
        let id = op
            .fields
            .get("id")
            .filter(|id| super::types::valid_id(id))
            .ok_or_else(|| fault("Invalid id"))?;
        let enabled = match op.fields.get("enabled").map(String::as_str) {
            Some("true") => true,
            Some("false") => false,
            _ => return Err(fault("Expected typed boolean")),
        };
        let person = op
            .fields
            .get("person")
            .ok_or_else(|| fault("Missing person"))?;
        let target = op
            .fields
            .get("target")
            .ok_or_else(|| fault("Missing target"))?;
        let resource = op
            .fields
            .get("resource")
            .ok_or_else(|| fault("Missing resource"))?;
        let correlation = op
            .fields
            .get("correlationId")
            .ok_or_else(|| fault("Missing correlationId"))?;
        let mut row =
            json!({"id":id,"person":person,"target":target,"resource":resource,"enabled":enabled});
        if scoped {
            for field in ["account", "operation"] {
                let value = op
                    .fields
                    .get(field)
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| fault("Missing scoped grant field"))?;
                row[field] = json!(value);
            }
        }
        let reply = HttpReply::xml(
            200,
            envelope(&format!(
                "<SetAccountEnabledResponse xmlns=\"{NS}\"><correlationId>{}</correlationId>{}</SetAccountEnabledResponse>",
                escape(correlation),
                record_xml(&row)
            )),
        );
        return Ok((id.clone(), Some(row), reply));
    }
    if op.name != "SetAccountActive"
        || op.fields.len() != 3
        || !op.fields.contains_key("correlationId")
    {
        return Err(fault("Expected SetAccountActive with correlationId"));
    }
    let id = op.fields.get("id").ok_or_else(|| fault("Missing id"))?;
    let active = match op.fields.get("active").map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => return Err(fault("Expected typed boolean")),
    };
    let mut row = rows
        .get(id)
        .cloned()
        .ok_or_else(|| fault("Account not found"))?;
    row["active"] = json!(active);
    let reply = HttpReply::xml(
        200,
        envelope(&format!(
            "<SetAccountActiveResponse xmlns=\"{NS}\"><correlationId>{}</correlationId>{}</SetAccountActiveResponse>",
            escape(&op.fields["correlationId"]),
            record_xml(&row)
        )),
    );
    Ok((id.clone(), Some(row), reply))
}
/// Build the exact documented SOAP request; caller supplies scheduler operation as correlation ID.
pub fn soap_request(operation: &str, fields: &BTreeMap<String, String>) -> Value {
    let content = fields
        .iter()
        .map(|(k, v)| format!("<{k}>{}</{k}>", escape(v)))
        .collect::<String>();
    Value::String(envelope(&format!(
        "<{operation} xmlns=\"{NS}\">{content}</{operation}>"
    )))
}

pub(crate) fn parse_records(xml: &str) -> super::DriverResult<(Vec<Value>, Option<usize>)> {
    let fail = || super::DriverError::Invalid("Invalid SOAP record projection".into());
    let mut reader = Reader::from_str(xml);
    let mut rows = vec![];
    let mut current = None;
    let mut next = None;
    loop {
        match reader.read_event().map_err(|_| fail())? {
            Event::Start(e) => match e.local_name().as_ref() {
                b"Fault" => return Err(fail()),
                b"Account" => {
                    if current.is_some() {
                        return Err(fail());
                    }
                    current = Some(serde_json::Map::new());
                }
                b"Field" => {
                    let mut name = None;
                    let mut kind = None;
                    for attr in e.attributes() {
                        let attr = attr.map_err(|_| fail())?;
                        // Match the frozen v6 writer and reader. Attribute normalization
                        // would collapse distinct record keys containing literal whitespace.
                        let raw = std::str::from_utf8(attr.value.as_ref()).map_err(|_| fail())?;
                        let value = quick_xml::escape::unescape(raw)
                            .map_err(|_| fail())?
                            .into_owned();
                        match attr.key.as_ref() {
                            b"name" => name = Some(value),
                            b"type" => kind = Some(value),
                            _ => return Err(fail()),
                        }
                    }
                    let raw = reader
                        .read_text(e.name())
                        .map_err(|_| fail())?
                        .decode()
                        .map_err(|_| fail())?;
                    let text = quick_xml::escape::unescape(&raw).map_err(|_| fail())?;
                    let value = match kind.as_deref() {
                        Some("string") => json!(text.as_ref()),
                        Some("boolean" | "number" | "json") => {
                            serde_json::from_str(text.as_ref()).map_err(|_| fail())?
                        }
                        Some("null") => Value::Null,
                        _ => return Err(fail()),
                    };
                    if current
                        .as_mut()
                        .ok_or_else(fail)?
                        .insert(name.ok_or_else(fail)?, value)
                        .is_some()
                    {
                        return Err(fail());
                    }
                }
                b"next" => {
                    let text = reader
                        .read_text(e.name())
                        .map_err(|_| fail())?
                        .decode()
                        .map_err(|_| fail())?;
                    if !text.is_empty() {
                        next = Some(text.parse().map_err(|_| fail())?);
                    }
                }
                _ => {}
            },
            Event::End(e) if e.local_name().as_ref() == b"Account" => {
                rows.push(Value::Object(current.take().ok_or_else(fail)?))
            }
            Event::DocType(_) => return Err(fail()),
            Event::Eof => break,
            _ => {}
        }
    }
    if current.is_some() {
        return Err(fail());
    }
    Ok((rows, next))
}

pub(crate) fn correlation_matches(body: &Value, operation: &str) -> bool {
    parse(body).is_ok_and(|op| {
        op.fields
            .get("correlationId")
            .is_some_and(|id| id == operation)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soap_preserves_v6_record_keys_in_existing_and_new_xml() {
        // The original v6 writer emitted literal whitespace inside field names.
        let original = "<Account>\
            <Field name=\"first name\" type=\"string\">A</Field>\
            <Field name=\"first\tname\" type=\"string\">B</Field>\
            <Field name=\"first\nname\" type=\"string\">C</Field>\
            <Field name=\"first\rname\" type=\"string\">D</Field>\
            <Field name=\"Prénom &amp; ID\" type=\"number\">12</Field>\
            </Account>";
        let row = json!({
            "first name": "A", "first\tname": "B", "first\nname": "C",
            "first\rname": "D", "Prénom & ID": 12
        });
        for xml in [original.to_owned(), record_xml(&row)] {
            let (rows, next) = parse_records(&xml).unwrap();
            assert_eq!(rows.as_slice(), std::slice::from_ref(&row));
            assert!(next.is_none());
        }
    }

    #[test]
    fn soap_rejects_duplicate_field_names_after_entity_decoding() {
        let xml = "<Account><Field name=\"a\tb\" type=\"string\">one</Field>\
                   <Field name=\"a&#x9;b\" type=\"string\">two</Field></Account>";
        assert!(parse_records(xml).is_err());
    }
}
