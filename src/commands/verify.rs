//! Read-only verification. Never reserialize a decoded event through a
//! narrower type: omitted and explicitly null host fields hash differently.
use super::{artifact::validate_attestation_envelope, run::read_bounded_json};
use anyhow::{bail, ensure, Context, Result};
use fct_engine::{execution_chain_head, operation_id};
use serde_json::{json, Value};
use std::path::Path;

const RECEIPT: &str = "facet.evidence/2";
const ATTEMPT: &str = "facet.evidence/3";

pub fn execute_verify(
    path: &Path,
    context: Option<(&str, &str)>,
    expected: Option<&str>,
    trust_policy: Option<&Path>,
) -> Result<()> {
    println!("{}", verify_report(path, context, expected, trust_policy)?);
    Ok(())
}

pub(super) fn verify_report(
    path: &Path,
    context: Option<(&str, &str)>,
    expected: Option<&str>,
    trust_policy: Option<&Path>,
) -> Result<Value> {
    let artifact = read_bounded_json(path)
        .map_err(|_| anyhow::anyhow!("cannot read bounded, unambiguous artifact JSON"))?;
    let (format, head, state) = match artifact.get("version") {
        None => {
            let (profile, mode) = context.context("Appendix F requires --profile and --mode")?;
            let head = legacy(&artifact, profile, mode)?;
            let format = format!(
                "appendix-f/{}",
                artifact["metadata"]["facet_version"]
                    .as_str()
                    .context("missing edition")?
            );
            (format, head, None)
        }
        Some(version) if version == RECEIPT || version == ATTEMPT => {
            ensure!(
                context.is_none() || context == Some(("hypervisor", "exec")),
                "receipt context mismatch"
            );
            if version == ATTEMPT {
                let (head, state) = attempt(&artifact)?;
                (ATTEMPT.to_string(), head, Some(state))
            } else {
                let (head, state) = receipt(&artifact)?;
                (RECEIPT.to_string(), head, Some(state))
            }
        }
        _ => bail!("unsupported evidence version"),
    };
    if let Some(anchor) = expected {
        ensure!(head == anchor, "expected head mismatch");
    }
    if let Some(path) = trust_policy {
        ensure!(
            artifact.get("version").is_none(),
            "trust policy requires standalone Appendix F"
        );
        #[cfg(not(target_family = "wasm"))]
        super::trust::verify(path, &artifact, &head)?;
        #[cfg(target_family = "wasm")]
        {
            let _ = path;
            bail!("signature verification requires a native build");
        }
    }
    let log = &artifact["provenance"];
    Ok(json!({
        "format":format, "hash_consistent":true,
        "matches_expected_head":expected.map(|_| true),
        "signature_present":!artifact["attestation"].is_null(),
        "signature_verified":trust_policy.is_some(), "execution_attested":false,
        "event_count":log["events"].as_array().map(Vec::len),
        "recorded_state":state,
    }))
}

pub(super) fn fields(value: &Value, required: &[&str]) -> Result<()> {
    let object = value.as_object().context("expected evidence object")?;
    ensure!(
        object.len() == required.len() && required.iter().all(|k| object.contains_key(*k)),
        "missing or unsupported evidence field"
    );
    Ok(())
}

fn label(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("invalid evidence identifier")
}

fn hash(value: &Value) -> Result<()> {
    let hex = value
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("invalid digest")?;
    ensure!(
        hex.len() == 64
            && hex
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "invalid digest"
    );
    Ok(())
}

fn chain<'a>(log: &'a Value, seed: &Value) -> Result<(String, &'a [Value])> {
    fields(log, &["events", "hash_chain"])?;
    let events = log["events"].as_array().context("missing events")?;
    let chain = &log["hash_chain"];
    fields(chain, &["algo", "head"])?;
    ensure!(chain["algo"] == "sha256", "unsupported chain algorithm");
    for (i, event) in events.iter().enumerate() {
        ensure!(
            event["seq"].as_u64() == Some(i as u64 + 1),
            "noncontiguous event sequence"
        );
    }
    let head = execution_chain_head(seed, events)?;
    ensure!(chain["head"] == head, "chain head mismatch");
    Ok((head, events))
}

