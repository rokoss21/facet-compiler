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
            .args(if cmd == "verify" {
                [cmd, "--artifact", "execution.json"]
            } else {
                [cmd, "--input", "main.facet"]
            })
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
fn imported_signature_inherits_the_entry_edition_without_lossy_codegen() {
    let case = Fixture::new("edition-import");
    let source = "@interface Stock\n  fn buy(items: list<int<min=1>>) -> int (effect=\"write\")\n";
    fs::write(case.0.join("types.facet"), source).unwrap();
    let version = "@meta\n  facet_version: \"2.2.0-alpha.1\"\n";
    fs::write(
        case.0.join("main.facet"),
        format!("@import \"types.facet\"\n{version}"),
    )
    .unwrap();
    let request = case.invoke("run", &["--format", "json", "--pure"], true);
    assert_eq!(
        request["tools"][0]["parameters"]["properties"]["items"]["items"]["minimum"],
        1
    );
    assert_eq!(
        case.invoke("test", &["--output", "json"], true)["metadata"]["facet_version"],
        "2.2.0-alpha.1"
    );
    for declaration in [r#"@import "types.facet""#, source] {
        fs::write(
            case.0.join("main.facet"),
            format!("{version}{declaration}\n"),
        )
        .unwrap();
        let generated = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(&case.0)
            .args(["codegen", "--input", "main.facet", "--output", "sdk"])
            .output()
            .unwrap();
        assert!(!generated.status.success());
        assert!(
            String::from_utf8_lossy(&generated.stderr).contains("F452"),
            "{generated:?}"
        );
        assert!(!case.0.join("sdk").exists());
    }
}

#[test]
fn preview_mocks_validate_returns_without_fabricating_arguments() {
    let case = Fixture::new("preview-mock");
    for (target, value, ok, calls) in [
        ("stock", "1", true, 1),
        ("stock", "0", false, 1),
        ("price", "1", true, 0),
        ("price", "0", false, 0),
        ("unknown", "1", false, 0),
    ] {
        let source = format!(
            r#"@meta
  facet_version: "2.2.0-alpha.1"
@interface Catalog
  fn stock() -> int<min=1> (effect="read")
  fn price(id: int<min=1>) -> int<min=1> (effect="read")
@policy
  allow: [{{ op: "tool_call", name: "Catalog.*", effect: "read" }}]
  deny: [{{ op: "tool_expose", name: "Catalog.*" }}]
@system
  content: "Test"
@test "typed mock"
  mock:
    "Catalog.{target}": {value}
  assert:
    - "canonical.messages[0].role == \"system\""
"#
        );
        fs::write(case.0.join("main.facet"), source).unwrap();
        let report = case.invoke("test", &["--exec", "--output", "json"], ok);
        let test = &report["tests"][0];
        if !ok {
            let message = if target == "unknown" {
                "F452"
            } else {
                "Invalid result"
            };
            assert!(test["error"].as_str().unwrap().contains(message), "{test}");
        }
        let log: Value = serde_json::from_str(test["execution"].as_str().unwrap()).unwrap();
        assert_eq!(
            log["provenance"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["op"] == "tool_call")
                .count(),
            calls,
            "{test}"
        );
    }
}

