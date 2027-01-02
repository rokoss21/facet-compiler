#![cfg(not(target_family = "wasm"))]
use facet_compiler::{
    compile, verify, ActionLimit, ActionLimits, CompileOptions, ExecutionMode, Runtime,
    RuntimeError, TrustedScope,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

const NAME: &str = "Stock.lookup";
const ARGS: &[u8] = br#"{"sku":"A1"}"#;
const SOURCE: &str = include_str!("../examples/agent/stock-read.facet");

fn scope() -> TrustedScope {
    let hash = |ch: &str| format!("sha256:{}", ch.repeat(64));
    TrustedScope {
        scope_hash: hash("1"),
        actor_hash: hash("2"),
        intent_hash: hash("3"),
    }
}

fn runtime(dir: &Path, source: &str, mode: ExecutionMode) -> Runtime {
    let input = dir.join("request.facet");
    fs::write(&input, source).unwrap();
    compile(
        &input,
        CompileOptions {
            mode,
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn schema_preflight_returns_the_compiler_descriptor_without_authority() {
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), SOURCE, ExecutionMode::Pure);
    let schema = br#"{"type":"object","properties":{"sku":{"type":"string","title":"SKU"}},"required":["sku"],"additionalProperties":false}"#;
    let before = rt.execution_bytes().unwrap();
    let checked = rt
        .verify_tool_schema(NAME, schema, Some(br#"{"type":"string"}"#))
        .unwrap();
    let report: Value = serde_json::from_slice(&checked).unwrap();
    let descriptor = json!({
        "profile":"facet.tool-contract/1", "facet_version":fct_ast::PREVIEW_VERSION,
        "name":NAME, "effect":"read",
        "input_schema":{"type":"object","properties":{"sku":{"type":"string"}},
                        "required":["sku"],"additionalProperties":false},
        "output_schema":{"type":"string"}
    });
    let hash = Sha256::digest(serde_json_canonicalizer::to_vec(&descriptor).unwrap());
    assert_eq!(report["descriptor"], descriptor);
    assert_eq!(report["schema_hash"], format!("sha256:{hash:x}"));
    assert_eq!(report["output_checked"], true);
    let input_only: Value =
        serde_json::from_slice(&rt.verify_tool_schema(NAME, schema, None).unwrap()).unwrap();
    assert_eq!(input_only["schema_hash"], report["schema_hash"]);
    assert_eq!(input_only["output_checked"], false);
    assert_eq!(rt.execution_bytes().unwrap(), before);
    assert_eq!(
        rt.verify_tool_schema(NAME, schema, Some(br#"{"type":"integer"}"#)),
        Err(RuntimeError::Schema)
    );
    assert_eq!(
        rt.verify_tool_schema("Stock.hidden", schema, None),
        Err(RuntimeError::Tool)
    );
    for source in [
        SOURCE.replace("tool_expose", "tool_call"),
        SOURCE.replace(fct_ast::PREVIEW_VERSION, "2.2.0-alpha.11"),
    ] {
        let hidden = runtime(dir.path(), &source, ExecutionMode::Pure);
        assert_eq!(
            hidden.verify_tool_schema(NAME, schema, None),
            Err(RuntimeError::Tool)
        );
    }
}

fn cli(dir: &Path, args: &[&str], ok: bool) -> Vec<u8> {
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn tracked_write_reopens_the_store_and_retries_only_a_confirmed_failure() {
    use facet_compiler::{ConfirmedOutcome, OperationLedger, WriteOptions};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("operations.sqlite");
    let source = SOURCE
        .replace("lookup", "reserve")
        .replace("\"read\"", "\"write\"");
    let name = "Stock.reserve";
    let hash = scope().scope_hash;
    OperationLedger::create(&path, &hash, 10).unwrap();
    let open = || OperationLedger::open(&path, &hash, 10).unwrap();
    let entries = Arc::new(AtomicUsize::new(0));
    let approvals = Arc::new(AtomicUsize::new(0));
    let bind = |retry_of| {
        let options = WriteOptions {
            path: path.clone(),
            budget: 10,
            charge: 7,
            service: "warehouse".into(),
            max_calls: 2,
            retry_of,
        };
        let entries = entries.clone();
        let approvals = approvals.clone();
        let path = path.clone();
        let hash = hash.clone();
        runtime(dir.path(), &source, ExecutionMode::Exec)
            .bind_keyed_write(
                name,
                scope(),
                options,
                ActionLimits::default(),
                move |args, key| {
                    assert_eq!(args, json!({"sku":"A1"}));
                    let ledger = OperationLedger::open(&path, &hash, 10).unwrap();
                    assert_eq!(ledger.available().unwrap(), 3);
                    let history = ledger.attempts(key).unwrap();
                    assert_eq!(
                        history.last().unwrap().states.last().unwrap(),
                        "dispatching"
                    );
                    assert_eq!(
                        approvals.load(Ordering::SeqCst),
                        entries.fetch_add(1, Ordering::SeqCst) + 1
                    );
                    Ok(json!("typed"))
                },
            )
            .unwrap()
    };
    let allow = |_: &facet_compiler::GuardDecision| {
        approvals.fetch_add(1, Ordering::SeqCst);
        true
    };
    let mut receipt = None;
    let mut first = bind(None);
    let recording = |turn| {
        serde_json::to_vec(&json!({
            "run_id":"order", "turn":turn, "call_id":"c",
            "provider_id":"offline", "provider_version":"1",
            "provider_request":{"sku":"A1"}, "provider_response":{"id":"c","sku":"A1"},
            "verified_snapshot":{"permitted":true}
        }))
        .unwrap()
    };
    let failure = first.guarded_invoke_recorded(name, ARGS, &recording(1), allow, |key, id| {
        receipt = Some((key.to_owned(), id));
        Some(ConfirmedOutcome::FailedConfirmed)
    });
    assert_eq!(failure, Err(RuntimeError::FailedConfirmed));
    assert_eq!(open().available().unwrap(), 10);
    assert_eq!(
        first.guarded_invoke(name, ARGS, allow, |_, _| unreachable!()),
        Err(RuntimeError::Context)
    );
    let (key, id) = receipt.unwrap();
    let mut second = bind(Some(id));
    let reply =
        second.guarded_invoke_recorded(name, ARGS, &recording(2), allow, |retry_key, attempt| {
            assert_eq!(retry_key, key);
            assert!(attempt > id);
            Some(ConfirmedOutcome::Succeeded)
        });
    assert_eq!(reply, Ok(json!("typed")));
    assert_eq!(open().available().unwrap(), 3);
    assert_eq!(
        bind(None).guarded_invoke(name, ARGS, allow, |_, _| unreachable!()),
        Err(RuntimeError::Duplicate)
    );
    assert_eq!(entries.load(Ordering::SeqCst), 2);
    assert_eq!(open().attempts(&key).unwrap().len(), 2);
    for (turn, state) in [(1, "failed_confirmed"), (2, "succeeded")] {
        let bytes = open().attempt_evidence_bytes("order", turn, "c").unwrap();
        let artifact: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(artifact["metadata"]["operation_id"], key);
        assert_eq!(artifact["metadata"]["turn"], turn);
        let events = artifact["provenance"]["events"].as_array().unwrap();
        assert_eq!(events.last().unwrap()["state"], state);
    }
}

#[test]
fn read_batch_preflights_limits_and_schema_before_any_entry() {
    let dir = tempfile::tempdir().unwrap();
    let raw = br#"[{"id":"a","name":"Stock.lookup","arguments":{"sku":"A1"}},{"id":"b","name":"Stock.lookup","arguments":{"sku":2}}]"#;
    for (limit, expected) in [
        (1, RuntimeError::Limit(ActionLimit::CallsPerTurn)),
        (2, RuntimeError::Arguments),
    ] {
        let mut session = runtime(dir.path(), SOURCE, ExecutionMode::Exec)
            .bind_read(
                NAME,
                scope(),
                ActionLimits {
                    max_calls_per_turn: limit,
                    ..Default::default()
                },
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(
            session.guarded_batch(raw, |_| unreachable!()),
            Err(expected)
        );
        assert_eq!(
            session.guarded_invoke(NAME, ARGS, |_| unreachable!()),
            Err(RuntimeError::Context)
        );
    }
}

#[test]
fn request_and_guard_chain_match_cli_byte_for_byte_on_allow_and_deny() {
    for allowed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let source = d.join("request.facet");
        let input = d.join("input.json");
        fs::write(&source, SOURCE).unwrap();
        fs::write(&input, json!({"permitted":allowed}).to_string()).unwrap();
        let runtime = compile(
            &source,
            CompileOptions {
                mode: ExecutionMode::Exec,
                runtime_input: Some(&input),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!d.join("execution.json").exists());
        let request = runtime.request_bytes().unwrap();
        // The same exposed request has two different post-request authorization outcomes.
        assert_eq!(
            format!("{:x}", Sha256::digest(&request)),
            "045db3e45ef2793efcbb0f067db2aec2a5d9c7a0d64a331f8f942b2e4cd9fa18"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&request).unwrap()["messages"],
            json!([
                {"role":"system","content":"Look up stock."},{"role":"user","content":"A1"}
            ])
        );
        let stdout = cli(
            d,
            &[
                "run",
                "--input",
                "request.facet",
                "--runtime-input",
                "input.json",
                "--exec",
                "--format",
                "json",
            ],
            true,
        );
        assert_eq!(stdout.strip_suffix(b"\n").unwrap(), request);
        assert_eq!(
            fs::read(d.join("execution.json")).unwrap(),
            runtime.execution_bytes().unwrap()
        );

        fs::write(d.join("script.json"),json!({
            "turns":[{"tool_calls":[{"id":"c1","name":NAME,"arguments":{"sku":"A1"}}]},{"text":"done"}],
            "tool_results":{(NAME):"available"}
        }).to_string()).unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let entered = count.clone();
        let mut session = runtime
            .bind_read(NAME, scope(), ActionLimits::default(), move |args| {
                assert_eq!(args, json!({"sku":"A1"}));
                entered.fetch_add(1, Ordering::SeqCst);
                Ok(json!("available"))
            })
            .unwrap();
        let mut recorded = false;
        let result = session.guarded_invoke(NAME, ARGS, |event| {
            assert_eq!(count.load(Ordering::SeqCst), 0);
            assert_eq!(event.name, NAME);
            assert_eq!(event.decision, if allowed { "allowed" } else { "denied" });
            recorded = true;
            true
        });
        assert!(recorded);
        assert_eq!(
            result,
            if allowed {
                Ok(json!("available"))
            } else {
                Err(RuntimeError::Denied)
            }
        );
        assert_eq!(
            session.guarded_invoke(NAME, ARGS, |_| true),
            Err(RuntimeError::Context)
        );
        assert_eq!(count.load(Ordering::SeqCst), usize::from(allowed));
        cli(
            d,
            &[
                "agent",
                "--input",
                "request.facet",
                "--runtime-input",
                "input.json",
                "--script",
                "script.json",
                "--exec",
                "--artifact",
                "agent.json",
            ],
            allowed,
        );
        let artifact = d.join("agent.json");
        let bytes = session.execution_bytes().unwrap();
        assert_eq!(fs::read(&artifact).unwrap(), bytes);
        let evidence: Value = serde_json::from_slice(&bytes).unwrap();
        let head = evidence["provenance"]["hash_chain"]["head"]
            .as_str()
            .unwrap();
        assert_eq!(
            head,
            if allowed {
                "sha256:c61404e735030b291c352dc8286fd32655b927d0c685b68bc8f3000943155dc6"
            } else {
                "sha256:591d52d05f8885b44e7375bbcb6ed0a549d5c343b9bba7b34417ff5a78e39d1f"
            }
        );
        let context = Some(("hypervisor", "exec"));
        let report = verify(&artifact, context, head, None).unwrap();
        assert_eq!(
            report,
            serde_json::from_slice::<Value>(&cli(
                d,
                &[
                    "verify",
                    "--artifact",
                    "agent.json",
                    "--profile",
                    "hypervisor",
                    "--mode",
                    "exec",
                    "--expected-head",
                    head
                ],
                true
            ))
            .unwrap()
        );
        assert_eq!(
            verify(&artifact, context, "wrong", None),
            Err(RuntimeError::Evidence)
        );
    }
}

#[test]
fn failed_preflight_or_recording_never_enters_the_handler() {
    let dir = tempfile::tempdir().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    for (name, args, error) in [
        ("Stock.other", ARGS, RuntimeError::Tool),
        (
            NAME,
            br#"{"sku":"bad","sku":"A1"}"#,
            RuntimeError::Arguments,
        ),
        (NAME, br#"{"sku":7}"#, RuntimeError::Arguments),
        (
            NAME,
            br#"{"sku":"A1","permitted":true}"#,
            RuntimeError::Arguments,
        ),
        (NAME, b"[]", RuntimeError::Arguments),
        (NAME, ARGS, RuntimeError::Context),
        (NAME, ARGS, RuntimeError::Pure),
        (NAME, ARGS, RuntimeError::Limit(ActionLimit::Cancelled)),
        (NAME, ARGS, RuntimeError::Limit(ActionLimit::PayloadBytes)),
        (NAME, ARGS, RuntimeError::Undecidable),
    ] {
        let mut identity = scope();
        if error == RuntimeError::Context {
            identity.actor_hash.clear();
        }
        let mode = if error == RuntimeError::Pure {
            ExecutionMode::Pure
        } else {
            ExecutionMode::Exec
        };
        let mut limits = ActionLimits::default();
        if error == RuntimeError::Limit(ActionLimit::Cancelled) {
            limits.cancellation.cancel();
        }
        if error == RuntimeError::Limit(ActionLimit::PayloadBytes) {
            limits.max_payload_bytes = args.len();
        }
        let entered = count.clone();
        let mut session = runtime(dir.path(), SOURCE, mode)
            .bind_read(NAME, identity, limits, move |_| {
                entered.fetch_add(1, Ordering::SeqCst);
                Ok(json!("unreachable"))
            })
            .unwrap();
        let mut recorded = false;
        let result = session.guarded_invoke(name, args, |_| {
            recorded = true;
            error != RuntimeError::Undecidable
        });
        assert_eq!(
            recorded,
            matches!(error, RuntimeError::Pure | RuntimeError::Undecidable)
        );
        assert_eq!(result, Err(error));
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn read_binding_refuses_hidden_mutating_and_legacy_tools() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        SOURCE.replace("tool_expose", "tool_call"),
        SOURCE.replace("\"read\"", "\"write\""),
        SOURCE.replace("2.2.0-alpha.12", "2.1.3"),
    ] {
        let r = runtime(dir.path(), &source, ExecutionMode::Exec);
        assert!(matches!(
            r.bind_read(NAME, scope(), ActionLimits::default(), |_| panic!()),
            Err(RuntimeError::Tool)
        ));
    }
}

#[test]
fn callback_cannot_forge_a_guard_failure_or_bypass_result_limit() {
    let dir = tempfile::tempdir().unwrap();
    for failed in [true, false] {
        let r = runtime(dir.path(), SOURCE, ExecutionMode::Exec);
        let limits = ActionLimits {
            max_result_bytes: 4,
            ..Default::default()
        };
        let mut session = r
            .bind_read(NAME, scope(), limits, move |_| {
                if failed {
                    Err(RuntimeError::Denied)
                } else {
                    Ok(json!("too long"))
                }
            })
            .unwrap();
        let result = session.guarded_invoke(NAME, ARGS, |_| true);
        assert_eq!(
            result,
            Err(if failed {
                RuntimeError::Handler
            } else {
                RuntimeError::Limit(ActionLimit::ResultBytes)
            })
        );
    }
}

#[test]
fn result_validation_and_compile_diagnostics_do_not_leak_values() {
    let dir = tempfile::tempdir().unwrap();
    let r = runtime(dir.path(), SOURCE, ExecutionMode::Exec);
    let mut session = r
        .bind_read(NAME, scope(), ActionLimits::default(), |_| {
            Ok(json!({"private":"sentinel"}))
        })
        .unwrap();
    assert_eq!(
        session.guarded_invoke(NAME, ARGS, |_| true),
        Err(RuntimeError::Result)
    );
    let file = dir.path().join("bad.json");
    fs::write(&file, br#"{"permitted":"private-sentinel"}"#).unwrap();
    let error = compile(
        &dir.path().join("request.facet"),
        CompileOptions {
            runtime_input: Some(&file),
            ..Default::default()
        },
    )
    .err()
    .unwrap();
    assert_eq!(error, RuntimeError::Compile { code: Some("F453") });
    assert!(!error.to_string().contains("sentinel"));
}