fn valid_policy_version(metadata: &Value) -> bool {
    metadata["facet_version"]
        .as_str()
        .and_then(fct_ast::Edition::from_version)
        .is_some_and(|edition| metadata["policy_version"] == edition.policy_version())
}

pub(super) fn legacy(v: &Value, profile: &str, mode: &str) -> Result<String> {
    fields(v, &["metadata", "provenance", "attestation"])?;
    let m = &v["metadata"];
    fields(
        m,
        &[
            "facet_version",
            "host_profile_id",
            "document_hash",
            "policy_hash",
            "policy_version",
        ],
    )?;
    ensure!(valid_policy_version(m), "unsupported Appendix F version");
    label(&m["host_profile_id"])?;
    hash(&m["document_hash"])?;
    if !m["policy_hash"].is_null() {
        hash(&m["policy_hash"])?;
    }
    if !v["attestation"].is_null() {
        validate_attestation_envelope(v["attestation"].clone())?;
    }
    let mut seed = m.clone();
    seed["profile"] = profile.into();
    seed["mode"] = mode.into();
    let (head, events) = chain(&v["provenance"], &seed)?;
    for e in events {
        guard_event(e, mode)?;
    }
    Ok(head)
}

pub(super) fn guard_event(e: &Value, mode: &str) -> Result<()> {
    // run/agent omit absent error_code; @test historically emits null.
    let mut keys = vec![
        "seq",
        "op",
        "name",
        "effect_class",
        "mode",
        "decision",
        "policy_rule_id",
        "input_hash",
    ];
    if e.get("error_code").is_some() {
        keys.push("error_code");
    }
    fields(e, &keys)?;
    ensure!(e["mode"] == mode, "guard mode mismatch");
    let name = label(&e["name"])?;
    ensure!(!name.chars().any(char::is_whitespace), "invalid guard name");
    match e["op"].as_str() {
        Some("tool_expose" | "tool_call") => {
            ensure!(
                e["decision"] != "allowed" || !e["effect_class"].is_null(),
                "allowed tool requires an effect"
            );
            let identifier = |s: &str| {
                s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            };
            ensure!(
                name.split_once('.')
                    .is_some_and(|(a, b)| identifier(a) && identifier(b)),
                "invalid tool identifier"
            );
        }
        Some("message_emit" | "lens_call") => {}
        _ => bail!("unknown guard operation"),
    }
    ensure!(
        e["effect_class"].is_null()
            || e["effect_class"]
                .as_str()
                .is_some_and(fct_validator::is_valid_effect_class),
        "invalid effect"
    );
    ensure!(
        e["policy_rule_id"].is_null() || e["policy_rule_id"].is_string(),
        "invalid rule ID"
    );
    match e["decision"].as_str() {
        Some("allowed") if e["error_code"].is_null() => {}
        Some("denied")
            if e["error_code"].is_null()
                || matches!(e["error_code"].as_str(), Some("F454" | "F455" | "F801")) => {}
        _ => bail!("invalid guard decision"),
    }
    hash(&e["input_hash"])
}

