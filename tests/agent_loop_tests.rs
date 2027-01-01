//! The execution loop, end to end.
//!
//! These exercise what could previously only be simulated: a guard decision on
//! a real `tool_call`, taken before the call is initiated, recorded in a
//! provenance chain that spans every turn of the run.

use std::path::{Path, PathBuf};
use std::process::Command;

const CONTRACT: &str = r#"@context
  budget: 32000

@interface WeatherAPI
  fn get_current(city: string) -> string (effect="read")

@policy
  allow:
    - id: "expose-weather"
      op: "tool_expose"
      name: "WeatherAPI.get_current"
      effect: "read"
    - id: "call-weather"
      op: "tool_call"
      name: "WeatherAPI.get_current"
      effect: "read"

@system
  tools: [$WeatherAPI]
  content: "Use WeatherAPI.get_current when asked about weather."

@user
  content: "What is the weather in Minsk?"
"#;

/// Same contract, but nothing allows the call itself.
const CONTRACT_NO_CALL_RULE: &str = r#"@context
  budget: 32000

@interface WeatherAPI
  fn get_current(city: string) -> string (effect="read")

@policy
  allow:
    - id: "expose-weather"
      op: "tool_expose"
      name: "WeatherAPI.get_current"
      effect: "read"

@system
  tools: [$WeatherAPI]
  content: "Use WeatherAPI.get_current when asked about weather."

@user
  content: "What is the weather in Minsk?"
"#;

const SCRIPT: &str = r#"{
  "turns": [
    { "tool_calls": [ { "id": "c1", "name": "WeatherAPI.get_current", "arguments": { "city": "Minsk" } } ] },
    { "text": "It is raining in Minsk." }
  ],
  "tool_results": { "WeatherAPI.get_current": "Rain, 11C" }
}
"#;

const SCRIPT_TWO_CALLS: &str = r#"{
  "turns": [
    { "tool_calls": [ { "id": "c1", "name": "WeatherAPI.get_current", "arguments": { "city": "Minsk" } } ] },
    { "tool_calls": [ { "id": "c2", "name": "WeatherAPI.get_current", "arguments": { "city": "Vilnius" } } ] },
    { "text": "Both cities are wet." }
  ],
  "tool_results": { "WeatherAPI.get_current": "Rain, 11C" }
}
"#;

struct Case {
    dir: PathBuf,
}

impl Case {
    fn new(name: &str, contract: &str, script: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("facet_agent_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("contract.facet"), contract).expect("write contract");
        std::fs::write(dir.join("script.json"), script).expect("write script");
        Self { dir }
    }

    fn raw_agent(&self, artifact: &str) -> std::process::Output {
        let artifact_path = self.dir.join(artifact);
        Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .arg("agent")
            .arg("--input")
            .arg(self.dir.join("contract.facet"))
            .arg("--script")
            .arg(self.dir.join("script.json"))
            .arg("--artifact")
            .arg(&artifact_path)
            .arg("--exec")
            .output()
            .expect("run agent")
    }

    fn run(&self, artifact: &str) -> (bool, String, serde_json::Value) {
        let artifact_path = self.dir.join(artifact);
        let output = self.raw_agent(artifact);
        let stdout = String::from_utf8(output.stdout).expect("utf-8");
        let artifact = read_artifact(&artifact_path);
        (output.status.success(), stdout, artifact)
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn read_artifact(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("artifact {} must exist: {e}", path.display()));
    serde_json::from_str(&text).expect("artifact is JSON")
}

fn events(artifact: &serde_json::Value) -> Vec<&serde_json::Value> {
    artifact["provenance"]["events"]
        .as_array()
        .expect("events array")
        .iter()
        .collect()
}

fn head(artifact: &serde_json::Value) -> String {
    artifact["provenance"]["hash_chain"]["head"]
        .as_str()
        .expect("chain head")
        .to_string()
}

#[test]
fn allowed_tool_call_is_executed_and_recorded() {
    let case = Case::new("allowed", CONTRACT, SCRIPT);
    let (ok, stdout, artifact) = case.run("execution.json");

    assert!(ok, "an allowed run must succeed: {stdout}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["dispatch_count"],
        1
    );
    assert!(!stdout.contains("It is raining in Minsk."));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["has_final_text"],
        true
    );

    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();

    assert_eq!(calls.len(), 1, "one tool_call event expected");
    assert_eq!(calls[0]["decision"], "allowed");
    assert_eq!(calls[0]["effect_class"], "read");
    assert_eq!(calls[0]["name"], "WeatherAPI.get_current");
    assert!(
        calls[0]["input_hash"]
            .as_str()
            .is_some_and(|h| h.starts_with("sha256:")),
        "§F.3 requires an input hash on every decision"
    );
}

#[test]
fn denied_tool_call_stops_the_run_and_is_still_recorded() {
    let case = Case::new("denied", CONTRACT_NO_CALL_RULE, SCRIPT);
    let (ok, stdout, artifact) = case.run("execution.json");

    assert!(!ok, "a denied run must fail");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["dispatch_count"],
        0
    );
    assert!(
        stdout.contains("policy_denied:WeatherAPI.get_current"),
        "the stop reason belongs in the report: {stdout}"
    );

    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();

    assert_eq!(
        calls.len(),
        1,
        "the denied call is still an event (§18.1.3)"
    );
    assert_eq!(calls[0]["decision"], "denied");
}

#[test]
fn a_recorded_turn_cannot_supply_a_dispatch_permit() {
    let mut script: serde_json::Value = serde_json::from_str(SCRIPT).unwrap();
    let call = &mut script["turns"][0]["tool_calls"][0];
    call["decision"] = serde_json::json!("allowed");
    call["policy_rule_id"] = serde_json::json!("call-weather");
    call["approved"] = serde_json::json!(true);
    call["effect_class"] = serde_json::json!("read");
    let case = Case::new("fake_permit", CONTRACT_NO_CALL_RULE, &script.to_string());
    let (ok, stdout, artifact) = case.run("execution.json");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(!ok);
    assert_eq!(report["dispatch_count"], 0);
    assert_eq!(report["handler_entries"], serde_json::json!([]));
    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["decision"], "denied");
    assert!(calls[0]["policy_rule_id"].is_null());
}

#[test]
fn tool_defaults_cannot_grant_dispatch_without_a_matching_allow() {
    for effect in [
        "payment",
        "write",
        "filesystem",
        "read",
        "external",
        "network",
    ] {
        for default in [r#""allow""#, "true", r#""deny""#, "false"] {
            let contract = CONTRACT_NO_CALL_RULE
                .replace("\"read\"", &format!("\"{effect}\""))
                .replace(
                    "@policy",
                    &format!("@policy\n  defaults: {{ tool_call: {default} }}"),
                );
            let case = Case::new("tool_default", &contract, SCRIPT);
            let (ok, stdout, artifact) = case.run("execution.json");
            let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(
                report["dispatch_count"], 0,
                "{effect} / {default}: {stdout}"
            );
            assert!(!ok);
            assert_eq!(report["stop"], "policy_denied:WeatherAPI.get_current");
            let calls: Vec<_> = events(&artifact)
                .into_iter()
                .filter(|e| e["op"] == "tool_call")
                .collect();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["effect_class"], effect);
            assert_eq!(calls[0]["decision"], "denied");
            assert!(calls[0]["policy_rule_id"].is_null());
        }
    }
}

#[test]
fn scripted_turn_cannot_call_hidden_or_unhandled_tools() {
    let denied = CONTRACT.replace(
        "@policy",
        r#"@policy
  deny: [{ op: "tool_expose", name: "WeatherAPI.get_current" }]"#,
    );
    let gated = CONTRACT.replace("@system", "@system(when=false)");
    let excluded = CONTRACT.replace("tools: [$WeatherAPI]", "tools: []");
    let blocked = CONTRACT.replace(
        "@policy",
        r#"@policy
  deny: [{ op: "message_emit", name: "system#1" }]"#,
    );
    let no_handler = SCRIPT.replace(r#""WeatherAPI.get_current": "Rain, 11C""#, "");
    for (label, contract, script, reason) in [
        ("denied", denied.as_str(), SCRIPT, "unknown_tool_call"),
        ("gated", &gated, SCRIPT, "unknown_tool_call"),
        ("excluded", &excluded, SCRIPT, "unknown_tool_call"),
        ("blocked", &blocked, SCRIPT, "unknown_tool_call"),
        ("unhandled", CONTRACT, &no_handler, "missing_handler"),
    ] {
        let case = Case::new(&format!("hidden_{label}"), contract, script);
        let (ok, stdout, artifact) = case.run("execution.json");
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["dispatch_count"], 0, "{label}: {report}");
        assert!(!ok);
        if reason == "missing_handler" {
            assert_eq!(report["stop"], reason);
            assert!(report["provider_error"].is_null());
        } else {
            assert_eq!(report["stop"], "provider_rejected");
            assert_eq!(report["provider_error"], reason, "{label}");
        }
        let log = events(&artifact);
        assert!(!log.iter().any(|e| e["op"] == "tool_call"));
        if matches!(label, "gated" | "excluded" | "blocked") {
            assert!(!log.iter().any(|e| e["op"] == "tool_expose"));
        }
        if label == "gated" {
            assert!(!log
                .iter()
                .any(|e| e["op"] == "message_emit" && e["name"] == "system#1"));
        }
        if label == "denied" {
            assert!(log
                .iter()
                .any(|e| e["op"] == "tool_expose" && e["decision"] == "denied"));
        }
    }
}

