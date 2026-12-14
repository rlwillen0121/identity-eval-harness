//! Frozen pricing table compatibility, independent of retired benchmark runners.
use anyhow::{Context, Result, bail};
use ib_core::{artifact, hashing::sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};
/// Pricing rates in USD micros per 1M tokens.
///
/// Cache-write tokens are priced at `cache_write_micros_per_million` when present and are never
/// folded into cache-read tokens (`SPEC-v5.2` §10.2). Without a cache-write rate they are priced
/// as uncached input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PricingRatesV52 {
    pub uncached_input_micros_per_million: i64,
    pub cached_input_micros_per_million: i64,
    #[serde(default)]
    pub cache_write_micros_per_million: Option<i64>,
    pub output_micros_per_million: i64,
    pub reasoning_micros_per_million: i64,
}

impl PricingRatesV52 {
    /// Parse either micros-per-million JSON or calibration USD-per-1M JSON.
    pub fn from_json_value(value: &Value) -> Result<Self> {
        let obj = value
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("pricing JSON must be an object"))?;

        if obj.contains_key("uncached_input_micros_per_million") {
            let get_micros = |key: &str| -> Result<i64> {
                let n = obj
                    .get(key)
                    .and_then(Value::as_i64)
                    .ok_or_else(|| anyhow::anyhow!("pricing field '{key}' must be an integer"))?;
                if n < 0 {
                    bail!("pricing field '{key}' must be non-negative");
                }
                Ok(n)
            };
            let cache_write = match obj.get("cache_write_micros_per_million") {
                None | Some(Value::Null) => None,
                Some(_) => Some(get_micros("cache_write_micros_per_million")?),
            };
            return Ok(Self {
                uncached_input_micros_per_million: get_micros("uncached_input_micros_per_million")?,
                cached_input_micros_per_million: get_micros("cached_input_micros_per_million")?,
                cache_write_micros_per_million: cache_write,
                output_micros_per_million: get_micros("output_micros_per_million")?,
                reasoning_micros_per_million: get_micros("reasoning_micros_per_million")?,
            });
        }

        if obj.contains_key("input_per_1m_usd") {
            let get_usd_micros = |key: &str| -> Result<i64> {
                let f = obj
                    .get(key)
                    .and_then(Value::as_f64)
                    .ok_or_else(|| anyhow::anyhow!("pricing field '{key}' must be a number"))?;
                if !f.is_finite() || f < 0.0 {
                    bail!("pricing field '{key}' must be finite and non-negative");
                }
                let micros = (f * 1_000_000.0).round();
                if !micros.is_finite() || micros >= i64::MAX as f64 {
                    bail!("pricing field '{key}' is too large to represent in micros");
                }
                Ok(micros as i64)
            };
            let uncached = get_usd_micros("input_per_1m_usd")?;
            let cached = match obj.get("cached_input_per_1m_usd") {
                None | Some(Value::Null) => 0,
                Some(_) => get_usd_micros("cached_input_per_1m_usd")?,
            };
            let cache_write = match obj.get("cache_write_per_1m_usd") {
                None | Some(Value::Null) => None,
                Some(_) => Some(get_usd_micros("cache_write_per_1m_usd")?),
            };
            let output = get_usd_micros("output_per_1m_usd")?;
            let reasoning = match obj.get("reasoning_per_1m_usd") {
                None | Some(Value::Null) => output,
                Some(_) => get_usd_micros("reasoning_per_1m_usd")?,
            };
            return Ok(Self {
                uncached_input_micros_per_million: uncached,
                cached_input_micros_per_million: cached,
                cache_write_micros_per_million: cache_write,
                output_micros_per_million: output,
                reasoning_micros_per_million: reasoning,
            });
        }

        bail!(
            "unrecognized pricing JSON schema; expected uncached_input_micros_per_million or input_per_1m_usd"
        )
    }
}
/// Loaded pricing artifact with raw SHA-256 digest (`pricing_sha256`).
#[derive(Debug, Clone)]
pub struct LoadedPricingV52 {
    pub artifact: PricingArtifactV52,
    pub sha256: String,
    pub raw_bytes: Vec<u8>,
}

/// Parsed form of either the legacy shared-rate pricing JSON or a frozen per-model table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PricingArtifactV52 {
    Single(PricingRatesV52),
    Table {
        as_of: String,
        models: BTreeMap<String, PricingTableEntryV52>,
    },
}

