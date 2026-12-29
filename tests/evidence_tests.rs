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
fn test_json_is_machine_readable_even_without_matches() {
    let case = Fixture::new("json");
    fs::write(case.0.join("main.facet"), "@system\n  content: \"ok\"\n").unwrap();
    let report = case.invoke("test", &["--output", "json"], true);
    assert_eq!(report["metadata"]["facet_version"], "2.1.3");
    assert_eq!(report["tests"], json!([]));

    fs::write(
        case.0.join("main.facet"),
        r#"@system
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
            assert_eq!(events.len(), 2);
            assert_eq!(events[1]["name"], "Catalog.price");
            assert_eq!(events[1]["seq"], 2);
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
