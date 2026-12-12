//! Hash-chained registry of clean-room audit sessions.
//!
//! The first entry fixes the designer vendor set once. A session is registered before its
//! first generation, and its lock is recorded together with the digests of the session
//! output it was reproduced from. Each entry carries the digest of the one before it, so
//! the head digest commits to every session that was ever started, matched or not.
use super::AuditorTuple;
use crate::protocol::digest;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

pub const REGISTRY_SCHEMA: &str = "identitybench.v6.audit-session-registry.v2";
/// `previous` of the first entry, and the head of an empty registry.
pub const REGISTRY_GENESIS: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
/// Corpus name of the twelve public Dev companies; any other corpus is a pack digest.
pub const DEV_CORPUS: &str = "v6_dev";
/// Verified endpoint sessions use a distinct transport, never the rehearsal transport.
pub const OFFICIAL_ENDPOINT_TRANSPORT: &str = "audit_official_endpoint_v1";
/// Synthetic-mediated endpoint evidence, separate from first-party xAI evidence.
pub const SYNTHETIC_ENDPOINT_TRANSPORT: &str = "audit_synthetic_endpoint_v1";
/// Cursor-mediated sessions are disclosed and verified separately from direct xAI sessions.
pub const OFFICIAL_CURSOR_TRANSPORT: &str = "audit_cursor_process_v1";
/// Google audit mediated by a pinned GitHub Copilot process.
pub const OFFICIAL_COPILOT_TRANSPORT: &str = "audit_copilot_process_v1";
/// Opt-in audit-only bounded recovery, pinned before the first dispatch.
pub const CURSOR_REISSUE_POLICY: &str = "cursor-safe-reissue-once-v1";
/// Vendors whose models designed or hardened the benchmark: the engine and the generator
/// were written by Anthropic models. Legacy openings carry exactly this set; conditional
/// openings carry the separate, revised-source policy below.
pub const DESIGNER_VENDORS: [&str; 1] = ["anthropic"];
/// Reviewed provenance policy for this conditional-v2 source generation.
pub const CONDITIONAL_DESIGNER_VENDORS: [&str; 2] = ["anthropic", "openai"];
/// Vendors a designer or auditor can be named as. A name outside this list is refused, so
/// a misspelt designer vendor cannot pass the different-vendor rule.
pub const VENDORS: [&str; 10] = [
    "alibaba",
    "anthropic",
    "deepseek",
    "google",
    "meta",
    "mistral",
    "moonshot",
    "openai",
    "xai",
    "zhipu",
];

/// The vendor behind a native CLI kind.
pub fn cli_vendor(cli: &str) -> Result<&'static str> {
    match cli {
        "claude_cli" => Ok("anthropic"),
        "codex_cli" => Ok("openai"),
        _ => bail!("unsupported auditor CLI"),
    }
}