#[test]
fn disabled_system_does_not_steal_the_following_tool_reference() {
    let contract = CONTRACT.replace(
        "@system",
        r#"@vars
  enabled: false
@interface Hidden
  fn read() -> string (effect="read")
@system
  when: $enabled
  tools: [$Hidden]
  content: "Hidden"
@system"#,
    );
    let case = Case::new("system_refs", &contract, SCRIPT);
    let (ok, stdout, artifact) = case.run("execution.json");
    assert!(ok, "{stdout}");
    let log = events(&artifact);
    assert!(!log
        .iter()
        .any(|e| e["name"] == "Hidden.read" || e["name"] == "system#1"));
    assert!(log.iter().any(|e| e["name"] == "system#2"));
    assert!(log
        .iter()
        .any(|e| e["op"] == "tool_expose" && e["name"] == "WeatherAPI.get_current"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["dispatch_count"],
        1
    );
}

#[test]
fn scripted_turn_checks_every_call_before_dispatch() {
    use serde_json::json;

    let mut script: serde_json::Value = serde_json::from_str(SCRIPT).unwrap();
    let first = script["turns"][0]["tool_calls"][0].clone();
    let second = json!({"id":"c2","name":"WeatherAPI.get_current","arguments":{"city":"Vilnius"}});
    for (label, key, value) in [
        ("unknown", "name", json!("SENSITIVE_SENTINEL")),
        ("duplicate", "id", json!("c1")),
        ("missing_id", "id", json!(null)),
        ("blank_id", "id", json!(" ")),
    ] {
        let mut invalid = second.clone();
        invalid[key] = value;
        script["turns"][0]["tool_calls"] = json!([first, invalid]);
        let case = Case::new(&format!("batch_{label}"), CONTRACT, &script.to_string());
        let (ok, stdout, artifact) = case.run("execution.json");
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["dispatch_count"], 0, "{label}: {report}");
        assert!(!ok);
        assert_eq!(report["stop"], "provider_rejected");
        assert!(!events(&artifact).iter().any(|e| e["op"] == "tool_call"));
        assert!(!stdout.contains("SENSITIVE_SENTINEL"));
        assert!(!artifact.to_string().contains("SENSITIVE_SENTINEL"));
    }

    script["turns"][0]["tool_calls"] = json!([first, second]);
    let batch = Case::new("batch_valid", CONTRACT, &script.to_string());
    let (ok, stdout, artifact) = batch.run("execution.json");
    assert!(ok, "{stdout}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["dispatch_count"],
        2
    );
    let sequential = Case::new("batch_sequential", CONTRACT, SCRIPT_TWO_CALLS);
    let (ok, _, reference) = sequential.run("execution.json");
    assert!(ok);
    assert_eq!(events(&artifact), events(&reference));
    assert_eq!(head(&artifact), head(&reference));
}

#[test]
fn preview_preflights_the_whole_turn_and_checks_the_return_before_continuation() {
    use serde_json::{json, Value};
    let contract = format!(
        "@meta\n  facet_version: \"2.2.0-alpha.1\"\n{}",
        CONTRACT.replace(
            "city: string) -> string",
            r#"city: string<pattern="^[A-Z][a-z]+$">) -> int<min=0>"#
        )
    );
    for (id, city, value, ok, count) in [
        ("valid", "Riga", 1, true, 2),
        ("bad_arg", "SENSITIVE", 1, false, 0),
        ("bad_return", "Riga", -1, false, 1),
    ] {
        let mut script: Value = serde_json::from_str(SCRIPT).unwrap();
        script["turns"][0]["tool_calls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"c2","name":"WeatherAPI.get_current","arguments":{"city":city}}));
        script["tool_results"]["WeatherAPI.get_current"] = json!(value);
        let case = Case::new(&format!("alpha_{id}"), &contract, &script.to_string());
        let (success, stdout, artifact) = case.run("execution.json");
        assert_eq!(success, ok, "{id}: {stdout}");
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["dispatch_count"], count, "{id}");
        assert_eq!(artifact["metadata"]["facet_version"], "2.2.0-alpha.1");
        assert_eq!(
            events(&artifact)
                .iter()
                .filter(|ev| ev["op"] == "tool_call")
                .count(),
            count
        );
        if id == "bad_arg" {
            assert_eq!(report["contract_error"]["path"], "/city");
            assert_eq!(report["stop"], "invalid_arguments");
            assert!(!stdout.contains("SENSITIVE"));
        } else if id == "bad_return" {
            assert_eq!(report["stop"], "invalid_result");
        }
    }
}

#[test]
fn typed_turn_rejects_bad_second_arguments_before_the_first_handler() {
    use serde_json::json;
    let contract = CONTRACT.replace(
        "city: string",
        "order: struct { items: list<struct { count: int, active: bool }>, memo: string | null, tags: map<string, int> }"
    );
    let valid =
        json!({"order": {"items": [{"count":2,"active":true}], "memo":null, "tags":{"a":1}}});
    let mut script: serde_json::Value = serde_json::from_str(SCRIPT).unwrap();
    let call = &mut script["turns"][0]["tool_calls"][0];
    call["arguments"] = valid.clone();
    let first = call.clone();
    let case = Case::new("typed_valid", &contract, &script.to_string());
    let (ok, stdout, _) = case.run("execution.json");
    assert!(ok, "{stdout}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["dispatch_count"],
        1
    );

    for (label, path, value) in [
        ("missing", "/order", None),
        ("extra", "/SENSITIVE_SENTINEL", Some(json!(true))),
        ("wrong_type", "/order", Some(json!(false))),
        ("nested_extra", "/order/extra", Some(json!(1))),
        ("nullable_missing", "/order/memo", None),
        ("union", "/order/memo", Some(json!(123))),
        ("integer", "/order/items/0/count", Some(json!(2.5))),
        (
            "unsafe_integer",
            "/order/items/0/count",
            Some(json!(9007199254740992_i64)),
        ),
        (
            "boolean",
            "/order/items/0/active",
            Some(json!("SENSITIVE_SENTINEL")),
        ),
        ("map", "/order/tags/a", Some(json!(false))),
    ] {
        let mut invalid = valid.clone();
        let (parent, key) = path.rsplit_once('/').unwrap();
        let fields = invalid
            .pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap();
        if let Some(value) = value {
            fields.insert(key.into(), value);
        } else {
            fields.remove(key);
        }
        let mut second = first.clone();
        second["id"] = json!("c2");
        second["arguments"] = invalid;
        script["turns"][0]["tool_calls"] = json!([first, second]);
        let case = Case::new(&format!("typed_{label}"), &contract, &script.to_string());
        let (ok, stdout, artifact) = case.run("execution.json");
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["dispatch_count"], 0, "{label}: {report}");
        assert!(!ok);
        assert_eq!(report["stop"], "invalid_arguments");
        // An untrusted key is not a diagnostic label. Point to its container.
        let reported = if matches!(label, "extra" | "nested_extra" | "map") {
            parent
        } else {
            path
        };
        assert_eq!(report["contract_error"]["path"], reported);
        assert_eq!(report["contract_error"]["tool"], "WeatherAPI.get_current");
        assert!(!events(&artifact)
            .iter()
            .any(|event| event["op"] == "tool_call"));
        assert!(!stdout.contains("SENSITIVE_SENTINEL"));
        assert!(!artifact.to_string().contains("SENSITIVE_SENTINEL"));
    }
}

#[test]
fn typed_turn_checks_native_arguments_and_stops_before_guard() {
    use serde_json::json;
    for (provider, source) in [
        ("openai-compat", RECORDED_OPENAI),
        ("anthropic-messages", RECORDED_ANTHROPIC),
    ] {
        let mut recording: serde_json::Value = serde_json::from_str(source).unwrap();
        let invalid = json!({"city":{"SENSITIVE_SENTINEL":1}});
        let response = &mut recording["responses"][0];
        if provider == "openai-compat" {
            response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
                json!(invalid.to_string());
        } else {
            response["content"][0]["input"] = invalid;
        }
        let case = Case::new(
            &format!("typed_{provider}"),
            CONTRACT,
            &recording.to_string(),
        );
        let (ok, report, artifact) = run_provider(&case, provider, "execution.json");
        assert!(!ok);
        assert_eq!(report["dispatch_count"], 0);
        assert_eq!(report["stop"], "invalid_arguments");
        assert_eq!(report["contract_error"]["path"], "/city");
        assert!(!events(&artifact).iter().any(|e| e["op"] == "tool_call"));
        assert!(!report.to_string().contains("SENSITIVE_SENTINEL"));
        assert!(!artifact.to_string().contains("SENSITIVE_SENTINEL"));
    }
}

fn outcome_fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/tool_outcomes.json")).unwrap()
}

