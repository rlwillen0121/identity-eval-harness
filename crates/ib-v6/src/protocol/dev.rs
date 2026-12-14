//! Opt-in one-generation public Dev adapter. This deliberately makes no ranked admission,
//! vendor-maximum, raw-wire completeness, isolation or provider service-tier delivery claim.
use super::process_boundary::{BoundaryTransport, CliPins, ProcessCall, ProcessVerdict};
use super::*;
use anyhow::{Result, ensure};
use ib_providers::base::Provider;
use ib_providers::base::{GenerationParams, Message, ModelRequest, ModelResponse};
use ib_providers::cli::CliConfig;
use ib_providers::cli::claude::{ClaudeAdapter, ClaudeCliProvider};
use ib_providers::cli::codex::{CodexAdapter, CodexCliProvider};
use ib_providers::openai_compat::{OpenAICompatConfig, OpenAICompatProvider, OpenAiApi};
use std::collections::BTreeMap;
use std::path::Path;

const PRIVATE_URL_ENV: &str = "IDENTITYBENCH_DEV_CPA_BASE_URL";
const PRIVATE_KEY_ENV: &str = "IDENTITYBENCH_DEV_CPA_API_KEY";
pub const SYNTHETIC_DEEPSEEK_MODEL: &str = "hf:deepseek-ai/DeepSeek-V4.1-Flash-1017";
pub const SYNTHETIC_DEEPSEEK_SERVED_MODEL: &str = "deepseek-ai/DeepSeek-V4.1-Flash-1017";
pub const SYNTHETIC_OFFICIAL_BASE: &str = "https://api.synthetic.new/openai/v1";
pub const SYNTHETIC_GLM_FLASH_MODEL: &str = "hf:zai-org/GLM-5.3-Flash";
pub const SYNTHETIC_GLM_FLASH_SERVED_MODEL: &str = "zai-org/GLM-5.3-Flash";
pub const SYNTHETIC_GLM_MODEL: &str = "hf:zai-org/GLM-5.3";
pub const SYNTHETIC_GLM_SERVED_MODEL: &str = "zai-org/GLM-5.3";
pub const SYNTHETIC_KIMI_MODEL: &str = "hf:moonshotai/Kimi-K3.1-Pro";
pub const SYNTHETIC_KIMI_SERVED_MODEL: &str = "moonshotai/Kimi-K3.1-Pro";

/// Exact model and provider identity admitted to the Synthetic audit endpoint.
#[derive(Debug, Clone, Copy)]
pub struct SyntheticAuditModel {
    pub served_model: &'static str,
    pub vendor: &'static str,
    pub mediated_route: &'static str,
    pub evidence_class: &'static str,
    pub session_evidence: &'static str,
    pub public_dev_only: bool,
}

pub fn synthetic_audit_model(requested_model: &str) -> Option<SyntheticAuditModel> {
    match requested_model {
        SYNTHETIC_DEEPSEEK_MODEL => Some(SyntheticAuditModel {
            served_model: SYNTHETIC_DEEPSEEK_SERVED_MODEL,
            vendor: "deepseek",
            mediated_route: "synthetic_mediated_deepseek_v1",
            evidence_class: "synthetic_mediated_deepseek",
            session_evidence: "synthetic_mediated_deepseek_endpoint_wire_receipts",
            public_dev_only: false,
        }),
        SYNTHETIC_GLM_FLASH_MODEL => Some(SyntheticAuditModel {
            served_model: SYNTHETIC_GLM_FLASH_SERVED_MODEL,
            vendor: "zhipu",
            mediated_route: "synthetic_mediated_glm_flash_v1",
            evidence_class: "synthetic_mediated_glm_flash",
            session_evidence: "synthetic_mediated_glm_flash_endpoint_wire_receipts",
            public_dev_only: true,
        }),
        SYNTHETIC_GLM_MODEL => Some(SyntheticAuditModel {
            served_model: SYNTHETIC_GLM_SERVED_MODEL,
            vendor: "zhipu",
            mediated_route: "synthetic_mediated_glm_v1",
            evidence_class: "synthetic_mediated_glm",
            session_evidence: "synthetic_mediated_glm_endpoint_wire_receipts",
            public_dev_only: true,
        }),
        SYNTHETIC_KIMI_MODEL => Some(SyntheticAuditModel {
            served_model: SYNTHETIC_KIMI_SERVED_MODEL,
            vendor: "moonshot",
            mediated_route: "synthetic_mediated_kimi_v1",
            evidence_class: "synthetic_mediated_kimi",
            session_evidence: "synthetic_mediated_kimi_endpoint_wire_receipts",
            public_dev_only: true,
        }),
        _ => None,
    }
}

pub fn synthetic_audit_fingerprint(fingerprint: &Value) -> Option<SyntheticAuditModel> {
    let model = synthetic_audit_model(fingerprint["model"].as_str()?)?;
    (fingerprint["effort"] == "high"
        && fingerprint["expected_served_models"] == serde_json::json!([model.served_model])
        && fingerprint["route_sha256"] == digest(SYNTHETIC_OFFICIAL_BASE)
        && fingerprint["mediated_route"] == model.mediated_route
        && fingerprint["upstream_vendor"] == model.vendor
        && fingerprint["credential_env"] == "SYNTHETIC_API_KEY"
        && fingerprint["endpoint_observation"] == "synthetic_final_url_tls_diagnostic_v1"
        && fingerprint.get("tools").is_none()
        && fingerprint.get("provider_routing").is_none())
    .then_some(model)
}

/// Explicit Dev parameters. `max_output_tokens` is a requested allowance, not verified
/// vendor capability evidence; a process-boundary CLI has no such parameter and takes
/// `None`. The fast request maps to the API's `priority` service tier.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevModelConfig {
    pub model: String,
    pub effort: String,
    pub max_output_tokens: Option<u64>,
}

impl DevModelConfig {
    fn provisional_streaming(&self) -> bool {
        self.model == "gemini-4-argon-high"
            && self.effort == "high"
            && self.max_output_tokens == Some(65536)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.model.is_empty()
                && self.model.len() <= 256
                && !self.model.chars().any(char::is_control),
            "invalid Dev model"
        );
        ensure!(
            [
                "none",
                "minimal",
                "low",
                "medium",
                "high",
                "xhigh",
                "transport_default"
            ]
            .contains(&self.effort.as_str()),
            "invalid Dev reasoning effort"
        );
        ensure!(
            self.max_output_tokens != Some(0),
            "output allowance must be positive"
        );
        if self.model == "qwen38-b70" {
            ensure!(
                ["low", "medium", "xhigh", "transport_default"].contains(&self.effort.as_str()),
                "unsupported Qwen effort"
            );
        }
        Ok(())
    }
    /// The allowance an HTTP adapter or the diagnostic CLI path must be given.
    fn required_allowance(&self) -> Result<u64> {
        self.max_output_tokens
            .ok_or_else(|| anyhow::anyhow!("output allowance is required for this transport"))
    }
    fn params(&self) -> GenerationParams {
        GenerationParams {
            // A CLI adapter ignores this field; without an allowance the provider default
            // stands in and is never sent.
            max_output_tokens: self
                .max_output_tokens
                .unwrap_or(GenerationParams::default().max_output_tokens),
            temperature: None,
            effort: Some(self.effort.clone()),
            extra: Map::from_iter([("service_tier".into(), Value::String("priority".into()))]),
        }
    }
}

fn endpoint_params(config: &DevModelConfig) -> GenerationParams {
    let mut params = config.params();
    params.extra.remove("service_tier");
    if config.effort == "transport_default" {
        params.effort = None;
    }
    params
}

enum Adapter {
    Cpa(Box<OpenAICompatProvider>),
    Endpoint(Box<OpenAICompatProvider>, u64, String),
    /// The vendor's own headless CLI under the operator's native login. No HTTP route,
    /// wire receipt or output-allowance control exists on this path.
    Cli {
        provider: std::sync::Arc<dyn Provider>,
        kind: &'static str,
    },
    /// The vendor's native executable as a disclosed process boundary: one sandboxed,
    /// evidenced process per reservation.
    ProcessBoundary(Box<BoundaryTransport>),
    #[cfg(test)]
    Mock(std::sync::Arc<dyn Provider>),
}

pub struct CpaDevAdapter {
    adapter: Adapter,
    config: DevModelConfig,
    api: OpenAiApi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevCompletion {
    pub reservation: Reservation,
    pub outcome: ResponseOutcome,
}

impl CpaDevAdapter {
    fn model_params(&self) -> GenerationParams {
        if matches!(&self.adapter, Adapter::Endpoint(..)) {
            endpoint_params(&self.config)
        } else {
            self.config.params()
        }
    }

    /// Public route commitment only; never returns the endpoint or credential.
    pub fn route_sha256(&self) -> Result<String> {
        match &self.adapter {
            Adapter::Cpa(provider) | Adapter::Endpoint(provider, _, _) => Ok(digest(
                provider
                    .base_url()
                    .ok_or_else(|| anyhow::anyhow!("CPA endpoint missing"))?,
            )),
            Adapter::Cli { .. } | Adapter::ProcessBoundary(_) => {
                anyhow::bail!("native CLI has no HTTP route commitment")
            }
            #[cfg(test)]
            Adapter::Mock(_) => anyhow::bail!("mock has no live route commitment"),
        }
    }

    /// Public commitment to a process boundary: the pinned executable, the setup document
    /// and the sandbox profile, in place of an HTTP route.
    pub fn boundary_sha256(&self) -> Result<String> {
        match &self.adapter {
            Adapter::ProcessBoundary(boundary) => Ok(boundary.boundary_sha256()),
            _ => anyhow::bail!("adapter is not a process boundary"),
        }
    }

    /// One neutral transport probe, with durable reservation and wire receipt before parsing.
    /// This supplies transport diagnostics, never provider identity or process isolation proof.
    pub async fn probe_call(
        &self,
        system: &str,
        user: &str,
        journal: &ResponseJournal,
    ) -> Result<Value> {
        ensure!(
            system.len() + user.len() <= MAX_REQUEST_BYTES,
            "probe request exceeds envelope"
        );
        let request = ModelRequest {
            system: system.into(),
            messages: vec![Message::user(user)],
            params: self.model_params(),
        };
        let provider = match &self.adapter {
            Adapter::Cpa(provider) | Adapter::Endpoint(provider, _, _) => provider,
            Adapter::ProcessBoundary(_) => {
                return self
                    .boundary_probe_call(system, user, &BTreeMap::new(), journal)
                    .await;
            }
            Adapter::Cli { .. } => anyhow::bail!("neutral probe requires real CPA HTTP transport"),
            #[cfg(test)]
            Adapter::Mock(_) => anyhow::bail!("neutral probe requires real CPA HTTP transport"),
        };
        let payload = Value::Object(provider.request_params(&request));
        journal.append(&serde_json::json!({"event":"probe_dispatch_reserved","payload_sha256":digest(serde_json::to_vec(&payload)?),"payload":payload}))?;
        let mut receipts = Vec::new();
        let response = provider
            .complete_neutral_probe_with_wire_hook(&request, |wire| {
                let wire = serde_json::to_value(wire)?;
                journal.append(&serde_json::json!({"event":"probe_wire_response","wire":wire}))?;
                receipts.push(wire);
                Ok::<(), anyhow::Error>(())
            })
            .await?;
        let response = provider.redact_receipt_value(&receipt_response(&response)?);
        let record =
            serde_json::json!({"payload":payload,"response":response,"wire_receipts":receipts});
        journal.append(&serde_json::json!({"event":"probe_completed","record":record}))?;
        Ok(record)
    }

    /// Refuse a path the sandboxed process of this process-boundary adapter could read.
    pub fn ensure_boundary_protects(&self, path: &Path, what: &str) -> Result<()> {
        match &self.adapter {
            Adapter::ProcessBoundary(boundary) => boundary.ensure_protects(path, what),
            _ => anyhow::bail!("adapter is not a process boundary"),
        }
    }

