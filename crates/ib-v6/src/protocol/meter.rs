use super::*;
use anyhow::{Result, bail, ensure};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

/// The error-class prefix of a spawned call that failed on a compiled provider stream-fault
/// signature without a complete result. Such an attempt is retried with the same request
/// while the reservation has attempts left (at most three attempts in all); its usage is kept.
pub const PROVIDER_FAULT_CLASS_PREFIX: &str = "provider_stream_fault:";

/// Missing counters stay missing. Provider totals must be split before pricing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageCounters {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    End,
    Length,
    Refusal,
    TerminalModelFailure,
    /// The call outlived its registered per-call deadline.
    Timeout,
}

/// A local wire fixture with explicitly attested framing. `raw_envelope` contains response
/// bytes only, never request headers or credentials. HTTP 200 alone is not a finish frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "framing", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireResponse {
    Complete {
        completion_id: String,
        text: String,
        finish: FinishReason,
        usage: UsageCounters,
        raw_envelope: Value,
        elapsed_micros: u64,
    },
    PreInferenceRejected {
        /// Operator/provider evidence of no inference, not merely a status code.
        attestation: String,
        raw_envelope: Value,
        elapsed_micros: u64,
    },
    Incomplete {
        completion_id: Option<String>,
        error_class: String,
        usage: UsageCounters,
        raw_envelope: Value,
        elapsed_micros: u64,
    },
    /// A process-boundary call killed at its registered per-call deadline, with its process
    /// evidence intact. It keeps its generation, ends the slot and is never retried.
    DeadlineExceeded {
        completion_id: Option<String>,
        usage: UsageCounters,
        raw_envelope: Value,
        elapsed_micros: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub id: String,
    pub slot_id: String,
    pub parent_id: Option<String>,
    pub request_sha256: String,
    pub request_bytes: usize,
    pub attempt: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationStatus {
    Reserved,
    RetryablePreInference,
    /// A provider stream fault with attempts left: no model turn, awaiting its retry.
    RetryableProviderFault,
    Complete,
    Quarantined,
    TerminalModelOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeterEntry {
    pub reservation: Reservation,
    pub status: ReservationStatus,
    pub completion_id: Option<String>,
    pub usage: UsageCounters,
    pub raw_receipt_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ResponseOutcome {
    Generation {
        generation: ParsedGeneration,
    },
    Terminal {
        reason: FinishReason,
    },
    RetryablePreInference {
        retries_remaining: u8,
    },
    /// A provider stream fault (`reason`) without a complete result; retried, never scored.
    RetryableProviderFault {
        reason: String,
        retries_remaining: u8,
    },
    Quarantined {
        reason: String,
    },
    Duplicate {
        completion_id: String,
    },
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, MeterEntry>,
    completions: BTreeMap<String, String>,
    next_id: u64,
}

/// Slot-wide pre-dispatch generation ceiling. A lock makes the final available generation
/// indivisible across concurrent callers. Quarantines retain their budget reservation.
pub struct SlotMeter {
    slot_id: String,
    state: Mutex<State>,
}

/// Append-only, synced local evidence. This is local Dev evidence, not signed provider
/// telemetry or ranked admission. The owning directory must be private to the operator.
pub struct ResponseJournal {
    file: Mutex<File>,
    directory: std::path::PathBuf,
}

fn new_private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

/// Open a two-component receipt relative to its operator-selected journal directory.
fn retained_file(directory: &Path, name: &str, create_new: bool) -> Result<File> {
    use std::path::Component;
    // A journal opened with a bare filename belongs to the current working directory.
    let directory = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    let mut parts = Path::new(name).components();
    let (Some(Component::Normal(dir)), Some(Component::Normal(leaf)), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        bail!("invalid retained evidence name");
    };
    #[cfg(unix)]
    let file = {
        use nix::errno::Errno;
        use nix::fcntl::{OFlag, openat};
        use nix::sys::stat::{Mode, mkdirat};
        let root = File::open(directory)?;
        if create_new {
            match mkdirat(&root, dir, Mode::S_IRWXU) {
                Ok(()) | Err(Errno::EEXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let no_links = OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let parent = openat(
            &root,
            dir,
            no_links | OFlag::O_DIRECTORY | OFlag::O_RDONLY,
            Mode::empty(),
        )?;
        let flags = if create_new {
            OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_WRONLY
        } else {
            OFlag::O_RDONLY | OFlag::O_NONBLOCK
        };
        File::from(openat(
            &parent,
            leaf,
            no_links | flags,
            Mode::S_IRUSR | Mode::S_IWUSR,
        )?)
    };
    #[cfg(not(unix))]
    let file = {
        let root = directory.canonicalize()?;
        let parent = root.join(dir);
        if create_new {
            match std::fs::create_dir(&parent) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        ensure!(
            parent.symlink_metadata()?.is_dir() && parent.canonicalize()? == parent,
            "invalid retained evidence directory"
        );
        let path = parent.join(leaf);
        if create_new {
            new_private_file(&path)?
        } else {
            ensure!(
                path.symlink_metadata()?.is_file() && path.canonicalize()? == path,
                "invalid retained evidence file"
            );
            File::open(path)?
        }
    };
    ensure!(
        file.metadata()?.is_file(),
        "retained evidence must be a regular file"
    );
    Ok(file)
}

/// The largest retained evidence file a reader accepts. Live captures and sidecars are capped
/// at 16 MiB and wire bodies at 20 MiB, so nothing the harness retains comes near it.
pub const MAX_RETAINED_EVIDENCE_BYTES: u64 = 64 * 1024 * 1024;

/// Read an existing process receipt from the journal's evidence directory.
pub fn read_retained_evidence(directory: &Path, name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    retained_file(directory, name, false)?
        .take(MAX_RETAINED_EVIDENCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_RETAINED_EVIDENCE_BYTES,
        "retained evidence exceeds size limit"
    );
    Ok(bytes)
}

impl ResponseJournal {
    /// Create a new journal; refusing overwrite keeps independent experiments separate.
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        Ok(Self {
            file: Mutex::new(new_private_file(path)?),
            directory: path.parent().unwrap_or(Path::new("")).to_path_buf(),
        })
    }

    /// Reopen an existing journal to append to it. Nothing is created, and a journal whose
    /// last record was torn is never extended.
    pub fn open_append(path: impl AsRef<Path>) -> Result<Self> {
        use std::io::{Read, Seek, SeekFrom};
        let path = path.as_ref();
        ensure!(
            std::fs::symlink_metadata(path)?.file_type().is_file(),
            "journal is not a regular file"
        );
        let mut file = OpenOptions::new().read(true).append(true).open(path)?;
        let mut last = [0u8; 1];
        ensure!(
            file.seek(SeekFrom::End(-1)).is_ok()
                && file.read_exact(&mut last).is_ok()
                && last == *b"\n",
            "journal does not end on a record boundary"
        );
        Ok(Self {
            file: Mutex::new(file),
            directory: path.parent().unwrap_or(Path::new("")).to_path_buf(),
        })
    }

    /// The directory that holds the journal and the evidence files it cites.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Durably store exact evidence bytes beside the journal, before the event that cites
    /// them. `name` is `<directory>/<file>` relative to the journal; nothing is overwritten.
    pub(super) fn retain(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut file = retained_file(&self.directory, name, true)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }

    pub(super) fn append(&self, value: &Value) -> Result<String> {
        let mut bytes = serde_json::to_vec(value)?;
        let sha = digest(&bytes);
        bytes.push(b'\n');
        let mut file = self
            .file
            .lock()
            .map_err(|_| anyhow::anyhow!("journal lock poisoned"))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(sha)
    }
}

impl SlotMeter {
    pub fn new(slot_id: impl Into<String>) -> Result<Self> {
        let slot_id = slot_id.into();
        ensure!(
            !slot_id.is_empty() && slot_id.len() <= 256,
            "invalid slot ID"
        );
        Ok(Self {
            slot_id,
            state: Mutex::new(State::default()),
        })
    }

    pub fn reserve(
        &self,
        request: &RenderedRequest,
        parent_id: Option<String>,
        journal: &ResponseJournal,
    ) -> Result<Reservation> {
        ensure!(
            request.request_bytes <= MAX_REQUEST_BYTES,
            "request exceeds protocol ceiling"
        );
        ensure!(
            request.system.len() + request.user.len() == request.request_bytes,
            "incorrect request byte count"
        );
        ensure!(
            digest(serde_json::to_vec(&(&request.system, &request.user))?)
                == request.request_sha256,
            "incorrect request digest"
        );
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("meter lock poisoned"))?;
        ensure!(
            active_count(&state) < MAX_GENERATIONS,
            "generation budget exhausted"
        );
        state.next_id += 1;
        let reservation = Reservation {
            id: format!("{}:{}", digest(&self.slot_id), state.next_id),
            slot_id: self.slot_id.clone(),
            parent_id,
            request_sha256: request.request_sha256.clone(),
            request_bytes: request.request_bytes,
            attempt: 1,
        };
        // Capture the effective slots at the inference boundary, before permission to dispatch.
        journal.append(
            &serde_json::json!({"event":"reservation","reservation":reservation,"request":request}),
        )?;
        state.entries.insert(
            reservation.id.clone(),
            MeterEntry {
                reservation: reservation.clone(),
                status: ReservationStatus::Reserved,
                completion_id: None,
                usage: UsageCounters::default(),
                raw_receipt_sha256: None,
            },
        );
        Ok(reservation)
    }

    /// The caller may dispatch only after this method succeeds. Same bytes/checkpoint and no
    /// more than two retries, with all attempts retained in the append-only journal.
    pub fn retry(
        &self,
        id: &str,
        request: &RenderedRequest,
        journal: &ResponseJournal,
    ) -> Result<Reservation> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("meter lock poisoned"))?;
        ensure!(
            active_count(&state) < MAX_GENERATIONS,
            "generation budget exhausted"
        );
        let entry = state
            .entries
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("unknown reservation"))?;
        ensure!(
            matches!(
                entry.status,
                ReservationStatus::RetryablePreInference
                    | ReservationStatus::RetryableProviderFault
            ),
            "retry requires attested pre-inference rejection or a provider stream fault"
        );
        ensure!(entry.reservation.attempt < 3, "retry limit exhausted");
        ensure!(
            entry.reservation.request_sha256 == request.request_sha256,
            "retry request changed"
        );
        ensure!(
            digest(serde_json::to_vec(&(&request.system, &request.user))?)
                == request.request_sha256
                && request.system.len() + request.user.len() == request.request_bytes,
            "invalid retry request identity"
        );
        let mut next = entry.reservation.clone();
        next.attempt += 1;
        journal.append(
            &serde_json::json!({"event":"retry_reservation","reservation":next,"request":request}),
        )?;
        entry.reservation = next.clone();
        entry.status = ReservationStatus::Reserved;
        Ok(next)
    }

    /// Durably bind the complete raw wire receipt to its request *before* model JSON parsing.
    /// Recover an incomplete response through this same method using the original reservation.
    pub fn record_response(
        &self,
        reservation: &Reservation,
        response: WireResponse,
        journal: &ResponseJournal,
    ) -> Result<ResponseOutcome> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("meter lock poisoned"))?;
        let entry = state
            .entries
            .get(&reservation.id)
            .ok_or_else(|| anyhow::anyhow!("unknown reservation"))?;
        ensure!(
            entry.reservation == *reservation,
            "reservation identity or attempt mismatch"
        );
        // Even duplicate and malformed framing is archived. No content parsing has occurred.
        let receipt = journal.append(&serde_json::json!({"event":"raw_response","reservation":reservation,"response":response}))?;
        if let WireResponse::Complete { completion_id, .. } = &response
            && let Some(previous_id) = state.completions.get(completion_id)
        {
            if previous_id == &reservation.id {
                let outcome = ResponseOutcome::Duplicate {
                    completion_id: completion_id.clone(),
                };
                journal.append(&serde_json::json!({"event":"classification","reservation_id":reservation.id,"outcome":outcome}))?;
                return Ok(outcome);
            }
            // One completion cannot discharge reservations for two different requests.
            let entry = state
                .entries
                .get_mut(&reservation.id)
                .expect("known reservation");
            entry.status = ReservationStatus::Quarantined;
            let outcome = ResponseOutcome::Quarantined {
                reason: "completion bound to another request".into(),
            };
            journal.append(&serde_json::json!({"event":"classification","reservation_id":reservation.id,"outcome":outcome}))?;
            return Ok(outcome);
        }
        let entry = state
            .entries
            .get_mut(&reservation.id)
            .expect("known reservation");
        ensure!(
            matches!(
                entry.status,
                ReservationStatus::Reserved | ReservationStatus::Quarantined
            ),
            "reservation already closed"
        );
        let (status, completion, usage, outcome) = match response {
            WireResponse::Complete {
                completion_id,
                text,
                finish,
                usage,
                ..
            } => {
                if completion_id.is_empty() {
                    (
                        ReservationStatus::Quarantined,
                        None,
                        usage,
                        ResponseOutcome::Quarantined {
                            reason: "unbound completion".into(),
                        },
                    )
                } else {
                    let outcome = if matches!(
                        finish,
                        FinishReason::Refusal
                            | FinishReason::TerminalModelFailure
                            | FinishReason::Timeout
                    ) {
                        ResponseOutcome::Terminal { reason: finish }
                    } else {
                        ResponseOutcome::Generation {
                            generation: parse_generation(&text),
                        }
                    };
                    let status = if matches!(outcome, ResponseOutcome::Terminal { .. }) {
                        ReservationStatus::TerminalModelOutcome
                    } else {
                        ReservationStatus::Complete
                    };
                    (status, Some(completion_id), usage, outcome)
                }
            }
            WireResponse::PreInferenceRejected { attestation, .. }
                if !attestation.trim().is_empty() =>
            {
                (
                    ReservationStatus::RetryablePreInference,
                    None,
                    UsageCounters::default(),
                    ResponseOutcome::RetryablePreInference {
                        retries_remaining: 3 - reservation.attempt,
                    },
                )
            }
            WireResponse::PreInferenceRejected { .. } => (
                ReservationStatus::Quarantined,
                None,
                UsageCounters::default(),
                ResponseOutcome::Quarantined {
                    reason: "missing pre-inference attestation".into(),
                },
            ),
            // A provider stream fault with attempts left is retried, not quarantined. Its usage
            // stays on record; it binds no completion and consumes no generation.
            WireResponse::Incomplete {
                error_class, usage, ..
            } if error_class.starts_with(PROVIDER_FAULT_CLASS_PREFIX)
                && reservation.attempt < 3 =>
            {
                (
                    ReservationStatus::RetryableProviderFault,
                    None,
                    usage,
                    ResponseOutcome::RetryableProviderFault {
                        reason: error_class,
                        retries_remaining: 3 - reservation.attempt,
                    },
                )
            }
            WireResponse::Incomplete {
                completion_id,
                error_class,
                usage,
                ..
            } => (
                ReservationStatus::Quarantined,
                completion_id,
                usage,
                ResponseOutcome::Quarantined {
                    reason: error_class,
                },
            ),
            WireResponse::DeadlineExceeded {
                completion_id,
                usage,
                ..
            } => (
                ReservationStatus::TerminalModelOutcome,
                completion_id,
                usage,
                ResponseOutcome::Terminal {
                    reason: FinishReason::Timeout,
                },
            ),
        };
        journal.append(&serde_json::json!({"event":"classification","reservation_id":reservation.id,"raw_receipt_sha256":receipt,"outcome":outcome,"usage":usage}))?;
        let entry = state
            .entries
            .get_mut(&reservation.id)
            .expect("known reservation");
        entry.status = status;
        entry.completion_id = completion.clone();
        entry.usage = usage;
        entry.raw_receipt_sha256 = Some(receipt);
        if let Some(id) =
            completion.filter(|_| !matches!(outcome, ResponseOutcome::Quarantined { .. }))
        {
            state.completions.insert(id, reservation.id.clone());
        }
        Ok(outcome)
    }

    pub fn entries(&self) -> Result<Vec<MeterEntry>> {
        Ok(self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("meter lock poisoned"))?
            .entries
            .values()
            .cloned()
            .collect())
    }

    pub fn generations_reserved(&self) -> Result<usize> {
        let state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("meter lock poisoned"))?;
        Ok(active_count(&state))
    }

    /// Missing transcript calls cannot disappear from the meter. This detects discarded model
    /// generations; infrastructure quarantines are independently incomplete.
    pub fn reconcile_transcript(&self, completed_reservation_ids: &[String]) -> Result<()> {
        let state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("meter lock poisoned"))?;
        let expected: std::collections::BTreeSet<_> = state
            .entries
            .values()
            .filter(|entry| {
                matches!(
                    entry.status,
                    ReservationStatus::Complete | ReservationStatus::TerminalModelOutcome
                )
            })
            .map(|entry| entry.reservation.id.as_str())
            .collect();
        let actual: std::collections::BTreeSet<_> = completed_reservation_ids
            .iter()
            .map(String::as_str)
            .collect();
        ensure!(
            actual.len() == completed_reservation_ids.len() && expected == actual,
            "meter/transcript mismatch"
        );
        ensure!(
            state.entries.values().all(|entry| !matches!(
                entry.status,
                ReservationStatus::Quarantined
                    | ReservationStatus::Reserved
                    | ReservationStatus::RetryableProviderFault
            )),
            "slot incomplete: unresolved request"
        );
        Ok(())
    }
}