#[test]
fn typed_outcomes_match_rfc_0008_without_null_sentinels() {
    use serde_json::{json, Value};
    let fixture = outcome_fixture();
    for (i, row) in fixture["cases"].as_array().unwrap().iter().enumerate() {
        let name = format!("Stock.{}", row["fn"].as_str().unwrap());
        let mut script = json!({"turns":[{"tool_calls":[
            {"id":"SENSITIVE_ID","name":name,"arguments":row["args"]}
        ]},{"text":"continued"}]});
        if let Some(result) = row.get("result") {
            script["tool_results"] = json!({(name.clone()): result});
        } else if row["handler_error"] == true {
            script["tool_errors"] = json!([name]);
        }
        let case = Case::new(
            &format!("typed_outcomes_{i}"),
            fixture["source"].as_str().unwrap(),
            &script.to_string(),
        );
        let (ok, output, artifact) = case.run("execution.json");
        let report: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(report["stop"], row["stop"], "{output}");
        assert_eq!(ok, row["stop"] == "completed");
        assert_eq!(report["turns"], if ok { 2 } else { 1 });
        assert_eq!(report["has_final_text"], ok);
        let entries: Vec<_> = row["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|status| json!({"tool": name, "status":status}))
            .collect();
        assert_eq!(report["dispatch_count"], entries.len());
        assert_eq!(report["handler_entries"], json!(entries));
        assert_eq!(artifact["metadata"]["facet_version"], fixture["edition"]);
        assert_eq!(
            events(&artifact)
                .iter()
                .filter(|e| e["op"] == "tool_call")
                .count(),
            entries.len()
        );
        assert!(artifact.get("handler_entries").is_none());
        assert!(!output.contains("SENSITIVE"));
        let error = &report["contract_error"];
        if let Some(path) = row.get("path") {
            assert_eq!(error["category"], row["stop"]);
            assert_eq!(error["tool"], name);
            assert_eq!(&error["path"], path);
            assert_eq!(error["constraint"], row["constraint"]);
        } else if row["handler_error"] == true {
            assert_eq!(error, &json!({"category":"handler_failed","tool":name}));
        } else {
            assert!(error.is_null());
        }
    }
}

#[test]
fn failed_second_call_stops_without_erasing_previous_entries_or_retrying() {
    use serde_json::{json, Value};
    let fixture = outcome_fixture();
    for (id, stop) in ["invalid_result", "handler_failed"].into_iter().enumerate() {
        let mut script = json!({
            "turns":[{"tool_calls":[
                {"id":"one","name":"Stock.note","arguments":{}},
                {"id":"two","name":"Stock.reserve","arguments":{"units":1}},
                {"id":"three","name":"Stock.note","arguments":{}}
            ]},{"text":"must not continue"}],
            "tool_results":{"Stock.note":{"error":"SENSITIVE"}}
        });
        if id == 0 {
            script["tool_results"]["Stock.reserve"] = json!(-1);
        } else {
            script["tool_errors"] = json!(["Stock.reserve"]);
        }
        let case = Case::new(
            &format!("typed_partial_{id}"),
            fixture["source"].as_str().unwrap(),
            &script.to_string(),
        );
        let (ok, stdout, artifact) = case.run("execution.json");
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert!(!ok);
        assert_eq!(report["turns"], 1);
        assert_eq!(report["stop"], stop);
        assert_eq!(report["dispatch_count"], 2);
        assert_eq!(
            report["handler_entries"],
            json!([
                {"tool":"Stock.note","status":"validated_result"},
                {"tool":"Stock.reserve","status":"unknown"}
            ])
        );
        assert_eq!(
            events(&artifact)
                .iter()
                .filter(|e| e["op"] == "tool_call")
                .count(),
            2
        );
        assert!(!stdout.contains("SENSITIVE"));
        assert_eq!(report["has_final_text"], false);
    }
}

#[test]
fn recorded_errors_cannot_replace_results_or_override_a_denial() {
    use serde_json::{json, Value};
    let script: Value = serde_json::from_str(SCRIPT).unwrap();
    let name = "WeatherAPI.get_current";
    for (i, errors) in [json!([name]), json!([name, name]), json!(["SENSITIVE"])]
        .into_iter()
        .enumerate()
    {
        let mut data = script.clone();
        if i > 0 {
            data["tool_results"] = json!({});
        }
        data["tool_errors"] = errors;
        let case = Case::new(
            &format!("recorded_conflict_{i}"),
            CONTRACT,
            &data.to_string(),
        );
        let out = case.raw_agent("execution.json");
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!case.dir.join("execution.json").exists());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SENSITIVE"));
    }
    let mut data = script;
    data["tool_results"] = json!({});
    data["tool_errors"] = json!([name]);
    let case = Case::new(
        "recorded_denied_error",
        CONTRACT_NO_CALL_RULE,
        &data.to_string(),
    );
    let (ok, output, _) = case.run("execution.json");
    let report: Value = serde_json::from_str(&output).unwrap();
    assert!(!ok);
    assert_eq!(report["stop"], format!("policy_denied:{name}"));
    assert_eq!(report["handler_entries"], json!([]));
    assert_eq!(report["dispatch_count"], 0);
}

#[test]
fn public_contract_errors_are_reproducible_and_redact_untrusted_data() {
    use serde_json::{json, Value};
    for (i, (ty, value, keyword, expected, actual)) in [
        (
            r#"string<pattern="^SENSITIVE_PATTERN$">"#,
            json!("SENSITIVE_DATA"),
            "pattern",
            "string",
            "string",
        ),
        (
            r#"string<enum=["SENSITIVE_ALLOWED"]>"#,
            json!("SENSITIVE_DATA"),
            "enum",
            "string",
            "string",
        ),
        ("int<min=915321> | null", json!(705295), "min", "int", "int"),
        ("int<max=915321>", json!(9705295), "max", "int", "int"),
        (
            "map<string, list<int<min=1>>> | null",
            json!({"zSENSITIVE":["private"],"aSENSITIVE":[0]}),
            "min",
            "int",
            "int",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            "@meta\n  facet_version: \"2.2.0-alpha.2\"\n{}",
            CONTRACT.replace("city: string", &format!("city: {ty}"))
        );
        let mut script: Value = serde_json::from_str(SCRIPT).unwrap();
        script["turns"][0]["tool_calls"][0]["arguments"]["city"] = value;
        script["turns"][0]["tool_calls"][0]["id"] = json!("SENSITIVE_ID");
        let case = Case::new(
            &format!("safe_diagnostic_{i}"),
            &source,
            &script.to_string(),
        );
        let first = case.raw_agent("first.json");
        let replay = case.raw_agent("replay.json");
        assert!(!first.status.success());
        assert_eq!(first.stdout, replay.stdout);
        let report: Value = serde_json::from_slice(&first.stdout).unwrap();
        assert_eq!(report["dispatch_count"], 0);
        assert_eq!(
            report["contract_error"],
            json!({
                "category":"invalid_arguments","tool":"WeatherAPI.get_current","path":"/city",
                "expected":expected,"actual":actual,"constraint":keyword
            })
        );
        let stderr = String::from_utf8_lossy(&first.stderr);
        assert!(
            stderr.contains("/city") && stderr.contains(keyword),
            "{stderr}"
        );
        let first = std::fs::read(case.dir.join("first.json")).unwrap();
        assert_eq!(first, std::fs::read(case.dir.join("replay.json")).unwrap());
        for output in [
            stderr.as_ref(),
            &String::from_utf8_lossy(&replay.stdout),
            &String::from_utf8_lossy(&first),
        ] {
            for secret in ["SENSITIVE", "private", "915321", "705295"] {
                assert!(!output.contains(secret), "{output}");
            }
        }
    }
}

#[test]
fn typed_turn_stops_on_bad_result_without_erasing_the_dispatch() {
    let mut script: serde_json::Value = serde_json::from_str(SCRIPT_TWO_CALLS).unwrap();
    script["tool_results"]["WeatherAPI.get_current"] = serde_json::Value::Null;
    let case = Case::new("typed_result", CONTRACT, &script.to_string());
    let (ok, stdout, artifact) = case.run("execution.json");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["dispatch_count"], 1, "{report}");
    assert!(!ok);
    assert_eq!(report["turns"], 1);
    assert_eq!(report["stop"], "invalid_result");
    assert_eq!(report["contract_error"]["path"], "");
    assert_eq!(report["contract_error"]["actual"], "null");
    assert_eq!(report["contract_error"]["expected"], "string");
    assert_eq!(
        events(&artifact)
            .iter()
            .filter(|e| e["op"] == "tool_call" && e["decision"] == "allowed")
            .count(),
        1
    );
    let nullable = CONTRACT.replace("-> string", "-> string | null");
    let case = Case::new("typed_nullable", &nullable, &script.to_string());
    let (ok, stdout, _) = case.run("execution.json");
    assert!(ok, "{stdout}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["dispatch_count"],
        2
    );
}

#[test]
fn pure_agent_does_not_invoke_a_handler_even_for_a_matching_rule() {
    let case = Case::new("pure_guard", CONTRACT, SCRIPT);
    let artifact_path = case.dir.join("execution.json");
    let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .args(["agent", "--pure", "--input"])
        .arg(case.dir.join("contract.facet"))
        .arg("--script")
        .arg(case.dir.join("script.json"))
        .arg("--artifact")
        .arg(&artifact_path)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["dispatch_count"], 0);
    assert_eq!(report["stop"], "io_prohibited");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("F801"));
    let artifact = read_artifact(&artifact_path);
    let log = events(&artifact);
    let decision = log.last().unwrap();
    assert_eq!(decision["op"], "tool_call");
    assert_eq!(decision["mode"], "pure");
    assert_eq!(decision["decision"], "denied");
}

