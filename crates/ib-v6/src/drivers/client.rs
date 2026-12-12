#[cfg(unix)]
use super::transport::{SchedulerRequest, rpc};
use super::types::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverResponse {
    pub status: u16,
    pub body: Value,
    pub wire_bytes: usize,
}
/// Destination-pinned loopback client. No redirects, proxies, ambient cookies or DNS.
#[derive(Clone)]
pub struct DriverClient {
    destination: Destination,
    bearer: String,
    partition: String,
}
#[derive(Clone)]
enum Destination {
    Loopback(SocketAddr),
    #[cfg(unix)]
    Transport {
        scheduler: PathBuf,
        service: String,
    },
}

impl DriverClient {
    pub fn new(origin: &str, bearer: &str, partition: &str) -> DriverResult<Self> {
        let address: SocketAddr = origin
            .strip_prefix("http://")
            .ok_or_else(|| DriverError::Invalid("Expected local HTTP origin".into()))?
            .parse()
            .map_err(|_| DriverError::Invalid("Expected numeric loopback origin".into()))?;
        if !address.ip().is_loopback()
            || [bearer, partition]
                .iter()
                .any(|s| s.is_empty() || s.contains(['\r', '\n']))
        {
            return Err(DriverError::Invalid(
                "Invalid driver destination or credential scope".into(),
            ));
        }
        Ok(Self {
            destination: Destination::Loopback(address),
            bearer: bearer.into(),
            partition: partition.into(),
        })
    }
    #[cfg(unix)]
    pub(super) fn over_transport(scheduler: PathBuf, service: String, bearer: &str) -> Self {
        Self {
            destination: Destination::Transport { scheduler, service },
            bearer: bearer.into(),
            partition: String::new(),
        }
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        operation_id: Option<&str>,
    ) -> DriverResult<DriverResponse> {
        if !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE")
            || !path.starts_with('/')
            || path.contains(['\r', '\n', ' '])
            || operation_id.is_some_and(|s| s.contains(['\r', '\n']))
        {
            return Err(DriverError::Invalid("Invalid driver request".into()));
        }
        let address = match &self.destination {
            Destination::Loopback(address) => address,
            #[cfg(unix)]
            Destination::Transport { scheduler, service } => {
                let frame = SchedulerRequest::Request {
                    service: service.clone(),
                    credential: self.bearer.clone(),
                    method: method.into(),
                    path: path.into(),
                    body: body.cloned(),
                    operation_id: operation_id.map(str::to_owned),
                };
                return Ok(serde_json::from_value(rpc(scheduler, &frame)?)?);
            }
        };
        let mut stream = TcpStream::connect_timeout(address, Duration::from_secs(5))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let xml = body.is_some_and(Value::is_string);
        let data = match body {
            Some(Value::String(s)) => s.clone(),
            Some(value) => value.to_string(),
            None => String::new(),
        };
        let operation = operation_id
            .map(|id| format!("X-IB-Operation: {id}\r\n"))
            .unwrap_or_default();
        let content_type = if xml {
            "text/xml; charset=utf-8"
        } else {
            "application/json"
        };
        let header = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nX-IB-Partition: {}\r\n{operation}Content-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            address,
            self.bearer,
            self.partition,
            data.len()
        );
        let sent_bytes = header.len() + data.len();
        let request = format!("{header}{data}");
        stream.write_all(request.as_bytes())?;
        stream.flush()?;
        let mut response = vec![];
        let header_end = loop {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte)?;
            response.push(byte[0]);
            if response.ends_with(b"\r\n\r\n") {
                break response.len();
            }
            if response.len() > 8192 {
                return Err(DriverError::Invalid(
                    "Driver HTTP header exceeds limit".into(),
                ));
            }
        };
        let header_text = std::str::from_utf8(&response)
            .map_err(|_| DriverError::Invalid("Invalid HTTP header encoding".into()))?;
        let length = header_text
            .lines()
            .find_map(|line| {
                line.split_once(':')
                    .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                    .map(|(_, value)| value.trim())
            })
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| DriverError::Invalid("Missing bounded response length".into()))?;
        if length > 1024 * 1024 {
            return Err(DriverError::Invalid("Driver response exceeds limit".into()));
        }
        response.resize(header_end + length, 0);
        stream.read_exact(&mut response[header_end..])?;
        if response.len() > 1024 * 1024 {
            return Err(DriverError::Invalid("Driver response exceeds limit".into()));
        }
        let text = std::str::from_utf8(&response)
            .map_err(|_| DriverError::Invalid("Invalid HTTP response encoding".into()))?;
        let (headers, data) = text
            .split_once("\r\n\r\n")
            .ok_or_else(|| DriverError::Invalid("Invalid HTTP response".into()))?;
        let status = headers
            .lines()
            .next()
            .and_then(|s| s.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| DriverError::Invalid("Invalid HTTP response status".into()))?;
        let body = if data.is_empty() {
            Value::Null
        } else if headers
            .lines()
            .any(|s| s.to_ascii_lowercase().starts_with("content-type: text/xml"))
        {
            Value::String(data.into())
        } else {
            serde_json::from_str(data)?
        };
        Ok(DriverResponse {
            status,
            body,
            wire_bytes: sent_bytes + response.len(),
        })
    }
}