fn hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegistryEvent {
    /// The first entry and only there: the designer vendor set every session must carry.
    Open { designer_vendors: Vec<String> },
    /// Separate opening: the reviewed author policy is bound to one exact framing source.
    OpenConditional {
        designer_vendors: Vec<String>,
        source_sha256: String,
    },
    /// A session about to start. The session's identity is this entry's digest.
    Register {
        corpus: String,
        company: String,
        company_sha256: String,
        auditor: AuditorTuple,
        designer_vendors: Vec<String>,
        transport: String,
    },
    /// Conditional sessions pin the entire framing before any generation.
    RegisterConditional {
        corpus: String,
        company: String,
        company_sha256: String,
        auditor: AuditorTuple,
        designer_vendors: Vec<String>,
        transport: String,
        pins: ConditionalPins,
    },
    /// An endpoint session pins the authenticated admission snapshot before generation.
    RegisterConditionalEndpoint {
        corpus: String,
        company: String,
        company_sha256: String,
        auditor: AuditorTuple,
        designer_vendors: Vec<String>,
        transport: String,
        pins: ConditionalPins,
        admission_sha256: String,
    },
    /// A Cursor-mediated session binds the exact adapter before provider dispatch.
    RegisterConditionalCursor {
        corpus: String,
        company: String,
        company_sha256: String,
        auditor: AuditorTuple,
        designer_vendors: Vec<String>,
        transport: String,
        pins: ConditionalPins,
        adapter_sha256: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reissue_policy: Option<String>,
    },
    /// A Google-via-Copilot auditor pins the exact process adapter before dispatch.
    RegisterConditionalCopilot {
        corpus: String,
        company: String,
        company_sha256: String,
        auditor: AuditorTuple,
        designer_vendors: Vec<String>,
        transport: String,
        pins: ConditionalPins,
        adapter_sha256: String,
    },
    /// The digest of the exact lock file a registered session produced, and of the session
    /// output it was reproduced from: the journaled envelope, the ledger and the transcript.
    Lock {
        session: String,
        lock_sha256: String,
        expectations_sha256: String,
        ledger_sha256: String,
        transcript_sha256: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConditionalPins {
    pub protocol: String,
    pub vocabulary_sha256: String,
    pub reference_sha256: String,
    pub source_sha256: String,
    pub binary_sha256: String,
    pub spec_sha256: String,
    pub system_sha256: String,
}

impl RegistryEvent {
    pub fn conditional_opening(source_sha256: String) -> Self {
        Self::OpenConditional {
            designer_vendors: CONDITIONAL_DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect(),
            source_sha256,
        }
    }
    /// The opening entry of a new registry.
    pub fn opening() -> Self {
        Self::Open {
            designer_vendors: DESIGNER_VENDORS.iter().map(|v| v.to_string()).collect(),
        }
    }
}

/// The session output a lock was reproduced from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockBinding {
    pub expectations_sha256: String,
    pub ledger_sha256: String,
    pub transcript_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RegistryEntry {
    pub schema: String,
    pub sequence: u64,
    pub previous: String,
    pub event: RegistryEvent,
}

/// One registered session and, once locked, the digest of its lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredSession {
    pub session: String,
    pub corpus: String,
    pub company: String,
    pub company_sha256: String,
    pub auditor: AuditorTuple,
    pub designer_vendors: Vec<String>,
    pub transport: String,
    pub conditional_pins: Option<ConditionalPins>,
    pub admission_sha256: Option<String>,
    pub cursor_adapter_sha256: Option<String>,
    pub copilot_adapter_sha256: Option<String>,
    pub cursor_reissue_policy: Option<String>,
    pub lock_sha256: Option<String>,
    pub binding: Option<LockBinding>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    entries: Vec<(String, RegistryEntry)>,
}

impl Registry {
    /// Verify the whole chain. The file is one compact JSON entry per line; any other
    /// encoding, a broken link or an entry the rules below refuse fails the parse.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).context("registry is not UTF-8")?;
        ensure!(
            text.is_empty() || text.ends_with('\n'),
            "registry ends in a partial entry"
        );
        let mut registry = Self::default();
        for line in text.lines() {
            let entry: RegistryEntry =
                serde_json::from_str(line).context("invalid registry entry")?;
            ensure!(
                serde_json::to_string(&entry)? == line,
                "registry entry is not in canonical encoding"
            );
            registry.admit(&entry)?;
            registry.entries.push((digest(line), entry));
        }
        Ok(registry)
    }

    fn admit(&self, entry: &RegistryEntry) -> Result<()> {
        ensure!(
            entry.schema == REGISTRY_SCHEMA
                && entry.sequence == self.entries.len() as u64 + 1
                && entry.previous == self.head(),
            "registry chain is broken"
        );
        match &entry.event {
            RegistryEvent::Open { designer_vendors } => {
                ensure!(
                    entry.sequence == 1 && designer_vendors.iter().eq(DESIGNER_VENDORS.iter()),
                    "a registry opens once, first, with the fixed designer vendor set"
                );
            }
            RegistryEvent::OpenConditional {
                designer_vendors,
                source_sha256,
            } => {
                ensure!(
                    entry.sequence == 1
                        && designer_vendors
                            .iter()
                            .eq(CONDITIONAL_DESIGNER_VENDORS.iter())
                        && hex64(source_sha256),
                    "conditional registry must open with reviewed designer vendors and an exact source digest"
                );
            }
            RegistryEvent::Register {
                corpus,
                company,
                company_sha256,
                auditor,
                designer_vendors,
                transport,
            }
            | RegistryEvent::RegisterConditional {
                corpus,
                company,
                company_sha256,
                auditor,
                designer_vendors,
                transport,
                ..
            }
            | RegistryEvent::RegisterConditionalEndpoint {
                corpus,
                company,
                company_sha256,
                auditor,
                designer_vendors,
                transport,
                ..
            }
            | RegistryEvent::RegisterConditionalCursor {
                corpus,
                company,
                company_sha256,
                auditor,
                designer_vendors,
                transport,
                ..
            }
            | RegistryEvent::RegisterConditionalCopilot {
                corpus,
                company,
                company_sha256,
                auditor,
                designer_vendors,
                transport,
                ..
            } => {
                if let RegistryEvent::RegisterConditional { pins, .. }
                | RegistryEvent::RegisterConditionalEndpoint { pins, .. }
                | RegistryEvent::RegisterConditionalCursor { pins, .. }
                | RegistryEvent::RegisterConditionalCopilot { pins, .. } = &entry.event
                {
                    ensure!(
                        ["conditional-v2", "conditional-v3"].contains(&pins.protocol.as_str())
                            && [
                                &pins.vocabulary_sha256,
                                &pins.reference_sha256,
                                &pins.source_sha256,
                                &pins.binary_sha256,
                                &pins.spec_sha256,
                                &pins.system_sha256
                            ]
                            .iter()
                            .all(|v| hex64(v)),
                        "invalid conditional protocol pins"
                    );
                }
                let is_conditional = matches!(
                    &entry.event,
                    RegistryEvent::RegisterConditional { .. }
                        | RegistryEvent::RegisterConditionalEndpoint { .. }
                        | RegistryEvent::RegisterConditionalCursor { .. }
                        | RegistryEvent::RegisterConditionalCopilot { .. }
                );
                if let RegistryEvent::RegisterConditional { pins, .. }
                | RegistryEvent::RegisterConditionalEndpoint { pins, .. }
                | RegistryEvent::RegisterConditionalCursor { pins, .. }
                | RegistryEvent::RegisterConditionalCopilot { pins, .. } = &entry.event
                {
                    ensure!(
                        self.sessions()
                            .iter()
                            .filter(|s| s.corpus == *corpus)
                            .all(|s| s
                                .conditional_pins
                                .as_ref()
                                .is_some_and(|p| p.protocol == pins.protocol)),
                        "mixed conditional versions in one corpus"
                    );
                }
                match (&self.entries.first().map(|(_, e)| &e.event), &entry.event) {
                    (
                        Some(RegistryEvent::OpenConditional { source_sha256, .. }),
                        RegistryEvent::RegisterConditional { pins, .. }
                        | RegistryEvent::RegisterConditionalEndpoint { pins, .. }
                        | RegistryEvent::RegisterConditionalCursor { pins, .. }
                        | RegistryEvent::RegisterConditionalCopilot { pins, .. },
                    ) => ensure!(
                        *source_sha256 == pins.source_sha256,
                        "conditional source differs from reviewed opening"
                    ),
                    (Some(RegistryEvent::Open { .. }), RegistryEvent::Register { .. }) => {}
                    _ => bail!("registration protocol differs from registry opening"),
                }
                ensure!(
                    self.sessions()
                        .iter()
                        .filter(|s| s.corpus == *corpus)
                        .all(|s| s.conditional_pins.is_some() == is_conditional),
                    "mixed audit protocols in one corpus"
                );
                ensure!(
                    (corpus == DEV_CORPUS || hex64(corpus))
                        && !company.is_empty()
                        && hex64(company_sha256)
                        && !auditor.model.is_empty()
                        && !auditor.effort.is_empty()
                        && (matches!(
                            &entry.event,
                            RegistryEvent::RegisterConditionalEndpoint { .. }
                                | RegistryEvent::RegisterConditionalCursor { .. }
                                | RegistryEvent::RegisterConditionalCopilot { .. }
                        ) || ["process_boundary", "scripted"].contains(&transport.as_str())),
                    "invalid session registration"
                );
                if let RegistryEvent::RegisterConditionalEndpoint {
                    pins,
                    admission_sha256,
                    auditor,
                    transport,
                    corpus,
                    ..
                } = &entry.event
                {
                    let xai = transport == OFFICIAL_ENDPOINT_TRANSPORT
                        && auditor.vendor == "xai"
                        && auditor.cli == "xai_chat_completions";
                    let synthetic = transport == SYNTHETIC_ENDPOINT_TRANSPORT
                        && auditor.cli == "synthetic_chat_completions"
                        && auditor.effort == "high"
                        && crate::protocol::synthetic_audit_model(&auditor.model).is_some_and(
                            |model| {
                                auditor.vendor == model.vendor
                                    && (!model.public_dev_only || corpus == DEV_CORPUS)
                            },
                        );
                    ensure!(
                        pins.protocol == "conditional-v3"
                            && hex64(admission_sha256)
                            && (xai || synthetic),
                        "invalid conditional endpoint registration"
                    );
                } else if let RegistryEvent::RegisterConditionalCursor {
                    pins,
                    adapter_sha256,
                    reissue_policy,
                    ..
                } = &entry.event
                {
                    ensure!(
                        pins.protocol == "conditional-v3"
                            && hex64(adapter_sha256)
                            && reissue_policy
                                .as_deref()
                                .is_none_or(|p| p == CURSOR_REISSUE_POLICY)
                            && transport == OFFICIAL_CURSOR_TRANSPORT
                            && auditor.vendor == "xai"
                            && auditor.cli == "cursor_cli"
                            && auditor.model == "grok-4.7-high"
                            && auditor.effort == "high",
                        "invalid conditional Cursor registration"
                    );
                } else if let RegistryEvent::RegisterConditionalCopilot {
                    pins,
                    adapter_sha256,
                    ..
                } = &entry.event
                {
                    ensure!(
                        pins.protocol == "conditional-v3"
                            && hex64(adapter_sha256)
                            && transport == OFFICIAL_COPILOT_TRANSPORT
                            && auditor.vendor == "google"
                            && auditor.cli == "copilot_cli"
                            && auditor.model == "gemini-4-neon"
                            && auditor.effort == "high",
                        "invalid conditional Copilot registration"
                    );
                } else if is_conditional && transport == "scripted" {
                    ensure!(
                        auditor.vendor == "synthetic" && auditor.cli == "scripted",
                        "conditional scripted auditor must use the synthetic rehearsal tuple"
                    );
                } else {
                    ensure!(
                        cli_vendor(&auditor.cli)? == auditor.vendor,
                        "auditor vendor does not match its CLI"
                    );
                }
                ensure!(
                    !designer_vendors.is_empty()
                        && designer_vendors
                            .iter()
                            .all(|v| VENDORS.contains(&v.as_str()))
                        && designer_vendors.windows(2).all(|pair| pair[0] < pair[1]),
                    "designer vendors must be a sorted list of distinct known vendors"
                );
                ensure!(
                    self.designer_vendors() == Some(designer_vendors.as_slice()),
                    "session designer vendors differ from the registry's opening set"
                );
                ensure!(
                    !designer_vendors.contains(&auditor.vendor),
                    "auditor vendor equals a designer vendor"
                );
            }
            RegistryEvent::Lock {
                session,
                lock_sha256,
                expectations_sha256,
                ledger_sha256,
                transcript_sha256,
            } => {
                ensure!(
                    [
                        lock_sha256,
                        expectations_sha256,
                        ledger_sha256,
                        transcript_sha256
                    ]
                    .iter()
                    .all(|pin| hex64(pin)),
                    "invalid lock digest"
                );
                let sessions = self.sessions();
                let registered = sessions
                    .iter()
                    .find(|registered| registered.session == *session)
                    .context("lock names an unregistered session")?;
                // Two sessions that agree exactly lock identical bytes; each lock is bound to
                // its own session's output, so a shared digest counts once per session.
                ensure!(
                    registered.lock_sha256.is_none(),
                    "session is already locked"
                );
            }
        }
        Ok(())
    }

    /// The designer vendor set of the opening entry; `None` before the registry is opened.
    pub fn designer_vendors(&self) -> Option<&[String]> {
        match self.entries.first().map(|(_, entry)| &entry.event) {
            Some(RegistryEvent::Open { designer_vendors })
            | Some(RegistryEvent::OpenConditional {
                designer_vendors, ..
            }) => Some(designer_vendors),
            _ => None,
        }
    }

    /// Digest of the last entry: the value custody and a comparison pin.
    pub fn head(&self) -> String {
        self.entries
            .last()
            .map_or_else(|| REGISTRY_GENESIS.to_owned(), |(digest, _)| digest.clone())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Zero-based entry position of a corpus's first session registration.
    pub fn first_registration_position(&self, corpus: &str) -> Option<usize> {
        self.entries.iter().position(|(_, entry)| {
            matches!(
                &entry.event,
                RegistryEvent::Register { corpus: registered, .. }
                    | RegistryEvent::RegisterConditional { corpus: registered, .. }
                    | RegistryEvent::RegisterConditionalEndpoint { corpus: registered, .. }
                    | RegistryEvent::RegisterConditionalCursor { corpus: registered, .. }
                    | RegistryEvent::RegisterConditionalCopilot { corpus: registered, .. }
                    if registered == corpus
            )
        })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The exact line to append for `event`, and its digest (the session identity of a
    /// registration). Fails where the event would not be admitted.
    pub fn next(&self, event: RegistryEvent) -> Result<(String, String)> {
        let entry = RegistryEntry {
            schema: REGISTRY_SCHEMA.into(),
            sequence: self.entries.len() as u64 + 1,
            previous: self.head(),
            event,
        };
        self.admit(&entry)?;
        let line = serde_json::to_string(&entry)?;
        let id = digest(&line);
        Ok((format!("{line}\n"), id))
    }

    pub fn sessions(&self) -> Vec<RegisteredSession> {
        let mut sessions: Vec<RegisteredSession> = Vec::new();
        for (id, entry) in &self.entries {
            match &entry.event {
                RegistryEvent::Open { .. } | RegistryEvent::OpenConditional { .. } => {}
                RegistryEvent::Register {
                    corpus,
                    company,
                    company_sha256,
                    auditor,
                    designer_vendors,
                    transport,
                }
                | RegistryEvent::RegisterConditional {
                    corpus,
                    company,
                    company_sha256,
                    auditor,
                    designer_vendors,
                    transport,
                    ..
                }
                | RegistryEvent::RegisterConditionalEndpoint {
                    corpus,
                    company,
                    company_sha256,
                    auditor,
                    designer_vendors,
                    transport,
                    ..
                }
                | RegistryEvent::RegisterConditionalCursor {
                    corpus,
                    company,
                    company_sha256,
                    auditor,
                    designer_vendors,
                    transport,
                    ..
                }
                | RegistryEvent::RegisterConditionalCopilot {
                    corpus,
                    company,
                    company_sha256,
                    auditor,
                    designer_vendors,
                    transport,
                    ..
                } => sessions.push(RegisteredSession {
                    session: id.clone(),
                    corpus: corpus.clone(),
                    company: company.clone(),
                    company_sha256: company_sha256.clone(),
                    auditor: auditor.clone(),
                    designer_vendors: designer_vendors.clone(),
                    transport: transport.clone(),
                    conditional_pins: match &entry.event {
                        RegistryEvent::RegisterConditional { pins, .. }
                        | RegistryEvent::RegisterConditionalEndpoint { pins, .. }
                        | RegistryEvent::RegisterConditionalCursor { pins, .. }
                        | RegistryEvent::RegisterConditionalCopilot { pins, .. } => {
                            Some(pins.clone())
                        }
                        _ => None,
                    },
                    cursor_adapter_sha256: match &entry.event {
                        RegistryEvent::RegisterConditionalCursor { adapter_sha256, .. } => {
                            Some(adapter_sha256.clone())
                        }
                        _ => None,
                    },
                    copilot_adapter_sha256: match &entry.event {
                        RegistryEvent::RegisterConditionalCopilot { adapter_sha256, .. } => {
                            Some(adapter_sha256.clone())
                        }
                        _ => None,
                    },
                    cursor_reissue_policy: match &entry.event {
                        RegistryEvent::RegisterConditionalCursor { reissue_policy, .. } => {
                            reissue_policy.clone()
                        }
                        _ => None,
                    },
                    admission_sha256: match &entry.event {
                        RegistryEvent::RegisterConditionalEndpoint {
                            admission_sha256, ..
                        } => Some(admission_sha256.clone()),
                        _ => None,
                    },
                    lock_sha256: None,
                    binding: None,
                }),
                RegistryEvent::Lock {
                    session,
                    lock_sha256,
                    expectations_sha256,
                    ledger_sha256,
                    transcript_sha256,
                } => {
                    if let Some(registered) = sessions.iter_mut().find(|s| s.session == *session) {
                        registered.lock_sha256 = Some(lock_sha256.clone());
                        registered.binding = Some(LockBinding {
                            expectations_sha256: expectations_sha256.clone(),
                            ledger_sha256: ledger_sha256.clone(),
                            transcript_sha256: transcript_sha256.clone(),
                        });
                    }
                }
            }
        }
        sessions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(company: &str, designer: &[&str]) -> RegistryEvent {
        RegistryEvent::Register {
            corpus: DEV_CORPUS.into(),
            company: company.into(),
            company_sha256: digest(company),
            auditor: AuditorTuple {
                vendor: "openai".into(),
                cli: "codex_cli".into(),
                model: "auditor-model".into(),
                effort: "high".into(),
            },
            designer_vendors: designer.iter().map(|v| v.to_string()).collect(),
            transport: "process_boundary".into(),
        }
    }

    fn append(file: &mut String, event: RegistryEvent) -> Result<String> {
        let (line, id) = Registry::parse(file.as_bytes())?.next(event)?;
        file.push_str(&line);
        Ok(id)
    }

    fn opened() -> String {
        let mut file = String::new();
        append(&mut file, RegistryEvent::opening()).unwrap();
        file
    }

    fn lock(session: &str, text: &str) -> RegistryEvent {
        RegistryEvent::Lock {
            session: session.into(),
            lock_sha256: digest(text),
            expectations_sha256: digest(format!("raw {text}")),
            ledger_sha256: digest(format!("ledger {text}")),
            transcript_sha256: digest(format!("transcript {text}")),
        }
    }

    fn conditional_register(
        source: &str,
        vendor: &str,
        cli: &str,
        transport: &str,
    ) -> RegistryEvent {
        RegistryEvent::RegisterConditional {
            corpus: DEV_CORPUS.into(),
            company: "northbank".into(),
            company_sha256: digest("company"),
            auditor: AuditorTuple {
                vendor: vendor.into(),
                cli: cli.into(),
                model: "rehearsal".into(),
                effort: "medium".into(),
            },
            designer_vendors: vec!["anthropic".into(), "openai".into()],
            transport: transport.into(),
            pins: ConditionalPins {
                protocol: "conditional-v2".into(),
                vocabulary_sha256: digest("vocab"),
                reference_sha256: digest("reference"),
                source_sha256: source.into(),
                binary_sha256: digest("binary"),
                spec_sha256: digest("spec"),
                system_sha256: digest("system"),
            },
        }
    }

    #[test]
    fn endpoint_registration_is_additive_and_binds_v3_and_admission() {
        let source = digest("source");
        let mut file = String::new();
        append(
            &mut file,
            RegistryEvent::conditional_opening(source.clone()),
        )
        .unwrap();
        let RegistryEvent::RegisterConditional {
            corpus,
            company,
            company_sha256,
            mut auditor,
            designer_vendors,
            mut pins,
            ..
        } = conditional_register(&source, "synthetic", "scripted", "scripted")
        else {
            unreachable!()
        };
        auditor.vendor = "xai".into();
        auditor.cli = "xai_chat_completions".into();
        pins.protocol = "conditional-v3".into();
        let event = RegistryEvent::RegisterConditionalEndpoint {
            corpus,
            company,
            company_sha256,
            auditor,
            designer_vendors,
            transport: OFFICIAL_ENDPOINT_TRANSPORT.into(),
            pins,
            admission_sha256: digest("admission"),
        };
        for bad in 0..6 {
            let mut tampered = event.clone();
            if let RegistryEvent::RegisterConditionalEndpoint {
                auditor,
                pins,
                admission_sha256,
                transport,
                ..
            } = &mut tampered
            {
                match bad {
                    0 => pins.protocol = "conditional-v2".into(),
                    1 => pins.source_sha256 = digest("wrong source"),
                    2 => *admission_sha256 = "bad".into(),
                    3 => auditor.vendor = "openai".into(),
                    4 => auditor.cli = "scripted".into(),
                    _ => *transport = "process_boundary".into(),
                }
            }
            assert!(append(&mut file.clone(), tampered).is_err());
        }
        assert!(append(&mut opened(), event.clone()).is_err());
        let session = append(&mut file, event).unwrap();
        let registered = Registry::parse(file.as_bytes())
            .unwrap()
            .sessions()
            .remove(0);
        assert_eq!(registered.session, session);
        assert_eq!(registered.admission_sha256, Some(digest("admission")));
        assert_eq!(
            registered.conditional_pins.unwrap().protocol,
            "conditional-v3"
        );
        assert!(registered.binding.is_none());
        assert!(registered.lock_sha256.is_none());
        append(&mut file, lock(&session, "lock")).unwrap();
        assert!(
            Registry::parse(
                file.replace(&digest("admission"), &digest("tampered"))
                    .as_bytes()
            )
            .is_err()
        );
    }

    #[test]
    fn synthetic_endpoint_registration_is_narrowly_tied_to_deepseek_and_its_transport() {
        let source = digest("source");
        let mut file = String::new();
        append(
            &mut file,
            RegistryEvent::conditional_opening(source.clone()),
        )
        .unwrap();
        let RegistryEvent::RegisterConditional {
            corpus,
            company,
            company_sha256,
            mut auditor,
            designer_vendors,
            mut pins,
            ..
        } = conditional_register(&source, "synthetic", "scripted", "scripted")
        else {
            unreachable!()
        };
        auditor.vendor = "deepseek".into();
        auditor.cli = "synthetic_chat_completions".into();
        auditor.model = crate::protocol::SYNTHETIC_DEEPSEEK_MODEL.into();
        auditor.effort = "high".into();
        pins.protocol = "conditional-v3".into();
        let event = RegistryEvent::RegisterConditionalEndpoint {
            corpus,
            company,
            company_sha256,
            auditor,
            designer_vendors,
            transport: SYNTHETIC_ENDPOINT_TRANSPORT.into(),
            pins,
            admission_sha256: digest("synthetic admission"),
        };
        for bad in 0..7 {
            let mut tampered = event.clone();
            if let RegistryEvent::RegisterConditionalEndpoint {
                auditor,
                pins,
                admission_sha256,
                transport,
                ..
            } = &mut tampered
            {
                match bad {
                    0 => pins.protocol = "conditional-v2".into(),
                    1 => pins.source_sha256 = digest("wrong source"),
                    2 => *admission_sha256 = "bad".into(),
                    3 => auditor.vendor = "xai".into(),
                    4 => auditor.cli = "xai_chat_completions".into(),
                    5 => auditor.model = "DeepSeek-V4.1-Flash-1017".into(),
                    _ => *transport = OFFICIAL_ENDPOINT_TRANSPORT.into(),
                }
            }
            assert!(append(&mut file.clone(), tampered).is_err());
        }
        let session = append(&mut file, event).unwrap();
        let registered = Registry::parse(file.as_bytes())
            .unwrap()
            .sessions()
            .remove(0);
        assert_eq!(registered.session, session);
        assert_eq!(registered.transport, SYNTHETIC_ENDPOINT_TRANSPORT);
        assert_eq!(
            registered.admission_sha256,
            Some(digest("synthetic admission"))
        );
    }

    #[test]
    fn copilot_registration_is_distinct_and_rejects_wrong_scope() {
        let source = digest("source");
        let mut file = String::new();
        append(
            &mut file,
            RegistryEvent::conditional_opening(source.clone()),
        )
        .unwrap();
        let event = RegistryEvent::RegisterConditionalCopilot {
            corpus: DEV_CORPUS.into(),
            company: "northbank".into(),
            company_sha256: digest("company"),
            auditor: AuditorTuple {
                vendor: "google".into(),
                cli: "copilot_cli".into(),
                model: "gemini-4-neon".into(),
                effort: "high".into(),
            },
            designer_vendors: vec!["anthropic".into(), "openai".into()],
            transport: OFFICIAL_COPILOT_TRANSPORT.into(),
            pins: ConditionalPins {
                protocol: "conditional-v3".into(),
                vocabulary_sha256: digest("vocab"),
                reference_sha256: digest("ref"),
                source_sha256: source,
                binary_sha256: digest("binary"),
                spec_sha256: digest("spec"),
                system_sha256: digest("system"),
            },
            adapter_sha256: digest("adapter"),
        };
        for mutation in 0..6 {
            let mut bad = event.clone();
            if let RegistryEvent::RegisterConditionalCopilot {
                auditor,
                transport,
                adapter_sha256,
                pins,
                ..
            } = &mut bad
            {
                match mutation {
                    0 => auditor.vendor = "openai".into(),
                    1 => auditor.cli = "cursor_cli".into(),
                    2 => auditor.model = "other".into(),
                    3 => auditor.effort = "medium".into(),
                    4 => *transport = OFFICIAL_CURSOR_TRANSPORT.into(),
                    _ => pins.protocol = "conditional-v2".into(),
                }
                if mutation == 5 {
                    *adapter_sha256 = "bad".into();
                }
            }
            assert!(append(&mut file.clone(), bad).is_err());
        }
        let id = append(&mut file, event).unwrap();
        let registered = Registry::parse(file.as_bytes())
            .unwrap()
            .sessions()
            .remove(0);
        assert_eq!(registered.session, id);
        assert_eq!(registered.copilot_adapter_sha256, Some(digest("adapter")));
        assert_eq!(registered.cursor_adapter_sha256, None);
    }

    #[test]
    fn cursor_registration_is_additive_and_binds_the_exact_adapter_and_route() {
        let source = digest("source");
        let mut file = String::new();
        append(
            &mut file,
            RegistryEvent::conditional_opening(source.clone()),
        )
        .unwrap();
        let RegistryEvent::RegisterConditional {
            corpus,
            company,
            company_sha256,
            ..
        } = conditional_register(&source, "synthetic", "scripted", "scripted")
        else {
            unreachable!()
        };
        let event = RegistryEvent::RegisterConditionalCursor {
            corpus,
            company,
            company_sha256,
            auditor: AuditorTuple {
                vendor: "xai".into(),
                cli: "cursor_cli".into(),
                model: "grok-4.7-high".into(),
                effort: "high".into(),
            },
            designer_vendors: vec!["anthropic".into(), "openai".into()],
            transport: OFFICIAL_CURSOR_TRANSPORT.into(),
            pins: ConditionalPins {
                protocol: "conditional-v3".into(),
                vocabulary_sha256: digest("vocab"),
                reference_sha256: digest("reference"),
                source_sha256: source,
                binary_sha256: digest("binary"),
                spec_sha256: digest("spec"),
                system_sha256: digest("system"),
            },
            adapter_sha256: digest("cursor adapter"),
            reissue_policy: None,
        };
        for bad in 0..9 {
            let mut tampered = event.clone();
            if let RegistryEvent::RegisterConditionalCursor {
                auditor,
                pins,
                transport,
                adapter_sha256,
                ..
            } = &mut tampered
            {
                match bad {
                    0 => pins.protocol = "conditional-v2".into(),
                    1 => pins.source_sha256 = digest("wrong source"),
                    2 => *adapter_sha256 = "bad".into(),
                    3 => auditor.vendor = "openai".into(),
                    4 => auditor.cli = "xai_chat_completions".into(),
                    5 => auditor.model = "grok-4.7".into(),
                    6 => auditor.effort = "medium".into(),
                    7 => *transport = "process_boundary".into(),
                    _ => *transport = OFFICIAL_ENDPOINT_TRANSPORT.into(),
                }
            }
            assert!(append(&mut file.clone(), tampered).is_err());
        }
        assert!(append(&mut opened(), event.clone()).is_err());
        let session = append(&mut file, event).unwrap();
        let registered = Registry::parse(file.as_bytes())
            .unwrap()
            .sessions()
            .remove(0);
        assert_eq!(registered.session, session);
        assert_eq!(
            registered.cursor_adapter_sha256,
            Some(digest("cursor adapter"))
        );
        assert_eq!(registered.admission_sha256, None);
        assert_eq!(
            registered.conditional_pins.unwrap().protocol,
            "conditional-v3"
        );
        assert!(registered.binding.is_none());
        assert!(registered.lock_sha256.is_none());
        append(&mut file, lock(&session, "lock")).unwrap();
        assert!(
            Registry::parse(
                file.replace(&digest("cursor adapter"), &digest("tampered adapter"))
                    .as_bytes()
            )
            .is_err()
        );
    }
    #[test]
    fn conditional_opening_binds_author_vendors_source_and_rehearsal_identity() {
        let source = digest("source");
        let legacy = opened();
        assert_eq!(
            legacy,
            format!(
                "{{\"schema\":\"identitybench.v6.audit-session-registry.v2\",\"sequence\":1,\"previous\":\"{}\",\"event\":{{\"kind\":\"open\",\"designer_vendors\":[\"anthropic\"]}}}}\n",
                REGISTRY_GENESIS
            )
        );
        let mut v2 = String::new();
        append(&mut v2, RegistryEvent::conditional_opening(source.clone())).unwrap();
        let original = v2.clone();
        let synthetic = || conditional_register(&source, "synthetic", "scripted", "scripted");
        append(&mut v2, synthetic()).unwrap();
        assert_eq!(
            Registry::parse(v2.as_bytes()).unwrap().designer_vendors(),
            Some(&["anthropic".to_owned(), "openai".to_owned()][..])
        );
        for event in [
            conditional_register(&digest("other"), "synthetic", "scripted", "scripted"),
            conditional_register(&source, "openai", "codex_cli", "process_boundary"),
            conditional_register(&source, "anthropic", "claude_cli", "process_boundary"),
            conditional_register(&source, "synthetic", "scripted", "process_boundary"),
            conditional_register(&source, "openai", "codex_cli", "scripted"),
            register("northbank", &["anthropic"]),
        ] {
            assert!(append(&mut original.clone(), event).is_err());
        }
        assert!(append(&mut opened(), synthetic()).is_err());
        let mut wrong = String::new();
        assert!(
            append(
                &mut wrong,
                RegistryEvent::OpenConditional {
                    designer_vendors: vec!["anthropic".into()],
                    source_sha256: source.clone()
                }
            )
            .is_err()
        );
        assert!(
            append(
                &mut wrong,
                RegistryEvent::conditional_opening("bad-digest".into())
            )
            .is_err()
        );
        assert!(Registry::parse(v2.replace(&source, &digest("tampered")).as_bytes()).is_err());
    }

    #[test]
    fn chain_links_every_entry_and_detects_edits() {
        assert_eq!(Registry::parse(b"").unwrap().head(), REGISTRY_GENESIS);
        let mut file = opened();
        let first = append(&mut file, register("northbank", &["anthropic"])).unwrap();
        let second = append(&mut file, register("cedar", &["anthropic"])).unwrap();
        let lock_sha256 = digest("lock bytes");
        let third = append(&mut file, lock(&first, "lock bytes")).unwrap();
        let registry = Registry::parse(file.as_bytes()).unwrap();
        assert_eq!((registry.len(), registry.head()), (4, third.clone()));
        assert_eq!(
            registry.sessions()[0].binding,
            Some(LockBinding {
                expectations_sha256: digest("raw lock bytes"),
                ledger_sha256: digest("ledger lock bytes"),
                transcript_sha256: digest("transcript lock bytes"),
            })
        );
        let sessions = registry.sessions();
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            (
                sessions[0].session.as_str(),
                sessions[0].lock_sha256.as_deref()
            ),
            (first.as_str(), Some(lock_sha256.as_str()))
        );
        assert_eq!(
            (sessions[1].session.as_str(), &sessions[1].lock_sha256),
            (second.as_str(), &None)
        );
        assert_ne!(first, second);

        let lines: Vec<&str> = file.lines().collect();
        let join = |lines: &[&str]| {
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>()
        };
        // Dropping, reordering, editing or truncating any entry breaks the chain.
        for edited in [
            join(&lines[1..]),
            join(&lines[2..]),
            join(&[lines[0], lines[1], lines[3]]),
            join(&[lines[0], lines[2], lines[1], lines[3]]),
            file.replacen("northbank", "southbank", 1),
            file.replacen("\"high\"", "\"low\"", 1),
            file.trim_end().to_owned(),
            file.replacen("{\"schema\"", "{ \"schema\"", 1),
        ] {
            assert!(Registry::parse(edited.as_bytes()).is_err(), "{edited}");
        }
        // A shorter registry is a valid chain with a different head: the pin catches it.
        let shorter = Registry::parse(join(&lines[..3]).as_bytes()).unwrap();
        assert_eq!(shorter.head(), second);
        assert_ne!(shorter.head(), third);
    }

    #[test]
    fn registration_and_lock_rules() {
        // Nothing registers before the opening entry, which comes once, first, with the
        // fixed designer set.
        assert!(append(&mut String::new(), register("northbank", &["anthropic"])).is_err());
        for designers in [&["openai"][..], &["anthropic", "google"], &[]] {
            let open = RegistryEvent::Open {
                designer_vendors: designers.iter().map(|v| v.to_string()).collect(),
            };
            assert!(append(&mut String::new(), open).is_err(), "{designers:?}");
        }
        let mut file = opened();
        assert_eq!(
            Registry::parse(file.as_bytes()).unwrap().designer_vendors(),
            Some(&["anthropic".to_owned()][..])
        );
        assert!(append(&mut file.clone(), RegistryEvent::opening()).is_err());
        let session = append(&mut file, register("northbank", &["anthropic"])).unwrap();
        let other = append(&mut file, register("northbank", &["anthropic"])).unwrap();
        // Same vendor, unknown vendor, unsorted vendors, and any set other than the opening
        // one, even a disjoint one that would pass a per-session different-vendor rule.
        for designers in [
            &["openai"][..],
            &["anthropic", "openai"],
            &["antropic"],
            &["google", "anthropic"],
            &["anthropic", "anthropic"],
            &["anthropic", "google"],
            &["google"],
            &[],
        ] {
            assert!(
                append(&mut file.clone(), register("cedar", designers)).is_err(),
                "{designers:?}"
            );
        }
        let mut wrong_vendor = register("cedar", &["anthropic"]);
        if let RegistryEvent::Register { auditor, .. } = &mut wrong_vendor {
            auditor.vendor = "google".into();
        }
        assert!(append(&mut file.clone(), wrong_vendor).is_err());
        // An auditor from the designer vendor is refused whatever the session claims.
        let mut designer_auditor = register("cedar", &["anthropic"]);
        if let RegistryEvent::Register { auditor, .. } = &mut designer_auditor {
            (auditor.vendor, auditor.cli) = ("anthropic".into(), "claude_cli".into());
        }
        let error = append(&mut file.clone(), designer_auditor).unwrap_err();
        assert!(error.to_string().contains("designer vendor"), "{error}");
        let mut bad_transport = register("cedar", &["anthropic"]);
        if let RegistryEvent::Register { transport, .. } = &mut bad_transport {
            *transport = "http".into();
        }
        assert!(append(&mut file.clone(), bad_transport).is_err());
        let mut unbound = lock(&session, "a");
        if let RegistryEvent::Lock { ledger_sha256, .. } = &mut unbound {
            *ledger_sha256 = "ledger".into();
        }
        assert!(append(&mut file.clone(), unbound).is_err());

        assert!(append(&mut file.clone(), lock(&digest("never registered"), "a")).is_err());
        append(&mut file, lock(&session, "a")).unwrap();
        assert!(append(&mut file.clone(), lock(&session, "b")).is_err());
        append(&mut file, lock(&other, "a")).unwrap();
        assert_eq!(cli_vendor("claude_cli").unwrap(), "anthropic");
        assert!(cli_vendor("gemini_cli").is_err());
    }
}