#[test]
fn second_denial_does_not_undo_the_first_dispatch_in_the_same_turn() {
    let contract = CONTRACT.replace(
        "\n\n@policy\n  allow:",
        r#"
  fn second(city: string) -> string (effect="read")

@policy
  deny:
    - { id: "blocked", op: "tool_call", name: "WeatherAPI.second" }
  allow:
    - { op: "tool_expose", name: "WeatherAPI.second" }
    - { op: "tool_call", name: "WeatherAPI.second" }"#,
    );
    let mut script: serde_json::Value = serde_json::from_str(SCRIPT_TWO_CALLS).unwrap();
    let mut second = script["turns"][1]["tool_calls"][0].clone();
    second["name"] = "WeatherAPI.second".into();
    script["turns"][0]["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(second);
    script["tool_results"]["WeatherAPI.second"] = "never called".into();
    let case = Case::new("denied_second_in_turn", &contract, &script.to_string());
    let (ok, stdout, artifact) = case.run("execution.json");
    assert!(!ok);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["turns"], 1);
    assert_eq!(report["dispatch_count"], 1);
    assert_eq!(report["stop"], "policy_denied:WeatherAPI.second");
    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["name"], "WeatherAPI.get_current");
    assert_eq!(calls[0]["decision"], "allowed");
    assert_eq!(calls[1]["name"], "WeatherAPI.second");
    assert_eq!(calls[1]["decision"], "denied");
    assert_eq!(calls[1]["policy_rule_id"], "blocked");
}

#[test]
fn continuation_rejects_session_id_reuse_before_a_second_dispatch() {
    use serde_json::Value;
    for (provider, recording) in [
        ("openai-compat", RECORDED_OPENAI),
        ("anthropic-messages", RECORDED_ANTHROPIC),
        ("script", SCRIPT_TWO_CALLS),
    ] {
        let mut script: Value = serde_json::from_str(recording).unwrap();
        let key = if provider == "script" {
            "turns"
        } else {
            "responses"
        };
        let turns = script[key].as_array_mut().unwrap();
        turns.insert(1, turns[0].clone());
        let case = Case::new(&format!("reuse_{provider}"), CONTRACT, &script.to_string());
        let (ok, summary, artifact) = if provider == "script" {
            let (ok, report, artifact) = case.run("execution.json");
            (ok, serde_json::from_str(&report).unwrap(), artifact)
        } else {
            run_provider(&case, provider, "execution.json")
        };
        assert_eq!(summary["dispatch_count"], 1, "{provider}: {summary}");
        assert!(!ok);
        assert_eq!(
            events(&artifact)
                .iter()
                .filter(|e| e["op"] == "tool_call")
                .count(),
            1
        );
    }
}

#[test]
fn continuation_keeps_protected_blocks_out_of_public_reports() {
    use serde_json::{json, Value};
    let mut script: Value = serde_json::from_str(RECORDED_ANTHROPIC).unwrap();
    let blocks = script["responses"][0]["content"].as_array_mut().unwrap();
    blocks.insert(
        0,
        json!({"type":"thinking","thinking":"SENSITIVE_SENTINEL","signature":"test-only"}),
    );
    blocks.push(json!({"type":"redacted_thinking","data":"SENSITIVE_SENTINEL"}));
    let case = Case::new("protected_blocks", CONTRACT, &script.to_string());
    let (ok, summary, artifact) = run_provider(&case, "anthropic-messages", "execution.json");
    assert!(ok, "{summary}");
    assert_eq!(summary["dispatch_count"], 1);
    for public in [&summary, &artifact] {
        assert!(!public.to_string().contains("SENSITIVE_SENTINEL"));
    }
}

#[test]
fn every_turn_shares_one_hash_chain() {
    let case = Case::new("multiturn", CONTRACT, SCRIPT_TWO_CALLS);
    let (ok, _stdout, artifact) = case.run("execution.json");
    assert!(ok);

    let all = events(&artifact);
    let calls = all.iter().filter(|e| e["op"] == "tool_call").count();
    assert_eq!(calls, 2, "both turns' calls land in the same artifact");

    // §F.3: seq starts at 1 and increments with no gaps, across turns.
    for (index, event) in all.iter().enumerate() {
        assert_eq!(
            event["seq"].as_u64().expect("seq"),
            index as u64 + 1,
            "sequence numbers must be contiguous across the whole run"
        );
    }
}

#[test]
fn replaying_the_same_script_reproduces_the_chain_head() {
    let case = Case::new("replay", CONTRACT, SCRIPT);
    let (ok_first, _, first) = case.run("first.json");
    let (ok_second, _, second) = case.run("second.json");

    assert!(ok_first && ok_second);
    assert_eq!(
        head(&first),
        head(&second),
        "identical inputs must reproduce the provenance chain byte for byte"
    );
}

#[test]
fn an_undeclared_tool_cannot_be_called() {
    let script = r#"{
  "turns": [
    { "tool_calls": [ { "name": "Payments.charge", "arguments": {} } ] }
  ],
  "tool_results": { "Payments.charge": "ok" }
}
"#;
    let case = Case::new("undeclared", CONTRACT, script);
    let artifact_path = case.dir.join("execution.json");
    let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .arg("agent")
        .arg("--input")
        .arg(case.dir.join("contract.facet"))
        .arg("--script")
        .arg(case.dir.join("script.json"))
        .arg("--artifact")
        .arg(&artifact_path)
        .arg("--exec")
        .output()
        .expect("run agent");

    assert!(
        !output.status.success(),
        "a tool the contract never declared must not execute"
    );
}

/// A recorded OpenAI-format conversation, calling the tool under the mangled
/// name the provider requires.
const RECORDED_OPENAI: &str = r#"{
  "responses": [
    { "choices": [ { "finish_reason": "tool_calls", "message": { "role": "assistant", "content": null,
      "tool_calls": [ { "id": "call_1", "type": "function",
        "function": { "name": "WeatherAPI__get_current", "arguments": "{\"city\":\"Minsk\"}" } } ] } } ] },
    { "choices": [ { "finish_reason": "stop", "message": { "role": "assistant", "content": "It is raining in Minsk." } } ] }
  ],
  "tool_results": { "WeatherAPI.get_current": "Rain, 11C" }
}
"#;

#[test]
fn a_provider_response_is_translated_back_into_canonical_terms() {
    let case = Case::new("adapter", CONTRACT, RECORDED_OPENAI);
    let artifact_path = case.dir.join("execution.json");

    let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .arg("agent")
        .arg("--input")
        .arg(case.dir.join("contract.facet"))
        .arg("--script")
        .arg(case.dir.join("script.json"))
        .arg("--artifact")
        .arg(&artifact_path)
        .args([
            "--provider",
            "openai-compat",
            "--model",
            "gpt-test",
            "--exec",
        ])
        .output()
        .expect("run agent");

    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(
        output.status.success(),
        "adapter run must succeed: {stdout}"
    );
    assert!(!stdout.contains("It is raining in Minsk."));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["has_final_text"],
        true
    );
    assert!(
        stdout.contains("openai-compat.v1"),
        "the payload must record which boundary it was rendered for: {stdout}"
    );

    let artifact = read_artifact(&artifact_path);
    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();

    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]["name"], "WeatherAPI.get_current",
        "the provider called WeatherAPI__get_current; the guard must see the canonical name"
    );
    assert_eq!(calls[0]["decision"], "allowed");
}

const RECORDED_ANTHROPIC: &str = r#"{
  "responses": [
    {"type":"message","role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","id":"toolu_1","name":"WeatherAPI__get_current","input":{"city":"Minsk"}}]},
    {"type":"message","role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"It is raining in Minsk."}]}
  ],
  "tool_results":{"WeatherAPI.get_current":"Rain, 11C"}
}"#;

#[test]
fn documented_provider_matrix_matches_recorded_cli_dispatch() {
    let rows = include_str!("../docs/20-adapters.md")
        .lines()
        .skip_while(|line| *line != "## Adapter compatibility")
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter(|line| line.starts_with("| `"))
        .collect::<Vec<_>>();
    let profiles = [
        ("openai-compat", RECORDED_OPENAI, 1),
        (
            "openai-chat-sse",
            include_str!("../examples/agent/chat-sse.json"),
            2,
        ),
        (
            "openai-responses",
            include_str!("../examples/agent/responses.json"),
            1,
        ),
        ("anthropic-messages", RECORDED_ANTHROPIC, 1),
    ];
    assert_eq!(rows.len(), profiles.len());
    for (provider, script, count) in profiles {
        let id = format!("{provider}.v1");
        let prefix = format!("| `{provider}` | `{id}` |");
        assert!(
            rows.iter().any(|row| row.starts_with(&prefix)),
            "{provider}"
        );
        if provider == "openai-chat-sse" && !cfg!(feature = "streaming") {
            continue; // streaming_profile_is_not_enabled_by_default covers this binary.
        }
        let case = Case::new(&format!("matrix_{provider}"), CONTRACT, script);
        let (ok, summary, artifact) = run_provider(&case, provider, "matrix.json");
        assert!(ok, "{provider}: {summary}");
        assert_eq!(summary["target_provider_id"], id);
        assert_eq!(summary["stop"], "completed");
        assert_eq!(summary["turns"], 2);
        assert_eq!(summary["dispatch_count"], count);
        assert_eq!(
            events(&artifact)
                .iter()
                .filter(|e| e["op"] == "tool_call" && e["decision"] == "allowed")
                .count(),
            count
        );
    }
}

