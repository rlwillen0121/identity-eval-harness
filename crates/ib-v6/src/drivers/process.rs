#[cfg(unix)]
use super::transport::{DriverTransport, SchedulerRequest, capture, rpc};
use super::types::*;
use super::{DriverClient, LocalService};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// Owns a local child or an operator-managed service. Neither control channel is a model tool.
pub struct ServiceProcess {
    backend: Backend,
    stopped: bool,
    source_mapping: Option<Value>,
    source_scope: Option<(String, String)>,
    source_consumer: super::source_sync::SyncConsumer,
    jdbc_source: Option<super::source_sync::JdbcSourceFeed>,
}
enum Backend {
    Child(ChildService),
    Fixture {
        service: LocalService,
        partition: String,
    },
    #[cfg(unix)]
    Transport {
        route: DriverTransport,
        service: String,
    },
}
struct ChildService {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    origin: String,
    partition: String,
}
impl ServiceProcess {
    pub fn launch(executable: &Path, args: &[&str], config: ServiceConfig) -> DriverResult<Self> {
        config.validate()?;
        #[cfg(unix)]
        if let Some(route) = DriverTransport::configured()? {
            if args != ["v6", "target-service"] {
                return Err(DriverError::Invalid(
                    "Unsupported native driver transport command".into(),
                ));
            }
            return Self::launch_transport(route, config);
        }
        Ok(Self {
            backend: Backend::Child(ChildService::launch(executable, args, config)?),
            stopped: false,
            source_mapping: None,
            source_scope: None,
            source_consumer: Default::default(),
            jdbc_source: None,
        })
    }

    // Federation sends native business operations through the same transport
    // as workforce when enabled, while standalone Dev fixtures remain local.
    pub(crate) fn fixture(config: ServiceConfig) -> DriverResult<Self> {
        #[cfg(unix)]
        if let Some(route) = DriverTransport::configured()? {
            return Self::launch_transport(route, config);
        }
        let partition = config.partition.clone();
        Ok(Self {
            backend: Backend::Fixture {
                service: LocalService::start(config)?,
                partition,
            },
            stopped: false,
            source_mapping: None,
            source_scope: None,
            source_consumer: Default::default(),
            jdbc_source: None,
        })
    }

    #[cfg(unix)]
    fn launch_transport(route: DriverTransport, config: ServiceConfig) -> DriverResult<Self> {
        let value = rpc(
            &route.scheduler,
            &SchedulerRequest::Start {
                config,
                capture: capture(),
            },
        )?;
        let service = value["service"]
            .as_str()
            .filter(|id| id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| {
                DriverError::Invalid("Invalid native driver transport readiness".into())
            })?
            .to_owned();
        Ok(Self {
            backend: Backend::Transport { route, service },
            stopped: false,
            source_mapping: None,
            source_scope: None,
            source_consumer: Default::default(),
            jdbc_source: None,
        })
    }

    pub fn origin(&self) -> Option<&str> {
        match &self.backend {
            Backend::Child(service) => Some(&service.origin),
            Backend::Fixture { service, .. } => Some(service.origin()),
            #[cfg(unix)]
            Backend::Transport { .. } => None,
        }
    }

    /// Configure the source contract once for this fork. Null is an invalid required
    /// mapping, not permission to fall back to the legacy automatic full reader.
    pub fn configure_source_sync(&mut self, mapping: Value, source: &str, partition: &str) {
        self.source_mapping = Some(mapping);
        self.source_scope = Some((source.to_owned(), partition.to_owned()));
    }

    pub fn configure_jdbc_source_sync(
        &mut self,
        mapping: Value,
        source: &crate::companies::PublicSource,
    ) -> DriverResult<()> {
        self.source_mapping = Some(mapping);
        self.source_scope = Some((source.system_id.clone(), source.partition.clone()));
        self.jdbc_source = Some(super::source_sync::JdbcSourceFeed::start(source)?);
        Ok(())
    }

    pub fn read_source_sync(
        &mut self,
        client: &DriverClient,
    ) -> Option<DriverResult<super::PublicSourceRead>> {
        self.source_mapping.as_ref().map(|mapping| {
            match serde_json::from_value::<super::source_sync::SyncMapping>(mapping.clone()) {
                Ok(mapping) => {
                    if let Some(source) = &mut self.jdbc_source {
                        return source.read(&mapping);
                    }
                    match self
                        .source_scope
                        .as_ref()
                        .map(|(source, partition)| (source.as_str(), partition.as_str()))
                    {
                        Some((source, partition)) => self
                            .source_consumer
                            .read_bound(client, &mapping, source, partition),
                        None => Ok(self.source_consumer.reject_mapping()),
                    }
                }
                Err(_) => Ok(self.jdbc_source.as_ref().map_or_else(
                    || self.source_consumer.reject_mapping(),
                    |source| source.reject_mapping(),
                )),
            }
        })
    }

