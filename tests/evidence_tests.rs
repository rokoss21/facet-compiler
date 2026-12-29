//! Appendix F: verify recorded evidence from outside the CLI implementation.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, process::Command};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("facet-evidence-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn invoke(&self, cmd: &str, flags: &[&str], success: bool) -> Value {
        let result = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(&self.0)
            .args([cmd, "--input", "main.facet"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(result.status.success(), success, "{result:?}");
        serde_json::from_slice(&result.stdout).unwrap_or_else(|err| {
            panic!("{cmd}: {err}: {}", String::from_utf8_lossy(&result.stdout))
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// These fixture objects have ASCII keys, integers, strings, booleans and null.
// Their sorted compact encoding is JCS without using the production canonicalizer.
fn digest(value: &Value) -> String {
    format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(value).unwrap())
    )
}

fn replay(artifact: &Value, mode: &str) -> String {
    let mut seed = artifact["metadata"].clone();
    seed["profile"] = "hypervisor".into();
    seed["mode"] = mode.into();
    let mut head = digest(&seed);
    for event in artifact["provenance"]["events"].as_array().unwrap() {
        head = digest(&json!({"prev":head, "event":event}));
    }
    head
}

const TOOLS: &str = r#"@interface Catalog
  fn stock() -> string (effect="read")
  fn price() -> string (effect="read")
@policy
  allow:
    - { op: "tool_call", name: "Catalog.*", effect: "read" }
  deny:
    - { op: "tool_expose", name: "Catalog.*" }
    - { op: "message_emit", name: "private" }
"#;
const TEST_DOC: &str = r#"@import "tools.facet"
@system
  tools: [$Catalog]
  content: "Check catalog."
@user
  id: "private"
  content: "do not render"
@test "ordered"
  mock:
    "Catalog.stock": "available"
    "Catalog.price": "20"
  assert:
    - "execution.provenance.events[0].name == \"Catalog.stock\""
    - "execution.provenance.hash_chain.algo == \"sha256\""
    - "execution.metadata.policy_version == \"1\""
"#;

#[test]
fn nested_lens_arguments_work_in_resolved_commands() {
    let case = Fixture::new("arguments");
    let main = case.0.join("main.facet");
    let source = r#"@vars
  answer: "aXb" |> replace($needle |> trim(), " c " |> trim() |> uppercase())
  needle: " X "
@user
  content: $answer
@test "nested"
  assert:
    - "canonical.messages[0].content == \"aCb\""
"#;
    fs::write(&main, source).unwrap();
    for mode in ["--exec", "--pure"] {
        let request = case.invoke("run", &["--format", "json", mode], true);
        assert_eq!(request["messages"][0]["content"], "aCb");
        let report = case.invoke("test", &["--output", "json", mode], true);
        assert_eq!(report["tests"][0]["status"], "passed");
    }
    for (step, code) in [
        ("1 |> trim()", "F451"),
        ("$missing |> trim()", "F401"),
        ("$answer |> trim()", "F505"),
        (r#""inner" |> llm_call()"#, "F803"),
    ] {
        fs::write(&main, source.replace("$needle |> trim()", step)).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(&case.0)
            .args(["run", "--input", "main.facet", "--pure", "--format", "json"])
            .output()
            .unwrap();
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{output:?}"
        );
    }
}

#[test]
fn run_and_both_test_paths_apply_the_same_guards_and_layout() {
    use fct_engine::{ExecutionMode, TestRunner};
    let case = Fixture::new("parity");
    let source = r#"@context
  budget: 10
@interface Catalog
  fn stock() -> string (effect="read")
  fn buy() -> string (effect="payment")
@interface Private
  fn secret() -> string (effect="read")
@policy
  deny:
    - {id: "hide", op: "message_emit", name: "private"}
    - {id: "block", op: "tool_expose", name: "Catalog.buy"}
  allow:
    - {id: "show", op: "tool_expose", name: "Catalog.stock"}
@system(when=false)
  tools: [$Private]
  content: "skip"
@system
  tools: [$Catalog]
  content: "ok"
@user
  id: "private"
  content: "hide"
@user
  shrink: 1
  content: "abcdefgh"
@test "parity"
  assert:
    - "canonical.messages[1].content == \"abcd\""
    - "canonical.tools[0].name == \"Catalog.stock\""
    - "execution.provenance.events[1].decision == \"denied\""
    - "execution.provenance.events[4].policy_rule_id == \"block\""
"#;
    fs::write(case.0.join("main.facet"), source).unwrap();
    let doc = fct_parser::parse_document(source).unwrap();
    for (mode, flag) in [
        (ExecutionMode::Pure, "--pure"),
        (ExecutionMode::Exec, "--exec"),
    ] {
        let canonical = case.invoke("run", &["--format", "json", flag], true);
        let evidence: Value =
            serde_json::from_slice(&fs::read(case.0.join("execution.json")).unwrap()).unwrap();
        assert_eq!(
            canonical["messages"],
            json!([{"role":"system","content":"ok"},{"role":"user","content":"abcd"}])
        );
        assert_eq!(canonical["tools"].as_array().unwrap().len(), 1);
        let log = evidence["provenance"]["events"].as_array().unwrap();
        assert_eq!(log.len(), 5);
        assert_eq!(log[0]["name"], "system#2");
        assert_eq!(log[1]["policy_rule_id"], "hide");
        assert_eq!(log[3]["policy_rule_id"], "show");
        assert_eq!(log[4]["policy_rule_id"], "block");

        let report = case.invoke("test", &["--output", "json", flag], true);
        let test = &report["tests"][0];
        let request: Value = serde_json::from_str(test["canonical"].as_str().unwrap()).unwrap();
        assert_eq!(request, canonical);
        let artifact: Value = serde_json::from_str(test["execution"].as_str().unwrap()).unwrap();
        assert_eq!(artifact, evidence);

        let runner = TestRunner::new_with_mode(1000, 4096, mode);
        let result = runner
            .run_test(&doc, runner.discover_tests(&doc)[0])
            .unwrap();
        assert!(result.passed, "{result:?}");
        let view: Value = serde_json::from_str(&result.canonical_output.unwrap()).unwrap();
        assert_eq!(view["messages"], canonical["messages"]);
        assert_eq!(view["tools"], canonical["tools"]);
        assert!(view["metadata"].get("document_hash").is_none());
        let partial: Value = serde_json::from_str(&result.execution_output.unwrap()).unwrap();
        assert_eq!(partial["provenance"]["events"], json!(log));
        assert!(partial["provenance"].get("hash_chain").is_none());
    }
}

#[test]
fn undecidable_visibility_retains_the_denied_event_without_a_request() {
    let runner = fct_engine::TestRunner::new(1000, 4096);
    for (op, name, seq) in [
        ("message_emit", "user#1", 1),
        ("tool_expose", "Catalog.stock", 2),
    ] {
        // A host can pass an AST directly, bypassing the CLI's Phase 2 validation.
        let doc = fct_parser::parse_document(&format!(
            r#"@interface Catalog
  fn stock() -> string (effect="read")
@user
  content: "untrusted"
@policy
  deny: [{{id: "check", op: "{op}", name: "{name}", when: $missing}}]
@test "unresolved"
  assert:
    - "canonical contains \"untrusted\""
"#
        ))
        .unwrap();
        let test = runner.discover_tests(&doc)[0];
        let result = runner.run_test(&doc, test).unwrap();
        assert!(!result.passed);
        assert!(result.canonical_output.is_none());
        assert!(result.error.unwrap().contains("F455"));
        let log: Value = serde_json::from_str(&result.execution_output.unwrap()).unwrap();
        let events = log["provenance"]["events"].as_array().unwrap();
        assert_eq!(events.len(), seq);
        let denial = events.last().unwrap();
        assert_eq!(denial["seq"], seq);
        assert_eq!(denial["name"], name);
        assert_eq!(denial["op"], op);
        assert_eq!(denial["decision"], "denied");
        assert_eq!(denial["policy_rule_id"], "check");
        assert_eq!(denial["error_code"], "F455");
    }
}

#[test]
fn disabled_messages_cannot_turn_private_vars_into_test_content() {
    let case = Fixture::new("private");
    let source = r#"@vars
  token: "PRIVATE_SENTINEL"
@user(when=false)
  content: $token
@test "empty"
  assert:
    - "canonical.metadata.profile == \"hypervisor\""
"#;
    fs::write(case.0.join("main.facet"), source).unwrap();
    let report = case.invoke("test", &["--output", "json"], true);
    assert!(!report.to_string().contains("PRIVATE_SENTINEL"));
    let test = &report["tests"][0];
    let request: Value = serde_json::from_str(test["canonical"].as_str().unwrap()).unwrap();
    assert_eq!(request["messages"], json!([]));
    assert_eq!(request["tools"], json!([]));
    let evidence: Value = serde_json::from_str(test["execution"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["provenance"]["events"], json!([]));
}

#[test]
fn test_json_is_machine_readable_even_without_matches() {
    let case = Fixture::new("json");
    fs::write(case.0.join("main.facet"), "@system\n  content: \"ok\"\n").unwrap();
    let report = case.invoke("test", &["--output", "json"], true);
    assert_eq!(report["metadata"]["facet_version"], "2.1.3");
    assert_eq!(report["tests"], json!([]));

    fs::write(
        case.0.join("main.facet"),
        r#"@system(when=false)
  content: "Check empty log."
@test "head"
  assert:
    - "execution.provenance.hash_chain.head == \"wrong\""
"#,
    )
    .unwrap();
    let empty = case.invoke("test", &["--output", "json", "--filter", "nomatch"], true);
    assert_eq!(empty["tests"], json!([]));
    let failed = case.invoke("test", &["--output", "json", "--pure"], false);
    let test = &failed["tests"][0];
    let evidence: Value = serde_json::from_str(test["execution"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["provenance"]["events"], json!([]));
    assert_eq!(evidence["metadata"].get("policy_hash"), Some(&Value::Null));
    let expected_head = replay(&evidence, "pure");
    assert_eq!(evidence["provenance"]["hash_chain"]["head"], expected_head);
    assert_eq!(test["assertions"][0]["actual_value"], expected_head);
    assert_eq!(test["assertions"][0]["passed"], false);
}

#[test]
fn default_visibility_is_repeatable_in_tests_without_granting_calls() {
    let case = Fixture::new("default-visibility");
    fs::write(
        case.0.join("main.facet"),
        r#"@interface Catalog
  fn stock() -> string (effect="read")
@system
  tools: [$Catalog]
  content: "inventory"
@test "defaults"
  assert:
    - "canonical.tools[0].name == \"Catalog.stock\""
    - "execution.provenance.events[0].decision == \"allowed\""
    - "execution.provenance.events[1].decision == \"allowed\""
"#,
    )
    .unwrap();
    for mode in ["--pure", "--exec"] {
        let mut first = None;
        for _ in 0..2 {
            let report = case.invoke("test", &["--output", "json", mode], true);
            let raw = report["tests"][0]["execution"].as_str().unwrap();
            assert_eq!(first.get_or_insert(raw.to_string()), raw);
            let evidence: Value = serde_json::from_str(raw).unwrap();
            let events = evidence["provenance"]["events"].as_array().unwrap();
            assert_eq!(events.len(), 2);
            for (i, op) in ["message_emit", "tool_expose"].into_iter().enumerate() {
                assert_eq!(events[i]["op"], op);
                assert_eq!(events[i]["seq"], i + 1);
                assert_eq!(events[i].get("policy_rule_id"), Some(&Value::Null));
            }
        }
    }
}

#[test]
fn test_default_read_denial_is_repeatable_without_a_call_grant() {
    let case = Fixture::new("default");
    fs::write(
        case.0.join("main.facet"),
        r#"@interface Catalog
  fn stock() -> string (effect="read")
@system
  content: "Check catalog."
@test "no grant"
  mock:
    "Catalog.stock": "available"
  assert:
    - "canonical.messages[0].role == \"system\""
"#,
    )
    .unwrap();
    let mut first = None;
    for _ in 0..2 {
        let report = case.invoke("test", &["--exec", "--output", "json"], false);
        let test = &report["tests"][0];
        assert!(test["error"].as_str().unwrap().contains("F454"));
        let raw = test["execution"].as_str().unwrap();
        assert_eq!(first.get_or_insert(raw.to_string()), raw);
        let evidence: Value = serde_json::from_str(raw).unwrap();
        let events = evidence["provenance"]["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["name"], "Catalog.stock");
        assert_eq!(events[0]["decision"], "denied");
        assert_eq!(events[0].get("policy_rule_id"), Some(&Value::Null));
    }
}

#[test]
fn test_assertions_and_reports_share_resolved_evidence_even_on_denial() {
    let case = Fixture::new("test");
    fs::write(case.0.join("tools.facet"), TOOLS.replace('\n', "\r\n")).unwrap();
    fs::write(case.0.join("main.facet"), TEST_DOC).unwrap();
    let canonical = case.invoke("run", &["--format", "json", "--exec"], true);
    let expected_source = TEST_DOC.replace("@import \"tools.facet\"\n", TOOLS);
    let expected_hash = format!("sha256:{:x}", Sha256::digest(expected_source.as_bytes()));
    assert_eq!(canonical["metadata"]["document_hash"], expected_hash);
    assert_eq!(canonical["metadata"]["policy_version"], "1");
    assert_eq!(canonical["metadata"]["facet_version"], "2.1.3");
    assert_eq!(canonical["metadata"]["mode"], "exec");
    assert_eq!(canonical["metadata"]["profile"], "hypervisor");
    assert!(canonical["metadata"]["target_provider_id"].is_string());
    assert!(canonical["metadata"]["host_profile_id"].is_string());
    assert!(canonical["metadata"]["budget_units"].is_u64());
    assert_eq!(canonical["tools"], json!([]));
    assert_eq!(
        canonical["messages"],
        json!([{"role": "system", "content": "Check catalog."}])
    );

    let mut first = None;
    for mode in ["exec", "exec", "pure"] {
        let report = case.invoke(
            "test",
            &[
                "--output",
                "json",
                "--filter",
                "ordered",
                &format!("--{mode}"),
            ],
            mode == "exec",
        );
        assert_eq!(report["metadata"]["facet_version"], "2.1.3");
        let test = &report["tests"][0];
        let raw = test["execution"].as_str().unwrap();
        let evidence: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(evidence.get("attestation"), Some(&Value::Null));
        assert_eq!(raw, serde_json::to_string(&evidence).unwrap());
        for key in [
            "document_hash",
            "policy_hash",
            "policy_version",
            "host_profile_id",
            "facet_version",
        ] {
            assert_eq!(
                evidence["metadata"][key], canonical["metadata"][key],
                "{key}"
            );
        }
        assert!(evidence["metadata"]["policy_hash"].is_string());
        assert_eq!(
            evidence["provenance"]["hash_chain"],
            json!({"algo":"sha256","head":replay(&evidence, mode)})
        );
        let events = evidence["provenance"]["events"].as_array().unwrap();
        assert_eq!(events[0]["name"], "Catalog.stock");
        assert_eq!(
            events[0]["input_hash"],
            digest(&json!({
                "interface":"Catalog","fn":"stock","args":{},
                "host_profile_id":canonical["metadata"]["host_profile_id"],"facet_version":"2.1.3"
            }))
        );
        if mode == "exec" {
            assert_eq!(test["status"], "passed");
            let test_canonical: Value =
                serde_json::from_str(test["canonical"].as_str().unwrap()).unwrap();
            for key in ["policy_version", "policy_hash", "document_hash"] {
                assert_eq!(test_canonical["metadata"][key], evidence["metadata"][key]);
            }
            assert_eq!(test_canonical, canonical);
            assert_eq!(events.len(), 6);
            assert_eq!(events[1]["name"], "Catalog.price");
            let rendered: Value =
                serde_json::from_slice(&fs::read(case.0.join("execution.json")).unwrap()).unwrap();
            for (i, event) in events.iter().enumerate() {
                assert_eq!(event["seq"], i + 1);
                if i >= 2 {
                    let mut expected = rendered["provenance"]["events"][i - 2].clone();
                    expected["seq"] = (i + 1).into();
                    assert_eq!(*event, expected);
                }
            }
            assert_eq!(first.get_or_insert(raw.to_string()), raw);
        } else {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["decision"], "denied");
            assert!(test["error"].as_str().unwrap().contains("F801"));
        }
    }
}

#[test]
fn denied_exposure_and_null_effect_messages_are_bound_to_the_chain() {
    let case = Fixture::new("chain");
    fs::write(case.0.join("tools.facet"), TOOLS).unwrap();
    fs::write(case.0.join("main.facet"), TEST_DOC).unwrap();
    let request = case.invoke("run", &["--format", "json", "--exec"], true);
    assert_eq!(request["tools"], json!([]));
    assert_eq!(
        request["messages"],
        json!([{"role":"system","content":"Check catalog."}])
    );
    let bytes = fs::read(case.0.join("execution.json")).unwrap();
    let mut evidence: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(bytes, serde_json::to_vec(&evidence).unwrap());
    assert_eq!(evidence.get("attestation"), Some(&Value::Null));
    let head = replay(&evidence, "exec");
    assert_eq!(
        evidence["provenance"]["hash_chain"],
        json!({"algo":"sha256","head":head})
    );
    assert_ne!(head, replay(&evidence, "pure"));
    let log = evidence["provenance"]["events"].as_array().unwrap();
    assert_eq!(log.len(), 4);
    let host = &request["metadata"]["host_profile_id"];
    for (idx, event) in log.iter().enumerate() {
        assert_eq!(event["seq"], idx + 1);
        let input = match event["op"].as_str().unwrap() {
            "message_emit" => {
                let allowed = event["name"] == "system#1";
                assert!(event["effect_class"].is_null());
                assert_eq!(
                    event["decision"],
                    if allowed { "allowed" } else { "denied" }
                );
                json!({"message_id":event["name"],"role":if allowed {"system"} else {"user"},"host_profile_id":host,"facet_version":"2.1.3"})
            }
            "tool_expose" => {
                assert_eq!(event["decision"], "denied");
                json!({"interface":"Catalog","host_profile_id":host,"facet_version":"2.1.3"})
            }
            _ => panic!("unexpected operation"),
        };
        assert_eq!(event["input_hash"], digest(&input));
    }
    let events = &mut evidence["provenance"]["events"];
    events.as_array_mut().unwrap().swap(0, 1);
    assert_ne!(head, replay(&evidence, "exec"));
    evidence["provenance"]["events"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    evidence["provenance"]["events"][0]["decision"] = "tampered".into();
    assert_ne!(head, replay(&evidence, "exec"));
}