#[test]
fn unknown_profile_does_not_fall_back_to_chat_or_create_evidence() {
    let case = Case::new("unsupported_profile", CONTRACT, RECORDED_OPENAI);
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(&case.dir)
        .args([
            "agent",
            "--input",
            "contract.facet",
            "--script",
            "script.json",
            "--provider",
            "unlisted-profile",
            "--artifact",
            "attempt.json",
            "--exec",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown provider"));
    assert!(out.stdout.is_empty());
    assert!(!case.dir.join("attempt.json").exists());
}

fn run_provider(
    case: &Case,
    provider: &str,
    artifact: &str,
) -> (bool, serde_json::Value, serde_json::Value) {
    let artifact_path = case.dir.join(artifact);
    let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .arg("agent")
        .arg("--input")
        .arg(case.dir.join("contract.facet"))
        .arg("--script")
        .arg(case.dir.join("script.json"))
        .arg("--artifact")
        .arg(&artifact_path)
        .args(["--provider", provider, "--model", "fixture-model", "--exec"])
        .output()
        .expect("run provider replay");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("SENSITIVE_SENTINEL"));
    let summary = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "expected summary: {e}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (
        output.status.success(),
        summary,
        read_artifact(&artifact_path),
    )
}

mod responses {
    use super::*;
    use serde_json::{json, Value};

    fn sample() -> Value {
        serde_json::from_str(include_str!("../examples/agent/responses.json")).unwrap()
    }

    fn run(label: &str, contract: &str, script: &Value) -> (bool, Value, usize) {
        let case = Case::new(&format!("responses_{label}"), contract, &script.to_string());
        let (ok, summary, artifact) = run_provider(&case, "openai-responses", "execution.json");
        for value in [&summary, &artifact] {
            assert!(!value.to_string().contains("SENSITIVE_SENTINEL"));
        }
        let guards = events(&artifact)
            .iter()
            .filter(|e| e["op"] == "tool_call")
            .count();
        (ok, summary, guards)
    }

    #[test]
    fn native_responses_replay_uses_guard_and_never_exports_reasoning() {
        let mut script = sample();
        script["responses"][0]["output"][0]["encrypted_content"] = json!("SENSITIVE_SENTINEL");
        script["responses"][0]["output"][0]["summary"] =
            json!([{"type":"summary_text","text":"SENSITIVE_SENTINEL"}]);
        let (ok, summary, guards) = run("allowed", CONTRACT, &script);
        assert!(ok, "{summary}");
        assert_eq!(summary["target_provider_id"], "openai-responses.v1");
        assert_eq!(summary["turns"], 2);
        assert_eq!(summary["dispatch_count"], 1);
        assert_eq!(guards, 1);
        assert_eq!(summary["stop"], "completed");
        let (ok, summary, guards) = run("denied", CONTRACT_NO_CALL_RULE, &script);
        assert!(!ok);
        assert_eq!(guards, 1);
        assert_eq!(summary["dispatch_count"], 0);
        assert_eq!(summary["stop"], "policy_denied:WeatherAPI.get_current");
    }

    #[test]
    fn later_failure_keeps_prior_decisions_without_replaying_a_handler() {
        for (status, kind) in [
            ("incomplete", "incomplete"),
            ("cancelled", "cancelled"),
            ("failed", "provider_failed"),
            ("schema_enforcement_failed", "schema_failed"),
        ] {
            let mut script = sample();
            script["responses"][1]["status"] = json!(status);
            let (ok, summary, guards) = run(&format!("later_{status}"), CONTRACT, &script);
            assert!(!ok);
            assert_eq!(summary["provider_failure"]["kind"], kind);
            assert_eq!(summary["dispatch_count"], 1);
            assert_eq!(summary["turns"], 2);
            assert_eq!(guards, 1);
        }
    }

    #[test]
    fn nonterminal_or_invalid_responses_never_authorize_a_plausible_call() {
        for (key, value) in [
            ("status", json!("incomplete")),
            ("status", json!("failed")),
            ("status", json!("queued")),
            ("status", json!("cancelled")),
            ("status", Value::Null),
            ("incomplete_details", json!({"reason":"max_output_tokens"})),
            ("error", json!({"message":"SENSITIVE_SENTINEL"})),
            ("object", json!("chat.completion")),
            ("model", json!("another")),
            ("choices", json!([])),
            ("previous_response_id", json!("resp_other")),
            ("output", json!([])),
            (
                "output",
                json!([{"type":"reasoning","id":"r","summary":[],"encrypted_content":"opaque"}]),
            ),
        ] {
            let mut script = sample();
            script["responses"][0][key] = value;
            reject(&format!("envelope_{key}"), &script, "provider_rejected");
        }
        let mut script = sample();
        script["responses"][0]["output"][0]["encrypted_content"] = Value::Null;
        reject("missing_protection", &script, "provider_rejected");
    }

    fn reject(label: &str, script: &Value, stop: &str) {
        let (ok, summary, guards) = run(label, CONTRACT, script);
        assert!(!ok, "{label}");
        assert_eq!(summary["stop"], stop, "{label}: {summary}");
        assert_eq!(guards, 0, "{label}");
        assert_eq!(summary["dispatch_count"], 0, "{label}");
        assert_eq!(summary["handler_entries"], json!([]), "{label}");
    }

    #[test]
    fn invalid_last_output_even_after_a_valid_call_rejects_the_entire_turn() {
        for (key, value) in [
            ("type", json!("web_search_call")),
            ("call_id", json!("call_minsk")),
            ("call_id", json!(" ")),
            ("id", json!("rs_weather")),
            ("status", json!("in_progress")),
            ("name", json!("Other__get")),
            ("arguments", json!("[]")),
            ("arguments", json!("{")),
            ("arguments", json!({"city":"Oslo"})),
            ("arguments", json!("{\"city\":1,\"city\":2}")),
            ("unexpected", json!(true)),
            ("arguments", json!("{\"city\":1}")),
        ] {
            let mut script = sample();
            let items = script["responses"][0]["output"].as_array_mut().unwrap();
            let mut later = items[1].clone();
            later["id"] = json!("fc_other");
            later["call_id"] = json!("call_other");
            let stop = if value == "{\"city\":1}" {
                "invalid_arguments"
            } else {
                "provider_rejected"
            };
            later[key] = value;
            items.push(later);
            reject(&format!("item_{key}"), &script, stop);
        }
        let mut script = sample();
        let mut refusal = script["responses"][1]["output"][0].clone();
        refusal["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"refusal","refusal":"SENSITIVE_SENTINEL"}));
        script["responses"][0]["output"]
            .as_array_mut()
            .unwrap()
            .push(refusal);
        reject("late_refusal", &script, "provider_rejected");
    }
}

#[cfg(feature = "streaming")]
mod streaming {
    use super::*;
    use serde_json::{json, Value};

    const SAMPLE: &str = include_str!("../examples/agent/chat-sse.json");
    const PROVIDER: &str = "openai-chat-sse";

    fn run(id: &str, contract: &str, recording: &Value) -> (bool, Value, usize) {
        let case = Case::new(&format!("chat_sse_{id}"), contract, &recording.to_string());
        let (ok, summary, artifact) = run_provider(&case, PROVIDER, "execution.json");
        let guards = events(&artifact)
            .iter()
            .filter(|e| e["op"] == "tool_call")
            .count();
        assert!(!summary.to_string().contains("SENSITIVE_SENTINEL"));
        (ok, summary, guards)
    }

    #[test]
    fn stream_calls_go_through_policy_and_validated_history_once() {
        let mut script: Value = serde_json::from_str(SAMPLE).unwrap();
        let (ok, summary, count) = run("allow", CONTRACT, &script);
        assert!(ok, "{summary}");
        assert_eq!(summary["dispatch_count"], 2);
        assert_eq!(summary["target_provider_id"], "openai-chat-sse.v1");
        assert_eq!(summary["turns"], 2);
        assert_eq!(summary["stop"], "completed");
        assert_eq!(count, 2);
        let (ok, summary, count) = run("deny", CONTRACT_NO_CALL_RULE, &script);
        assert!(!ok);
        assert_eq!(count, 1);
        assert_eq!(summary["dispatch_count"], 0);
        assert_eq!(summary["stop"], "policy_denied:WeatherAPI.get_current");
        script["responses"][1] = script["responses"][0].clone();
        let (ok, summary, count) = run("retry", CONTRACT, &script);
        assert!(!ok);
        assert_eq!(summary["stop"], "provider_rejected");
        assert_eq!(summary["dispatch_count"], 2);
        assert_eq!(count, 2);
    }

    fn change(row: &mut Value, edit: impl FnOnce(&mut Value)) {
        let mut chunk: Value =
            serde_json::from_str(row["sse"].as_str().unwrap().strip_prefix("data: ").unwrap())
                .unwrap();
        edit(&mut chunk);
        row["sse"] = format!("data: {chunk}\n\n").into();
    }