/// One model's rates and provenance in a v5.2 pricing table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PricingTableEntryV52 {
    pub rates: PricingRatesV52,
    pub source_url: String,
}

impl LoadedPricingV52 {
    /// Return the legacy shared rate or the exact model row from a pricing table.
    #[must_use]
    pub fn rates_for_model(&self, model_id: &str) -> Option<PricingRatesV52> {
        match &self.artifact {
            PricingArtifactV52::Single(rates) => Some(*rates),
            PricingArtifactV52::Table { models, .. } => {
                models.get(model_id).map(|entry| entry.rates)
            }
        }
    }

    #[must_use]
    pub fn as_of(&self) -> Option<&str> {
        match &self.artifact {
            PricingArtifactV52::Single(_) => None,
            PricingArtifactV52::Table { as_of, .. } => Some(as_of),
        }
    }

    #[must_use]
    pub fn source_url_for_model(&self, model_id: &str) -> Option<&str> {
        match &self.artifact {
            PricingArtifactV52::Single(_) => None,
            PricingArtifactV52::Table { models, .. } => {
                models.get(model_id).map(|entry| entry.source_url.as_str())
            }
        }
    }
}

const PRICING_TABLE_SCHEMA_V52: &str = "identitybench-v52-pricing-table-v1";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PricingTableV52 {
    #[serde(rename = "schema")]
    _schema: String,
    as_of: String,
    models: BTreeMap<String, Value>,
}

fn parse_pricing_table_model_v52(value: &Value, model_id: &str) -> Result<PricingTableEntryV52> {
    let object = value
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("pricing table model '{model_id}' must be an object"))?;
    let source_url = object
        .get("source_url")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("pricing table model '{model_id}' source_url must be non-empty")
        })?
        .to_owned();
    if !object.contains_key("uncached_input_micros_per_million") {
        bail!("pricing table model '{model_id}' requires integer micros per million");
    }
    let rates = PricingRatesV52::from_json_value(value)
        .with_context(|| format!("invalid pricing rates for model '{model_id}'"))?;
    if rates.cache_write_micros_per_million.is_none() {
        bail!(
            "pricing table model '{model_id}' requires an integer cache_write_micros_per_million"
        );
    }
    Ok(PricingTableEntryV52 { rates, source_url })
}

fn validate_pricing_date(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, byte)| matches!(i, 4 | 7) || byte.is_ascii_digit())
    {
        bail!("pricing table as_of must be a valid YYYY-MM-DD date");
    }
    let year: u32 = value[0..4].parse()?;
    let month: u32 = value[5..7].parse()?;
    let day: u32 = value[8..10].parse()?;
    let leap_year =
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => 0,
    };
    if !(1..=days_in_month).contains(&day) {
        bail!("pricing table as_of must be a valid YYYY-MM-DD date");
    }
    Ok(())
}

pub fn load_pricing_v52(path: &Path) -> Result<LoadedPricingV52> {
    let raw_bytes = artifact::read_limited(path, 4 * 1024 * 1024)
        .with_context(|| format!("failed to read pricing {}", path.display()))?;
    let value: Value = serde_json::from_slice(&raw_bytes).context("pricing JSON is invalid")?;
    let artifact = match value
        .as_object()
        .and_then(|obj| obj.get("schema"))
        .and_then(Value::as_str)
    {
        Some(PRICING_TABLE_SCHEMA_V52) => {
            let table: PricingTableV52 = serde_json::from_value(value)
                .context("pricing table does not match identitybench-v52-pricing-table-v1")?;
            validate_pricing_date(&table.as_of)?;
            if table.models.is_empty() {
                bail!("pricing table models must contain at least one model row");
            }
            let models = table
                .models
                .into_iter()
                .map(|(model_id, row)| {
                    if model_id.trim().is_empty() {
                        bail!("pricing table model_id must be non-empty");
                    }
                    Ok((
                        model_id.clone(),
                        parse_pricing_table_model_v52(&row, &model_id)?,
                    ))
                })
                .collect::<Result<BTreeMap<_, _>>>()?;
            PricingArtifactV52::Table {
                as_of: table.as_of,
                models,
            }
        }
        _ => PricingArtifactV52::Single(PricingRatesV52::from_json_value(&value)?),
    };
    let sha256 = sha256_hex(&raw_bytes);
    Ok(LoadedPricingV52 {
        artifact,
        sha256,
        raw_bytes,
    })
}
