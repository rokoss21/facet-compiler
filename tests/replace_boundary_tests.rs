//! SPEC-09: versioned Level-0 replacement and the shared CLI layout path.
use fct_ast::{ValueNode, PREVIEW_VERSION};
use fct_engine::{ExecutionContext, ExecutionMode, RDagEngine};
use fct_std::{LensContext, TrustLevel};
use serde_json::Value;
use std::{collections::HashMap, fs, process::Command};

fn context(version: &str) -> ExecutionContext {
    let selector = if version.is_empty() {
        String::new()
    } else {
        format!("@meta\n  facet_version: \"{version}\"\n")
    };
    let source = format!("{selector}@vars\n  text: \"id=123\" |> replace(\"[0-9]+\", \"X\")\n");
    let mut engine = RDagEngine::new();
    engine
        .build(&fct_parser::parse_document(&source).unwrap())
        .unwrap();
    let mut ctx = ExecutionContext::new_with_mode(10, ExecutionMode::Pure);
    engine.execute(&mut ctx).unwrap();
    ctx
}

#[test]
fn replace_version_tracks_behavior_without_changing_archived_editions() {
    for version in ["", "2.1.3"]
        .into_iter()
        .map(str::to_owned)
        .chain((1..=10).map(|i| format!("2.2.0-alpha.{i}")))
        .chain([PREVIEW_VERSION.to_owned()])
    {
        let ctx = context(&version);
        let metadata = ctx.lens_registry.get_metadata("replace").unwrap();
        let (expected, revision) = if version == PREVIEW_VERSION {
            ("id=X", "2")
        } else {
            ("id=123", "1")
        };
        assert_eq!(metadata.version, revision, "{version}");
        assert_eq!(
            ctx.lens_registry.get("replace").unwrap().version(),
            revision
        );
        assert_eq!(metadata.trust_level, TrustLevel::Pure);
        assert_eq!(
            ctx.get_variable("text"),
            Some(&ValueNode::String(expected.into()))
        );
    }
}

#[test]
fn preview_replace_matches_utf8_and_never_expands_replacement_text() {
    let ctx = context(PREVIEW_VERSION);
    let lens = ctx.lens_registry.get("replace").unwrap();
    for (s, pattern, replacement, expected) in [
        ("A12 / B34", "[0-9]+", "$0", "A$0 / B$0"),
        ("A.9.", r"\.", "-", "A-9-"),
        ("h\u{e9}\nZ", ".", "!", "!!\n!"),
        ("AB=11 AB=2", "AB=[0-9]+", "ok", "ok ok"),
        ("aab", "a+", "", "b"),
        ("", "[A-Za-z]+", "x", ""),
        ("aba", "b", "$1", "a$1a"),
    ] {
        let actual = lens
            .execute(
                ValueNode::String(s.into()),
                vec![
                    ValueNode::String(pattern.into()),
                    ValueNode::String(replacement.into()),
                ],
                HashMap::new(),
                &LensContext::new(),
            )
            .unwrap();
        assert_eq!(actual, ValueNode::String(expected.into()), "{pattern}");
    }
}

#[test]
fn preview_replace_rejects_unsafe_patterns_and_excessive_growth() {
    let ctx = context(PREVIEW_VERSION);
    let lens = ctx.lens_registry.get("replace").unwrap();
    let apply = |s: &str, p: &str, r: &str| {
        lens.execute(
            ValueNode::String(s.into()),
            vec![ValueNode::String(p.into()), ValueNode::String(r.into())],
            HashMap::new(),
            &LensContext::new(),
        )
    };
    for p in [
        "", "(", "[", "[z-a]", "[a--b]", "(a+)+", "a*a", r"(a)\1", "(?=x)", "a|b", "a++",
        "a{9999}", "[^x]", "[a-z]+b", "a?", r"\q",
    ] {
        assert!(apply("aa", p, "-").is_err(), "{p}");
    }
    assert!(apply("a", &"a".repeat(256), "x").is_ok());
    assert!(apply("a", &"a".repeat(257), "x").is_err());
    assert!(apply(&"a".repeat(1024), "a", &"x".repeat(1025)).is_ok());
    assert!(apply(&"a".repeat(1024), "a", &"x".repeat(1026)).is_err());
}