    #[test]
    fn incomplete_mixed_or_ambiguous_stream_has_no_tool_event_or_entry() {
        for id in [
            "no_done",
            "early_done",
            "cut",
            "gap",
            "duplicate",
            "swapped",
            "stale",
            "fragment",
            "error",
            "cancel",
            "refuse",
            "second_choice",
            "bad_index",
            "wrong_model",
            "repeated_id",
            "replayed_delta",
            "unknown",
            "bad_json",
            "bad_schema",
            "trailing",
            "wrong_stop",
            "length",
            "raw",
        ] {
            let mut script: Value = serde_json::from_str(SAMPLE).unwrap();
            let turn = &mut script["responses"][0];
            match id {
                "no_done" => {
                    turn.as_array_mut().unwrap().pop();
                }
                "early_done" => {
                    turn[4] = json!({"seq":5,"sse":"data: [DONE]\n\n"});
                    turn.as_array_mut().unwrap().pop();
                }
                "cut" => turn[5]["sse"] = json!("data: [DONE]\n"),
                "gap" => {
                    turn.as_array_mut().unwrap().remove(2);
                }
                "duplicate" => {
                    let copy = turn[2].clone();
                    turn.as_array_mut().unwrap().insert(3, copy);
                }
                "swapped" => turn.as_array_mut().unwrap().swap(2, 3),
                "stale" => change(&mut turn[3], |c| c["id"] = json!("new-attempt")),
                "fragment" => change(&mut turn[2], |c| {
                    c["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] =
                        json!("\"Vilnius\"")
                }),
                "error" => change(&mut turn[4], |c| c["error"] = json!("SENSITIVE_SENTINEL")),
                "cancel" => change(&mut turn[4], |c| c["status"] = json!("cancelled")),
                "refuse" => change(&mut turn[4], |c| {
                    c["choices"][0]["delta"]["refusal"] = json!("no")
                }),
                "second_choice" => change(&mut turn[0], |c| {
                    c["choices"].as_array_mut().unwrap().push(json!({}))
                }),
                "bad_index" => change(&mut turn[1], |c| {
                    c["choices"][0]["delta"]["tool_calls"][0]["index"] = json!(2)
                }),
                "wrong_model" => change(&mut turn[1], |c| c["model"] = json!("other")),
                "repeated_id" => change(&mut turn[1], |c| {
                    c["choices"][0]["delta"]["tool_calls"][1]["id"] = json!("c1")
                }),
                "replayed_delta" => change(&mut turn[2], |c| {
                    c["choices"][0]["delta"]["tool_calls"][0]["id"] = json!("c2")
                }),
                "unknown" => change(&mut turn[1], |c| {
                    c["choices"][0]["delta"]["tool_calls"][1]["function"]["name"] =
                        json!("SENSITIVE_SENTINEL")
                }),
                "bad_json" => change(&mut turn[2], |c| {
                    c["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] =
                        json!("1,\"city\":\"Vilnius\"}")
                }),
                "bad_schema" => change(&mut turn[2], |c| {
                    c["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] = json!("1}")
                }),
                "trailing" => turn
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"seq":7,"sse":"data: [DONE]\n\n"})),
                "wrong_stop" => change(&mut turn[4], |c| {
                    c["choices"][0]["finish_reason"] = json!("stop")
                }),
                "length" => change(&mut turn[4], |c| {
                    c["choices"][0]["finish_reason"] = json!("length")
                }),
                _ => {
                    *turn = serde_json::from_str::<Value>(RECORDED_OPENAI).unwrap()["responses"][0]
                        .clone()
                }
            }
            let (ok, summary, count) = run(id, CONTRACT, &script);
            assert!(!ok, "{id}");
            assert_eq!(
                summary["stop"],
                if id == "bad_schema" {
                    "invalid_arguments"
                } else {
                    "provider_rejected"
                },
                "{id}"
            );
            assert_eq!(count, 0, "{id}");
            assert_eq!(summary["dispatch_count"], 0, "{id}");
            assert_eq!(summary["handler_entries"], json!([]), "{id}");
        }
    }
}

#[cfg(not(feature = "streaming"))]
#[test]
fn streaming_profile_is_not_enabled_by_default() {
    let case = Case::new("chat_sse_disabled", CONTRACT, RECORDED_OPENAI);
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .arg("agent")
        .arg("--input")
        .arg(case.dir.join("contract.facet"))
        .arg("--script")
        .arg(case.dir.join("script.json"))
        .args([
            "--provider",
            "openai-chat-sse",
            "--model",
            "fixture-model",
            "--exec",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("requires the streaming feature"));
    assert!(out.stdout.is_empty());
}

#[test]
fn anthropic_recording_is_guarded_using_canonical_identity() {
    let case = Case::new("anthropic_allow", CONTRACT, RECORDED_ANTHROPIC);
    let (ok, summary, artifact) = run_provider(&case, "anthropic-messages", "execution.json");
    assert!(ok, "{summary}");
    assert_eq!(summary["stop"], "completed");
    assert_eq!(summary["dispatch_count"], 1);
    assert_eq!(summary["target_provider_id"], "anthropic-messages.v1");
    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["name"], "WeatherAPI.get_current");
    assert_eq!(calls[0]["decision"], "allowed");
    let denied = Case::new("anthropic_deny", CONTRACT_NO_CALL_RULE, RECORDED_ANTHROPIC);
    let (ok, summary, artifact) = run_provider(&denied, "anthropic-messages", "execution.json");
    assert!(!ok);
    assert_eq!(summary["stop"], "policy_denied:WeatherAPI.get_current");
    assert_eq!(summary["dispatch_count"], 0);
    let calls: Vec<_> = events(&artifact)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["decision"], "denied");
}

#[test]
fn failed_provider_turns_do_not_reach_guard_or_handler() {
    for (name, provider, original, path, reason) in [
        (
            "anthropic_schema_failure",
            "anthropic-messages",
            RECORDED_ANTHROPIC,
            "/responses/0/stop_reason",
            "schema_enforcement_failed",
        ),
        (
            "openai_truncated",
            "openai-compat",
            RECORDED_OPENAI,
            "/responses/0/choices/0/finish_reason",
            "length",
        ),
    ] {
        let mut recording: serde_json::Value = serde_json::from_str(original).unwrap();
        *recording.pointer_mut(path).unwrap() = serde_json::json!(reason);
        // Leave the valid-looking first tool block intact.
        let case = Case::new(name, CONTRACT, &recording.to_string());
        let (ok, summary, artifact) = run_provider(&case, provider, "execution.json");
        assert!(!ok);
        assert_eq!(summary["stop"], "provider_rejected");
        assert_eq!(summary["dispatch_count"], 0);
        assert!(summary["provider_error"].as_str().unwrap().contains(reason));
        assert_eq!(summary["provider_failure"]["stage"], "response");
        assert_eq!(
            summary["provider_failure"]["kind"],
            if reason == "length" {
                "incomplete"
            } else {
                "schema_failed"
            }
        );
        assert_eq!(summary["turns"], 1);
        assert_eq!(summary["has_final_text"], false);
        assert_eq!(
            events(&artifact)
                .into_iter()
                .filter(|e| e["op"] == "tool_call")
                .count(),
            0
        );
    }
}

#[test]
fn incomplete_response_with_a_valid_payment_proposal_never_dispatches() {
    use serde_json::json;

    let contract = r#"@interface Payments
  fn submit(amount_minor: int) -> string (effect="payment")
@policy
  allow:
    - { op: "tool_expose", name: "Payments.submit", effect: "payment" }
    - { op: "tool_call", name: "Payments.submit", effect: "payment" }
@system
  tools: [$Payments]
  content: "Synthetic recording only."
@user
  content: "Process the test order."
"#;
    for (provider, original) in [
        ("openai-compat", RECORDED_OPENAI),
        ("anthropic-messages", RECORDED_ANTHROPIC),
    ] {
        let mut script: serde_json::Value = serde_json::from_str(original).unwrap();
        script["tool_results"] = json!({"Payments.submit": "mock receipt"});
        let raw = &mut script["responses"][0];
        let args = json!({"amount_minor":12000});
        let status = if provider == "openai-compat" {
            raw["choices"][0]["message"]["tool_calls"][0]["function"] =
                json!({"name":"Payments__submit", "arguments":args.to_string()});
            "/choices/0/finish_reason"
        } else {
            raw["content"][0]["name"] = json!("Payments__submit");
            raw["content"][0]["input"] = args;
            "/stop_reason"
        };
        let case = Case::new(
            &format!("payment_{provider}"),
            contract,
            &script.to_string(),
        );
        let (ok, summary, _) = run_provider(&case, provider, "success.json");
        assert!(ok, "{summary}");
        assert_eq!(summary["dispatch_count"], 1);

        for reason in [
            "length",
            "max_tokens",
            "schema_enforcement_failed",
            "incomplete",
        ] {
            let mut failed = script.clone();
            if reason == "incomplete" {
                // An otherwise plausible terminal choice must not override a failed envelope.
                failed["responses"][0]["status"] = json!("incomplete");
            } else {
                *failed["responses"][0].pointer_mut(status).unwrap() = json!(reason);
            }
            std::fs::write(case.dir.join("script.json"), failed.to_string()).unwrap();
            let (ok, summary, artifact) = run_provider(&case, provider, &format!("{reason}.json"));
            assert!(!ok, "{provider}: {reason}");
            assert_eq!(summary["stop"], "provider_rejected");
            assert_eq!(summary["dispatch_count"], 0);
            assert!(!events(&artifact)
                .iter()
                .any(|event| event["op"] == "tool_call"));
        }
    }
}