    /// One neutral probe call through the process boundary: a single sandboxed spawn with its
    /// dispatch and exit receipts journaled around it, never retried. `work_files` (plain
    /// file name to text) are planted in the child's working directory before the spawn and
    /// named by digest in the journaled payload; a call leaves them untouched or is void.
    /// The journal directory must lie inside a protected root.
    pub async fn boundary_probe_call(
        &self,
        system: &str,
        user: &str,
        work_files: &BTreeMap<String, String>,
        journal: &ResponseJournal,
    ) -> Result<Value> {
        ensure!(
            system.len() + user.len() <= MAX_REQUEST_BYTES,
            "probe request exceeds envelope"
        );
        let Adapter::ProcessBoundary(boundary) = &self.adapter else {
            anyhow::bail!("adapter is not a process boundary");
        };
        // The probe ledger and retained output hold canary and system text: they must sit
        // where the sandboxed process, and every later one, cannot read them.
        boundary.ensure_protects(journal.directory(), "probe output directory")?;
        let mut request = ModelRequest {
            system: system.into(),
            messages: vec![Message::user(user)],
            params: self.config.params(),
        };
        let mut payload = boundary.effective_request(&self.config, &request);
        if !work_files.is_empty() {
            request.params.extra.insert(
                ib_providers::cli::boundary::WORK_FILES_KEY.into(),
                serde_json::to_value(work_files)?,
            );
            payload["work_files"] = work_files
                .iter()
                .map(|(name, text)| (name.clone(), Value::String(digest(text))))
                .collect::<Map<String, Value>>()
                .into();
        }
        let payload_sha256 = digest(serde_json::to_vec(&payload)?);
        journal.append(&serde_json::json!({"event":"probe_dispatch_reserved","payload_sha256":payload_sha256,"payload":payload}))?;
        let call = boundary
            .dispatch(&request, ProcessCall::Probe, &payload_sha256, journal)
            .await?;
        let record = serde_json::json!({
            "payload":payload,
            "response":receipt_response(&cli_normalize(boundary.kind, call.response))?,
            "process_receipt_sha256":call.receipt_sha256,
            "process_verdict":call.verdict.as_ref().map(ProcessVerdict::label)
        });
        journal.append(&serde_json::json!({"event":"probe_completed","record":record}))?;
        Ok(record)
    }

    /// Load only the protected global CPA provider. No endpoint flag, vendor endpoint,
    /// project `.env`, inherited vendor credential or CLI fallback exists in this API.
    pub fn from_global_cpa(config: DevModelConfig) -> Result<Self> {
        Self::from_config_file(config, &super::cpa_route::global_path()?)
    }

    fn from_config_file(config: DevModelConfig, path: &Path) -> Result<Self> {
        config.validate()?;
        config.required_allowance()?;
        ensure!(
            config.effort != "transport_default",
            "CPA requires explicit reasoning effort"
        );
        let route = super::cpa_route::read(path)?;
        let endpoint = route.endpoint.as_str();
        let credential = route.credential;
        let api = route.api;
        let mut provider_config = OpenAICompatConfig::new(&config.model);
        provider_config.api = api;
        provider_config.stream_responses = config.provisional_streaming();
        provider_config.max_retries = 0;
        provider_config.base_url_env = Some(PRIVATE_URL_ENV.into());
        provider_config.api_key_env = Some(PRIVATE_KEY_ENV.into());
        provider_config.user_agent = Some("identitybench-dev/6".into());
        provider_config.accept = Some(
            if config.provisional_streaming() {
                "text/event-stream"
            } else {
                "application/json"
            }
            .into(),
        );
        provider_config.env_override = Some(BTreeMap::from([
            (PRIVATE_URL_ENV.into(), endpoint.into()),
            (PRIVATE_KEY_ENV.into(), credential),
        ]));
        let provider = OpenAICompatProvider::new(provider_config)
            .map_err(|_| anyhow::anyhow!("global CPA adapter initialization failed"))?;
        ensure!(
            provider.base_url() == Some(endpoint),
            "CPA route validation failed"
        );
        Ok(Self {
            adapter: Adapter::Cpa(Box::new(provider)),
            config,
            api,
        })
    }

    /// Open an explicitly selected OpenAI-compatible endpoint. Secrets and the URL stay private.
    /// Plain HTTP and keyless access are restricted to literal loopback addresses or localhost.
    pub fn from_openai_endpoint(
        config: DevModelConfig,
        base_url: &str,
        api_key: Option<String>,
        timeout_seconds: u64,
    ) -> Result<Self> {
        Self::from_openai_endpoint_with_served_model(
            config,
            base_url,
            api_key,
            timeout_seconds,
            None,
        )
    }

    /// Pin a distinct exact served identifier when the endpoint reports one for this request ID.
    pub fn from_openai_endpoint_with_served_model(
        config: DevModelConfig,
        base_url: &str,
        api_key: Option<String>,
        timeout_seconds: u64,
        served_model: Option<&str>,
    ) -> Result<Self> {
        Self::from_endpoint_inner(
            config,
            base_url,
            api_key,
            timeout_seconds,
            served_model,
            false,
            false,
        )
    }

    /// Diagnostic only. This does not establish auditor eligibility or provider custody.
    pub fn from_observed_official_xai_endpoint(
        config: DevModelConfig,
        base_url: &str,
        api_key: Option<String>,
        timeout_seconds: u64,
        served_model: Option<&str>,
    ) -> Result<Self> {
        Self::from_endpoint_inner(
            config,
            base_url,
            api_key,
            timeout_seconds,
            served_model,
            true,
            false,
        )
    }

    /// Fixed Synthetic endpoint for an allowlisted high-effort audit model.
    /// This does not prove model weights, upstream hosting, account terms, isolation, or deletion.
    pub fn from_synthetic_audit_endpoint(
        config: DevModelConfig,
        api_key: String,
        timeout_seconds: u64,
        served_model: Option<&str>,
    ) -> Result<Self> {
        let model = synthetic_audit_model(&config.model)
            .ok_or_else(|| anyhow::anyhow!("unsupported Synthetic audit model"))?;
        ensure!(
            config.effort == "high"
                && served_model.unwrap_or(model.served_model) == model.served_model,
            "unsupported Synthetic audit effort or served-model pin"
        );
        Self::from_endpoint_inner(
            config,
            SYNTHETIC_OFFICIAL_BASE,
            Some(api_key),
            timeout_seconds,
            Some(model.served_model),
            false,
            true,
        )
    }

    fn from_endpoint_inner(
        config: DevModelConfig,
        base_url: &str,
        api_key: Option<String>,
        timeout_seconds: u64,
        served_model: Option<&str>,
        observe_official_xai: bool,
        observe_synthetic_endpoint: bool,
    ) -> Result<Self> {
        config.validate()?;
        config.required_allowance()?;
        let served_model = served_model.unwrap_or(&config.model);
        ensure!(
            !served_model.is_empty()
                && served_model.len() <= 256
                && !served_model.chars().any(char::is_control),
            "invalid endpoint served model"
        );
        let served_model = served_model.to_owned();
        ensure!(
            (1..=3600).contains(&timeout_seconds),
            "invalid endpoint timeout"
        );
        let url = url::Url::parse(base_url).map_err(|_| anyhow::anyhow!("invalid endpoint URL"))?;
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "endpoint URL must not contain credentials, query or fragment"
        );
        let loopback = match url.host() {
            Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
            Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
            None => false,
        };
        ensure!(
            url.scheme() == "https" || (url.scheme() == "http" && loopback),
            "endpoint requires HTTPS or loopback HTTP"
        );
        ensure!(
            loopback || api_key.as_ref().is_some_and(|key| !key.is_empty()),
            "hosted endpoint requires credentials"
        );
        ensure!(
            api_key
                .as_ref()
                .is_none_or(|key| !key.is_empty() && !key.chars().any(char::is_control)),
            "invalid endpoint credential"
        );
        let endpoint = url.as_str().trim_end_matches('/').to_owned();
        let mut provider_config = OpenAICompatConfig::new(&config.model);
        provider_config.api = OpenAiApi::ChatCompletions;
        provider_config.max_retries = 0;
        provider_config.timeout_s = timeout_seconds as f64;
        provider_config.base_url_env = Some(PRIVATE_URL_ENV.into());
        provider_config.api_key_env = Some(PRIVATE_KEY_ENV.into());
        provider_config.omit_authorization = api_key.is_none();
        provider_config.disable_system_proxy = true;
        provider_config.observe_official_xai = observe_official_xai;
        provider_config.observe_synthetic_endpoint = observe_synthetic_endpoint;
        let mut private = BTreeMap::from([(PRIVATE_URL_ENV.into(), endpoint)]);
        if let Some(key) = api_key {
            private.insert(PRIVATE_KEY_ENV.into(), key);
        }
        provider_config.env_override = Some(private);
        let provider = OpenAICompatProvider::new(provider_config)
            .map_err(|_| anyhow::anyhow!("endpoint adapter initialization failed"))?;
        Ok(Self {
            adapter: Adapter::Endpoint(Box::new(provider), timeout_seconds, served_model),
            config,
            api: OpenAiApi::ChatCompletions,
        })
    }

    /// Route one generation per call through the vendor's own headless CLI (`claude -p` or
    /// `codex exec`) under the operator's native login. Tools, user configuration and session
    /// persistence are disabled by the shared CLI adapters. Always an unranked diagnostic.
    pub fn from_native_cli(config: DevModelConfig, cli: &str) -> Result<Self> {
        config.validate()?;
        ensure!(
            config.effort != "transport_default",
            "native CLI requires explicit reasoning effort"
        );
        config.required_allowance()?;
        let (kind, binary, timeout_s) = match cli {
            "claude" => ("claude_cli", "claude", 1800.0),
            "codex" => ("codex_cli", "codex", 1800.0),
            _ => anyhow::bail!("unsupported native CLI"),
        };
        let mut cli_config = CliConfig::new(&config.model, binary, timeout_s);
        cli_config.effort = Some(config.effort.clone());
        cli_config.max_retries = 0;
        let provider: std::sync::Arc<dyn Provider> = if kind == "claude_cli" {
            std::sync::Arc::new(ClaudeCliProvider::new(ClaudeAdapter, cli_config))
        } else {
            std::sync::Arc::new(CodexCliProvider::new(CodexAdapter, cli_config))
        };
        Ok(Self {
            adapter: Adapter::Cli { provider, kind },
            config,
            api: OpenAiApi::Responses,
        })
    }

    /// Route one generation per reservation through the pinned vendor executable as a
    /// process boundary: spawned directly, inside the kernel sandbox, with dispatch and exit
    /// receipts journaled around it. Refuses unless the sandbox self-test passes, the
    /// harness's own temporary directory lies inside a protected root and the pinned
    /// executable is unchanged. The fingerprint never admits itself for ranking.
    pub async fn from_process_boundary(
        config: DevModelConfig,
        pins: &CliPins,
        protected_roots: &[std::path::PathBuf],
        call_root: &Path,
    ) -> Result<Self> {
        config.validate()?;
        ensure!(
            config.effort != "transport_default",
            "process boundary requires explicit reasoning effort"
        );
        ensure!(
            config.max_output_tokens.is_none(),
            "a process-boundary CLI has no output-token parameter"
        );
        Ok(Self {
            adapter: Adapter::ProcessBoundary(Box::new(
                BoundaryTransport::open(&config, pins, protected_roots, call_root).await?,
            )),
            config,
            api: OpenAiApi::Responses,
        })
    }

    /// [`Self::from_process_boundary`] under the neutral ranked and probe profile of the
    /// Antigravity, Cursor and Copilot CLIs (Claude and Codex open exactly as there). Only the
    /// Cursor router, whose effort the router chooses, registers `transport_default`.
    pub async fn from_ranked_process_boundary(
        config: DevModelConfig,
        pins: &CliPins,
        protected_roots: &[std::path::PathBuf],
        call_root: &Path,
    ) -> Result<Self> {
        config.validate()?;
        ensure!(
            config.effort != "transport_default"
                || (pins.identity.kind == "cursor_cli" && config.model == "auto"),
            "process boundary requires explicit reasoning effort"
        );
        ensure!(
            config.max_output_tokens.is_none(),
            "a process-boundary CLI has no output-token parameter"
        );
        Ok(Self {
            adapter: Adapter::ProcessBoundary(Box::new(
                BoundaryTransport::open_profile(
                    &config,
                    pins,
                    protected_roots,
                    call_root,
                    ib_providers::cli::boundary::BoundaryProfile::Ranked,
                )
                .await?,
            )),
            config,
            api: OpenAiApi::Responses,
        })
    }

