//! Optional offline agent checkpoints (FACET §13.11).
use super::{policy::hash_chain_seed_input, verify};
use anyhow::{bail, ensure, Context, Result};
use fct_adapter::{decode_json, MAX_JSON_BYTES};
use fct_engine::{execution_chain_head, execution_provenance};
use fct_render::{CanonicalPayload, GuardDecision};
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

const LIMIT: usize = 8 << 20;
const FORMAT: &str = "facet.run/1";

pub(super) fn fresh(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .write(true)
        .create_new(true)
        .open(path)
        .context("journal and artifact each require a fresh file")?;
    #[cfg(unix)]
    File::open(
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?
    .sync_all()?;
    Ok(file)
}

enum Phase {
    Start,
    Prefix,
    Ready,
    AwaitReturn,
    Denied,
    Undecidable,
    Unknown,
    Stopped,
}

// Both directions enforce the same transitions, including on rehashed input.
struct Cursor {
    phase: Phase,
    seq: usize,
    guards: usize,
    head: String,
}

impl Cursor {
    fn new() -> Result<Self> {
        Ok(Self {
            phase: Phase::Start,
            seq: 0,
            guards: 0,
            head: execution_chain_head(&json!({"domain":FORMAT}), &[])?,
        })
    }

    fn advance(&mut self, record: &Value) -> Result<()> {
        use Phase::*;
        ensure!(
            record["seq"].as_u64() == Some(self.seq as u64 + 1),
            "noncontiguous checkpoint sequence"
        );
        self.phase = match (&self.phase, record["kind"].as_str()) {
            (Start, Some("start")) => {
                verify::fields(record, &["seq", "kind", "metadata"])?;
                let m = &record["metadata"];
                ensure!(
                    matches!(
                        m["facet_version"].as_str(),
                        Some(
                            fct_ast::ALPHA7_VERSION
                                | fct_ast::ALPHA8_VERSION
                                | fct_ast::ALPHA9_VERSION
                                | fct_ast::ALPHA10_VERSION
                                | fct_ast::ALPHA11_VERSION
                                | fct_ast::PREVIEW_VERSION
                        )
                    ) && m["profile"] == "hypervisor"
                        && m["mode"] == "exec",
                    "journal requires FACET alpha.7, alpha.8 or alpha.9 hypervisor exec"
                );
                Prefix
            }
            (Prefix | Ready, Some("guard")) => {
                verify::fields(record, &["seq", "kind", "event"])?;
                let e = &record["event"];
                verify::guard_event(e, "exec")?;
                self.guards += 1;
                ensure!(
                    e["seq"].as_u64() == Some(self.guards as u64),
                    "guard sequence mismatch"
                );
                if e["op"] != "tool_call" {
                    ensure!(matches!(self.phase, Prefix), "late initial guard");
                    Prefix
                } else if e["decision"] == "allowed" {
                    AwaitReturn
                } else {
                    match e["error_code"].as_str() {
                        Some("F454") => Denied,
                        Some("F455") => Undecidable,
                        _ => bail!("invalid tool denial"),
                    }
                }
            }
            (AwaitReturn, Some("return")) => {
                verify::fields(record, &["seq", "kind", "status"])?;
                match record["status"].as_str() {
                    Some("validated_result") => Ready,
                    Some("unknown") => Unknown,
                    _ => bail!("invalid handler status"),
                }
            }
            (phase, Some("stop")) => {
                verify::fields(record, &["seq", "kind", "turns", "reason"])?;
                ensure!(
                    record["turns"].as_u64().is_some_and(|n| n < (1 << 53)),
                    "invalid turn count"
                );
                ensure!(
                    matches!(
                        (phase, record["reason"].as_str()),
                        (
                            Prefix | Ready,
                            Some(
                                "completed"
                                    | "max_turns"
                                    | "provider_rejected"
                                    | "recording_exhausted"
                                    | "missing_handler"
                                    | "invalid_arguments"
                                    | "host_failure"
                            )
                        ) | (Denied, Some("policy_denied"))
                            | (Undecidable, Some("guard_undecidable"))
                            | (Unknown, Some("handler_failed" | "invalid_result"))
                    ),
                    "inconsistent stop"
                );
                Stopped
            }
            _ => bail!("unexpected checkpoint"),
        };
        self.seq += 1;
        self.head = execution_chain_head(&json!({"prev":self.head,"event":record}), &[])?;
        Ok(())
    }
}

pub(super) struct Journal {
    file: File,
    cursor: Cursor,
    used: usize,
}

impl Journal {
    pub(super) fn start(
        path: &Path,
        payload: &CanonicalPayload,
        decisions: &[GuardDecision],
    ) -> Result<Self> {
        let mut cursor = Cursor::new()?;
        let start = json!({"seq":1,"kind":"start","metadata":hash_chain_seed_input(payload)});
        cursor.advance(&start)?;
        let mut journal = Self {
            file: fresh(path)?,
            cursor,
            used: 0,
        };
        journal.persist(start)?;
        for decision in decisions {
            journal.guard(decision)?;
        }
        Ok(journal)
    }

    pub(super) fn guard(&mut self, event: &GuardDecision) -> Result<()> {
        self.append(json!({"kind":"guard","event":event}))
    }

    pub(super) fn append(&mut self, mut record: Value) -> Result<()> {
        record["seq"] = (self.cursor.seq + 1).into();
        self.cursor.advance(&record)?;
        self.persist(record)
    }

    fn persist(&mut self, record: Value) -> Result<()> {
        let mut line =
            serde_json_canonicalizer::to_vec(&json!({"record":record,"head":self.cursor.head}))?;
        line.push(b'\n');
        ensure!(
            line.len() <= MAX_JSON_BYTES && self.used + line.len() <= LIMIT,
            "journal capacity exceeded"
        );
        self.file.write_all(&line)?;
        self.file.sync_all()?;
        self.used += line.len();
        Ok(())
    }
}

fn recover(path: &Path, expected: Option<&str>) -> Result<Value> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "journal capacity exceeded");
    let mut cursor = Cursor::new()?;
    let mut seed = Value::Null;
    let mut events = Vec::new();
    let mut returns = Vec::new();
    let mut stop = Value::Null;
    let mut truncated = false;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        ensure!(!matches!(cursor.phase, Phase::Stopped), "data after stop");
        let Some(raw) = line.strip_suffix(b"\n") else {
            truncated = true;
            break;
        };
        ensure!(line.len() <= MAX_JSON_BYTES, "oversized checkpoint");
        let row = decode_json(raw).map_err(|_| anyhow::anyhow!("malformed checkpoint"))?;
        verify::fields(&row, &["record", "head"])?;
        ensure!(
            serde_json_canonicalizer::to_vec(&row)? == raw,
            "noncanonical checkpoint"
        );
        let r = &row["record"];
        cursor.advance(r)?;
        ensure!(row["head"] == cursor.head, "checkpoint hash mismatch");
        match r["kind"].as_str() {
            Some("start") => seed = r["metadata"].clone(),
            Some("guard") => events.push(r["event"].clone()),
            Some("return") => returns.push(r["status"].clone()),
            Some("stop") => stop = r.clone(),
            _ => unreachable!(),
        }
    }
    ensure!(cursor.seq > 0, "missing complete start");
    if let Some(head) = expected {
        ensure!(head == cursor.head, "expected head mismatch");
    }
    let provenance = execution_provenance(&seed, events)?;
    let mut metadata = seed;
    let fields = metadata.as_object_mut().context("invalid metadata")?;
    fields.remove("profile");
    fields.remove("mode");
    let artifact = json!({"metadata":metadata,"provenance":provenance,"attestation":null});
    verify::legacy(&artifact, "hypervisor", "exec")?;
    Ok(
        json!({"format":FORMAT, "journal_head":cursor.head, "records":cursor.seq,
        "incomplete":stop.is_null(), "truncated":truncated, "stop":stop["reason"], "turns":stop["turns"],
        "returns":returns, "artifact":artifact, "execution_attested":false}),
    )
}

