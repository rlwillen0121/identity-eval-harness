//! Isolated local Dev services and their real HTTP data plane.
//!
//! These listeners establish protocol/data-plane evidence, not ranked host isolation.
//! Control, event injection and observation use a private inherited stdio pipe.
mod client;
pub mod issuer_auth;
mod jdbc;
mod observer;
mod process;
mod protected_read;
mod public;
#[cfg(unix)]
mod retained;
mod server;
mod soap;
pub mod source_sync;
#[cfg(unix)]
pub(crate) mod transport;
mod types;

use serde_json::Value;

pub use client::{DriverClient, DriverResponse};
pub use jdbc::{
    H2_SHA256, H2_VERSION, JdbcCompanion, JdbcFingerprint, JdbcMutation, JdbcObservation,
};
pub use observer::{Observation, verify_observation};
pub use process::ServiceProcess;
pub use protected_read::{
    ProtectedReadReceipt, ProtectedReadRequest, ProtectedReadScope, ProtectedResource,
    verify_protected_read,
};
pub(crate) use public::verify_source_readback;
pub use public::{
    PublicSourceRead, profile_from_name, read_all, read_public_source, read_public_source_observed,
    read_public_source_sync_observed,
};
pub use server::{LocalService, serve_stdio};
pub use soap::soap_request;
/// Parse records from a native SOAP ListAccounts or GetAccount response.
pub fn parse_soap_records(xml: &str) -> DriverResult<(Vec<Value>, Option<usize>)> {
    soap::parse_records(xml)
}
#[cfg(unix)]
pub use transport::{replay_with_retention, serve_driver_transport, verify_retained_replay};
pub use types::*;

#[cfg(test)]
mod tests;