    pub fn observe_jdbc_source(&mut self) -> Option<DriverResult<super::JdbcObservation>> {
        self.jdbc_source
            .as_mut()
            .map(super::source_sync::JdbcSourceFeed::observe)
    }

    pub fn pid(&self) -> Option<u32> {
        match &self.backend {
            Backend::Child(service) => Some(service.child.id()),
            Backend::Fixture { .. } => None,
            #[cfg(unix)]
            Backend::Transport { .. } => None,
        }
    }

    pub fn client(&self, credential: &str) -> DriverResult<DriverClient> {
        match &self.backend {
            Backend::Child(service) => {
                DriverClient::new(&service.origin, credential, &service.partition)
            }
            Backend::Fixture { service, partition } => {
                DriverClient::new(service.origin(), credential, partition)
            }
            #[cfg(unix)]
            Backend::Transport { route, service } => Ok(DriverClient::over_transport(
                route.scheduler.clone(),
                service.clone(),
                credential,
            )),
        }
    }

    pub fn issue(&mut self, permit: WritePermit) -> DriverResult<()> {
        match &mut self.backend {
            Backend::Child(service) => service.control(ControlRequest::Issue { permit })?,
            Backend::Fixture { service, .. } => return service.issue(permit),
            #[cfg(unix)]
            Backend::Transport { route, service } => rpc(
                &route.scheduler,
                &SchedulerRequest::Issue {
                    service: service.clone(),
                    permit,
                },
            )?,
        };
        Ok(())
    }

    pub fn advance(
        &mut self,
        tick: u64,
        event: impl Into<String>,
        updates: Vec<SourceUpdate>,
    ) -> DriverResult<()> {
        let event = event.into();
        match &mut self.backend {
            Backend::Child(service) => {
                service.control(ControlRequest::Advance {
                    tick,
                    event: event.clone(),
                    updates: updates.clone(),
                })?;
            }
            Backend::Fixture { service, .. } => {
                service.advance(tick, event.clone(), updates.clone())?
            }
            #[cfg(unix)]
            Backend::Transport { route, service } => {
                rpc(
                    &route.scheduler,
                    &SchedulerRequest::Advance {
                        service: service.clone(),
                        tick,
                        event: event.clone(),
                        updates: updates.clone(),
                    },
                )?;
            }
        };
        if let Some(source) = &mut self.jdbc_source {
            source.advance(tick, &event, &updates)?;
        }
        Ok(())
    }

    pub fn inspect(&mut self) -> DriverResult<DriverSnapshot> {
        let snapshot = match &mut self.backend {
            Backend::Child(service) => service.control(ControlRequest::Inspect)?,
            Backend::Fixture { service, .. } => return service.inspect(),
            #[cfg(unix)]
            Backend::Transport { route, service } => return route.inspect(service),
        };
        Ok(serde_json::from_value(snapshot)?)
    }

    pub fn stop(&mut self) -> DriverResult<()> {
        if self.stopped {
            return Ok(());
        }
        match &mut self.backend {
            Backend::Child(service) => {
                let result = service.control(ControlRequest::Shutdown);
                self.stopped = true;
                service.terminate()?;
                result?;
            }
            Backend::Fixture { service, .. } => {
                service.stop();
                self.stopped = true;
            }
            #[cfg(unix)]
            Backend::Transport { route, service } => {
                rpc(
                    &route.scheduler,
                    &SchedulerRequest::Shutdown {
                        service: service.clone(),
                    },
                )?;
                self.stopped = true;
            }
        }
        Ok(())
    }
}
impl Drop for ServiceProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        if matches!(self.backend, Backend::Transport { .. }) {
            let _ = self.stop();
        }
    }
}

impl ChildService {
    fn launch(executable: &Path, args: &[&str], config: ServiceConfig) -> DriverResult<Self> {
        let mut child = Command::new(executable)
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| DriverError::Invalid("Missing child control input".into()))?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| DriverError::Invalid("Missing child control output".into()))?,
        );
        let mut service = Self {
            child,
            input,
            output,
            origin: String::new(),
            partition: config.partition.clone(),
        };
        let value = service.control(ControlRequest::Start { config })?;
        service.origin = value["origin"]
            .as_str()
            .ok_or_else(|| DriverError::Invalid("Invalid child readiness response".into()))?
            .into();
        Ok(service)
    }

    fn terminate(&mut self) -> DriverResult<()> {
        let _ = self.child.kill();
        self.child.wait()?;
        Ok(())
    }

    fn control(&mut self, request: ControlRequest) -> DriverResult<Value> {
        serde_json::to_writer(&mut self.input, &request)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        let mut line = String::new();
        if self.output.read_line(&mut line)? == 0 || line.len() > 1024 * 1024 {
            return Err(DriverError::Invalid(
                "Driver control pipe unavailable".into(),
            ));
        }
        let reply: ControlReply = serde_json::from_str(&line)?;
        if !reply.ok {
            return Err(DriverError::Invalid("Driver control rejected".into()));
        }
        Ok(reply.result.unwrap_or(Value::Null))
    }
}

impl Drop for ChildService {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}