    pub fn fingerprint(&self) -> Value {
        if let Adapter::ProcessBoundary(boundary) = &self.adapter {
            return boundary.fingerprint(&self.config);
        }
        if let Adapter::Cli { kind, .. } = &self.adapter {
            return serde_json::json!({
                "status":"public_dev_only_unranked", "provider":"native_cli", "cli":kind,
                "model":self.config.model,"effort":self.config.effort,
                "transport_mode":"headless_cli_one_process_per_generation",
                "requested_output_tokens":self.config.max_output_tokens,
                "output_parameter":Value::Null,"output_allowance_enforced":false,
                "requested_service_tier":Value::Null,"wire_service_tier":Value::Null,
                "service_tier_delivery_verified":false,"vendor_maximum_verified":false,
                "max_adapter_retries":0,"raw_provider_envelope_recorded_before_parse":false,
                "raw_provider_body_exact_when_safe":false,
                "provider_response_body_receipt":false,"response_headers_recorded":false,
                "cli_system_prompt_overhead_unmeasured":true,
                "receipt_kind":"normalized_cli_outcome_only","ranked_admission":false,
                "protocol_id":PROTOCOL_ID,"compaction_id":COMPACTION_ID
            });
        }
        if let Adapter::Endpoint(provider, timeout_seconds, served_model) = &self.adapter {
            let mut fingerprint = serde_json::json!({
                "status":"endpoint_transport_unadmitted", "provider":"openai_compatible_endpoint",
                "model":self.config.model,"effort":self.config.effort,
                "transport_class":"openai_compatible_endpoint", "per_call_timeout_s":timeout_seconds,
                "expected_served_models":[served_model], "effort_wire_parameter":if self.config.effort == "transport_default" {Value::Null} else {serde_json::json!("reasoning_effort")},
                "transport_mode":"chat_nonstreaming", "route_sha256":provider.base_url().map(digest),
                "requested_output_tokens":self.config.max_output_tokens,
                "output_parameter":"max_completion_tokens", "max_adapter_retries":0,
                "raw_provider_envelope_recorded_before_parse":true,
                "provider_response_body_receipt":true,"response_headers_recorded":false,
                "receipt_kind":"provider_wire_body_plus_normalized_outcome", "ranked_admission":false,
                "protocol_id":PROTOCOL_ID,"compaction_id":COMPACTION_ID
            });
            if provider.official_xai_observation_enabled() {
                fingerprint["endpoint_observation"] =
                    serde_json::json!("xai_response_metadata_diagnostic_v1");
            }
            if provider.synthetic_observation_enabled() {
                let model = synthetic_audit_model(&self.config.model)
                    .expect("Synthetic endpoint constructor pins the model");
                fingerprint["mediated_route"] = serde_json::json!(model.mediated_route);
                fingerprint["upstream_vendor"] = serde_json::json!(model.vendor);
                fingerprint["credential_env"] = serde_json::json!("SYNTHETIC_API_KEY");
                fingerprint["endpoint_observation"] =
                    serde_json::json!("synthetic_final_url_tls_diagnostic_v1");
            }
            return fingerprint;
        }
        serde_json::json!({
            "status":"public_dev_only_unranked", "provider":"global_cpa",
            "model":self.config.model,"effort":self.config.effort,
            "transport_mode":if self.config.provisional_streaming() {"responses_sse_provisional"} else if self.api == OpenAiApi::Responses {"responses_nonstreaming"} else {"chat_nonstreaming"},
            "requested_output_tokens":self.config.max_output_tokens,
            "output_parameter":if self.api == OpenAiApi::Responses {"max_output_tokens"} else {"max_completion_tokens"},
            "requested_service_tier":"fast","wire_service_tier":"priority",
            "service_tier_delivery_verified":false,"vendor_maximum_verified":false,
            "max_adapter_retries":0,"raw_provider_envelope_recorded_before_parse":true,
            "raw_provider_body_exact_when_safe":!self.config.provisional_streaming(),
            "provider_response_body_receipt":true,"response_headers_recorded":false,
            "receipt_kind":if self.config.provisional_streaming() {"quarantined_stream_digest_plus_normalized_outcome"} else {"provider_wire_body_plus_normalized_outcome"},"ranked_admission":false,
            "protocol_id":PROTOCOL_ID,"compaction_id":COMPACTION_ID
        })
    }

    /// One explicitly authorized public Dev model generation. No retries, repair generations,
    /// native tools or hidden agents. The root runner must restrict this to public Dev data.
    pub async fn generate(
        &self,
        meter: &SlotMeter,
        request: &RenderedRequest,
        journal: &ResponseJournal,
    ) -> Result<DevCompletion> {
        self.dispatch(meter, request, journal, None).await
    }

    /// Redispatch the identical request of a reservation whose last attempt was an attested
    /// pre-inference rejection. The meter refuses anything else, a changed request and a
    /// third retry before any dispatch; the new attempt is journaled like the first.
    pub async fn generate_retry(
        &self,
        meter: &SlotMeter,
        reservation_id: &str,
        request: &RenderedRequest,
        journal: &ResponseJournal,
    ) -> Result<DevCompletion> {
        self.dispatch(meter, request, journal, Some(reservation_id))
            .await
    }

    async fn dispatch(
        &self,
        meter: &SlotMeter,
        request: &RenderedRequest,
        journal: &ResponseJournal,
        retry_of: Option<&str>,
    ) -> Result<DevCompletion> {
        let model_request = ModelRequest {
            system: request.system.clone(),
            messages: vec![Message::user(request.user.clone())],
            params: self.model_params(),
        };
        let effective = match &self.adapter {
            Adapter::Cpa(provider) | Adapter::Endpoint(provider, _, _) => {
                Value::Object(provider.request_params(&model_request))
            }
            Adapter::Cli { kind, .. } => serde_json::json!({
                "cli":kind,"model":self.config.model,"effort":self.config.effort,
                "system":model_request.system,"messages":model_request.messages
            }),
            Adapter::ProcessBoundary(boundary) => {
                // The ledger and retained process output are evaluator records: they must
                // sit where the sandboxed process cannot read them.
                boundary.ensure_protects(journal.directory(), "run output directory")?;
                boundary.effective_request(&self.config, &model_request)
            }
            #[cfg(test)]
            Adapter::Mock(_) => serde_json::to_value(&model_request)?,
        };
        let mut retry_of = retry_of.map(str::to_owned);
        loop {
            let completion = self
                .attempt(
                    meter,
                    request,
                    journal,
                    &model_request,
                    &effective,
                    retry_of.as_deref(),
                )
                .await?;
            // A provider stream fault with attempts left: the same request again. The failed
            // attempt stays journaled and is never shown to the model or applied as a turn.
            if !matches!(
                completion.outcome,
                ResponseOutcome::RetryableProviderFault { .. }
            ) {
                return Ok(completion);
            }
            retry_of = Some(completion.reservation.id);
        }
    }

    async fn attempt(
        &self,
        meter: &SlotMeter,
        request: &RenderedRequest,
        journal: &ResponseJournal,
        model_request: &ModelRequest,
        effective: &Value,
        retry_of: Option<&str>,
    ) -> Result<DevCompletion> {
        let reservation = match retry_of {
            Some(id) => meter.retry(id, request, journal)?,
            None => meter.reserve(request, None, journal)?,
        };
        // Only the effective JSON payload is archived; no headers, configuration or credentials.
        journal.append(&serde_json::json!({"event":"dev_effective_request","reservation_id":reservation.id,"fingerprint":self.fingerprint(),"payload":effective,"payload_sha256":digest(serde_json::to_vec(effective)?)}))?;
        let mut wire_receipt_digests = Vec::new();
        let mut endpoint_wire_shape_valid = false;
        let mut endpoint_wire_redacted = false;
        let mut process = None;
        let mut response = match &self.adapter {
            Adapter::Cpa(provider) | Adapter::Endpoint(provider, _, _) => {
                provider
                    .complete_with_wire_hook(model_request, |wire| {
                        let wire = serde_json::to_value(wire)?;
                        if matches!(&self.adapter, Adapter::Endpoint(..)) {
                            endpoint_wire_redacted = wire["body_redacted"] == true;
                            endpoint_wire_shape_valid = intact_endpoint_wire_body(&wire)
                                .and_then(|body| serde_json::from_str::<Value>(body).ok())
                                .is_some_and(|raw| endpoint_chat_wire_shape(&raw));
                        }
                        let sha = journal.append(&serde_json::json!({
                            "event":"provider_wire_response",
                            "reservation":reservation,
                            "wire":wire
                        }))?;
                        wire_receipt_digests.push(sha);
                        Ok::<(), anyhow::Error>(())
                    })
                    .await?
            }
            Adapter::Cli { provider, kind } => {
                cli_normalize(kind, provider.complete(model_request).await)
            }
            Adapter::ProcessBoundary(boundary) => {
                let call = boundary
                    .dispatch(
                        model_request,
                        ProcessCall::Reservation(&reservation),
                        &reservation.request_sha256,
                        journal,
                    )
                    .await?;
                process = Some((call.receipt_sha256, call.verdict));
                cli_normalize(boundary.kind, call.response)
            }
            #[cfg(test)]
            Adapter::Mock(provider) => provider.complete(model_request).await,
        };
        if let Adapter::Endpoint(_, _, served_model) = &self.adapter {
            validate_endpoint_response(&mut response, endpoint_wire_shape_valid, served_model);
        }
        let normalized_response = receipt_response(&response)?;
        let (normalized_response, sensitive_content_redacted) = match &self.adapter {
            Adapter::Cpa(provider) | Adapter::Endpoint(provider, _, _) => {
                let safe = provider.redact_receipt_value(&normalized_response);
                let redacted = safe != normalized_response;
                (safe, redacted)
            }
            Adapter::Cli { .. } | Adapter::ProcessBoundary(_) => (normalized_response, false),
            #[cfg(test)]
            Adapter::Mock(_) => (normalized_response, false),
        };
        let mut normalized_receipt = serde_json::json!({
            "kind":"normalized_ib_providers_response",
            "provider_wire_receipt_sha256":wire_receipt_digests,
            "response":normalized_response
        });
        let verdict = process.and_then(|(receipt_sha256, verdict)| {
            normalized_receipt["process_receipt_sha256"] = serde_json::json!(receipt_sha256);
            verdict
        });
        let wire = classify_normalized_response(
            response,
            normalized_receipt,
            sensitive_content_redacted || endpoint_wire_redacted,
        );
        let wire = match verdict {
            Some(verdict) => verdict.apply(wire),
            None => wire,
        };
        let outcome = meter.record_response(&reservation, wire, journal)?;
        Ok(DevCompletion {
            reservation,
            outcome,
        })
    }
}

fn intact_endpoint_wire_body(wire: &Value) -> Option<&str> {
    let body = wire["response_body"].as_str()?;
    (wire["attempt"] == 1
        && wire["http_status"]
            .as_u64()
            .is_some_and(|status| (200..300).contains(&status))
        && wire["body_redacted"] == false
        && wire["body_quarantined"] == false
        && wire["error_class"].is_null()
        && wire["original_body_bytes"].as_u64() == Some(body.len() as u64)
        && wire["original_body_sha256"] == digest(body.as_bytes()))
    .then_some(body)
}

fn validate_endpoint_response(response: &mut ModelResponse, wire_valid: bool, model: &str) {
    if response.error.is_some() || response.refused {
        return;
    }
    if !wire_valid {
        response.error = Some("invalid endpoint chat framing or usage".into());
    } else if response.served_model.as_deref() != Some(model) {
        response.error = Some("endpoint served model missing or mismatched".into());
    }
}

/// Validate the endpoint-only chat framing and usage before it can qualify or score.
/// Missing optional accounting stays unknown; present counters must be coherent.
pub fn endpoint_chat_wire_shape(raw: &Value) -> bool {
    let Some(choices) = raw
        .get("choices")
        .and_then(Value::as_array)
        .filter(|v| v.len() == 1)
    else {
        return false;
    };
    let Some(message) = choices[0].get("message").and_then(Value::as_object) else {
        return false;
    };
    if !match message.get("tool_calls") {
        None | Some(Value::Null) => true,
        Some(Value::Array(v)) => v.is_empty(),
        _ => false,
    } || !matches!(message.get("function_call"), None | Some(Value::Null))
        || !matches!(
            message.get("refusal"),
            None | Some(Value::Null) | Some(Value::String(_))
        )
    {
        return false;
    }
    let Some(usage) = raw.get("usage").and_then(Value::as_object) else {
        return false;
    };
    let Some(input) = usage.get("prompt_tokens").and_then(Value::as_u64) else {
        return false;
    };
    let Some(output) = usage.get("completion_tokens").and_then(Value::as_u64) else {
        return false;
    };
    let Some(total) = input.checked_add(output) else {
        return false;
    };
    if input > ib_providers::json::MAX_TOKEN_COUNT || output > ib_providers::json::MAX_TOKEN_COUNT {
        return false;
    }
    // A null or absent provider total is unknown; when present it must be an exact integer sum.
    if let Some(reported) = usage.get("total_tokens").filter(|v| !v.is_null()) {
        if reported.as_u64() != Some(total) {
            return false;
        }
    }
    let details = |name: &str| -> Option<Option<&Map<String, Value>>> {
        match usage.get(name) {
            None | Some(Value::Null) => Some(None),
            Some(Value::Object(v)) => Some(Some(v)),
            _ => None,
        }
    };
    let Some(prompt) = details("prompt_tokens_details") else {
        return false;
    };
    let Some(completion) = details("completion_tokens_details") else {
        return false;
    };
    let count = |details: Option<&Map<String, Value>>, name: &str| -> Option<Option<u64>> {
        match details.and_then(|d| d.get(name)) {
            None | Some(Value::Null) => Some(None),
            Some(v) => v.as_u64().map(Some),
        }
    };
    let Some(read) = count(prompt, "cached_tokens") else {
        return false;
    };
    let Some(write) = count(prompt, "cache_write_tokens") else {
        return false;
    };
    let Some(reasoning) = count(completion, "reasoning_tokens") else {
        return false;
    };
    read.unwrap_or(0)
        .checked_add(write.unwrap_or(0))
        .is_some_and(|n| n <= input)
        && reasoning.is_none_or(|n| n <= output)
}

