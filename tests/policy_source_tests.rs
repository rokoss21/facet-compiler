//! SPEC-09: policy source keys, environment isolation and canonical ordering.
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

const PREVIEW: &str = "@meta\n  facet_version: \"2.2.0-alpha.11\"\n";

fn cli(dir: &Path, cmd: &str) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_facet-fct"));
    c.current_dir(dir).args([cmd, "--input", "entry.facet"]);
    c
}

fn rejection(dir: &Path, source: &str, code: &str) {
    fs::write(dir.join("entry.facet"), source).unwrap();
    for cmd in ["core", "build", "run"] {
        if cmd == "core" && !source.starts_with(PREVIEW) {
            continue;
        }
        let out = cli(dir, cmd).output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{cmd}: {source}: {error}");
        assert!(error.contains(code), "{cmd}: {source}: {error}");
        if !source.contains("@import") {
            assert!(!error.contains("in imported file"), "{cmd}: {error}");
        }
        assert!(cmd == "build" || out.stdout.is_empty());
        assert!(!dir.join("execution.json").exists());
    }
}

#[test]
fn policy_keys_are_identifiers_even_in_nested_and_skipped_conditions() {
    let tmp = tempfile::tempdir().unwrap();
    for body in [
        "defaults: {\"message_emit\": true}",
        "defaults:\n    \"message_emit\": true",
        "deny: [{\"op\": \"message_emit\"}]",
        "allow: [{op: \"message_emit\", \"\\u006fp\": \"message_emit\"}]",
        "allow:\n    - \"op\": \"message_emit\"",
        "deny:\n    - op: \"message_emit\"\n      \"when\": true",
        "allow:\n    - op: \"message_emit\"\n      when:\n        \"not\": false",
        "deny: [{op: \"message_emit\", when: {any: [true, {\"not\": true}]}}]",
    ] {
        rejection(tmp.path(), &format!("{PREVIEW}@policy\n  {body}\n"), "F452");
    }
    for source in [
        "@vars\n  x: [{\"id\": 1}]\n@vars\n  x: []\n",
        "@vars\n  x:\n    \"id\": 1\n@vars\n  x: 0\n",
        "@context\n  budget: 100\n  defaults: {\"priority\": 0}\n",
    ] {
        rejection(tmp.path(), source, "F452");
    }
    rejection(tmp.path(), "@vars\n  x: {\"id\": 1,}\n", "F003");
}

#[test]
fn imports_cannot_clear_a_quoted_rule_key_by_overriding_the_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let bad = "@policy\n  deny: [{id: \"x\", op: \"message_emit\", when: {\"not\": false}}]\n";
    let good = "@policy\n  deny: [{id: \"x\", op: \"message_emit\", when: true}]\n";
    for (module, entry) in [(bad, good), (good, bad)] {
        fs::write(tmp.path().join("rules.facet"), module).unwrap();
        for edition in ["", PREVIEW] {
            let source = format!("{edition}@import \"rules.facet\"\n{entry}");
            rejection(tmp.path(), &source, "F452");
        }
    }
}

fn output(mut cmd: Command) -> Value {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn guard_decisions_and_evidence_ignore_process_environment_and_working_directory() {
    let source = r#"@meta
  "op": "when"
@vars
  flags: {ready: true}
@policy
  deny: [{id: "hide", op: "message_emit", name: "private", when: $flags.ready}]
  allow: [{id: "show", op: "message_emit", unless: {not: $flags.ready}}]
@user
  id: "private"
  content: "not rendered"
@user
  content: "\"op\": \"example\""
"#;
    for mode in ["--pure", "--exec"] {
        let run = |locale: &str, tz: &str, flag: &str| {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            fs::write(dir.join("entry.facet"), format!("{PREVIEW}{source}")).unwrap();
            fs::write(dir.join("flags"), flag).unwrap();
            let mut cmd = cli(dir, "run");
            cmd.arg(mode)
                .env("LC_ALL", locale)
                .env("TZ", tz)
                .env("READY", flag)
                .env("HOME", dir)
                .env("LANG", locale);
            let request = output(cmd);
            let artifact = fs::read(dir.join("execution.json")).unwrap();
            let evidence: Value = serde_json::from_slice(&artifact).unwrap();
            let events = evidence["provenance"]["events"].as_array().unwrap();
            assert_eq!(events.len(), 2);
            for (name, decision, rule) in
                [("private", "denied", "hide"), ("user#2", "allowed", "show")]
            {
                assert!(
                    events.iter().any(|e| e["name"] == name
                        && e["decision"] == decision
                        && e["policy_rule_id"] == rule),
                    "{events:?}"
                );
            }
            assert_eq!(
                request["messages"],
                json!([{"role":"user","content":"\"op\": \"example\""}])
            );
            (request, artifact)
        };
        assert_eq!(
            run("C", "UTC", "true"),
            run("tr_TR.UTF-8", "Pacific/Honolulu", "false")
        );
    }
}

#[test]
fn imported_messages_keep_role_order_when_layout_drops_and_truncates() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let middle = "@user\n  content: \"drop\"\n  priority: 1\n  min: 3\n  shrink: 1\n@assistant\n  content: \"A2\"\n@system\n  content: \"S2\"\n";
    fs::write(dir.join("middle.facet"), middle).unwrap();
    let source = r#"@assistant
  content: "A1"
@user
  content: "U1"
@system
  content: "S1"
@import "middle.facet"
@assistant
  content: "A3"
@system
  content: "S3tail"
  priority: 2
  shrink: 1
@user
  content: "U3"
"#;
    let full = json!([
        {"role":"system","content":"S1"}, {"role":"system","content":"S2"}, {"role":"system","content":"S3tail"},
        {"role":"user","content":"U1"}, {"role":"user","content":"drop"}, {"role":"user","content":"U3"},
        {"role":"assistant","content":"A1"}, {"role":"assistant","content":"A2"}, {"role":"assistant","content":"A3"}
    ]);
    let mut packed = full.clone();
    packed.as_array_mut().unwrap().remove(4);
    packed[2]["content"] = json!("S3");
    for edition in ["", PREVIEW] {
        for budget in [24, 16] {
            let text = format!("{edition}@context\n  budget: {budget}\n{source}");
            fs::write(dir.join("entry.facet"), text).unwrap();
            if edition == PREVIEW {
                assert_eq!(output(cli(dir, "core"))["messages"], full);
            }
            for mode in ["--pure", "--exec"] {
                let mut cmd = cli(dir, "run");
                cmd.arg(mode);
                let out = output(cmd);
                assert_eq!(&out["messages"], if budget == 16 { &packed } else { &full });
            }
        }
    }
}