fn attempt(v: &Value) -> Result<(String, &str)> {
    ensure!(v["version"] == ATTEMPT, "unsupported replay version");
    fields(v, &["version", "metadata", "guard", "provenance"])?;
    let m = &v["metadata"];
    let guard = &v["guard"];
    let hashes = [
        "canonical_request_hash",
        "provider_request_hash",
        "provider_response_hash",
        "snapshot_hash",
        "operation_id",
        "scope_hash",
        "intent_hash",
        "schema_hash",
        "document_hash",
    ];
    let labels = [
        "run_id",
        "call_id",
        "host_profile_id",
        "provider_id",
        "provider_version",
    ];
    let mut keys = vec![
        "facet_version",
        "profile",
        "mode",
        "turn",
        "policy_version",
        "policy_hash",
        "proposal_hash",
    ];
    keys.extend(hashes);
    keys.extend(labels);
    fields(m, &keys)?;
    ensure!(
        matches!(
            m["facet_version"].as_str(),
            Some(
                fct_ast::ALPHA6_VERSION
                    | fct_ast::ALPHA7_VERSION
                    | fct_ast::ALPHA8_VERSION
                    | fct_ast::ALPHA9_VERSION
                    | fct_ast::ALPHA10_VERSION
                    | fct_ast::ALPHA11_VERSION
                    | fct_ast::PREVIEW_VERSION
            )
        ) && valid_policy_version(m)
            && m["profile"] == "hypervisor"
            && m["mode"] == "exec",
        "wrong attempt context"
    );
    ensure!(
        matches!(m["turn"].as_u64(), Some(1..=9_007_199_254_740_991)),
        "invalid turn"
    );
    for key in labels {
        label(&m[key])?;
    }
    for key in hashes {
        hash(&m[key])?;
    }
    if !m["policy_hash"].is_null() {
        hash(&m["policy_hash"])?;
    }
    ensure!(
        m["operation_id"]
            == operation_id(
                label(&m["scope_hash"])?,
                label(&m["document_hash"])?,
                label(&m["intent_hash"])?
            )?,
        "operation identity mismatch"
    );
    let (head, events) = chain(
        &v["provenance"],
        &json!({"domain":ATTEMPT,"metadata":m,"guard":guard}),
    )?;
    if guard.is_null() {
        ensure!(
            m["proposal_hash"].is_null()
                && events == [json!({"seq":1,"state":"rejected","validation":"invalid"})],
            "invalid rejection"
        );
        return Ok((head, "rejected"));
    }
    hash(&m["proposal_hash"])?;
    guard_event(guard, "exec")?;
    ensure!(
        guard["seq"].as_u64() == Some(1)
            && guard["op"] == "tool_call"
            && !guard["effect_class"].is_null()
            && guard.get("error_code").is_some()
            && (guard["decision"] == "allowed"
                || matches!(guard["error_code"].as_str(), Some("F454" | "F455"))),
        "invalid attempt guard"
    );
    let state = lifecycle(events, guard, true)?;
    Ok((head, state))
}

/// No executor, provider adapter, contract resolver or ledger is constructed.
pub fn execute_replay(
    path: &Path,
    expected: &str,
    snapshot: &str,
    result: Option<&Path>,
    show_fixture_result: bool,
) -> Result<()> {
    let report = replay_report(path, expected, snapshot, result, show_fixture_result)?;
    println!("{}", serde_json_canonicalizer::to_string(&report)?);
    Ok(())
}

pub(super) fn replay_report(
    path: &Path,
    expected: &str,
    snapshot: &str,
    result: Option<&Path>,
    show_fixture_result: bool,
) -> Result<Value> {
    let artifact =
        read_bounded_json(path).map_err(|_| anyhow::anyhow!("invalid attempt recording"))?;
    let (head, state) = attempt(&artifact)?;
    ensure!(expected == head, "expected head mismatch");
    let m = &artifact["metadata"];
    ensure!(m["snapshot_hash"] == snapshot, "snapshot mismatch");
    let events = &artifact["provenance"]["events"];
    let mut report = json!({"format":ATTEMPT,"decision":artifact["guard"]["decision"],
        "recorded_state":state,"incomplete":matches!(state,"reserved"|"dispatching"),
        "event_count":events.as_array().context("missing events")?.len(),
        "outcome_hash":super::outcome_hash(state)?,"execution_attested":false});
    if state == "succeeded" {
        let path = result.context("recorded success requires --result")?;
        let value =
            read_bounded_json(path).map_err(|_| anyhow::anyhow!("invalid recorded result"))?;
        let last = events
            .as_array()
            .and_then(|e| e.last())
            .context("missing outcome")?;
        ensure!(
            last["result_hash"] == execution_chain_head(&value, &[])?,
            "result mismatch"
        );
        report["result_verified"] = true.into();
        if show_fixture_result {
            // Caller-supplied anchors prove consistency, not that a fixture is public.
            const STOCK_HEAD: &str =
                "sha256:27785d0be8b91fa5c59417ff46c8639afd4eb5923e1d8b894283e9c8d37e74c6";
            ensure!(
                head == STOCK_HEAD && value == "reserved",
                "only the bundled stock fixture may display its result"
            );
            report["result"] = value;
        }
    } else {
        ensure!(
            result.is_none() && !show_fixture_result,
            "unexpected result for this state"
        );
    }
    Ok(report)
}