#[test]
fn suite_artifacts_verify_independently_without_overwriting_run() {
    let case = Fixture::new("suite-artifacts");
    fs::write(
        case.0.join("main.facet"),
        r#"@meta
  facet_version: "2.2.0-alpha.11"
@interface Catalog
  fn stock() -> string (effect="read")
@policy
  allow: [{op: "tool_call", name: "Catalog.stock"}]
@user
  content: "inventory"
@test "base"
  assert:
    - canonical.messages[0].role == "user"
@test "mock"
  mock:
    Catalog.stock: "available"
  assert:
    - canonical.messages[0].role == "user"
"#,
    )
    .unwrap();
    let run_path = case.0.join("execution.json");
    let check = Fixture::new("verify-suite-artifacts");
    for mode in ["pure", "exec"] {
        let flag = format!("--{mode}");
        case.invoke("run", &["--format", "json", &flag], true);
        let run_bytes = fs::read(&run_path).unwrap();
        let report = case.invoke("test", &["--output", "json", &flag], mode == "exec");
        assert_eq!(fs::read(&run_path).unwrap(), run_bytes);
        let tests = report["tests"].as_array().unwrap();
        assert_eq!(tests.len(), 2);
        for test in tests {
            let bytes = test["execution"].as_str().unwrap().as_bytes();
            let artifact: Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(
                artifact["provenance"]["hash_chain"]["head"],
                replay(&artifact, mode)
            );
            match test["name"].as_str().unwrap() {
                "base" => assert_eq!(bytes, run_bytes),
                "mock" => {
                    let first = &artifact["provenance"]["events"][0];
                    assert_eq!(first["seq"], 1);
                    assert_eq!(first["op"], "tool_call");
                    assert_eq!(
                        first["decision"],
                        if mode == "pure" { "denied" } else { "allowed" }
                    );
                    if mode == "pure" {
                        assert!(test["error"].as_str().unwrap().starts_with("F801:"));
                    }
                }
                _ => panic!("unexpected test"),
            }
            fs::write(check.0.join("execution.json"), bytes).unwrap();
            let result = check.invoke("verify", &["--profile", "hypervisor", "--mode", mode], true);
            assert_eq!(result["format"], "appendix-f/2.2.0-alpha.11");
            assert_eq!(result["hash_consistent"], true);
            assert_eq!(result["execution_attested"], false);
        }
    }
}

#[test]
fn exposure_vectors_bind_policy_to_request_and_decision_in_both_modes() {
    let vectors: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/tool_exposure.json")).unwrap();
    assert_eq!(vectors.len(), 12);
    let case = Fixture::new("tool-exposure");
    for row in vectors {
        let edition = row["facet_version"].as_str().unwrap();
        let policy = match row["case"].as_str().unwrap() {
            "none" => "",
            "default" => "  defaults: {tool_expose: true}",
            "call" => r#"  allow: [{op: "tool_call", name: "Tasks.get", id: "show"}]"#,
            "inactive" => {
                r#"  allow: [{op: "tool_expose", name: "Tasks.get", id: "show", when: false}]"#
            }
            "show" => r#"  allow: [{op: "tool_expose", name: "Tasks.get", id: "show"}]"#,
            "block" => {
                r#"  allow: [{op: "tool_expose", name: "Tasks.get", id: "show"}]
  deny: [{op: "tool_expose", name: "Tasks.get", id: "hide"}]"#
            }
            _ => panic!("unknown RFC 0018 vector"),
        };
        let mut source = format!(
            r#"@meta
  facet_version: "{edition}"
@interface Tasks
  fn get() -> string (effect="read")
@system
  content: "check"
  tools: [$Tasks]
"#
        );
        if !policy.is_empty() {
            source.push_str(&format!("@policy\n{policy}\n"));
        }
        fs::write(case.0.join("main.facet"), source).unwrap();
        for mode in ["pure", "exec"] {
            let request = case.invoke("run", &["--format", "json", &format!("--{mode}")], true);
            let artifact: Value =
                serde_json::from_slice(&fs::read(case.0.join("execution.json")).unwrap()).unwrap();
            for m in [&request["metadata"], &artifact["metadata"]] {
                for key in ["facet_version", "policy_hash", "policy_version"] {
                    assert_eq!(m[key], row[key], "{key}: {row}");
                }
            }
            let visible = row["decision"] == "allowed";
            assert_eq!(
                request["tools"].as_array().unwrap().len(),
                usize::from(visible),
                "{row}"
            );
            assert_eq!(request["messages"][0]["content"], "check");
            let events = artifact["provenance"]["events"].as_array().unwrap();
            assert_eq!(events.len(), 2);
            let event = &events[1];
            assert_eq!(event["seq"], 2);
            assert_eq!(event["op"], "tool_expose");
            assert_eq!(event["name"], "Tasks.get");
            assert_eq!(event["decision"], row["decision"]);
            assert_eq!(event["policy_rule_id"], row["policy_rule_id"]);
            if !visible {
                assert_eq!(event["error_code"], "F454");
            }
            assert_eq!(
                artifact["provenance"]["hash_chain"]["head"],
                replay(&artifact, mode)
            );
            case.invoke("verify", &["--profile", "hypervisor", "--mode", mode], true);
        }
    }
}

