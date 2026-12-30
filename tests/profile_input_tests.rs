//! SPEC-09: profile restrictions, host defaults and runtime inputs at the CLI boundary.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, process::Command};

const PREVIEW: &str = "@meta\n  facet_version: \"2.2.0-alpha.11\"\n";

fn invoke(
    cmd: &str,
    source: &str,
    flags: &[&str],
    input: Option<Value>,
    error: Option<&str>,
) -> (Value, Value) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("entry.facet"), source).unwrap();
    let mut cli = Command::new(env!("CARGO_BIN_EXE_facet-fct"));
    cli.current_dir(dir.path())
        .args([cmd, "--input", "entry.facet"])
        .args(flags);
    if let Some(value) = input {
        fs::write(dir.path().join("input.json"), value.to_string()).unwrap();
        cli.args(["--runtime-input", "input.json"]);
    }
    let out = cli.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let artifact = dir.path().join("execution.json");
    if cmd == "core" {
        assert!(!artifact.exists());
    }
    if let Some(code) = error {
        assert_eq!(out.status.code(), Some(1), "{source}: {stderr}");
        assert!(
            out.stdout.is_empty() && stderr.contains(code),
            "{source}: expected {code}: {stderr}"
        );
        return (Value::Null, Value::Null);
    }
    assert!(out.status.success(), "{source}: {stderr}");
    let evidence = if cmd == "core" {
        Value::Null
    } else {
        serde_json::from_slice(&fs::read(artifact).unwrap()).unwrap()
    };
    (serde_json::from_slice(&out.stdout).unwrap(), evidence)
}