fn receipt(v: &Value) -> Result<(String, &str)> {
    fields(v, &["version", "metadata", "guard", "provenance"])?;
    let m = &v["metadata"];
    let guard = &v["guard"];
    let hashes = [
        "canonical_request_hash",
        "provider_request_hash",
        "provider_response_hash",
        "scope_hash",
        "intent_hash",
        "schema_hash",
        "snapshot_hash",
        "binding_hash",
        "operation_id",
        "guard_head",
    ];
    let ids = ["run_id", "call_id", "provider_id", "provider_version"];
    let mut keys = vec!["profile", "mode", "turn"];
    keys.extend(hashes);
    keys.extend(ids);
    fields(m, &keys)?;
    ensure!(
        m["profile"] == "hypervisor" && m["mode"] == "exec",
        "unsupported receipt profile or mode"
    );
    ensure!(
        matches!(m["turn"].as_u64(), Some(1..=9_007_199_254_740_991)),
        "invalid turn"
    );
    for key in ids {
        label(&m[key])?;
    }
    for key in hashes {
        hash(&m[key])?;
    }
    ensure!(
        guard["attestation"].is_null(),
        "embedded guard must be unsigned"
    );
    ensure!(
        guard["metadata"]["facet_version"] == fct_ast::FACET_VERSION,
        "receipt requires its historical guard edition"
    );
    let guard_head = legacy(guard, "hypervisor", "exec")?;
    ensure!(
        m["guard_head"] == guard_head,
        "receipt references a different guard"
    );
    let last = guard["provenance"]["events"]
        .as_array()
        .and_then(|events| events.last())
        .context("missing guard decision")?;
    ensure!(
        last["op"] == "tool_call",
        "receipt must reference a tool call"
    );
    let identity = operation_id(
        label(&m["scope_hash"])?,
        label(&guard["metadata"]["document_hash"])?,
        label(&m["intent_hash"])?,
    )?;
    ensure!(m["operation_id"] == identity, "operation identity mismatch");
    let (head, events) = chain(&v["provenance"], &json!({"domain":RECEIPT,"metadata":m}))?;
    Ok((head, lifecycle(events, last, false)?))
}

fn lifecycle<'a>(events: &'a [Value], guard: &Value, attempt_profile: bool) -> Result<&'a str> {
    let mut previous = "";
    for event in events {
        let state = label(&event["state"])?;
        match (previous, state) {
            ("", "proposed") => {
                fields(event, &["seq", "state", "validation"])?;
                ensure!(event["validation"] == "valid", "unvalidated operation");
            }
            ("proposed", "denied") if guard["decision"] == "denied" => {
                fields(event, &["seq", "state", "code"])?;
                let code = guard["error_code"].as_str().unwrap_or("F454");
                ensure!(
                    matches!(code, "F454" | "F455") && event["code"] == code,
                    "wrong denial code"
                );
            }
            ("proposed", "authorized") if guard["decision"] == "allowed" => {
                fields(event, &["seq", "state"])?;
            }
            ("authorized", "reserved")
            | ("authorized" | "reserved", "cancelled")
            | ("reserved", "dispatching") => fields(event, &["seq", "state"])?,
            ("dispatching", "succeeded") => {
                fields(event, &["seq", "state", "result_hash"])?;
                hash(&event["result_hash"])?;
            }
            ("dispatching", "unknown" | "failed_confirmed") => {
                fields(event, &["seq", "state", "error_hash"])?;
                hash(&event["error_hash"])?;
                if attempt_profile {
                    ensure!(
                        event["error_hash"] == execution_chain_head(&json!({"state":state}), &[])?,
                        "invalid outcome commitment"
                    );
                }
            }
            ("unknown", "reconciled") => {
                fields(event, &["seq", "state", "outcome", "receipt_hash"])?;
                ensure!(
                    matches!(
                        event["outcome"].as_str(),
                        Some("succeeded" | "failed_confirmed")
                    ),
                    "invalid reconciliation outcome"
                );
                hash(&event["receipt_hash"])?;
            }
            _ => bail!("invalid lifecycle transition"),
        }
        previous = state;
    }
    ensure!(
        (attempt_profile && matches!(previous, "reserved" | "dispatching"))
            || matches!(
                previous,
                "denied"
                    | "cancelled"
                    | "succeeded"
                    | "failed_confirmed"
                    | "unknown"
                    | "reconciled"
            ),
        "incomplete operation receipt"
    );
    Ok(previous)
}