#[test]
fn rehashed_artifact_cannot_substitute_another_policy_edition() {
    let case = Fixture::new("policy-version-substitution");
    for (edition, wrong) in [("2.2.0-alpha.11", "2"), ("2.2.0-alpha.12", "1")] {
        fs::write(
            case.0.join("main.facet"),
            format!("@meta\n  facet_version: \"{edition}\"\n@user\n  content: \"a\"\n"),
        )
        .unwrap();
        case.invoke("run", &["--pure", "--format", "json"], true);
        let path = case.0.join("execution.json");
        let mut artifact: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        artifact["metadata"]["policy_version"] = wrong.into();
        artifact["provenance"]["hash_chain"]["head"] = replay(&artifact, "pure").into();
        fs::write(&path, serde_json::to_vec(&artifact).unwrap()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(&case.0)
            .args([
                "verify",
                "--artifact",
                "execution.json",
                "--profile",
                "hypervisor",
                "--mode",
                "pure",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("unsupported Appendix F version"),
            "{out:?}"
        );
    }
}

#[test]
fn edition_binds_request_report_hashes_and_verification() {
    let case = Fixture::new("editions");
    let source = r#"@interface Catalog
  fn stock() -> string (effect="read")
@system
  tools: [$Catalog]
  content: "stock"
@test "edition"
  assert:
    - "canonical.messages[0].role == \"system\""
"#;
    for (selector, edition) in [
        ("version: \"custom\"", "2.1.3"),
        ("facet_version: \"2.1.3\"", "2.1.3"),
        ("facet_version: \"2.2.0-alpha.1\"", "2.2.0-alpha.1"),
        ("facet_version: \"2.2.0-alpha.2\"", "2.2.0-alpha.2"),
        ("facet_version: \"2.2.0-alpha.3\"", "2.2.0-alpha.3"),
        ("facet_version: \"2.2.0-alpha.4\"", "2.2.0-alpha.4"),
        ("facet_version: \"2.2.0-alpha.5\"", "2.2.0-alpha.5"),
        ("facet_version: \"2.2.0-alpha.6\"", "2.2.0-alpha.6"),
        ("facet_version: \"2.2.0-alpha.7\"", "2.2.0-alpha.7"),
        ("facet_version: \"2.2.0-alpha.8\"", "2.2.0-alpha.8"),
        ("facet_version: \"2.2.0-alpha.9\"", "2.2.0-alpha.9"),
        ("facet_version: \"2.2.0-alpha.10\"", "2.2.0-alpha.10"),
        ("facet_version: \"2.2.0-alpha.11\"", "2.2.0-alpha.11"),
        ("facet_version: \"2.2.0-alpha.12\"", "2.2.0-alpha.12"),
    ] {
        fs::write(
            case.0.join("main.facet"),
            format!("@meta\n  {selector}\n{source}"),
        )
        .unwrap();
        let request = case.invoke("run", &["--format", "json", "--pure"], true);
        let report = case.invoke("test", &["--output", "json", "--pure"], true);
        let artifact: Value =
            serde_json::from_slice(&fs::read(case.0.join("execution.json")).unwrap()).unwrap();
        assert_eq!(request["metadata"]["facet_version"], edition);
        let policy_version = if edition == "2.2.0-alpha.12" {
            "2"
        } else {
            "1"
        };
        assert_eq!(request["metadata"]["policy_version"], policy_version);
        assert_eq!(artifact["metadata"]["policy_version"], policy_version);
        assert_eq!(report["metadata"]["facet_version"], edition);
        assert_eq!(artifact["metadata"]["facet_version"], edition);
        assert_eq!(
            serde_json::from_str::<Value>(report["tests"][0]["execution"].as_str().unwrap())
                .unwrap(),
            artifact
        );
        let host = &request["metadata"]["host_profile_id"];
        let events = &artifact["provenance"]["events"];
        assert_eq!(
            events[0]["input_hash"],
            digest(
                &json!({"message_id":"system#1","role":"system","host_profile_id":host,"facet_version":edition})
            )
        );
        assert_eq!(
            events[1]["input_hash"],
            digest(&json!({"interface":"Catalog","host_profile_id":host,"facet_version":edition}))
        );
        assert_eq!(
            artifact["provenance"]["hash_chain"]["head"],
            replay(&artifact, "pure")
        );
        let verified = case.invoke(
            "verify",
            &["--profile", "hypervisor", "--mode", "pure"],
            true,
        );
        assert_eq!(verified["format"], format!("appendix-f/{edition}"));
    }
}

#[test]
fn version_selectors_cannot_be_merged_or_set_by_imports() {
    let case = Fixture::new("selector");
    fs::write(
        case.0.join("module.facet"),
        "@meta\n  facet_version: \"2.2.0-alpha.1\"\n",
    )
    .unwrap();
    for source in [
        "@meta\n  facet_version: true\n",
        "@meta\n  facet_version: \"next\"\n",
        "@meta\n  facet_version: \"2.1.3\"\n@meta\n  facet_version: \"2.2.0-alpha.1\"\n",
        "@meta\n  facet_version: \"2.1.3\"\n  facet_version: \"2.1.3\"\n",
        "@import \"module.facet\"\n",
        "@meta\n  facet_version: \"2.2.0-alpha.1\"\n@import \"module.facet\"\n",
    ] {
        fs::write(case.0.join("main.facet"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(&case.0)
            .args(["build", "--input", "main.facet"])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{source}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("F452"),
            "{result:?}"
        );
    }
}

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
fn imported_policy_controls_emission_without_hashing_runtime_values() {
    let case = Fixture::new("merged-policy");
    fs::write(
        case.0.join("rules.facet"),
        r#"@policy
  deny: [{id: "block", op: "message_emit", name: "user#1", when: true}]
"#,
    )
    .unwrap();
    fs::write(
        case.0.join("main.facet"),
        r#"@meta
  facet_version: "2.2.0-alpha.11"
@import "rules.facet"
@vars
  flags: @input(type="struct { ready: bool }")
@policy
  deny: [{id: "block", when: {not: $flags.ready}}]
  allow: [{id: "send", op: "message_emit", when: {any: [true, $unused]}}]
@user
  content: "Visible only if approved"
"#,
    )
    .unwrap();
    let expected = digest(&json!({"policy_version":"1","policy":{
        "deny":[{"id":"block","op":"message_emit","name":"user#1","when":{"not":"$flags.ready"}}],
        "allow":[{"id":"send","op":"message_emit","when":{"any":[true,"$unused"]}}]
    }}));
    for mode in ["pure", "exec"] {
        for (ready, decision, rule) in [(false, "denied", "block"), (true, "allowed", "send")] {
            fs::write(
                case.0.join("input.json"),
                json!({"flags":{"ready":ready}}).to_string(),
            )
            .unwrap();
            let request = case.invoke(
                "run",
                &["--runtime-input", "input.json", &format!("--{mode}")],
                true,
            );
            let evidence: Value =
                serde_json::from_slice(&fs::read(case.0.join("execution.json")).unwrap()).unwrap();
            assert_eq!(request["metadata"]["policy_hash"], expected);
            assert_eq!(evidence["metadata"]["policy_hash"], expected);
            assert_eq!(
                request["messages"].as_array().unwrap().len(),
                usize::from(ready)
            );
            let events = evidence["provenance"]["events"].as_array().unwrap();
            assert_eq!(events.len(), 1);
            let event = &events[0];
            assert_eq!(event["op"], "message_emit");
            assert_eq!(event["name"], "user#1");
            assert_eq!(event.get("effect_class"), Some(&Value::Null));
            assert_eq!(event["mode"], mode);
            assert_eq!(event["decision"], decision);
            assert_eq!(event["policy_rule_id"], rule);
            assert_eq!(
                evidence["provenance"]["hash_chain"]["head"],
                replay(&evidence, mode)
            );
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