#[test]
fn core_distinguishes_computed_values_from_malformed_syntax() {
    for (rhs, code) in [
        ("{nested: [$root]}", "F801"),
        (r#"{nested: ["x" |> trim() |> uppercase()]}"#, "F801"),
        (r#"@input(type="string", default=")") |> trim()"#, "F801"),
        (r#""x" |>"#, "F003"),
        (r#"["x" |> trim(]"#, "F003"),
    ] {
        let source = format!("{PREVIEW}@vars\n  root: true\n  data: {rhs}\n");
        invoke("core", &source, &[], None, Some(code));
    }
}

#[test]
fn core_type_checks_and_hashes_policy_without_execution() {
    let source = format!("{PREVIEW}@policy\n  deny: [{{op: \"lens_call\", name: \"trim\"}}, {{op: \"message_emit\"}}]\n@user\n  content: \"ok\"\n");
    let (out, _) = invoke("core", &source, &[], None, None);
    let envelope=br#"{"policy":{"deny":[{"name":"trim","op":"lens_call"},{"op":"message_emit"}]},"policy_version":"1"}"#;
    assert_eq!(
        out["metadata"]["policy_hash"],
        format!("sha256:{:x}", Sha256::digest(envelope))
    );
    assert_eq!(out["messages"], json!([{"role":"user","content":"ok"}]));
    assert_eq!(out["tools"], json!([]));
    invoke(
        "core",
        &source.replace("name: \"trim\"", "name: \"trim\", when: 1"),
        &[],
        None,
        Some("F451"),
    );
}

#[test]
fn meta_keys_reject_c0_and_delete_but_allow_namespaced_unicode() {
    use fct_resolver::{Resolver, ResolverConfig};
    use fct_validator::TypeChecker;
    for code in (0..=31).chain([127]) {
        let source = format!("{PREVIEW}@meta\n  \"x.host.\\u{code:04x}\": true\n");
        let doc = Resolver::new(ResolverConfig::default())
            .resolve_phase1(&source)
            .unwrap()
            .resolved_ast;
        let err = TypeChecker::new().validate(&doc).unwrap_err().to_string();
        assert!(err.starts_with("F452"), "{source}: {err}");
    }
    let source = format!("{PREVIEW}@meta\n  \"x.host.\\u00e9\": true\n");
    for cmd in ["core", "run"] {
        invoke(cmd, &source, &[], None, None);
    }
}

#[test]
fn host_profile_and_budget_are_stable_without_context() {
    for (prefix, version) in [("", "2.1.3"), (PREVIEW, "2.2.0-alpha.11")] {
        for (cmd, mode, flags, budget) in [
            ("run", "pure", &["--pure"][..], 4096),
            ("run", "exec", &["--exec", "--budget", "9"][..], 9),
            ("core", "pure", &[][..], 4096),
        ] {
            if cmd == "core" && prefix.is_empty() {
                continue;
            }
            for text in ["ok", "hello"] {
                let source = format!("{prefix}@user\n  content: \"{text}\"\n");
                let (out, _) = invoke(cmd, &source, flags, None, None);
                let meta = &out["metadata"];
                assert_eq!(meta["facet_version"], version);
                assert_eq!(
                    meta["profile"],
                    if cmd == "core" { "core" } else { "hypervisor" }
                );
                assert_eq!(meta["mode"], mode);
                assert_eq!(meta["host_profile_id"], "local.default.v1");
                assert_eq!(meta["target_provider_id"], "unknown-provider");
                assert_eq!(meta["budget_units"], budget);
            }
        }
    }
}

#[test]
fn runtime_input_defaults_only_apply_to_absent_values() {
    for prefix in ["", PREVIEW] {
        let source = format!("{prefix}@vars\n  q: @input(type=\"string\", default=\" fallback \") |> trim()\n@user\n  content: $q\n");
        for (input, expected) in [
            (None, "fallback"),
            (Some(json!({})), "fallback"),
            (Some(json!({"q":" supplied "})), "supplied"),
            (Some(json!({"q":""})), ""),
        ] {
            let (out, _) = invoke("run", &source, &["--pure"], input, None);
            assert_eq!(out["messages"], json!([{"role":"user","content":expected}]));
        }
        invoke(
            "run",
            &source,
            &["--pure"],
            Some(json!({"q":null})),
            Some("F453"),
        );
    }
}

#[test]
fn required_nullable_input_distinguishes_null_from_missing() {
    let source =
        format!("{PREVIEW}@vars\n  q: @input(type=\"string | null\")\n@user\n  content: \"ok\"\n");
    for input in [None, Some(json!({})), Some(json!({"q":3}))] {
        invoke("run", &source, &["--exec"], input, Some("F453"));
    }
    for input in [json!({"q":null}), json!({"q":"ok"})] {
        invoke("run", &source, &["--exec"], Some(input), None);
    }
}

#[test]
fn typed_when_paths_gate_before_layout_and_guard() {
    for prefix in ["", PREVIEW] {
        let source = format!(
            r#"{prefix}@vars
  flags: @input(type="struct {{ ready: bool, label: string }}")
@context
  budget: 2
@system(when=$flags.ready)
  content: "too long"
@user
  content: "ok"
@assistant
  when: $flags.ready
  content: "also too long"
"#
        );
        let input = |ready| Some(json!({"flags":{"ready":ready,"label":"not a bool"}}));
        let (out, artifact) = invoke("run", &source, &["--pure"], input(false), None);
        assert_eq!(out["messages"], json!([{"role":"user","content":"ok"}]));
        let events = artifact["provenance"]["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["op"], "message_emit");
        assert_eq!(events[0]["name"], "user#1");
        invoke("run", &source, &["--pure"], input(true), Some("F901"));
        for (field, code) in [("label", "F451"), ("absent", "F405")] {
            invoke(
                "run",
                &source.replace("$flags.ready", &format!("$flags.{field}")),
                &["--pure"],
                input(false),
                Some(code),
            );
        }
    }
}

#[test]
fn zero_budget_retains_empty_sections_not_dropped_sections() {
    let source = format!(
        r#"{PREVIEW}@context
  budget: 0
@system
  content: ""
@user
  content: "drop"
  min: 1
  shrink: 1
@assistant
  content: "truncate"
  shrink: 1
"#
    );
    let (out, artifact) = invoke("run", &source, &["--pure"], None, None);
    assert_eq!(
        out["messages"],
        json!([{"role":"system","content":""},{"role":"assistant","content":""}])
    );
    let events = artifact["provenance"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["name"], "system#1");
    assert_eq!(events[1]["name"], "assistant#1");
}

#[test]
fn layout_keeps_role_ordinals_when_an_earlier_section_is_removed() {
    let source = format!(
        r#"{PREVIEW}@context
  budget: 4
@user
  content: "\u00e9"
  min: 1
  shrink: 1
@assistant
  content: "a"
@system
  content: "s"
@user
  content: "u"
"#
    );
    let (out, artifact) = invoke("run", &source, &["--pure"], None, None);
    assert_eq!(
        out["messages"],
        json!([
            {"role":"system","content":"s"},
            {"role":"user","content":"u"},
            {"role":"assistant","content":"a"}
        ])
    );
    let events = artifact["provenance"]["events"].as_array().unwrap();
    let mut names: Vec<_> = events
        .iter()
        .map(|event| event["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["assistant#1", "system#1", "user#2"]);
}

#[test]
fn numeric_variable_segments_are_not_list_access() {
    for cmd in ["core", "run"] {
        for value in [
            "@user\n  content: $cfg.names.0",
            "@user(when=$cfg.0)\n  content: \"ok\"",
        ] {
            let source = format!("{PREVIEW}@vars\n  cfg: {{names: [\"Ada\"]}}\n{value}\n");
            invoke(cmd, &source, &[], None, Some("F452"));
        }
    }
}