fn cli(source: &str, args: &[&str], error: Option<&str>) -> Value {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("entry.facet"), source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(dir.path())
        .args(args)
        .args(["--input", "entry.facet"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    if let Some(code) = error {
        assert!(
            !result.status.success() && stderr.contains(code),
            "{args:?}: {stderr}"
        );
        assert!(!stderr.contains("PRIVATE_PATTERN"));
        assert!(!dir.path().join("layout.json").exists());
        assert!(!dir.path().join("execution.json").exists());
        return Value::Null;
    }
    assert!(result.status.success(), "{args:?}: {stderr}");
    if args[0] == "inspect" {
        serde_json::from_slice(&fs::read(dir.path().join("layout.json")).unwrap()).unwrap()
    } else {
        serde_json::from_slice(&result.stdout).unwrap()
    }
}

#[test]
fn cli_preview_distinguishes_extension_names_from_mode_and_policy_errors() {
    let source = r#"@meta
  facet_version: "2.2.0-alpha.11"
@vars
  message: ["one", "two"] |> x.fct.join(" ") |> uppercase()
@user
  content: $message
"#;
    let run = cli(source, &["run", "--pure"], None);
    assert_eq!(run["messages"][0]["content"], "ONE TWO");
    let reference = source.replace(
        "message: [\"one\", \"two\"]",
        "words: [\"one\", \"two\"]\n  message: $words",
    );
    let run = cli(&reference, &["run", "--pure"], None);
    assert_eq!(run["messages"][0]["content"], "ONE TWO");
    for bad in [source, &reference] {
        cli(&bad.replace("\"two\"", "2"), &["build"], Some("F451"));
    }
    for (name, code) in [
        ("join", "F802"),
        ("x.other.join", "F802"),
        ("x.fct.join.extra", "F003"),
    ] {
        cli(&source.replace("x.fct.join", name), &["build"], Some(code));
    }
    let guarded = r#"@meta
  facet_version: "2.2.0-alpha.11"
@vars
  message: "test" |> x.fct.llm_call()
@policy
  deny: [{op: "lens_call", name: "x.fct.*"}]
@user
  content: $message
"#;
    cli(guarded, &["run", "--pure"], Some("F803"));
    cli(guarded, &["run", "--exec"], Some("F454"));
}

#[test]
fn preview_replace_is_consistent_in_variables_messages_layout_and_tests() {
    let source = r#"@meta
  facet_version: "2.2.0-alpha.11"
@vars
  token: "T123" |> replace("[0-9]+", "X")
@context
  budget: 2
  defaults: { shrink: 1 }
@user
  when: false
  content: "omitted"
@user
  content: $token |> replace(pattern="T", replacement="A123")
  strategy: "" |> replace("[0-9]+", "")
@test "mask"
  assert:
    - "canonical.messages[0].content == \"AX\""
    - "telemetry.gas_used == 4"
"#;
    for mode in ["--pure", "--exec"] {
        let run = cli(source, &["run", mode], None);
        assert_eq!(
            run["messages"],
            serde_json::json!([{"role":"user","content":"AX"}])
        );
        let test = cli(source, &["test", mode, "--output", "json"], None);
        assert_eq!(test["tests"][0]["status"], "passed");
        let layout = cli(
            source,
            &["inspect", mode, "--layout", "layout.json", "--budget", "2"],
            None,
        );
        assert_eq!(layout["sections"].as_array().unwrap().len(), 1);
        assert_eq!(layout["sections"][0]["id"], "user#2");
        assert_eq!(layout["sections"][0]["base_size"], 5);
        assert_eq!(layout["sections"][0]["compressed"], true);
        assert_eq!(layout["total_size"], 2);
    }
}

#[test]
fn invalid_preview_patterns_fail_closed_in_all_execution_paths() {
    for body in [
        "@vars\n  v: \"abc\" |> replace(\"(PRIVATE_PATTERN)\", \"x\")\n@user\n  content: $v",
        "@user\n  content: \"abc\" |> replace(\"(PRIVATE_PATTERN)\", \"x\")",
        "@user\n  content: \"abc\"\n  shrink: 1\n  strategy: \"\" |> replace(\"(PRIVATE_PATTERN)\", \"x\")"
    ] {
        let source = format!("@meta\n  facet_version: \"{PREVIEW_VERSION}\"\n{body}\n");
        for cmd in ["run","inspect"] {
            let mut args=vec![cmd,"--pure","--budget","1"];
            if cmd=="inspect" {args.extend(["--layout","layout.json"]);}
            cli(&source,&args,Some("F452"));
        }
    }
}

#[test]
fn inspect_shares_the_meter_and_rejects_nonlocal_message_steps() {
    let inspect = [
        "inspect",
        "--pure",
        "--layout",
        "layout.json",
        "--budget",
        "1",
    ];
    let source = |n| {
        format!("@vars\n  x: \" x \"{}\n@user\n  content: $x |> uppercase()\n  shrink: 1\n  strategy: \"\" |> trim()\n"," |> lowercase()".repeat(n))
    };
    assert_eq!(cli(&source(9997), &inspect, None)["total_size"], 1);
    cli(&source(9998), &inspect, Some("F902"));
    cli(
        "@user\n  content: \"x\" |> llm_call()\n",
        &inspect,
        Some("F801"),
    );
}

#[test]
fn preview_validates_known_patterns_at_build_and_runtime_values_before_use() {
    let header = "@meta\n  facet_version: \"2.2.0-alpha.11\"\n";
    for arguments in [
        r#""(PRIVATE_PATTERN)", "x""#,
        r#""abc", pattern="abc""#,
        r#"replacement="x", extra="abc""#,
        r#""[0-9]+", "x", "y""#,
        r#""[0-9]+""#,
        r#"1, "x""#,
    ] {
        let source = format!("{header}@user\n  content: \"abc\" |> replace({arguments})\n");
        cli(&source, &["build"], Some("F452"));
    }
    let source = format!("{header}@vars\n  p: @input(type=\"string\", default=\"(PRIVATE_PATTERN)\")\n  v: \"abc\" |> replace($p, \"X\")\n@user\n  content: $v\n");
    let doc = fct_parser::parse_document(&source).unwrap();
    fct_validator::TypeChecker::new().validate(&doc).unwrap();
    cli(&source, &["run", "--pure"], Some("F452"));
    let message=format!("{header}@vars\n  p: @input(type=\"string\", default=\"(PRIVATE_PATTERN)\")\n@user\n  content: \"abc\" |> replace($p, \"X\")\n");
    cli(
        &message,
        &["inspect", "--pure", "--layout", "layout.json"],
        Some("F452"),
    );
    let nested = format!("{header}@vars\n  x: \"abc\" |> default(\"abc\" |> replace(\"(PRIVATE_PATTERN)\", \"X\"))\n@user\n  content: $x\n");
    cli(&nested, &["build"], Some("F452"));
}

#[test]
fn edition_selection_preserves_an_explicit_host_registration() {
    let mut registry = fct_std::LensRegistry::new();
    registry.select_edition(fct_ast::Edition::Preview);
    assert_eq!(registry.get_metadata("replace").unwrap().version, "2");
    registry.select_edition(fct_ast::Edition::Legacy);
    assert_eq!(registry.get_metadata("replace").unwrap().version, "1");
    registry
        .override_builtin(Box::new(fct_std::ReplaceLens))
        .unwrap();
    registry.select_edition(fct_ast::Edition::Preview);
    assert_eq!(registry.get_metadata("replace").unwrap().version, "1");
}