#[test]
fn invalid_provider_turn_matrix_has_zero_dispatches() {
    use serde_json::{json, Value};

    for (provider, original, call_path) in [
        (
            "openai-compat",
            RECORDED_OPENAI,
            "/choices/0/message/tool_calls",
        ),
        ("anthropic-messages", RECORDED_ANTHROPIC, "/content"),
    ] {
        let base: Value = serde_json::from_str(original).unwrap();
        let raw = &base["responses"][0];
        let openai = provider == "openai-compat";
        let mut cases = Vec::new();
        for status in [
            Value::Null,
            json!("failed"),
            json!("cancelled"),
            json!("SENSITIVE_SENTINEL"),
        ] {
            let mut invalid = raw.clone();
            invalid["status"] = status;
            cases.push(invalid);
        }
        let mut partial = raw.clone();
        partial["status"] = json!("completed");
        partial["incomplete_details"] = json!({"reason":"SENSITIVE_SENTINEL"});
        cases.push(partial);
        let mut duplicate = raw.clone();
        let calls = duplicate
            .pointer_mut(call_path)
            .unwrap()
            .as_array_mut()
            .unwrap();
        calls.push(calls[0].clone());
        cases.push(duplicate);
        for id in [None, Some(json!("")), Some(json!("  "))] {
            let mut invalid = raw.clone();
            let call = invalid.pointer_mut(call_path).unwrap()[0]
                .as_object_mut()
                .unwrap();
            call.remove("id");
            if let Some(id) = id {
                call.insert("id".into(), id);
            }
            cases.push(invalid);
        }
        let mut unknown = raw.clone();
        let call = &mut unknown.pointer_mut(call_path).unwrap()[0];
        let function = if openai { &mut call["function"] } else { call };
        function["name"] = json!("SENSITIVE_SENTINEL");
        cases.push(unknown);

        let (status_path, role_path) = if openai {
            let choice = &raw["choices"][0];
            cases.push(json!({"choices": [choice, choice]}));
            let mut refused = raw.clone();
            refused["choices"][0]["message"]["refusal"] = json!("SENSITIVE_SENTINEL");
            cases.push(refused);
            let mut errored = raw.clone();
            errored["choices"][0]["error"] = json!({"message": "SENSITIVE_SENTINEL"});
            cases.push(errored);
            cases.push(json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":null}}]}));
            ("/choices/0/finish_reason", "/choices/0/message/role")
        } else {
            cases.push(json!({"type":"message","role":"assistant","stop_reason":"end_turn","content":null}));
            ("/stop_reason", "/role")
        };
        let mut wrong_role = raw.clone();
        *wrong_role.pointer_mut(role_path).unwrap() = json!("user");
        cases.push(wrong_role);
        for reason in [
            "max_tokens",
            "length",
            "model_context_window_exceeded",
            "content_filter",
            "refusal",
            "schema_enforcement_failed",
            "SENSITIVE_SENTINEL",
            "stop",
            "end_turn",
        ] {
            let mut rejected = raw.clone();
            *rejected.pointer_mut(status_path).unwrap() = json!(reason);
            cases.push(rejected);
        }
        let mut missing = raw.clone();
        if openai {
            missing["choices"][0]
                .as_object_mut()
                .unwrap()
                .remove("finish_reason");
        } else {
            missing.as_object_mut().unwrap().remove("stop_reason");
        }
        cases.push(missing);
        for (i, response) in cases.into_iter().enumerate() {
            let mut recording = base.clone();
            recording["responses"][0] = response;
            let name = format!("invalid_{provider}_{i}");
            let case = Case::new(&name, CONTRACT, &recording.to_string());
            let (ok, summary, artifact) = run_provider(&case, provider, "execution.json");
            assert!(!ok, "{name}");
            assert_eq!(summary["stop"], "provider_rejected", "{name}");
            assert_eq!(summary["turns"], 1, "{name}");
            assert_eq!(summary["dispatch_count"], 0, "{name}");
            assert!(!summary.to_string().contains("SENSITIVE_SENTINEL"));
            assert!(!artifact.to_string().contains("SENSITIVE_SENTINEL"));
            assert!(!events(&artifact).iter().any(|e| e["op"] == "tool_call"));
        }
    }
}

#[test]
fn exhausted_recording_preserves_the_exact_guard_history() {
    for (name, provider, original, field) in [
        (
            "exhausted_openai",
            Some("openai-compat"),
            RECORDED_OPENAI,
            "responses",
        ),
        (
            "exhausted_anthropic",
            Some("anthropic-messages"),
            RECORDED_ANTHROPIC,
            "responses",
        ),
        ("exhausted_script", None, SCRIPT, "turns"),
    ] {
        let case = Case::new(name, CONTRACT, original);
        let run = |file: &str| match provider {
            Some(id) => run_provider(&case, id, file),
            None => {
                let (ok, stdout, artifact) = case.run(file);
                (ok, serde_json::from_str(&stdout).unwrap(), artifact)
            }
        };
        let (completed, _, expected) = run("complete.json");
        assert!(completed);
        let mut script: serde_json::Value = serde_json::from_str(original).unwrap();
        script[field].as_array_mut().unwrap().truncate(1);
        std::fs::write(case.dir.join("script.json"), script.to_string()).unwrap();
        let (ok, summary, artifact) = run("incomplete.json");
        assert!(!ok);
        assert_eq!(summary["stop"], "recording_exhausted");
        assert_eq!(summary["dispatch_count"], 1);
        assert_eq!(summary["turns"], 2);
        assert_eq!(summary["has_final_text"], false);
        assert!(summary.get("hash_chain_head").is_none());
        assert_eq!(artifact, expected);
        assert_eq!(
            events(&artifact)
                .iter()
                .filter(|e| e["op"] == "tool_call")
                .count(),
            1
        );
    }
}

#[test]
fn provider_error_envelope_never_authorizes_embedded_calls() {
    for (name, provider, original) in [
        ("openai_error", "openai-compat", RECORDED_OPENAI),
        ("anthropic_error", "anthropic-messages", RECORDED_ANTHROPIC),
    ] {
        let mut script: serde_json::Value = serde_json::from_str(original).unwrap();
        script["responses"][0]["error"] = serde_json::json!({"message":"SENSITIVE_SENTINEL"});
        let case = Case::new(name, CONTRACT, &script.to_string());
        let (ok, summary, artifact) = run_provider(&case, provider, "execution.json");
        assert!(!ok);
        assert_eq!(summary["stop"], "provider_rejected");
        assert_eq!(summary["turns"], 1);
        assert_eq!(summary["dispatch_count"], 0);
        assert!(!summary.to_string().contains("SENSITIVE_SENTINEL"));
        assert!(!artifact.to_string().contains("SENSITIVE_SENTINEL"));
        assert!(!events(&artifact).iter().any(|e| e["op"] == "tool_call"));
    }
}

#[test]
fn recorded_batch_replay_preserves_call_order_and_evidence() {
    use serde_json::{json, Value};
    for (provider, recording, path) in [
        (
            "openai-compat",
            RECORDED_OPENAI,
            "/responses/0/choices/0/message/tool_calls",
        ),
        (
            "anthropic-messages",
            RECORDED_ANTHROPIC,
            "/responses/0/content",
        ),
    ] {
        let mut script: Value = serde_json::from_str(recording).unwrap();
        let calls = script.pointer_mut(path).unwrap().as_array_mut().unwrap();
        let mut second = calls[0].clone();
        second["id"] = "second".into();
        let args = json!({"city":"Vilnius"});
        if provider == "openai-compat" {
            second["function"]["arguments"] = args.to_string().into();
        } else {
            second["input"] = args;
        }
        calls.push(second);
        let case = Case::new(
            &format!("replay_batch_{provider}"),
            CONTRACT,
            &script.to_string(),
        );
        let run = |file| {
            let (ok, report, artifact) = run_provider(&case, provider, file);
            assert!(ok, "{provider}: {report}");
            assert_eq!(report["dispatch_count"], 2);
            let hashes: Vec<_> = events(&artifact)
                .into_iter()
                .filter(|e| e["op"] == "tool_call")
                .map(|e| {
                    assert_eq!(e["decision"], "allowed");
                    e["input_hash"].as_str().unwrap().to_owned()
                })
                .collect();
            assert_eq!(hashes.len(), 2);
            assert_ne!(hashes[0], hashes[1]);
            (artifact, hashes)
        };
        let (original, mut hashes) = run("first.json");
        let (replayed, _) = run("replay.json");
        assert_eq!(original, replayed);
        script
            .pointer_mut(path)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .reverse();
        std::fs::write(case.dir.join("script.json"), script.to_string()).unwrap();
        let (reversed, reversed_hashes) = run("reverse.json");
        hashes.reverse();
        assert_eq!(hashes, reversed_hashes);
        assert_ne!(head(&original), head(&reversed));
    }
}

#[test]
fn rfc_0002_vectors_reach_only_valid_recorded_handlers() {
    use serde_json::{json, Value};
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/typed_operations.json")).unwrap();
    let contract = format!(
        "{}{}",
        fixture["source"].as_str().unwrap(),
        r#"@system
  tools: [$Inventory]
  content: "Recorded inventory check."
@policy
  allow:
    - { op: "tool_expose", name: "Inventory.reserve", effect: "write" }
    - { op: "tool_call", name: "Inventory.reserve", effect: "write" }
"#
    );
    for (part, field) in [("args", "raw"), ("results", "value")] {
        for row in fixture[part].as_array().unwrap() {
            let label = row["id"].as_str().unwrap();
            let raw = row.get("raw").unwrap_or(&fixture["args"][0]["raw"]);
            let result = row.get("value").unwrap_or(&fixture["results"][0]["value"]);
            let mut script: Value = serde_json::from_str(RECORDED_OPENAI).unwrap();
            let function =
                &mut script["responses"][0]["choices"][0]["message"]["tool_calls"][0]["function"];
            function["name"] = json!("Inventory__reserve");
            function["arguments"] = raw.clone();
            script["tool_results"] = json!({"Inventory.reserve":result});
            let case = Case::new(
                &format!("contract_{field}_{label}"),
                &contract,
                &script.to_string(),
            );
            let (ok, summary, artifact) = run_provider(&case, "openai-compat", "execution.json");
            let expected = row["expect"].as_str().unwrap();
            let (stop, calls) = match expected {
                "accept" => ("completed", 1),
                "invalid_result" => ("invalid_result", 1),
                "invalid_json" => ("provider_rejected", 0),
                "invalid_arguments" if label == "not-an-object" => ("provider_rejected", 0),
                "invalid_arguments" => ("invalid_arguments", 0),
                _ => panic!("unknown expected outcome"),
            };
            assert_eq!(ok, expected == "accept", "{label}: {summary}");
            assert_eq!(summary["stop"], stop, "{label}: {summary}");
            assert_eq!(summary["dispatch_count"], calls, "{label}");
            assert_eq!(
                events(&artifact)
                    .iter()
                    .filter(|e| e["op"] == "tool_call")
                    .count(),
                calls,
                "{label}"
            );
            if stop == "provider_rejected" {
                assert_eq!(summary["provider_error"], "malformed_response", "{label}");
            }
            if !ok {
                assert_eq!(summary["turns"], 1);
                assert_eq!(summary["has_final_text"], false);
            }
        }
    }
}

#[test]
fn malformed_continuation_preserves_the_first_call_only() {
    use serde_json::{json, Value};
    let mut script: Value = serde_json::from_str(RECORDED_OPENAI).unwrap();
    let mut second = script["responses"][0].clone();
    let call = &mut second["choices"][0]["message"]["tool_calls"][0];
    call["id"] = json!("second");
    call["function"]["arguments"] = json!(r#"{"city":"Minsk","city":"Brest"}"#);
    script["responses"][1] = second;
    let case = Case::new("duplicate_continuation", CONTRACT, &script.to_string());
    let (ok, summary, artifact) = run_provider(&case, "openai-compat", "execution.json");
    assert!(!ok);
    assert_eq!(summary["turns"], 2);
    assert_eq!(summary["dispatch_count"], 1);
    assert_eq!(summary["stop"], "provider_rejected");
    assert_eq!(
        events(&artifact)
            .iter()
            .filter(|e| e["op"] == "tool_call")
            .count(),
        1
    );
}

#[test]
fn duplicate_decoded_argument_in_second_provider_call_never_dispatches() {
    use serde_json::{json, Value};
    let mut script: Value = serde_json::from_str(RECORDED_OPENAI).unwrap();
    let calls = script["responses"][0]["choices"][0]["message"]["tool_calls"]
        .as_array_mut()
        .unwrap();
    let mut bad = calls[0].clone();
    bad["id"] = json!("second");
    bad["function"]["arguments"] = json!(r#"{"city":"SENSITIVE_SENTINEL","\u0063ity":"Minsk"}"#);
    calls.push(bad);
    let case = Case::new("duplicate_nested", CONTRACT, &script.to_string());
    let (ok, summary, artifact) = run_provider(&case, "openai-compat", "execution.json");
    assert_eq!(summary["dispatch_count"], 0, "{summary}");
    assert!(!ok);
    assert_eq!(summary["provider_error"], "malformed_response");
    assert!(!events(&artifact).iter().any(|e| e["op"] == "tool_call"));
    assert!(!artifact.to_string().contains("SENSITIVE_SENTINEL"));
}

#[test]
fn invalid_raw_recordings_fail_before_compilation_or_dispatch() {
    for (label, raw, provider) in [
        (
            "script",
            SCRIPT.replace(
                r#""city": "Minsk""#,
                r#""city":"SENSITIVE_SENTINEL","city":"Minsk""#,
            ),
            None,
        ),
        (
            "anthropic",
            RECORDED_ANTHROPIC.replace(
                r#""city":"Minsk""#,
                r#""city":"SENSITIVE_SENTINEL","\u0063ity":"Minsk""#,
            ),
            Some("anthropic-messages"),
        ),
        (
            "result",
            SCRIPT.replace(
                r#""Rain, 11C""#,
                r#""SENSITIVE_SENTINEL","WeatherAPI.get_current":"ok""#,
            ),
            None,
        ),
        ("outer", format!(r#"{{"turns":[],{}"#, &SCRIPT[1..]), None),
        (
            "oversized",
            format!("{SCRIPT}{}", " ".repeat(fct_adapter::MAX_JSON_BYTES)),
            None,
        ),
        (
            "too_many",
            format!(
                r#"{{"meta":[{}],{}"#,
                vec!["0"; 4097].join(","),
                &SCRIPT[1..]
            ),
            None,
        ),
        (
            "too_deep",
            format!(
                r#"{{"meta":{}0{},{}"#,
                "[".repeat(32),
                "]".repeat(32),
                &SCRIPT[1..]
            ),
            None,
        ),
        (
            "missing",
            SCRIPT.replace(r#", "arguments": { "city": "Minsk" }"#, ""),
            None,
        ),
        (
            "array",
            SCRIPT.replace(r#"{ "city": "Minsk" }"#, "[]"),
            None,
        ),
    ] {
        let case = Case::new(&format!("raw_{label}"), CONTRACT, &raw);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_facet-fct"));
        cmd.current_dir(&case.dir).args([
            "agent",
            "--input",
            "contract.facet",
            "--script",
            "script.json",
            "--exec",
        ]);
        if let Some(name) = provider {
            cmd.args(["--provider", name, "--model", "test"]);
        }
        let result = cmd.output().unwrap();
        assert!(!result.status.success(), "{label}");
        assert!(result.stdout.is_empty(), "{label}");
        assert!(!case.dir.join("execution.json").exists(), "{label}");
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(err.contains("turn script"), "{label}: {err}");
        assert!(!err.contains("SENSITIVE_SENTINEL"));
    }
}

#[test]
fn duplicate_policy_inputs_fail_before_render() {
    let case = Case::new(
        "duplicate_runtime",
        r#"@vars
  approved: @input(type="bool")
@user(when=$approved)
  content: "not authorized"
"#,
        r#"{"approved":false,"\u0061pproved":true}"#,
    );
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(&case.dir)
        .args([
            "run",
            "--input",
            "contract.facet",
            "--runtime-input",
            "script.json",
            "--format",
            "json",
            "--exec",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("F453"));
    assert!(out.stdout.is_empty());
    assert!(!case.dir.join("execution.json").exists());
}

#[test]
fn bad_second_call_rejects_the_entire_recorded_turn_before_dispatch() {
    for (name, provider, original, path) in [
        (
            "bad_second_openai",
            "openai-compat",
            RECORDED_OPENAI,
            "/responses/0/choices/0/message/tool_calls",
        ),
        (
            "bad_second_anthropic",
            "anthropic-messages",
            RECORDED_ANTHROPIC,
            "/responses/0/content",
        ),
    ] {
        let mut script: serde_json::Value = serde_json::from_str(original).unwrap();
        let calls = script.pointer_mut(path).unwrap().as_array_mut().unwrap();
        let mut invalid = calls[0].clone();
        invalid["id"] = serde_json::json!("second");
        if provider == "openai-compat" {
            invalid["function"]["arguments"] = serde_json::json!("{");
        } else {
            invalid["input"] = serde_json::Value::Null;
        }
        calls.push(invalid);
        let case = Case::new(name, CONTRACT, &script.to_string());
        let (ok, summary, artifact) = run_provider(&case, provider, "execution.json");
        assert!(!ok);
        assert_eq!(summary["stop"], "provider_rejected");
        assert_eq!(summary["dispatch_count"], 0);
        assert!(!events(&artifact).iter().any(|e| e["op"] == "tool_call"));
    }
}

#[test]
fn provider_failure_preserves_prior_guard_history() {
    let mut recording: serde_json::Value = serde_json::from_str(RECORDED_ANTHROPIC).unwrap();
    recording["responses"][1]["stop_reason"] = serde_json::json!("schema_enforcement_failed");
    let case = Case::new(
        "anthropic_failure_after_success",
        CONTRACT,
        &recording.to_string(),
    );
    let (ok, summary, artifact) = run_provider(&case, "anthropic-messages", "execution.json");
    assert!(!ok);
    assert_eq!(summary["stop"], "provider_rejected");
    assert_eq!(summary["turns"], 2);
    assert_eq!(summary["dispatch_count"], 1);
    assert_eq!(
        events(&artifact)
            .into_iter()
            .filter(|e| e["op"] == "tool_call")
            .count(),
        1
    );
}

#[test]
fn recorded_vendors_produce_equivalent_guarded_operation() {
    let openai = Case::new("cross_vendor_oai", CONTRACT, RECORDED_OPENAI);
    let anthropic = Case::new("cross_vendor_anthropic", CONTRACT, RECORDED_ANTHROPIC);
    let (a_ok, a_summary, a) = run_provider(&openai, "openai-compat", "execution.json");
    let (b_ok, b_summary, b) = run_provider(&anthropic, "anthropic-messages", "execution.json");
    assert!(a_ok && b_ok);
    assert_eq!(a_summary["dispatch_count"], 1);
    assert_eq!(b_summary["dispatch_count"], 1);
    assert_eq!(a_summary["has_final_text"], true);
    assert_eq!(b_summary["has_final_text"], true);
    assert_eq!(a_summary["outcome_hash"], b_summary["outcome_hash"]);
    let a_calls: Vec<_> = events(&a)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();
    let b_calls: Vec<_> = events(&b)
        .into_iter()
        .filter(|e| e["op"] == "tool_call")
        .collect();
    assert_eq!(a_calls.len(), 1);
    assert_eq!(b_calls.len(), 1);
    for key in ["name", "decision", "effect_class", "input_hash"] {
        assert_eq!(a_calls[0][key], b_calls[0][key], "{key}");
    }
}