fn active_count(state: &State) -> usize {
    state
        .entries
        .values()
        .filter(|entry| {
            !matches!(
                entry.status,
                ReservationStatus::RetryablePreInference
                    | ReservationStatus::RetryableProviderFault
            )
        })
        .count()
}

/// Deterministic local adapter. It never opens a socket or invokes an external model.
pub struct ReplayAdapter {
    responses: VecDeque<WireResponse>,
}

impl ReplayAdapter {
    pub fn new(responses: impl IntoIterator<Item = WireResponse>) -> Self {
        Self {
            responses: responses.into_iter().collect(),
        }
    }
    pub fn from_jsonl(text: &str) -> Result<Self> {
        ensure!(
            text.len() <= 64 * 1024 * 1024,
            "replay exceeds local fixture limit"
        );
        let responses = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<std::result::Result<Vec<WireResponse>, _>>()?;
        Ok(Self::new(responses))
    }
    pub fn complete(
        &mut self,
        meter: &SlotMeter,
        reservation: &Reservation,
        journal: &ResponseJournal,
    ) -> Result<ResponseOutcome> {
        let response = self
            .responses
            .pop_front()
            .ok_or_else(|| anyhow::anyhow!("local replay exhausted"))?;
        meter.record_response(reservation, response, journal)
    }
}

