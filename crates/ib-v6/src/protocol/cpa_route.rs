//! Protected global CPA route reader shared by diagnostic HTTP consumers.
//! No Debug implementation; endpoint and credentials remain inside this crate.
use anyhow::{Result, ensure};
use ib_providers::openai_compat::OpenAiApi;
use std::path::{Path, PathBuf};
pub(super) struct ProtectedCpaRoute {
    pub(super) endpoint: String,
    pub(super) credential: String,
    pub(super) api: OpenAiApi,
}
pub(super) fn global_path() -> Result<PathBuf> {
    let directory = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))
        .ok_or_else(|| anyhow::anyhow!("global Codex configuration directory unavailable"))?;
    Ok(directory.join("config.toml"))
}
pub(super) fn read(path: &Path) -> Result<ProtectedCpaRoute> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| anyhow::anyhow!("protected global CPA configuration unavailable"))?;
    ensure!(
        metadata.is_file() && metadata.len() <= 2 * 1024 * 1024,
        "invalid global CPA configuration file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "global CPA configuration must be owner-only"
        );
    }
    let text = std::fs::read_to_string(path)
        .map_err(|_| anyhow::anyhow!("global CPA configuration is unreadable"))?;
    // Do not attach parse errors: TOML diagnostics can quote the credential-bearing line.
    let global: toml::Value = toml::from_str(&text)
        .map_err(|_| anyhow::anyhow!("global CPA configuration is malformed"))?;
    let cpa = global
        .get("model_providers")
        .and_then(|p| p.get("cpa"))
        .and_then(toml::Value::as_table)
        .ok_or_else(|| anyhow::anyhow!("global cpa provider is missing"))?;
    let endpoint = cpa
        .get("base_url")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("global cpa endpoint is missing"))?
        .trim_end_matches('/');
    let parsed =
        url::Url::parse(endpoint).map_err(|_| anyhow::anyhow!("invalid global cpa endpoint"))?;
    ensure!(
        parsed.scheme() == "https"
            && parsed.host().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "global cpa requires an HTTPS endpoint without embedded credentials"
    );
    // An ambient endpoint may corroborate the protected route, never override it.
    let active_endpoint = std::env::var("OPENAI_BASE_URL").ok();
    ensure!(
        active_endpoint.as_deref().map_or_else(
            || global.get("model_provider").and_then(toml::Value::as_str) == Some("cpa"),
            |active| active.trim_end_matches('/') == endpoint
        ),
        "global cpa endpoint does not match the active route"
    );
    let api = match cpa.get("wire_api").and_then(toml::Value::as_str) {
        Some("responses") => OpenAiApi::Responses,
        Some("chat") | Some("chat_completions") => OpenAiApi::ChatCompletions,
        _ => anyhow::bail!("global cpa wire API must be explicitly configured"),
    };
    // All endpoint and secret lookups resolve before provider construction. The private
    // override contains both values, so ib-providers cannot fall back to a vendor key.
    let credential = if let Some(name) = cpa.get("env_key").and_then(toml::Value::as_str) {
        std::env::var(name).ok()
    } else {
        cpa.get("experimental_bearer_token")
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
    }
    .filter(|key| !key.trim().is_empty())
    .ok_or_else(|| anyhow::anyhow!("protected global CPA credential unavailable"))?;
    Ok(ProtectedCpaRoute {
        endpoint: endpoint.into(),
        credential,
        api,
    })
}
