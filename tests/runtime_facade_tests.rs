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
const SOURCE: &str = r#"@meta
  facet_version: "2.2.0-alpha.12"
@vars
  permitted: @input(type="bool", default=true)
@interface Stock
  fn lookup(sku: string) -> string (effect="read")
@policy
  allow:
    - {id: "show", op: "tool_expose", name: "Stock.lookup"}
    - {id: "lookup", op: "tool_call", name: "Stock.lookup", effect: "read", when: $permitted}
@system
  tools: [$Stock]
  content: "Look up stock."
@user
  content: "A1"
"#;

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