/// Split inclusive provider totals into mutually exclusive observed counters (§11).
pub fn disjoint_usage(inclusive: &UsageCounters) -> Result<UsageCounters> {
    if let Some(input) = inclusive.input_tokens {
        let known_cache = inclusive
            .cache_write_tokens
            .unwrap_or(0)
            .checked_add(inclusive.cache_read_tokens.unwrap_or(0))
            .ok_or_else(|| anyhow::anyhow!("overlapping input counters"))?;
        ensure!(known_cache <= input, "overlapping input counters");
    }
    let input_tokens = match (
        inclusive.input_tokens,
        inclusive.cache_write_tokens,
        inclusive.cache_read_tokens,
    ) {
        (Some(input), Some(write), Some(read)) => Some(
            input
                .checked_sub(write)
                .and_then(|n| n.checked_sub(read))
                .ok_or_else(|| anyhow::anyhow!("overlapping input counters"))?,
        ),
        _ => None,
    };
    let output_tokens = match (inclusive.output_tokens, inclusive.reasoning_tokens) {
        (Some(output), Some(reasoning)) => Some(
            output
                .checked_sub(reasoning)
                .ok_or_else(|| anyhow::anyhow!("overlapping output counters"))?,
        ),
        _ => None,
    };
    Ok(UsageCounters {
        input_tokens,
        output_tokens,
        ..inclusive.clone()
    })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TokenRates {
    pub uncached_input: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub visible_output: f64,
    pub reasoning_output: f64,
}

pub fn estimate_cost(inclusive: &UsageCounters, rates: TokenRates) -> Result<Option<f64>> {
    let prices = [
        rates.uncached_input,
        rates.cache_write,
        rates.cache_read,
        rates.visible_output,
        rates.reasoning_output,
    ];
    ensure!(
        prices.iter().all(|p| p.is_finite() && *p >= 0.0),
        "invalid token rates"
    );
    let split = disjoint_usage(inclusive)?;
    let input = if let (Some(uncached), Some(write), Some(read)) = (
        split.input_tokens,
        split.cache_write_tokens,
        split.cache_read_tokens,
    ) {
        Some(
            uncached as f64 * rates.uncached_input
                + write as f64 * rates.cache_write
                + read as f64 * rates.cache_read,
        )
    } else if rates.uncached_input == rates.cache_write && rates.uncached_input == rates.cache_read
    {
        inclusive
            .input_tokens
            .map(|n| n as f64 * rates.uncached_input)
    } else {
        None
    };
    let output =
        if let (Some(visible), Some(reasoning)) = (split.output_tokens, split.reasoning_tokens) {
            Some(visible as f64 * rates.visible_output + reasoning as f64 * rates.reasoning_output)
        } else if rates.visible_output == rates.reasoning_output {
            inclusive
                .output_tokens
                .map(|n| n as f64 * rates.visible_output)
        } else {
            None
        };
    match (input, output) {
        (Some(input), Some(output)) => {
            let total = (input + output) / 1_000_000.0;
            if !total.is_finite() {
                bail!("cost overflow");
            }
            Ok(Some(total))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;
    #[cfg(unix)]
    #[test]
    fn retained_files_stay_in_the_journal_directory() {
        use std::os::unix::fs::symlink;
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        let journal = ResponseJournal::create(dir.join("journal")).unwrap();
        journal
            .retain("process/neutral.stdout", b"neutral")
            .unwrap();
        assert_eq!(
            read_retained_evidence(dir, "process/neutral.stdout").unwrap(),
            b"neutral"
        );
        assert!(journal.retain("process/neutral.stdout", b"again").is_err());
        symlink("neutral.stdout", dir.join("process/alias")).unwrap();
        assert!(read_retained_evidence(dir, "process/alias").is_err());
        symlink("process", dir.join("alias")).unwrap();
        assert!(read_retained_evidence(dir, "alias/neutral.stdout").is_err());
        assert!(journal.retain("alias/new.stdout", b"neutral").is_err());
        assert!(!dir.join("process/new.stdout").exists());
    }
    /// A retained file from a supplied bundle is refused past the retention bound instead of
    /// being buffered whole.
    #[cfg(unix)]
    #[test]
    fn oversized_retained_evidence_is_refused_before_it_is_buffered() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        let journal = ResponseJournal::create(dir.join("journal")).unwrap();
        journal.retain("process/huge.stdout", b"x").unwrap();
        journal.retain("process/edge.stdout", b"x").unwrap();
        let sparse = |name: &str, len: u64| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_len(len)
                .unwrap();
        };
        sparse("process/huge.stdout", MAX_RETAINED_EVIDENCE_BYTES + 1);
        sparse("process/edge.stdout", MAX_RETAINED_EVIDENCE_BYTES);
        let error = read_retained_evidence(dir, "process/huge.stdout").unwrap_err();
        assert!(error.to_string().contains("size limit"), "{error}");
        assert_eq!(
            read_retained_evidence(dir, "process/edge.stdout")
                .unwrap()
                .len() as u64,
            MAX_RETAINED_EVIDENCE_BYTES
        );
    }

    fn fixture(text: &str, id: &str) -> WireResponse {
        WireResponse::Complete {
            completion_id: id.into(),
            text: text.into(),
            finish: FinishReason::End,
            usage: UsageCounters::default(),
            raw_envelope: serde_json::json!({"id":id,"text":text,"finish_reason":"stop"}),
            elapsed_micros: 7,
        }
    }
    fn journal() -> (std::path::PathBuf, ResponseJournal) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ib-v6-meter-{}-{}-{}.jsonl",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let journal = ResponseJournal::create(&path).unwrap();
        (path, journal)
    }
    #[test]
    fn last_generation_reservation_is_atomic_and_omitted_calls_are_detected() {
        let (path, journal) = journal();
        let journal = Arc::new(journal);
        let meter = Arc::new(SlotMeter::new("slot").unwrap());
        let request = Arc::new(Transcript::new("s", "o").unwrap().render().unwrap());
        for _ in 0..19 {
            meter.reserve(&request, None, &journal).unwrap();
        }
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (meter, request, journal) = (meter.clone(), request.clone(), journal.clone());
                thread::spawn(move || meter.reserve(&request, None, &journal).is_ok())
            })
            .collect();
        assert_eq!(
            threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|success| *success)
                .count(),
            1
        );
        assert_eq!(meter.generations_reserved().unwrap(), 20);
        assert!(meter.reserve(&request, None, &journal).is_err());
        assert!(meter.reconcile_transcript(&[]).is_err());
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn complete_bad_content_consumes_generation_and_duplicate_is_not_reprocessed() {
        let (path, journal) = journal();
        let meter = SlotMeter::new("slot").unwrap();
        let request = Transcript::new("s", "o").unwrap().render().unwrap();
        let reservation = meter.reserve(&request, None, &journal).unwrap();
        let response = fixture("{\"actions\":[\"truncated", "completion");
        let outcome = meter
            .record_response(&reservation, response.clone(), &journal)
            .unwrap();
        assert!(matches!(
            outcome,
            ResponseOutcome::Generation {
                generation: ParsedGeneration {
                    rejection: Some(RejectionReason::FormatError),
                    ..
                }
            }
        ));
        assert!(matches!(
            meter
                .record_response(&reservation, response, &journal)
                .unwrap(),
            ResponseOutcome::Duplicate { .. }
        ));
        assert_eq!(meter.generations_reserved().unwrap(), 1);
        assert!(meter.reconcile_transcript(&[]).is_err());
        meter.reconcile_transcript(&[reservation.id]).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.find("raw_response").unwrap() < contents.find("classification").unwrap());
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn incomplete_quarantines_and_preinference_retries_are_bounded() {
        let (path, journal) = journal();
        let meter = SlotMeter::new("slot").unwrap();
        let request = Transcript::new("s", "o").unwrap().render().unwrap();
        let mut reservation = meter.reserve(&request, None, &journal).unwrap();
        let incomplete = WireResponse::Incomplete {
            completion_id: None,
            error_class: "missing_final_frame".into(),
            usage: UsageCounters::default(),
            raw_envelope: Value::Null,
            elapsed_micros: 3,
        };
        assert!(matches!(
            meter
                .record_response(&reservation, incomplete, &journal)
                .unwrap(),
            ResponseOutcome::Quarantined { .. }
        ));
        assert!(meter.retry(&reservation.id, &request, &journal).is_err());
        // Recovery is allowed, but only against the original reserved request.
        meter
            .record_response(
                &reservation,
                fixture(
                    r#"{"actions":[{"action":"read","arguments":{}}]}"#,
                    "recovered",
                ),
                &journal,
            )
            .unwrap();
        reservation = meter.reserve(&request, None, &journal).unwrap();
        for attempt in 1..=3 {
            let outcome = meter
                .record_response(
                    &reservation,
                    WireResponse::PreInferenceRejected {
                        attestation: "fixture-proven-no-inference".into(),
                        raw_envelope: Value::Null,
                        elapsed_micros: 0,
                    },
                    &journal,
                )
                .unwrap();
            assert!(
                matches!(outcome,ResponseOutcome::RetryablePreInference { retries_remaining } if retries_remaining == 3-attempt)
            );
            if attempt < 3 {
                reservation = meter.retry(&reservation.id, &request, &journal).unwrap();
            }
        }
        assert!(meter.retry(&reservation.id, &request, &journal).is_err());
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn provider_faults_retry_twice_keep_usage_and_leave_an_unretried_slot_incomplete() {
        let (path, journal) = journal();
        let meter = SlotMeter::new("slot").unwrap();
        let request = Transcript::new("s", "o").unwrap().render().unwrap();
        let fault = |class: &str| WireResponse::Incomplete {
            completion_id: Some("cli:session".into()),
            error_class: class.into(),
            usage: UsageCounters {
                output_tokens: Some(2),
                ..UsageCounters::default()
            },
            raw_envelope: Value::Null,
            elapsed_micros: 9,
        };
        let class = format!("{PROVIDER_FAULT_CLASS_PREFIX}fixture");
        let mut reservation = meter.reserve(&request, None, &journal).unwrap();
        for attempt in 1..=3u8 {
            let outcome = meter
                .record_response(&reservation, fault(&class), &journal)
                .unwrap();
            let entry = meter.entries().unwrap().remove(0);
            assert_eq!(entry.usage.output_tokens, Some(2));
            if attempt < 3 {
                assert_eq!(
                    outcome,
                    ResponseOutcome::RetryableProviderFault {
                        reason: class.clone(),
                        retries_remaining: 3 - attempt
                    }
                );
                assert_eq!(entry.completion_id, None);
                // No turn and no generation; a slot interrupted here is incomplete.
                assert_eq!(meter.generations_reserved().unwrap(), 0);
                assert!(meter.reconcile_transcript(&[]).is_err());
                reservation = meter.retry(&reservation.id, &request, &journal).unwrap();
            } else {
                assert_eq!(
                    outcome,
                    ResponseOutcome::Quarantined {
                        reason: class.clone()
                    }
                );
            }
        }
        assert!(meter.retry(&reservation.id, &request, &journal).is_err());
        // Any other incomplete class is quarantined on the first attempt.
        let other = meter.reserve(&request, None, &journal).unwrap();
        assert!(matches!(
            meter
                .record_response(&other, fault("process_exit_nonzero"), &journal)
                .unwrap(),
            ResponseOutcome::Quarantined { .. }
        ));
        assert!(meter.retry(&other.id, &request, &journal).is_err());
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn reopened_journal_appends_after_whole_records_only() {
        let (path, journal) = journal();
        let meter = SlotMeter::new("slot").unwrap();
        let request = Transcript::new("s", "o").unwrap().render().unwrap();
        let reservation = meter.reserve(&request, None, &journal).unwrap();
        meter
            .record_response(
                &reservation,
                WireResponse::PreInferenceRejected {
                    attestation: "fixture-proven-no-inference".into(),
                    raw_envelope: Value::Null,
                    elapsed_micros: 0,
                },
                &journal,
            )
            .unwrap();
        drop(journal);
        let before = std::fs::read(&path).unwrap();
        let reopened = ResponseJournal::open_append(&path).unwrap();
        assert_eq!(reopened.directory(), path.parent().unwrap());
        meter.retry(&reservation.id, &request, &reopened).unwrap();
        drop(reopened);
        let after = std::fs::read(&path).unwrap();
        assert!(after.len() > before.len() && after.starts_with(&before));
        let events: Vec<Value> = std::str::from_utf8(&after)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["event"].clone())
            .collect();
        assert_eq!(
            events,
            [
                "reservation",
                "raw_response",
                "classification",
                "retry_reservation"
            ]
        );
        // A torn final record, an empty file, a missing file and a symlink are refused.
        std::fs::write(&path, [after.as_slice(), b"{\"event\":\"raw_resp"].concat()).unwrap();
        let refusal = |path: &Path| {
            ResponseJournal::open_append(path)
                .err()
                .unwrap()
                .to_string()
        };
        assert!(refusal(&path).contains("record boundary"));
        std::fs::write(&path, b"").unwrap();
        assert!(refusal(&path).contains("record boundary"));
        std::fs::remove_file(&path).unwrap();
        assert!(ResponseJournal::open_append(&path).is_err());
        #[cfg(unix)]
        {
            let target = path.with_extension("target");
            std::fs::write(&target, &after).unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(refusal(&path).contains("regular file"));
            std::fs::remove_file(&path).unwrap();
            std::fs::remove_file(&target).unwrap();
        }
    }
    #[test]
    fn cost_vector_and_missing_split() {
        let usage = UsageCounters {
            input_tokens: Some(1000),
            output_tokens: Some(100),
            cache_write_tokens: Some(200),
            cache_read_tokens: Some(500),
            reasoning_tokens: Some(40),
        };
        let split = disjoint_usage(&usage).unwrap();
        assert_eq!(split.input_tokens, Some(300));
        assert_eq!(split.output_tokens, Some(60));
        let rates = TokenRates {
            uncached_input: 2.0,
            cache_write: 3.0,
            cache_read: 1.0,
            visible_output: 4.0,
            reasoning_output: 5.0,
        };
        assert!((estimate_cost(&usage, rates).unwrap().unwrap() - 0.002140).abs() < 1e-12);
        assert_eq!(
            estimate_cost(
                &UsageCounters {
                    reasoning_tokens: None,
                    ..usage.clone()
                },
                rates
            )
            .unwrap(),
            None
        );
        assert!(
            disjoint_usage(&UsageCounters {
                reasoning_tokens: Some(101),
                ..usage
            })
            .is_err()
        );
    }

    #[test]
    fn complete_framing_vectors_never_become_provider_retries() {
        let (path, journal) = journal();
        let meter = SlotMeter::new("wire-vectors").unwrap();
        let request = Transcript::new("s", "o").unwrap().render().unwrap();
        let valid = r#"{"actions":[{"action":"stage","arguments":{"id":"modules/policy.star","expected_resource_revision":1,"body":"def broken(:"}}]}"#;
        let at_limit = format!(
            "{valid}{}",
            " ".repeat(MAX_VISIBLE_OUTPUT_BYTES - valid.len())
        );
        for (index, (text, finish, expected)) in [
            (
                "bad json".to_owned(),
                FinishReason::End,
                Some(RejectionReason::FormatError),
            ),
            (
                r#"{"actions":[{"action":"read","arguments":{"id":"truncated"#.to_owned(),
                FinishReason::Length,
                Some(RejectionReason::FormatError),
            ),
            (at_limit.clone(), FinishReason::End, None),
            (
                format!("{at_limit} "),
                FinishReason::End,
                Some(RejectionReason::OutputLimit),
            ),
            // The workbench reports compile errors per action; framing remains accepted.
            (valid.to_owned(), FinishReason::End, None),
        ]
        .into_iter()
        .enumerate()
        {
            let reservation = meter.reserve(&request, None, &journal).unwrap();
            let WireResponse::Complete {
                completion_id,
                usage,
                raw_envelope,
                elapsed_micros,
                ..
            } = fixture(&text, &format!("completion-{index}"))
            else {
                unreachable!()
            };
            let outcome = meter
                .record_response(
                    &reservation,
                    WireResponse::Complete {
                        completion_id,
                        text,
                        finish,
                        usage,
                        raw_envelope,
                        elapsed_micros,
                    },
                    &journal,
                )
                .unwrap();
            let ResponseOutcome::Generation { generation } = outcome else {
                panic!("complete response was retried or quarantined")
            };
            assert_eq!(generation.rejection, expected);
            assert!(meter.retry(&reservation.id, &request, &journal).is_err());
        }
        assert_eq!(meter.generations_reserved().unwrap(), 5);
        std::fs::remove_file(path).unwrap();
    }
}