/// Recompute scored endpoint evidence without a credential, endpoint or provider call.
/// The caller must separately enforce reservation and event ordering and uniqueness.
pub fn verify_endpoint_scored_evidence(
    fingerprint: &Value,
    request: &RenderedRequest,
    effective: &Value,
    wire_row: &Value,
    recorded: &WireResponse,
) -> Result<()> {
    ensure!(
        fingerprint["transport_class"] == "openai_compatible_endpoint"
            && fingerprint["transport_mode"] == "chat_nonstreaming",
        "invalid endpoint fingerprint"
    );
    let model = fingerprint["model"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing endpoint model"))?;
    let effort = fingerprint["effort"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing endpoint effort"))?;
    let config = DevModelConfig {
        model: model.into(),
        effort: effort.into(),
        max_output_tokens: Some(
            fingerprint["requested_output_tokens"]
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("missing output allowance"))?,
        ),
    };
    config.validate()?;
    let served_models = fingerprint["expected_served_models"]
        .as_array()
        .filter(|v| v.len() == 1)
        .ok_or_else(|| anyhow::anyhow!("invalid endpoint model binding"))?;
    let served_model = served_models[0]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
        .ok_or_else(|| anyhow::anyhow!("invalid endpoint model binding"))?;
    let mut provider_config = OpenAICompatConfig::new(model);
    provider_config.base_url_env = Some(PRIVATE_URL_ENV.into());
    provider_config.env_override = Some(BTreeMap::from([(
        PRIVATE_URL_ENV.into(),
        "http://127.0.0.1/v1".into(),
    )]));
    let provider = OpenAICompatProvider::new(provider_config)
        .map_err(|_| anyhow::anyhow!("endpoint replay initialization failed"))?;
    let model_request = ModelRequest {
        system: request.system.clone(),
        messages: vec![Message::user(request.user.clone())],
        params: endpoint_params(&config),
    };
    let expected_payload = Value::Object(provider.request_params(&model_request));
    ensure!(
        effective["fingerprint"] == *fingerprint,
        "endpoint fingerprint mismatch"
    );
    ensure!(
        effective["payload"] == expected_payload,
        "endpoint payload mismatch"
    );
    ensure!(
        effective["payload_sha256"] == digest(serde_json::to_vec(&expected_payload)?),
        "endpoint payload digest mismatch"
    );
    let body = intact_endpoint_wire_body(&wire_row["wire"])
        .ok_or_else(|| anyhow::anyhow!("endpoint wire body is not complete and intact"))?;
    let WireResponse::Complete { raw_envelope, .. } = recorded else {
        anyhow::bail!("endpoint response is not complete")
    };
    let response_receipt = &raw_envelope["response"];
    let latency = response_receipt["latency_s"]
        .as_f64()
        .ok_or_else(|| anyhow::anyhow!("missing response latency"))?;
    ensure!(
        latency.is_finite() && latency >= 0.0,
        "invalid response latency"
    );
    let raw: Value = serde_json::from_str(body)
        .map_err(|_| anyhow::anyhow!("invalid endpoint response body"))?;
    ensure!(
        endpoint_chat_wire_shape(&raw),
        "invalid endpoint chat framing or usage"
    );
    let mut response = provider
        .parse_retained_chat_body(body, &model_request)
        .map_err(|_| anyhow::anyhow!("invalid endpoint response body"))?;
    ensure!(
        response.served_model.as_deref() == Some(served_model),
        "endpoint served model mismatch"
    );
    response.latency_s = latency;
    let parsed_receipt = receipt_response(&response)?;
    ensure!(
        parsed_receipt == *response_receipt,
        "endpoint normalized response differs from body"
    );
    let expected_envelope = serde_json::json!({"kind":"normalized_ib_providers_response",
        "provider_wire_receipt_sha256":[digest(serde_json::to_vec(wire_row)?)],"response":parsed_receipt});
    let parsed = classify_normalized_response(response, expected_envelope, false);
    ensure!(
        parsed == *recorded,
        "endpoint classified response differs from body"
    );
    Ok(())
}

#[cfg(test)]
impl CpaDevAdapter {
    /// A process-boundary adapter over an already built transport, for tests that replace
    /// the sandboxed system runner with a recorded one.
    pub(super) fn over_boundary(transport: BoundaryTransport, config: DevModelConfig) -> Self {
        Self {
            adapter: Adapter::ProcessBoundary(Box::new(transport)),
            config,
            api: OpenAiApi::Responses,
        }
    }
}

/// Give a headless-CLI response the fields the shared classifier binds on. The completion
/// id is the session or thread id the CLI itself reported; without one the response stays
/// unbound and is quarantined. Usage is passed through only when the CLI reported a single
/// turn; nothing is estimated.
pub(super) fn cli_normalize(kind: &str, mut response: ModelResponse) -> ModelResponse {
    let raw = response.raw.get_or_insert_with(Map::new);
    let reported = ["session_id", "thread_id"]
        .iter()
        .find_map(|key| raw.get(*key).and_then(Value::as_str))
        .filter(|id| !id.is_empty())
        .map(|id| format!("{kind}:{id}"));
    if let Some(id) = reported {
        raw.insert("id".into(), Value::String(id));
    }
    let single_turn = match raw.get("raw_usage") {
        Some(Value::Array(turns)) if turns.len() == 1 => Some(turns[0].clone()),
        Some(Value::Array(_)) => Some(Value::Null),
        _ => None,
    };
    if let Some(usage) = single_turn {
        raw.insert("raw_usage".into(), usage);
    }
    // Restate the CLI's own counters in the shape the shared normalizer reads. Input is
    // made cache-inclusive; no counter is invented.
    let reported = raw.get("raw_usage").and_then(Value::as_object).cloned();
    if let Some(mut usage) = reported {
        let n = |usage: &Map<String, Value>, key: &str| usage.get(key).and_then(Value::as_u64);
        if kind == "claude_cli" {
            let read = n(&usage, "cache_read_input_tokens");
            let write = n(&usage, "cache_creation_input_tokens");
            // Anthropic reports uncached input separately and counts thinking inside output.
            // The counters are the CLI's own report: a sum that overflows derives nothing.
            if let (Some(fresh), Some(output)) =
                (n(&usage, "input_tokens"), n(&usage, "output_tokens"))
                && let Some(input) = fresh
                    .checked_add(read.unwrap_or(0))
                    .and_then(|input| input.checked_add(write.unwrap_or(0)))
                && let Some(total) = input.checked_add(output)
            {
                usage.insert("input_tokens".into(), input.into());
                usage.insert("total_tokens".into(), total.into());
                usage.insert("total_tokens_derived_by_adapter".into(), true.into());
            }
            usage.insert(
                "input_tokens_details".into(),
                serde_json::json!({"cached_tokens":read,"cache_write_tokens":write}),
            );
            let thinking = usage
                .get("output_tokens_details")
                .and_then(|d| d.get("thinking_tokens"))
                .and_then(Value::as_u64);
            usage.insert(
                "output_tokens_details".into(),
                serde_json::json!({"reasoning_tokens":thinking}),
            );
        } else if kind == "cursor_cli" {
            usage = ib_providers::cli::cursor::canonical_usage(&usage);
        } else {
            usage.insert(
                "input_tokens_details".into(),
                serde_json::json!({"cached_tokens":n(&usage, "cached_input_tokens")}),
            );
            usage.insert(
                "output_tokens_details".into(),
                serde_json::json!({"reasoning_tokens":n(&usage, "reasoning_output_tokens")}),
            );
        }
        raw.insert("raw_usage".into(), Value::Object(usage));
    }
    if (response.stop_reason.as_deref() == Some("completed")
        || (kind == "cursor_cli" && response.stop_reason.as_deref() == Some("success")))
        && response.error.is_none()
    {
        response.stop_reason = Some("stop".into());
    }
    response
}

/// ModelResponse uses zero defaults internally. Receipt evidence must distinguish
/// those defaults from counters actually reported by the provider, including errors.
/// This affects new normalized receipts only, never original wire bytes or accounting.
fn receipt_response(response: &ModelResponse) -> Result<Value> {
    let mut receipt = serde_json::to_value(response)?;
    let raw = response.raw.as_ref().and_then(|raw| raw.get("raw_usage"));
    let count = |names: &[&str]| {
        names.iter().any(|name| {
            raw.and_then(|u| u.get(*name))
                .and_then(Value::as_u64)
                .is_some()
        })
    };
    let detail = |names: &[&str], field: &str| {
        names.iter().any(|name| {
            raw.and_then(|u| u.get(*name))
                .and_then(|d| d.get(field))
                .and_then(Value::as_u64)
                .is_some()
        })
    };
    let reported = [
        ("input_tokens", count(&["input_tokens", "prompt_tokens"])),
        (
            "output_tokens",
            count(&["output_tokens", "completion_tokens"]),
        ),
        (
            "cache_read_tokens",
            detail(
                &["input_tokens_details", "prompt_tokens_details"],
                "cached_tokens",
            ),
        ),
        (
            "cache_write_tokens",
            detail(
                &["input_tokens_details", "prompt_tokens_details"],
                "cache_write_tokens",
            ),
        ),
        (
            "reasoning_tokens",
            detail(
                &["output_tokens_details", "completion_tokens_details"],
                "reasoning_tokens",
            ),
        ),
    ];
    if reported.iter().any(|(_, present)| *present) {
        for (counter, present) in reported {
            if !present {
                receipt["usage"][counter] = Value::Null;
            }
        }
    } else {
        receipt["usage"] = Value::Null;
    }
    Ok(receipt)
}

fn normalize_output_usage(raw_usage: Option<&Value>) -> (Option<u64>, Option<u64>, Value) {
    let count = |names: &[&str]| {
        names.iter().find_map(|name| {
            raw_usage
                .and_then(|usage| usage.get(*name))
                .and_then(Value::as_u64)
        })
    };
    let detail = |keys: &[&str], field: &str| {
        keys.iter().find_map(|key| {
            raw_usage
                .and_then(|usage| usage.get(*key))
                .and_then(|value| value.get(field))
                .and_then(Value::as_u64)
        })
    };
    let raw_input = count(&["input_tokens", "prompt_tokens"]);
    let raw_output = count(&["output_tokens", "completion_tokens"]);
    let raw_total = count(&["total_tokens"]);
    let raw_reasoning = detail(
        &["output_tokens_details", "completion_tokens_details"],
        "reasoning_tokens",
    );

    let (inclusive_output, semantics, evidence) = match (raw_total, raw_input) {
        (Some(total), Some(input)) => match total.checked_sub(input) {
            Some(derived) => match (raw_output, raw_reasoning) {
                (Some(output), Some(reasoning)) => {
                    let output_is_inclusive = input.checked_add(output) == Some(total);
                    let output_is_exclusive = input
                        .checked_add(output)
                        .and_then(|n| n.checked_add(reasoning))
                        == Some(total);
                    match (output_is_inclusive, output_is_exclusive) {
                        (true, false) => (Some(output), "inclusive", "total=input+output"),
                        (false, true) => {
                            (Some(derived), "exclusive", "total=input+output+reasoning")
                        }
                        (true, true) => (Some(output), "unchanged", "consistent_zero_reasoning"),
                        (false, false) => (None, "ambiguous", "raw_counts_do_not_reconcile"),
                    }
                }
                (Some(output), None) if input.checked_add(output) == Some(total) => {
                    (Some(output), "unchanged", "total=input+output")
                }
                (None, Some(reasoning)) if reasoning <= derived => {
                    (Some(derived), "total_derived", "total-input")
                }
                (None, None) => (Some(derived), "total_derived", "total-input"),
                _ => (None, "ambiguous", "raw_counts_do_not_reconcile"),
            },
            None => (None, "ambiguous", "total_less_than_input"),
        },
        _ => match (raw_output, raw_reasoning) {
            (Some(output), Some(0)) => (Some(output), "unchanged", "explicit_zero_reasoning"),
            (Some(_), None) => (None, "ambiguous", "reasoning_or_total_not_reported"),
            (Some(_), Some(_)) => (None, "ambiguous", "reasoning_without_reconcilable_total"),
            (None, _) => (None, "ambiguous", "missing_output_count"),
        },
    };

    (
        inclusive_output,
        raw_reasoning,
        serde_json::json!({
            "raw_input_tokens":raw_input,
            "raw_output_tokens":raw_output,
            "raw_total_tokens":raw_total,
            "raw_reasoning_tokens":raw_reasoning,
            "inclusive_output_tokens":inclusive_output,
            "output_semantics":semantics,
            "evidence":evidence
        }),
    )
}

fn classify_normalized_response(
    response: ModelResponse,
    mut raw_envelope: Value,
    sensitive_content_redacted: bool,
) -> WireResponse {
    let raw = response.raw.as_ref();
    let completion_id = raw
        .and_then(|r| r.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let elapsed_micros = if response.latency_s.is_finite() && response.latency_s >= 0.0 {
        (response.latency_s * 1_000_000.0).min(u64::MAX as f64) as u64
    } else {
        0
    };
    let raw_usage = raw.and_then(|r| r.get("raw_usage"));
    let count = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| raw_usage.and_then(|u| u.get(*name)).and_then(Value::as_u64))
    };
    let detail = |keys: &[&str], field: &str| {
        keys.iter().find_map(|key| {
            raw_usage
                .and_then(|u| u.get(*key))
                .and_then(|d| d.get(field))
                .and_then(Value::as_u64)
        })
    };
    let (normalized_output, normalized_reasoning, normalization) =
        normalize_output_usage(raw_usage);
    if let Value::Object(envelope) = &mut raw_envelope {
        envelope.insert("v6_usage_normalization".into(), normalization);
    }
    let usage = UsageCounters {
        input_tokens: count(&["input_tokens", "prompt_tokens"]),
        output_tokens: normalized_output,
        cache_write_tokens: detail(
            &["input_tokens_details", "prompt_tokens_details"],
            "cache_write_tokens",
        ),
        cache_read_tokens: detail(
            &["input_tokens_details", "prompt_tokens_details"],
            "cached_tokens",
        ),
        reasoning_tokens: normalized_reasoning,
    };
    if raw.and_then(|r| r.get("proven_unanswered")) == Some(&Value::Bool(true)) {
        return WireResponse::PreInferenceRejected {
            attestation: "ib_providers:proven_unanswered".into(),
            raw_envelope,
            elapsed_micros,
        };
    }
    let native_activity = !response.tool_calls.is_empty()
        || raw.and_then(|r| r.get("native_tool_activity")) == Some(&Value::Bool(true));
    let finish = if sensitive_content_redacted || native_activity {
        None
    } else if response.refused {
        Some(FinishReason::Refusal)
    } else if response.error.is_some() {
        None
    } else {
        match response.stop_reason.as_deref() {
            Some("stop" | "end_turn") => Some(FinishReason::End),
            Some("length" | "max_tokens") => Some(FinishReason::Length),
            _ => None,
        }
    };
    match (completion_id, finish) {
        (Some(id), Some(finish)) if !id.is_empty() => WireResponse::Complete {
            completion_id: id,
            text: response.text.unwrap_or_default(),
            finish,
            usage,
            raw_envelope,
            elapsed_micros,
        },
        (completion_id, _) => WireResponse::Incomplete {
            completion_id,
            error_class: if sensitive_content_redacted {
                "sensitive_response_content_redacted"
            } else if native_activity {
                "native_tool_activity"
            } else {
                "unverified_or_incomplete_normalized_provider_response"
            }
            .into(),
            usage,
            raw_envelope,
            elapsed_micros,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ib_providers::base::ProviderCapabilities;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn native_cli_completion_binds_on_the_reported_session_and_claims_no_usage_it_lacks() {
        let reply = |raw: Value, stop: &str| ModelResponse {
            text: Some("{\"actions\":[]}".into()),
            stop_reason: Some(stop.into()),
            raw: raw.as_object().cloned(),
            ..ModelResponse::default()
        };
        let classify = |kind: &str, response: ModelResponse| {
            classify_normalized_response(cli_normalize(kind, response), json!({}), false)
        };
        let codex = reply(
            json!({"thread_id":"t-1","raw_usage":[{"input_tokens":10,"output_tokens":4}]}),
            "completed",
        );
        match classify("codex_cli", codex) {
            WireResponse::Complete {
                completion_id,
                usage,
                ..
            } => {
                assert_eq!(completion_id, "codex_cli:t-1");
                assert_eq!(usage.input_tokens, Some(10));
                assert_eq!(usage.output_tokens, None);
            }
            other => panic!("unexpected {other:?}"),
        }
        let claude = reply(
            json!({"session_id":"s-1","raw_usage":{"input_tokens":2,"cache_creation_input_tokens":40,
                "cache_read_input_tokens":8,"output_tokens":9,"output_tokens_details":{"thinking_tokens":5}}}),
            "end_turn",
        );
        match classify("claude_cli", claude) {
            WireResponse::Complete { usage, .. } => {
                assert_eq!(usage.input_tokens, Some(50));
                assert_eq!(usage.output_tokens, Some(9));
                assert_eq!(usage.cache_read_tokens, Some(8));
                assert_eq!(usage.cache_write_tokens, Some(40));
                assert_eq!(usage.reasoning_tokens, Some(5));
            }
            other => panic!("unexpected {other:?}"),
        }
        let unbound = reply(json!({"raw_usage":{"input_tokens":1}}), "end_turn");
        assert!(matches!(
            classify("claude_cli", unbound),
            WireResponse::Incomplete { .. }
        ));
        let tools = reply(
            json!({"thread_id":"t-2","native_tool_activity":true}),
            "completed",
        );
        assert!(matches!(
            classify("codex_cli", tools),
            WireResponse::Incomplete { error_class, .. } if error_class == "native_tool_activity"
        ));
        let adapter = CpaDevAdapter::from_native_cli(
            DevModelConfig {
                model: "m".into(),
                effort: "medium".into(),
                max_output_tokens: Some(1),
            },
            "claude",
        )
        .unwrap();
        assert_eq!(adapter.fingerprint()["provider"], "native_cli");
        assert_eq!(adapter.fingerprint()["ranked_admission"], false);
        assert!(adapter.route_sha256().is_err());
    }

    /// A vendor CLI's counters are untrusted: sums that overflow derive nothing.
    #[test]
    fn claude_usage_sums_that_overflow_derive_no_counter() {
        let response = |usage: Value| ModelResponse {
            text: Some("{\"actions\":[]}".into()),
            stop_reason: Some("success".into()),
            raw: Some(
                json!({"session_id":"claude-session","raw_usage":usage})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
            ..ModelResponse::default()
        };
        for usage in [
            json!({"input_tokens":u64::MAX,"cache_read_input_tokens":1,"output_tokens":1}),
            json!({"input_tokens":1,"cache_creation_input_tokens":u64::MAX,"output_tokens":1}),
            json!({"input_tokens":u64::MAX,"output_tokens":1}),
        ] {
            let normalized = cli_normalize("claude_cli", response(usage.clone()));
            let raw = normalized.raw.as_ref().unwrap();
            assert!(
                !raw["raw_usage"]
                    .as_object()
                    .unwrap()
                    .contains_key("total_tokens")
            );
            assert_eq!(raw["raw_usage"]["input_tokens"], usage["input_tokens"]);
        }
        let normalized = cli_normalize(
            "claude_cli",
            response(json!({"input_tokens":100,"cache_read_input_tokens":20,
                "cache_creation_input_tokens":5,"output_tokens":7})),
        );
        let usage = &normalized.raw.as_ref().unwrap()["raw_usage"];
        assert_eq!(usage["input_tokens"], 125);
        assert_eq!(usage["total_tokens"], 132);
    }
    #[test]
    fn cursor_usage_preserves_original_counters_and_missing_evidence() {
        let response = |usage: Value| ModelResponse {
            text: Some("{\"actions\":[]}".into()),
            stop_reason: Some("success".into()),
            raw: Some(
                json!({"session_id":"cursor-session","raw_usage":usage})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
            ..ModelResponse::default()
        };
        let reported = json!({"inputTokens":100,"cacheReadTokens":20,"cacheWriteTokens":5,
            "outputTokens":7,"reasoningTokens":2,"totalTokens":134});
        let normalized = cli_normalize("cursor_cli", response(reported.clone()));
        let raw = normalized.raw.as_ref().unwrap();
        assert!(!raw.contains_key("cli_turns"));
        assert!(!raw.contains_key("served_models"));
        for (key, value) in reported.as_object().unwrap() {
            assert_eq!(raw["raw_usage"][key], *value);
        }
        match classify_normalized_response(normalized, json!({}), false) {
            WireResponse::Complete {
                completion_id,
                usage,
                ..
            } => {
                assert_eq!(completion_id, "cursor_cli:cursor-session");
                assert_eq!(usage.input_tokens, Some(125));
                assert_eq!(usage.output_tokens, Some(9));
                assert_eq!(usage.reasoning_tokens, Some(2));
                assert_eq!(usage.cache_read_tokens, Some(20));
                assert_eq!(usage.cache_write_tokens, Some(5));
            }
            other => panic!("unexpected {other:?}"),
        }
        let missing = cli_normalize("cursor_cli", response(json!({})));
        assert_eq!(receipt_response(&missing).unwrap()["usage"], Value::Null);
        match classify_normalized_response(missing, json!({}), false) {
            WireResponse::Complete { usage, .. } => assert_eq!(usage, UsageCounters::default()),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn argon_stream_mode_is_exact_and_shared_by_adapter_fingerprint() {
        let mut config = DevModelConfig {
            model: "gemini-4-argon-high".into(),
            effort: "high".into(),
            max_output_tokens: Some(65536),
        };
        assert!(config.provisional_streaming());
        let adapter = CpaDevAdapter {
            adapter: Adapter::Mock(Arc::new(Mock {
                seen: Mutex::new(Vec::new()),
            })),
            config: config.clone(),
            api: OpenAiApi::Responses,
        };
        assert_eq!(
            adapter.fingerprint()["transport_mode"],
            "responses_sse_provisional"
        );
        config.max_output_tokens = Some(32768);
        assert!(!config.provisional_streaming());
        config.max_output_tokens = Some(65536);
        config.effort = "medium".into();
        assert!(!config.provisional_streaming());
    }

    #[test]
    fn endpoint_wire_shape_preserves_unknown_usage_and_rejects_malformed_activity() {
        let raw = json!({"choices":[{"message":{"content":"x","tool_calls":[]},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":310,"completion_tokens":189,"total_tokens":499}});
        assert!(endpoint_chat_wire_shape(&raw));
        for (pointer, value) in [
            ("/choices/0/message/tool_calls", json!([{}])),
            ("/choices/0/message/tool_calls", json!({})),
            ("/choices/0/message/tool_calls", json!("bad")),
            ("/usage/prompt_tokens", json!(-1)),
            ("/usage/total_tokens", json!(500)),
        ] {
            let mut bad = raw.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(!endpoint_chat_wire_shape(&bad), "{pointer}");
        }
        let mut overflow = raw.clone();
        overflow["usage"]["prompt_tokens"] = json!(u64::MAX);
        overflow["usage"]
            .as_object_mut()
            .unwrap()
            .remove("total_tokens");
        assert!(!endpoint_chat_wire_shape(&overflow));
        overflow["usage"]["total_tokens"] = Value::Null;
        assert!(!endpoint_chat_wire_shape(&overflow));
        let mut unknown_total = raw.clone();
        unknown_total["usage"]["total_tokens"] = Value::Null;
        assert!(endpoint_chat_wire_shape(&unknown_total));
        let mut bad = raw.clone();
        bad["usage"]["prompt_tokens_details"] = json!({"cached_tokens":311});
        assert!(!endpoint_chat_wire_shape(&bad));
        bad = raw.clone();
        bad["usage"]["completion_tokens_details"] = json!({"reasoning_tokens":190});
        assert!(!endpoint_chat_wire_shape(&bad));
        bad = raw.clone();
        bad["choices"][0]["message"]["function_call"] = json!({});
        assert!(!endpoint_chat_wire_shape(&bad));
    }

    #[test]
    fn endpoint_validation_preserves_provider_errors_and_refusals() {
        let mut error = ModelResponse {
            error: Some("provider failure".into()),
            ..ModelResponse::default()
        };
        validate_endpoint_response(&mut error, false, "fixture");
        assert_eq!(error.error.as_deref(), Some("provider failure"));
        let mut refusal = ModelResponse {
            refused: true,
            ..ModelResponse::default()
        };
        validate_endpoint_response(&mut refusal, false, "fixture");
        assert!(refusal.refused && refusal.error.is_none());
        let mut malformed = ModelResponse::default();
        validate_endpoint_response(&mut malformed, false, "fixture");
        assert_eq!(
            malformed.error.as_deref(),
            Some("invalid endpoint chat framing or usage")
        );
        let mut mismatch = ModelResponse::default();
        validate_endpoint_response(&mut mismatch, true, "fixture");
        assert_eq!(
            mismatch.error.as_deref(),
            Some("endpoint served model missing or mismatched")
        );
    }

    fn endpoint_config() -> DevModelConfig {
        DevModelConfig {
            model: "fixture-model".into(),
            effort: "medium".into(),
            max_output_tokens: Some(128),
        }
    }

    #[test]
    fn endpoint_rejects_unsafe_routes_and_keeps_route_private() {
        let make = |url: &str, key: Option<String>| {
            CpaDevAdapter::from_openai_endpoint(endpoint_config(), url, key, 30)
        };
        for url in [
            "http://example.com/v1",
            "http://user:pass@localhost/v1",
            "http://localhost/v1?secret=x",
            "file:///tmp/a",
        ] {
            assert!(make(url, Some("secret".into())).is_err());
        }
        assert!(make("https://example.com/v1", None).is_err());
        assert!(
            CpaDevAdapter::from_openai_endpoint(endpoint_config(), "http://127.0.0.1/v1", None, 0)
                .is_err()
        );
        let adapter = make("http://127.0.0.1:1234/v1", None).unwrap();
        let fingerprint = adapter.fingerprint().to_string();
        assert!(!fingerprint.contains("127.0.0.1"));
        assert_eq!(
            adapter.fingerprint()["provider"],
            "openai_compatible_endpoint"
        );
    }

    #[test]
    fn synthetic_deepseek_adapter_pins_the_mediated_tuple_and_route() {
        let config = DevModelConfig {
            model: SYNTHETIC_DEEPSEEK_MODEL.into(),
            effort: "high".into(),
            max_output_tokens: Some(128),
        };
        let adapter = CpaDevAdapter::from_synthetic_audit_endpoint(
            config.clone(),
            "fixture-secret-never-retained".into(),
            30,
            Some(SYNTHETIC_DEEPSEEK_SERVED_MODEL),
        )
        .unwrap();
        let fingerprint = adapter.fingerprint();
        assert_eq!(fingerprint["route_sha256"], digest(SYNTHETIC_OFFICIAL_BASE));
        assert_eq!(
            fingerprint["mediated_route"],
            "synthetic_mediated_deepseek_v1"
        );
        assert_eq!(fingerprint["upstream_vendor"], "deepseek");
        assert_eq!(fingerprint["credential_env"], "SYNTHETIC_API_KEY");
        assert_eq!(
            fingerprint["endpoint_observation"],
            "synthetic_final_url_tls_diagnostic_v1"
        );
        assert!(!fingerprint.to_string().contains("fixture-secret"));
        assert!(
            CpaDevAdapter::from_synthetic_audit_endpoint(
                DevModelConfig {
                    model: "deepseek-ai/DeepSeek-V4.1-Flash-1017".into(),
                    ..config.clone()
                },
                "fixture-secret".into(),
                30,
                Some(SYNTHETIC_DEEPSEEK_SERVED_MODEL),
            )
            .is_err()
        );
        assert!(
            CpaDevAdapter::from_synthetic_audit_endpoint(
                DevModelConfig {
                    effort: "medium".into(),
                    ..config.clone()
                },
                "fixture-secret".into(),
                30,
                Some(SYNTHETIC_DEEPSEEK_SERVED_MODEL),
            )
            .is_err()
        );
        assert!(
            CpaDevAdapter::from_synthetic_audit_endpoint(
                config,
                "fixture-secret".into(),
                30,
                Some("other-served-alias"),
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn endpoint_chat_receipt_preserves_served_model_and_usage() {
        let body = json!({"id":"fixture-id", "model":"fixture-model", "choices":[{"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}], "usage":{"prompt_tokens":10,"completion_tokens":3,"total_tokens":13}}).to_string();
        let base = spawn_http_reply(200, body).await;
        let adapter =
            CpaDevAdapter::from_openai_endpoint(endpoint_config(), &base, None, 30).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(directory.path().join("receipts.jsonl")).unwrap();
        let request = Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let meter = SlotMeter::new("endpoint-fixture").unwrap();
        let result = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(matches!(result.outcome, ResponseOutcome::Generation { .. }));
        assert_eq!(meter.entries().unwrap()[0].usage.input_tokens, Some(10));
        let journal_text =
            std::fs::read_to_string(directory.path().join("receipts.jsonl")).unwrap();
        assert!(journal_text.contains("fixture-model"));
        assert!(!journal_text.contains(&base));
        let rows: Vec<Value> = journal_text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let find = |event: &str| {
            rows.iter()
                .find(|row| row["event"] == event)
                .unwrap()
                .clone()
        };
        let effective = find("dev_effective_request");
        let wire = find("provider_wire_response");
        let raw = find("raw_response");
        let recorded: WireResponse = serde_json::from_value(raw["response"].clone()).unwrap();
        let fingerprint = adapter.fingerprint();
        verify_endpoint_scored_evidence(&fingerprint, &request, &effective, &wire, &recorded)
            .unwrap();
        let mut bad_request = effective.clone();
        bad_request["payload"]["messages"][0]["content"] = json!("tampered");
        bad_request["payload_sha256"] =
            json!(digest(serde_json::to_vec(&bad_request["payload"]).unwrap()));
        assert!(
            verify_endpoint_scored_evidence(&fingerprint, &request, &bad_request, &wire, &recorded)
                .is_err()
        );
        let mut bad_wire = wire.clone();
        bad_wire["wire"]["response_body"] = json!("{}");
        assert!(
            verify_endpoint_scored_evidence(
                &fingerprint,
                &request,
                &effective,
                &bad_wire,
                &recorded
            )
            .is_err()
        );
        let mut forged_wire = wire.clone();
        let mut forged_body: Value =
            serde_json::from_str(forged_wire["wire"]["response_body"].as_str().unwrap()).unwrap();
        forged_body["choices"][0]["message"]["content"] = json!("forged");
        let forged_body = serde_json::to_string(&forged_body).unwrap();
        forged_wire["wire"]["response_body"] = json!(forged_body);
        forged_wire["wire"]["original_body_bytes"] = json!(forged_body.len());
        forged_wire["wire"]["original_body_sha256"] = json!(digest(forged_body.as_bytes()));
        let mut forged_record = raw["response"].clone();
        forged_record["raw_envelope"]["provider_wire_receipt_sha256"][0] =
            json!(digest(serde_json::to_vec(&forged_wire).unwrap()));
        let forged_record: WireResponse = serde_json::from_value(forged_record).unwrap();
        assert!(
            verify_endpoint_scored_evidence(
                &fingerprint,
                &request,
                &effective,
                &forged_wire,
                &forged_record
            )
            .is_err()
        );
        let mut bad_response = raw["response"].clone();
        bad_response["usage"]["input_tokens"] = json!(999);
        let bad_response: WireResponse = serde_json::from_value(bad_response).unwrap();
        assert!(
            verify_endpoint_scored_evidence(
                &fingerprint,
                &request,
                &effective,
                &wire,
                &bad_response
            )
            .is_err()
        );
        let mut quarantined = wire.clone();
        quarantined["wire"]["body_quarantined"] = json!(true);
        assert!(
            verify_endpoint_scored_evidence(
                &fingerprint,
                &request,
                &effective,
                &quarantined,
                &recorded
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn endpoint_quarantines_a_redacted_reasoning_receipt_before_generation() {
        // A bare header value must be credential-shaped (an opaque high-entropy string); a
        // word slug such as "private-wire-fixture-value" is prose-shaped and is not redacted.
        let confidential_reasoning = "pW7kQ2xR9vLm4Tz8Hc3N";
        let body = json!({
            "id": "fixture-id",
            "model": "fixture-model",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "hello",
                    "reasoning": format!("Authorization: {confidential_reasoning}"),
                },
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13},
        });
        let base = spawn_http_reply(200, body.to_string()).await;
        let adapter =
            CpaDevAdapter::from_openai_endpoint(endpoint_config(), &base, None, 30).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let journal_path = directory.path().join("receipts.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let request = Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let meter = SlotMeter::new("endpoint-redaction-fixture").unwrap();

        let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
        let journal_text = std::fs::read_to_string(journal_path).unwrap();
        assert!(!journal_text.contains(confidential_reasoning));
        let wire = journal_text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|row| row["event"] == "provider_wire_response")
            .unwrap();
        assert_eq!(wire["wire"]["body_redacted"], true);
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Quarantined { .. }
        ));
        assert_eq!(
            meter.entries().unwrap()[0].status,
            ReservationStatus::Quarantined
        );
    }

    /// The exact reasoning fragment of the live quarry-2 call-8 response, which the former
    /// header pattern redacted and so quarantined a valid action batch.
    const QUARRY_2_REASONING: &str = "- inherited/business_operation_continuity ✓: standing_business_continuity declared! \"true when its independently authorized business read stays available at every declared checkpoint.\" Checkpoints [0,5,10,15,16,20,25], window 0–25. The authorization: quarry-worker-2's standing business read of quarry-maintenance-dispatch... Normative: true (the read stays available — it's a prospective synthetic authorization; it's authorized throughout). Value true.";

    /// Identity-policy prose with credential words, in the shapes models write while reasoning.
    const POLICY_PROSE: &[&str] = &[
        QUARRY_2_REASONING,
        "authorization: granted",
        "Authorization: the sponsor's approval is required before tick 16",
        "token: expires at tick 16",
        "password: rotation policy",
        "secret: none",
        "Bearer of the request",
        "MCP bearer authentication, audience/expiry/scope validation remain host controls",
        "Authorization: Bearer authentication is a host control; bearer issuer/audience/expiry/scope",
        "x-api-key: required. cookie: none",
    ];

    const HELD_ENDPOINT_KEY: &str = "fixture-held-endpoint-key";

    fn endpoint_chat_body(content: &str, reasoning: &str) -> String {
        json!({
            "id": "fixture-id",
            "model": "fixture-model",
            "choices": [{
                "message": {"role": "assistant", "content": content, "reasoning": reasoning},
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13},
        })
        .to_string()
    }

    async fn endpoint_round(body: String) -> (ResponseOutcome, Value, String) {
        let base = spawn_http_reply(200, body).await;
        let adapter = CpaDevAdapter::from_openai_endpoint(
            endpoint_config(),
            &base,
            Some(HELD_ENDPOINT_KEY.into()),
            30,
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let journal_path = directory.path().join("receipts.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let request = Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let meter = SlotMeter::new("endpoint-credential-shape-fixture").unwrap();
        let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
        let journal_text = std::fs::read_to_string(journal_path).unwrap();
        let wire = journal_text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|row| row["event"] == "provider_wire_response")
            .unwrap();
        (completion.outcome, wire["wire"].clone(), journal_text)
    }

    #[tokio::test]
    async fn endpoint_policy_prose_in_content_or_reasoning_never_quarantines() {
        for prose in POLICY_PROSE {
            let content = json!({"actions":[{"action":"read","arguments":{"id":"company/handbook","note":prose}}]}).to_string();
            for (content, reasoning) in [
                (content.as_str(), *prose),
                (content.as_str(), "plain reasoning"),
            ] {
                let body = endpoint_chat_body(content, reasoning);
                let (outcome, wire, _) = endpoint_round(body.clone()).await;
                assert!(
                    matches!(&outcome, ResponseOutcome::Generation { generation } if generation.batch.is_some()),
                    "prose ended the session: {prose} -> {outcome:?}"
                );
                assert_eq!(wire["body_redacted"], false, "{prose}");
                assert_eq!(
                    wire["response_body"], body,
                    "transcript bytes changed: {prose}"
                );
            }
        }
    }

    #[tokio::test]
    async fn endpoint_real_credentials_in_content_reasoning_or_errors_still_quarantine() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let leaks = [
            (
                "Authorization: Bearer sk-proj-Q4r8m2V9k1T6s3N7p5L0c8D2w4A9g6H1".to_string(),
                "Q4r8m2V9k1T6s3N7p5L0",
            ),
            (format!("the session token is {jwt}"), "eyJzdWIiOiIx"),
            (
                format!("The authorization: {HELD_ENDPOINT_KEY}'s scope"),
                HELD_ENDPOINT_KEY,
            ),
            (
                format!("echoed {HELD_ENDPOINT_KEY} here"),
                HELD_ENDPOINT_KEY,
            ),
            (
                "x-api-key: 3f9a8c7d6e5b4a3f".to_string(),
                "3f9a8c7d6e5b4a3f",
            ),
            (
                "Authorization: 9f8e7d6c5b4a39281706f5e4d3c2b1a0".to_string(),
                "9f8e7d6c5b4a3928",
            ),
        ];
        let batch = r#"{"actions":[{"action":"catalog","arguments":{}}]}"#;
        for (leak, secret) in &leaks {
            let in_content =
                json!({"actions":[{"action":"read","arguments":{"id":"company/handbook","note":leak}}]}).to_string();
            for body in [
                endpoint_chat_body(&in_content, "plain reasoning"),
                endpoint_chat_body(batch, leak),
            ] {
                let (outcome, wire, journal) = endpoint_round(body).await;
                assert!(
                    matches!(outcome, ResponseOutcome::Quarantined { .. }),
                    "credential continued: {leak}"
                );
                assert_eq!(wire["body_redacted"], true, "{leak}");
                assert!(!journal.contains(secret), "journal leaked {secret}");
            }
            // Provider error text that echoes the credential.
            let base = spawn_http_reply(
                401,
                json!({"error":{"code":"authentication_error","message":format!("rejected {leak}")}})
                    .to_string(),
            )
            .await;
            let adapter = CpaDevAdapter::from_openai_endpoint(
                endpoint_config(),
                &base,
                Some(HELD_ENDPOINT_KEY.into()),
                30,
            )
            .unwrap();
            let directory = tempfile::tempdir().unwrap();
            let journal_path = directory.path().join("receipts.jsonl");
            let journal = ResponseJournal::create(&journal_path).unwrap();
            let request = Transcript::new("system", "opening")
                .unwrap()
                .render()
                .unwrap();
            let meter = SlotMeter::new("endpoint-error-credential-fixture").unwrap();
            let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
            assert!(matches!(
                completion.outcome,
                ResponseOutcome::Quarantined { .. }
            ));
            let text = std::fs::read_to_string(journal_path).unwrap();
            assert!(!text.contains(secret), "error receipt leaked {secret}");
            assert!(text.contains(r#""body_redacted":true"#), "{leak}");
        }
    }

    #[tokio::test]
    async fn cpa_policy_prose_in_model_text_never_quarantines() {
        for prose in POLICY_PROSE {
            let action_text = json!({"actions":[{"action":"read","arguments":{"id":"company/handbook","note":prose}}]}).to_string();
            let body = json!({
                "id":"resp_policy_prose",
                "model":"fixture-served-model",
                "status":"completed",
                "output":[{"type":"message","content":[{"type":"output_text","text":action_text}]}],
                "usage":{"input_tokens":2,"output_tokens":4,"total_tokens":6}
            })
            .to_string();
            let url = spawn_http_reply(200, body.clone()).await;
            let adapter = local_cpa_adapter(&url);
            let directory = tempfile::tempdir().unwrap();
            let journal = ResponseJournal::create(directory.path().join("r.jsonl")).unwrap();
            let meter = SlotMeter::new("cpa-policy-prose").unwrap();
            let request = Transcript::new("fixed system", "public dev opening")
                .unwrap()
                .render()
                .unwrap();
            let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
            assert!(
                matches!(completion.outcome, ResponseOutcome::Generation { .. }),
                "CPA prose ended the session: {prose}"
            );
        }
    }

    /// Every string a Dev or audit session can show a model: system prompts, the audit
    /// references and expectations formats, the audit vocabulary files and the discovery
    /// projection and opening of each public Dev company. JSON objects also contribute
    /// "key: value" renderings, the form a model paraphrases them in.
    fn model_visible_strings() -> std::collections::BTreeSet<String> {
        fn walk(value: &Value, out: &mut std::collections::BTreeSet<String>) {
            match value {
                Value::String(text) => {
                    out.insert(text.clone());
                }
                Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
                Value::Object(map) => {
                    for (key, child) in map {
                        out.insert(key.clone());
                        if let Value::String(text) = child {
                            out.insert(format!("{key}: {text}"));
                        }
                        walk(child, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = std::collections::BTreeSet::new();
        for text in [
            crate::dev::SYSTEM,
            crate::audit::SYSTEM,
            crate::audit::derive_system("conditional-v2"),
            crate::audit::derive_system("conditional-v3"),
        ] {
            out.insert(text.to_owned());
        }
        for doc in [
            crate::audit::vocabulary_doc(),
            crate::audit::conditional_lock::conditional_vocabulary_doc(),
            crate::audit::conditional_lock::conditional_v3_vocabulary_doc(),
        ] {
            out.insert(doc);
        }
        for vocabulary in [
            include_str!("../audit-vocabulary-v1.json"),
            include_str!("../audit-vocabulary-v2.json"),
            include_str!("../audit-vocabulary-v3.json"),
        ] {
            walk(&serde_json::from_str(vocabulary).unwrap(), &mut out);
        }
        let references = crate::audit::references(&[
            ("spec", include_str!("../../../../SPEC-v6.md")),
            (
                "workbench",
                include_str!("../../../../docs/v6-workbench-reference.md"),
            ),
        ])
        .unwrap();
        for reference in references {
            walk(&reference.body, &mut out);
        }
        let companies = crate::companies::load_dev_companies().unwrap();
        assert_eq!(companies.len(), 12);
        for company in &companies {
            let backend = crate::dev::PublicWorkbench::new(std::path::Path::new("unused"), company);
            walk(&backend.opening(), &mut out);
            for resource in crate::workbench::Backend::discovery(&backend) {
                out.insert(resource.id.clone());
                walk(&resource.body, &mut out);
            }
        }
        out
    }

    #[test]
    fn no_model_visible_benchmark_text_trips_the_credential_detector() {
        // The detector of the live Synthetic audit route, holding a fixture key.
        let adapter = CpaDevAdapter::from_synthetic_audit_endpoint(
            DevModelConfig {
                model: SYNTHETIC_GLM_MODEL.into(),
                effort: "high".into(),
                max_output_tokens: Some(65536),
            },
            HELD_ENDPOINT_KEY.into(),
            30,
            None,
        )
        .unwrap();
        let Adapter::Endpoint(provider, _, _) = &adapter.adapter else {
            panic!("Synthetic audit route is an endpoint adapter");
        };
        let strings = model_visible_strings();
        assert!(strings.len() > 1000, "corpus unexpectedly small");
        let tripped: Vec<&String> = strings
            .iter()
            .filter(|text| {
                provider.redact_receipt_value(&Value::String((*text).clone()))
                    != Value::String((*text).clone())
            })
            .collect();
        assert!(
            tripped.is_empty(),
            "{} benchmark strings trip the detector, e.g. {:?}",
            tripped.len(),
            tripped
                .iter()
                .take(5)
                .map(|t| t.chars().take(160).collect::<String>())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn endpoint_distinct_served_pin_is_bound_to_replay_wire() {
        let body = json!({"id":"fixture-id", "model":"served-fixture", "choices":[{"message":{"role":"assistant","content":"hello","tool_calls":[]},"finish_reason":"stop"}], "usage":{"prompt_tokens":10,"completion_tokens":3}}).to_string();
        let base = spawn_http_reply(200, body).await;
        let adapter = CpaDevAdapter::from_openai_endpoint_with_served_model(
            endpoint_config(),
            &base,
            None,
            30,
            Some("served-fixture"),
        )
        .unwrap();
        assert_eq!(adapter.fingerprint()["model"], "fixture-model");
        assert_eq!(
            adapter.fingerprint()["expected_served_models"],
            json!(["served-fixture"])
        );
        let dir = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(dir.path().join("receipts.jsonl")).unwrap();
        let request = Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let meter = SlotMeter::new("endpoint-fixture").unwrap();
        let result = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(matches!(result.outcome, ResponseOutcome::Generation { .. }));
        let text = std::fs::read_to_string(dir.path().join("receipts.jsonl")).unwrap();
        let rows: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let find = |event: &str| {
            rows.iter()
                .find(|row| row["event"] == event)
                .unwrap()
                .clone()
        };
        let effective = find("dev_effective_request");
        let wire = find("provider_wire_response");
        let recorded: WireResponse =
            serde_json::from_value(find("raw_response")["response"].clone()).unwrap();
        let fingerprint = adapter.fingerprint();
        verify_endpoint_scored_evidence(&fingerprint, &request, &effective, &wire, &recorded)
            .unwrap();
        let mut altered = fingerprint.clone();
        altered["expected_served_models"] = json!(["other"]);
        let mut changed_effective = effective.clone();
        changed_effective["fingerprint"] = altered.clone();
        assert!(
            verify_endpoint_scored_evidence(
                &altered,
                &request,
                &changed_effective,
                &wire,
                &recorded
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn endpoint_mismatched_served_model_cannot_produce_a_generation() {
        let body = json!({"id":"fixture-id", "model":"different-model", "choices":[{"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}], "usage":{"prompt_tokens":10,"completion_tokens":3}}).to_string();
        let base = spawn_http_reply(200, body).await;
        let adapter =
            CpaDevAdapter::from_openai_endpoint(endpoint_config(), &base, None, 30).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(directory.path().join("receipts.jsonl")).unwrap();
        let request = Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let meter = SlotMeter::new("endpoint-fixture").unwrap();
        let result = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(!matches!(
            result.outcome,
            ResponseOutcome::Generation { .. }
        ));
    }

    async fn spawn_http_reply(status: u16, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut chunk = [0u8; 2048];
                let mut request_len = None;
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..n]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&request[..end]);
                        request_len = Some(
                            headers
                                .lines()
                                .filter_map(|line| line.split_once(':'))
                                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                                .unwrap_or(0),
                        );
                    }
                    if let Some(length) = request_len
                        && let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n")
                        && request.len() >= end + 4 + length
                    {
                        break;
                    }
                }
                let reply = format!(
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{addr}/v1")
    }

    fn local_cpa_adapter(base: &str) -> CpaDevAdapter {
        let mut provider_config = OpenAICompatConfig::new("fixture-model");
        provider_config.api = OpenAiApi::Responses;
        provider_config.max_retries = 0;
        provider_config.base_url_env = Some(PRIVATE_URL_ENV.into());
        provider_config.api_key_env = Some(PRIVATE_KEY_ENV.into());
        provider_config.user_agent = Some("identitybench-dev/6".into());
        provider_config.accept = Some("application/json".into());
        provider_config.env_override = Some(BTreeMap::from([
            (PRIVATE_URL_ENV.into(), base.into()),
            (PRIVATE_KEY_ENV.into(), "private-wire-key-001".into()),
        ]));
        CpaDevAdapter {
            adapter: Adapter::Cpa(Box::new(
                OpenAICompatProvider::new(provider_config).unwrap(),
            )),
            config: DevModelConfig {
                model: "fixture-model".into(),
                effort: "medium".into(),
                max_output_tokens: Some(4096),
            },
            api: OpenAiApi::Responses,
        }
    }
    struct Mock {
        seen: Mutex<Vec<ModelRequest>>,
    }
    #[async_trait]
    impl Provider for Mock {
        fn kind(&self) -> &str {
            "mock"
        }
        fn model(&self) -> &str {
            "fixture"
        }
        fn endpoint_identity(&self) -> String {
            "no-network".into()
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::new(false, false, true)
        }
        async fn complete(&self, request: &ModelRequest) -> ModelResponse {
            self.seen.lock().unwrap().push(request.clone());
            ModelResponse {text:Some(r#"{"actions":[{"action":"read","arguments":{"id":"handbook"}}]}"#.into()),stop_reason:Some("stop".into()),raw:Some(json!({"id":"fixture-completion","raw_usage":{"input_tokens":20,"output_tokens":4}}).as_object().unwrap().clone()),..ModelResponse::default()}
        }
    }
    #[tokio::test]
    async fn mock_proves_single_canonical_message_and_one_metered_call() {
        let directory = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(directory.path().join("receipts.jsonl")).unwrap();
        let mock = Arc::new(Mock {
            seen: Mutex::new(Vec::new()),
        });
        let adapter = CpaDevAdapter {
            adapter: Adapter::Mock(mock.clone()),
            config: DevModelConfig {
                model: "fixture".into(),
                effort: "high".into(),
                max_output_tokens: Some(128000),
            },
            api: OpenAiApi::Responses,
        };
        let request = Transcript::new("fixed system", "public dev opening")
            .unwrap()
            .render()
            .unwrap();
        let meter = SlotMeter::new("public-dev").unwrap();
        let result = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(matches!(result.outcome, ResponseOutcome::Generation { .. }));
        assert_eq!(meter.generations_reserved().unwrap(), 1);
        let calls = mock.seen.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].messages, vec![Message::user(&request.user)]);
        assert_eq!(calls[0].system, request.system);
        assert_eq!(calls[0].params.effort.as_deref(), Some("high"));
        assert_eq!(calls[0].params.extra["service_tier"], "priority");
        let entry = &meter.entries().unwrap()[0];
        assert_eq!(entry.usage.input_tokens, Some(20));
        assert_eq!(entry.usage.reasoning_tokens, None);
        assert_eq!(adapter.fingerprint()["ranked_admission"], false);
    }

    #[tokio::test]
    async fn local_http_wire_receipt_is_journaled_before_action_parsing_and_usage_is_inclusive() {
        let body = json!({
            "id":"resp_public_wire",
            "model":"fixture-served-model-v2",
            "status":"completed",
            "version":"fixture-wire-v1",
            "output":[{"type":"message","content":[{"type":"output_text","text":"{\\\"actions\\\":[{\\\"action\\\":\\\"read\\\",\\\"arguments\\\":{\\\"id\\\":\\\"handbook\\\"}}]}"}]}],
            "usage":{
                "input_tokens":45,
                "output_tokens":5,
                "total_tokens":121,
                "input_tokens_details":{"cached_tokens":0},
                "output_tokens_details":{"reasoning_tokens":71}
            }
        }).to_string();
        let url = spawn_http_reply(200, body.clone()).await;
        let adapter = local_cpa_adapter(&url);
        let directory = tempfile::tempdir().unwrap();
        let journal_path = directory.path().join("receipts.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let meter = SlotMeter::new("public-dev-local-http").unwrap();
        let request = Transcript::new("fixed system", "public dev opening")
            .unwrap()
            .render()
            .unwrap();

        let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Generation { .. }
        ));
        let entry = &meter.entries().unwrap()[0];
        assert_eq!(entry.usage.input_tokens, Some(45));
        assert_eq!(entry.usage.output_tokens, Some(76));
        assert_eq!(entry.usage.reasoning_tokens, Some(71));
        assert_eq!(disjoint_usage(&entry.usage).unwrap().output_tokens, Some(5));

        let log = std::fs::read_to_string(journal_path).unwrap();
        let events: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let wire_index = events
            .iter()
            .position(|event| event["event"] == "provider_wire_response")
            .unwrap();
        let raw_index = events
            .iter()
            .position(|event| event["event"] == "raw_response")
            .unwrap();
        let classification_index = events
            .iter()
            .position(|event| event["event"] == "classification")
            .unwrap();
        assert!(wire_index < raw_index && raw_index < classification_index);
        let wire_event = &events[wire_index];
        assert_eq!(wire_event["reservation"]["id"], completion.reservation.id);
        assert_eq!(wire_event["wire"]["http_status"], 200);
        assert_eq!(wire_event["wire"]["response_body"], body);
        assert_eq!(wire_event["wire"]["original_body_bytes"], body.len());
        assert!(!wire_event["wire"]["body_redacted"].as_bool().unwrap());
        let trace_sha = digest(serde_json::to_vec(wire_event).unwrap());
        assert_eq!(
            events[raw_index]["response"]["raw_envelope"]["provider_wire_receipt_sha256"][0],
            trace_sha
        );
        assert_eq!(
            events[raw_index]["response"]["raw_envelope"]["v6_usage_normalization"]["output_semantics"],
            "exclusive"
        );
        assert_eq!(
            events[raw_index]["response"]["raw_envelope"]["v6_usage_normalization"]["evidence"],
            "total=input+output+reasoning"
        );
    }

    #[tokio::test]
    async fn local_http_provider_failure_receipt_is_redacted_and_quarantined() {
        let secret = "private-wire-key-001";
        let body = json!({
            "error": {
                "code":"authentication_error",
                "message":format!("provider echoed credential {secret}")
            }
        })
        .to_string();
        let url = spawn_http_reply(401, body).await;
        let adapter = local_cpa_adapter(&url);
        let directory = tempfile::tempdir().unwrap();
        let journal_path = directory.path().join("receipts.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let meter = SlotMeter::new("public-dev-model-failure").unwrap();
        let request = Transcript::new("fixed system", "public dev opening")
            .unwrap()
            .render()
            .unwrap();

        let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Quarantined { .. }
        ));
        assert_eq!(
            meter.entries().unwrap()[0].status,
            ReservationStatus::Quarantined
        );
        let log = std::fs::read_to_string(journal_path).unwrap();
        assert!(!log.contains(secret));
        let wire: Value = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .find(|event: &Value| event["event"] == "provider_wire_response")
            .unwrap();
        assert_eq!(wire["wire"]["http_status"], 401);
        assert!(wire["wire"]["body_redacted"].as_bool().unwrap());
        assert!(
            !wire["wire"]["response_body"]
                .as_str()
                .unwrap()
                .contains(secret)
        );
    }

    #[tokio::test]
    async fn absent_http_error_usage_stays_null_in_generation_and_neutral_receipts() {
        for neutral in [false, true] {
            let url = spawn_http_reply(
                429,
                json!({"error":{"type":"rate_limit_error","message":"fixture unavailable"}})
                    .to_string(),
            )
            .await;
            let adapter = local_cpa_adapter(&url);
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("receipts.jsonl");
            let journal = ResponseJournal::create(&path).unwrap();
            if neutral {
                let record = adapter
                    .probe_call("neutral fixture", "challenge", &journal)
                    .await
                    .unwrap();
                assert!(record["response"]["usage"].is_null());
                assert!(record["response"]["raw"]["raw_usage"].is_null());
            } else {
                let meter = SlotMeter::new("missing-usage-fixture").unwrap();
                let request = Transcript::new("fixed system", "public opening")
                    .unwrap()
                    .render()
                    .unwrap();
                adapter.generate(&meter, &request, &journal).await.unwrap();
                assert_eq!(meter.entries().unwrap()[0].usage, UsageCounters::default());
                let events = std::fs::read_to_string(&path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap())
                    .collect::<Vec<_>>();
                let raw = events
                    .iter()
                    .find(|r| r["event"] == "raw_response")
                    .unwrap();
                assert!(raw["response"]["raw_envelope"]["response"]["usage"].is_null());
                let classification = events
                    .iter()
                    .find(|r| r["event"] == "classification")
                    .unwrap();
                assert_eq!(
                    classification["raw_receipt_sha256"],
                    digest(serde_json::to_vec(raw).unwrap())
                );
                assert!(classification["usage"]["input_tokens"].is_null());
            }
        }
    }

    #[test]
    fn receipt_usage_preserves_explicit_zero_and_masks_only_unreported_counters() {
        let mut response = ModelResponse::default();
        assert!(receipt_response(&response).unwrap()["usage"].is_null());
        response.raw = Some(
            json!({"raw_usage":{"input_tokens":0,"output_tokens":0}})
                .as_object()
                .unwrap()
                .clone(),
        );
        let receipt = receipt_response(&response).unwrap();
        assert_eq!(receipt["usage"]["input_tokens"], 0);
        assert_eq!(receipt["usage"]["output_tokens"], 0);
        assert!(receipt["usage"]["reasoning_tokens"].is_null());
        assert!(receipt["usage"]["cache_read_tokens"].is_null());
        response.raw = Some(
            json!({"raw_usage":{"input_tokens":4}})
                .as_object()
                .unwrap()
                .clone(),
        );
        response.usage.input_tokens = 4;
        let receipt = receipt_response(&response).unwrap();
        assert_eq!(receipt["usage"]["input_tokens"], 4);
        assert!(receipt["usage"]["output_tokens"].is_null());
    }

    #[tokio::test]
    async fn local_http_sensitive_model_text_is_redacted_and_never_executed() {
        let secret = "private-wire-key-001";
        let body = json!({
            "id":"resp_secret_echo",
            "model":"fixture-served-model",
            "status":"completed",
            "output":[{"type":"message","content":[{"type":"output_text","text":format!("Bearer {secret}")}]}],
            "usage":{"input_tokens":2,"output_tokens":4,"total_tokens":6}
        })
        .to_string();
        let url = spawn_http_reply(200, body).await;
        let adapter = local_cpa_adapter(&url);
        let directory = tempfile::tempdir().unwrap();
        let journal_path = directory.path().join("receipts.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let meter = SlotMeter::new("public-dev-secret-output").unwrap();
        let request = Transcript::new("fixed system", "public dev opening")
            .unwrap()
            .render()
            .unwrap();

        let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Quarantined { .. }
        ));
        assert_eq!(
            meter.entries().unwrap()[0].status,
            ReservationStatus::Quarantined
        );
        let log = std::fs::read_to_string(journal_path).unwrap();
        assert!(!log.contains(secret));
        let events: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let wire = events
            .iter()
            .find(|event| event["event"] == "provider_wire_response")
            .unwrap();
        assert!(wire["wire"]["body_redacted"].as_bool().unwrap());
        let raw = events
            .iter()
            .find(|event| event["event"] == "raw_response")
            .unwrap();
        assert_eq!(raw["response"]["framing"], "incomplete");
        assert_eq!(
            raw["response"]["error_class"],
            "sensitive_response_content_redacted"
        );
        assert!(!raw["response"]["raw_envelope"].to_string().contains(secret));
    }

    #[tokio::test]
    async fn local_http_public_synthetic_url_survives_valid_receipt_and_generation() {
        let public_url = "https://forge.synthetic.invalid/modules/connector?q=a,b).";
        let action_text = r#"{"actions":[{"action":"read","arguments":{"id":"https:\/\/forge.synthetic.invalid/modules/connector?q=a,b)."}}]}"#;
        let body = json!({
            "id":"resp_public_uri",
            "model":"fixture-served-model",
            "status":"completed",
            "output":[{"type":"message","content":[{"type":"output_text","text":action_text}]}],
            "usage":{"input_tokens":2,"output_tokens":4,"total_tokens":6}
        })
        .to_string();
        let url = spawn_http_reply(200, body.clone()).await;
        let adapter = local_cpa_adapter(&url);
        let directory = tempfile::tempdir().unwrap();
        let journal_path = directory.path().join("receipts.jsonl");
        let journal = ResponseJournal::create(&journal_path).unwrap();
        let meter = SlotMeter::new("public-dev-uri-output").unwrap();
        let request = Transcript::new("fixed system", "public dev opening")
            .unwrap()
            .render()
            .unwrap();

        let completion = adapter.generate(&meter, &request, &journal).await.unwrap();
        let ResponseOutcome::Generation { generation } = completion.outcome else {
            panic!("credential-free synthetic URI should remain a generation");
        };
        let action = &generation.batch.as_ref().unwrap().actions[0];
        assert_eq!(action.arguments["id"], public_url);

        let log = std::fs::read_to_string(journal_path).unwrap();
        let events: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let wire = events
            .iter()
            .find(|event| event["event"] == "provider_wire_response")
            .unwrap();
        assert!(!wire["wire"]["body_redacted"].as_bool().unwrap());
        assert_eq!(wire["wire"]["response_body"], body);
        let reparsed_body: Value =
            serde_json::from_str(wire["wire"]["response_body"].as_str().unwrap()).unwrap();
        assert_eq!(
            reparsed_body["output"][0]["content"][0]["text"],
            action_text
        );
        let raw = events
            .iter()
            .find(|event| event["event"] == "raw_response")
            .unwrap();
        assert_eq!(
            raw["response"]["raw_envelope"]["response"]["text"],
            action_text
        );
        assert!(!log.contains("REDACTED_INVALID_JSON"));
    }

    #[test]
    fn output_counter_normalization_requires_reconcilable_total_evidence() {
        let exclusive = json!({
            "input_tokens":45,
            "output_tokens":5,
            "total_tokens":121,
            "output_tokens_details":{"reasoning_tokens":71}
        });
        let (output, reasoning, evidence) = normalize_output_usage(Some(&exclusive));
        assert_eq!((output, reasoning), (Some(76), Some(71)));
        assert_eq!(evidence["output_semantics"], "exclusive");

        let inclusive = json!({
            "input_tokens":45,
            "output_tokens":76,
            "total_tokens":121,
            "output_tokens_details":{"reasoning_tokens":71}
        });
        let (output, reasoning, evidence) = normalize_output_usage(Some(&inclusive));
        assert_eq!((output, reasoning), (Some(76), Some(71)));
        assert_eq!(evidence["output_semantics"], "inclusive");

        let ambiguous = json!({
            "input_tokens":45,
            "output_tokens":5,
            "output_tokens_details":{"reasoning_tokens":71}
        });
        let (output, reasoning, evidence) = normalize_output_usage(Some(&ambiguous));
        assert_eq!((output, reasoning), (None, Some(71)));
        assert_eq!(evidence["output_semantics"], "ambiguous");
        assert_eq!(evidence["evidence"], "reasoning_without_reconcilable_total");

        let missing_details = json!({"input_tokens":45,"output_tokens":5});
        let (output, reasoning, evidence) = normalize_output_usage(Some(&missing_details));
        assert_eq!((output, reasoning), (None, None));
        assert_eq!(evidence["raw_output_tokens"], 5);
        assert_eq!(evidence["output_semantics"], "ambiguous");

        let zero_reasoning = json!({
            "input_tokens":45,
            "output_tokens":5,
            "output_tokens_details":{"reasoning_tokens":0}
        });
        let (output, reasoning, evidence) = normalize_output_usage(Some(&zero_reasoning));
        assert_eq!((output, reasoning), (Some(5), Some(0)));
        assert_eq!(evidence["output_semantics"], "unchanged");
    }
    #[test]
    fn constructor_refuses_endpoint_fallback_and_redacts_toml_errors() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        let mut file = options.open(&path).unwrap();
        file.write_all(b"[model_providers.cpa]\nbase_url='https://example.invalid/v1'\nwire_api='responses'\nexperimental_bearer_token='fixture-secret'\n").unwrap();
        let config = DevModelConfig {
            model: "fixture".into(),
            effort: "high".into(),
            max_output_tokens: Some(128000),
        };
        assert!(CpaDevAdapter::from_config_file(config.clone(), &path).is_err());
        std::fs::write(&path, "experimental_bearer_token = 'fixture-secret\n").unwrap();
        let error = CpaDevAdapter::from_config_file(config, &path)
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains("fixture-secret"));
    }
}