pub fn report(path: &Path, expected: Option<&str>, private: bool) -> Result<()> {
    let verified = recover(path, expected)?;
    let reason = verified["stop"].as_str().unwrap_or("incomplete");
    let mut summary = json!({
        "format": FORMAT, "records":verified["records"], "incomplete":verified["incomplete"],
        "truncated":verified["truncated"], "turns":verified["turns"], "stop":verified["stop"],
        "returns":verified["returns"], "outcome_hash":super::outcome_hash(reason)?,
        "matches_expected_head":expected.map(|_|true), "execution_attested":false
    });
    if private {
        summary["journal_head"] = verified["journal_head"].clone();
        summary["artifact"] = verified["artifact"].clone();
    }
    println!("{}", serde_json_canonicalizer::to_string(&summary)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn killed_during_return_recovers_only_allowed_prefix() {
        const CHILD: &str = "FACET_TEST_CHECKPOINT_CHILD";
        let path = Path::new("journal");
        if std::env::var_os(CHILD).is_some() {
            let data: Value =
                serde_json::from_str(include_str!("../../tests/fixtures/run_checkpoints.json"))
                    .unwrap();
            let mut journal = Journal {
                file: fresh(path).unwrap(),
                cursor: Cursor::new().unwrap(),
                used: 0,
            };
            journal
                .append(json!({"kind":"start","metadata":data["metadata"]}))
                .unwrap();
            journal
                .append(json!({"kind":"guard","event":data["guard"]}))
                .unwrap();
            journal.file.write_all(b"{\"head\":").unwrap();
            journal.file.sync_all().unwrap();
            File::create("ready").unwrap();
            std::thread::sleep(Duration::from_secs(20));
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .current_dir(tmp.path())
            .env(CHILD, "1")
            .args([
                "--exact",
                "commands::checkpoint::tests::killed_during_return_recovers_only_allowed_prefix",
            ])
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !tmp.path().join("ready").exists() && Instant::now() < deadline {
            assert!(child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        let report = recover(&tmp.path().join(path), None).unwrap();
        assert_eq!(report["records"], 2);
        assert_eq!(report["incomplete"], true);
        assert_eq!(report["truncated"], true);
        assert_eq!(report["returns"], json!([]));
        assert!(report["stop"].is_null());
    }

    #[test]
    fn failed_append_retains_last_synced_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("journal");
        let data: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/run_checkpoints.json"))
                .unwrap();
        let mut journal = Journal {
            file: fresh(&path).unwrap(),
            cursor: Cursor::new().unwrap(),
            used: 0,
        };
        journal
            .append(json!({"kind":"start","metadata":data["metadata"]}))
            .unwrap();
        journal.file = File::open(&path).unwrap();
        assert!(journal
            .append(json!({"kind":"guard","event":data["guard"]}))
            .is_err());
        let report = recover(&path, None).unwrap();
        assert_eq!(report["records"], 1);
        assert_eq!(report["incomplete"], true);
        assert_eq!(report["truncated"], false);
    }
}
