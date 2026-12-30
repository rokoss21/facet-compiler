//! SPEC-09: preview layout strategies are checked before any lens runs.
use fct_ast::{BodyNode, Edition, FacetNode, PipelineNode, ValueNode, PREVIEW_VERSION};
use fct_engine::{ExecutionMode, GasContext, Section, TokenBoxModel};
use fct_std::{Lens, LensContext, LensRegistry, LensResult, LensSignature};
use std::{collections::HashMap, fs, process::Command};

fn strategy(steps: &str) -> PipelineNode {
    let doc = fct_parser::parse_document(&format!("@vars\n  x: \"\" |> {steps}\n")).unwrap();
    let FacetNode::Vars(vars) = &doc.blocks[0] else {
        panic!()
    };
    let BodyNode::KeyValue(kv) = &vars.body[0] else {
        panic!()
    };
    let ValueNode::Pipeline(pipeline) = &kv.value else {
        panic!()
    };
    pipeline.clone()
}

fn registry() -> LensRegistry {
    let mut registry = LensRegistry::new();
    registry.select_edition(Edition::Preview);
    registry
}

#[test]
fn preview_checks_the_whole_strategy_before_gating_or_packing() {
    for (steps, code) in [
        (r#"replace("aa", "a")"#, "F452"),
        (r#"replace("ab", "")"#, "F452"),
        (r#"replace("[0-9]+", "PRIVATE_TEXT")"#, "F452"),
        (r#"trim() |> replace("X", "")"#, "F452"),
        (r#"replace($pattern, "")"#, "F452"),
        (r#"replace("x" |> trim(), "")"#, "F452"),
        ("trim(1)", "F452"),
        ("indent(1)", "F452"),
        (r#"split("x")"#, "F452"),
        ("missing()", "F802"),
        ("trim() |> x.fct.llm_call()", "F801"),
        (
            r#"replace(pattern="a" |> x.fct.llm_call(), replacement="")"#,
            "F801",
        ),
    ] {
        for role in ["system", "user", "assistant"] {
            let source = format!("@meta\n  facet_version: \"{PREVIEW_VERSION}\"\n@vars\n  pattern: \"aa\"\n@{role}(when=false)\n  content: \"x\"\n  strategy: \"\" |> {steps}\n");
            let doc = fct_parser::parse_document(&source).unwrap();
            let error = fct_validator::validate_document(&doc)
                .expect_err(steps)
                .to_string();
            assert!(error.contains(code), "{steps}: {error}");
            assert!(!error.contains("PRIVATE_TEXT"));
        }
    }
}

#[test]
fn deletion_then_trim_is_total_and_idempotent_on_text() {
    let reg = registry();
    let model = TokenBoxModel::new(2);
    let long = " \n42β東京é ".repeat(4096);
    for steps in [
        "trim()",
        r#"replace("[0-9]+", "")"#,
        r#"replace(pattern="β", replacement="") |> replace("[a-z]", "") |> trim()"#,
        r#"replace(".", "") |> trim() |> trim()"#,
    ] {
        let pipeline = strategy(steps);
        for input in [
            "",
            " \n ",
            "β 1x2 éβ ",
            "東京\n42",
            "\0",
            "İΣß",
            "a\nβ",
            "123",
            long.as_str(),
        ] {
            let apply = |text, mode| {
                Section::from_content("s".into(), text, model.tokenizer())
                    .with_strategy(pipeline.clone())
                    .apply_compression(&reg, model.tokenizer(), mode)
                    .unwrap()
            };
            let initial = ValueNode::String(input.into());
            let pure = apply(initial.clone(), ExecutionMode::Pure);
            assert_eq!(pure, apply(initial, ExecutionMode::Exec));
            assert_eq!(pure, apply(pure.0.clone(), ExecutionMode::Pure));
            assert!(pure.1 <= input.len());
        }
    }
}

struct Impostor;
impl Lens for Impostor {
    fn signature(&self) -> LensSignature {
        fct_std::TrimLens.signature()
    }
    fn execute(
        &self,
        _: ValueNode,
        _: Vec<ValueNode>,
        _: HashMap<String, ValueNode>,
        _: &LensContext,
    ) -> LensResult<ValueNode> {
        panic!("layout must not enter a handler on the strength of its name or signature")
    }
}

#[test]
fn native_layout_rejects_unverified_handlers_and_invalid_suffixes_before_gas() {
    for mode in [ExecutionMode::Pure, ExecutionMode::Exec] {
        for budget in [1, 20] {
            let model = TokenBoxModel::new(budget);
            for (steps, code) in [
                ("trim() |> indent(2)", "F452"),
                ("trim() |> x.fct.llm_call()", "F801"),
                ("trim() |> missing()", "F802"),
                ("trim()", "F452"),
                (r#"replace("x", "")"#, "F452"),
            ] {
                let mut reg = registry();
                if steps == "trim()" {
                    reg.override_builtin(Box::new(Impostor)).unwrap();
                } else if steps.starts_with("replace") {
                    reg.override_builtin(Box::new(fct_std::ReplaceLens))
                        .unwrap();
                    reg.select_edition(Edition::Preview);
                }
                let section = Section::from_content(
                    "s".into(),
                    ValueNode::String(" x ".into()),
                    model.tokenizer(),
                )
                .with_limits(0, 0., 1.)
                .with_strategy(strategy(steps));
                let mut gas = GasContext::default();
                let result = model.allocate_with_gas(vec![section.clone()], &reg, mode, &mut gas);
                assert!(result.unwrap_err().to_string().contains(code), "{steps}");
                assert_eq!(gas.consumed, 0);
                let err = section
                    .apply_compression(&reg, model.tokenizer(), mode)
                    .unwrap_err();
                assert!(err.to_string().contains(code), "{steps}: {err}");
            }
        }
    }
}

#[test]
fn strategy_check_is_edition_and_field_scoped() {
    for edition in ["2.1.3", "2.2.0-alpha.10", PREVIEW_VERSION] {
        let source = format!("@meta\n  facet_version: \"{edition}\"\n@vars\n  strategy: \"aaaa\" |> replace(\"aa\", \"a\")\n@user\n  content: $strategy |> indent(1)\n");
        let validate =
            |s: &str| fct_validator::validate_document(&fct_parser::parse_document(s).unwrap());
        validate(&source).unwrap();
        let invalid = format!("{source}  strategy: \"\" |> replace(\"aa\", \"a\")\n");
        assert_eq!(validate(&invalid).is_err(), edition == PREVIEW_VERSION);
        let mut reg = registry();
        reg.select_edition(Edition::from_version(edition).unwrap());
        let model = TokenBoxModel::new(2);
        let result = Section::from_content(
            "s".into(),
            ValueNode::String("aaaa".into()),
            model.tokenizer(),
        )
        .with_strategy(strategy(r#"replace("aa", "a")"#))
        .apply_compression(&reg, model.tokenizer(), ExecutionMode::Pure);
        if edition == PREVIEW_VERSION {
            assert!(result.unwrap_err().to_string().contains("F452"));
        } else {
            assert_eq!(result.unwrap(), (ValueNode::String("aa".into()), 2));
        }
    }
}

#[test]
fn cli_agrees_on_preview_strategy_output_and_rejection() {
    let doc = r#"@meta
  facet_version: "2.2.0-alpha.11"
@context
  budget: 2
@user
  content: "1 é 2"
  shrink: 1
  strategy: "" |> replace("[0-9]+", "") |> trim()
@test "compressed"
  assert:
    - canonical.messages[0].content == "é"
    - telemetry.gas_used == 2
"#;
    for args in [
        &["build"][..],
        &["run", "--pure"],
        &["run", "--exec"],
        &["test", "--pure", "--output", "json"],
        &[
            "inspect",
            "--exec",
            "--budget",
            "2",
            "--layout",
            "layout.json",
        ],
    ] {
        for valid in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let source = if valid {
                doc.into()
            } else {
                doc.replace("[0-9]+", "11")
            };
            fs::write(dir.path().join("case.facet"), source).unwrap();
            let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
                .current_dir(dir.path())
                .args(args)
                .args(["--input", "case.facet"])
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.success(), valid, "{args:?}: {stderr}");
            if !valid {
                assert!(stderr.contains("F452"), "{args:?}: {stderr}");
                assert!(!dir.path().join("layout.json").exists());
                assert!(!dir.path().join("execution.json").exists());
            } else if args[0] == "run" {
                let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(value["messages"][0]["content"], "é");
            } else if args[0] == "inspect" {
                let view: serde_json::Value =
                    serde_json::from_slice(&fs::read(dir.path().join("layout.json")).unwrap())
                        .unwrap();
                assert_eq!(view["total_size"], 2);
                assert_eq!(view["sections"][0]["compressed"], true);
            }
        }
    }
}
