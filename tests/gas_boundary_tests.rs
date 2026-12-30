//! SPEC-09: one compute limit across R-DAG, message content and layout.
use fct_ast::ValueNode;
use fct_engine::{ExecutionMode, GasContext, TestRunner};
use fct_std::{LensRegistry, TrustLevel};
use std::{collections::HashMap, fs, process::Command};

const SOURCE: &str = r#"@vars
  text: " x " |> uppercase()
@context
  budget: 1
@user
  content: $text |> lowercase()
  shrink: 1
  strategy: "" |> trim()
"#;

#[test]
fn gas_is_shared_across_phases_and_nested_arguments() {
    for prefix in ["", "@meta\n  facet_version: \"2.2.0-alpha.11\"\n"] {
        let cases = [
            (SOURCE, 4),
            ("@user\n  content: \" x \" |> trim()\n", 1),
            ("@user\n  content: \"x\" |> default(value=\" y \" |> trim())\n", 2),
            ("@context\n  budget: 1\n@user\n  content: \" x \"\n  shrink: 1\n  strategy: \"\" |> trim()\n", 1),
        ];
        for (source, exact) in cases {
            for mode in ["--pure", "--exec"] {
                for limit in [exact - 1, exact] {
                    let dir = tempfile::tempdir().unwrap();
                    fs::write(dir.path().join("entry.facet"), format!("{prefix}{source}")).unwrap();
                    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
                        .current_dir(dir.path())
                        .args([
                            "run",
                            "--input",
                            "entry.facet",
                            mode,
                            "--context-budget",
                            &limit.to_string(),
                        ])
                        .output()
                        .unwrap();
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if limit < exact {
                        assert!(
                            !out.status.success() && stderr.contains("F902"),
                            "{source} {mode} {limit}: {stderr}"
                        );
                        assert!(out.stdout.is_empty());
                        assert!(!dir.path().join("execution.json").exists());
                    } else {
                        assert!(out.status.success(), "{source}: {stderr}");
                        let canonical: serde_json::Value =
                            serde_json::from_slice(&out.stdout).unwrap();
                        assert_eq!(canonical["messages"][0]["content"], "x");
                    }
                }
            }
        }
    }
}

#[test]
fn isolated_tests_report_charged_gas_and_skip_unused_lenses() {
    let cases = r#"@test "first"
  assert:
    - "telemetry.gas > 3"
    - "telemetry.gas_used == 4"
@test "second"
  assert:
    - "telemetry.gas_used < 5"
    - "telemetry.gas_used > 3"
"#;
    let doc = fct_parser::parse_document(&format!("{SOURCE}{cases}")).unwrap();
    for mode in [ExecutionMode::Pure, ExecutionMode::Exec] {
        for limit in [3, 4] {
            let results = TestRunner::new_with_mode(limit, 4096, mode).run_all(&doc);
            assert_eq!(results.len(), 2);
            for result in results {
                assert_eq!(result.telemetry.gas_consumed, limit);
                if limit == 3 {
                    assert!(!result.passed);
                    assert!(result.error.unwrap().contains("F902"));
                    assert!(result.canonical_output.is_none());
                } else {
                    assert!(result.passed, "{result:?}");
                }
            }
        }
        let doc = fct_parser::parse_document(
            r#"@system(when=false)
  content: " unused " |> trim()
@user
  content: "fit"
  shrink: 1
  strategy: "" |> trim()
@test "unused"
  assert:
    - "telemetry.gas < 1"
"#,
        )
        .unwrap();
        let results = TestRunner::new_with_mode(0, 4096, mode).run_all(&doc);
        assert_eq!(results.len(), 1);
        assert!(results[0].passed);
        assert_eq!(results[0].telemetry.gas_consumed, 0);
    }
}

#[test]
fn comparisons_do_not_silently_replace_missing_metrics_with_zero() {
    let doc = fct_parser::parse_document(
        r#"@user
  content: " x " |> trim()
@test "negative"
  assert:
    - "telemetry.gas_used < 1"
    - "telemetry.gas_typo < 1"
    - "telemetry.gas_used == 2"
"#,
    )
    .unwrap();
    let result = TestRunner::new(1, 4096).run_all(&doc).pop().unwrap();
    assert!(!result.passed);
    assert_eq!(result.assertions.len(), 3);
    assert!(result.assertions.iter().all(|a| !a.passed));
    assert_eq!(result.assertions[0].actual_value.as_deref(), Some("1"));
    assert!(result.assertions[1].actual_value.is_none());
}

#[test]
fn gas_exhaustion_cannot_wrap_or_charge_a_refused_call() {
    let mut gas = GasContext::new(usize::MAX);
    gas.consume(1).unwrap();
    let err = gas.consume(usize::MAX).unwrap_err();
    assert!(err.to_string().contains("F902"));
    assert_eq!(gas.consumed, 1);
    gas.consume(usize::MAX - 1).unwrap();
    assert!(gas.consume(1).is_err());
    assert_eq!(gas.consumed, usize::MAX);
}

#[test]
fn custom_cost_sees_evaluated_arguments_and_is_charged_before_entry() {
    use fct_ast::{BodyNode, FacetNode};
    use fct_std::{Lens, LensContext, LensResult, LensSignature};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    struct Probe(Arc<AtomicUsize>);
    impl Lens for Probe {
        fn signature(&self) -> LensSignature {
            LensSignature {
                name: "x.test.probe".into(),
                input_type: "string".into(),
                output_type: "string".into(),
                trust_level: TrustLevel::Pure,
                deterministic: true,
            }
        }
        fn gas_cost(
            &self,
            input: &ValueNode,
            args: &[ValueNode],
            kwargs: &HashMap<String, ValueNode>,
        ) -> usize {
            assert_eq!(*input, ValueNode::String("abc".into()));
            assert_eq!(args, &[ValueNode::String("p".into())]);
            assert_eq!(kwargs["k"], ValueNode::String("Q".into()));
            7
        }
        fn execute(
            &self,
            input: ValueNode,
            _: Vec<ValueNode>,
            _: HashMap<String, ValueNode>,
            _: &LensContext,
        ) -> LensResult<ValueNode> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(input)
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = LensRegistry::new();
    registry.register(Box::new(Probe(calls.clone()))).unwrap();
    let doc = fct_parser::parse_document(
        r#"@user
  content: "abc" |> x.test.probe(" p " |> trim(), k="q" |> uppercase())
"#,
    )
    .unwrap();
    let FacetNode::User(block) = &doc.blocks[0] else {
        panic!("user")
    };
    let BodyNode::KeyValue(kv) = &block.body[0] else {
        panic!("content")
    };
    for limit in [8, 9] {
        let mut meter = GasContext::new(limit);
        let result = fct_engine::resolve_message_value_with_gas(
            &kv.value,
            &HashMap::new(),
            &registry,
            &mut meter,
        );
        if limit == 8 {
            assert!(result.unwrap_err().to_string().contains("F902"));
            assert_eq!(meter.consumed, 2);
            assert_eq!(calls.load(Ordering::Relaxed), 0);
        } else {
            assert_eq!(result.unwrap(), ValueNode::String("abc".into()));
            assert_eq!(meter.consumed, 9);
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }
    }
}

#[test]
fn registered_lenses_have_signatures_versions_and_repeatable_costs() {
    let registry = LensRegistry::new();
    let metadata = registry.list_metadata();
    assert!(!metadata.is_empty());
    let input = ValueNode::String("test".into());
    for entry in metadata {
        assert!(!entry.name.is_empty() && !entry.version.is_empty());
        assert!(!entry.input_type.is_empty() && !entry.output_type.is_empty());
        let lens = registry.get(&entry.name).unwrap();
        let signature = lens.signature();
        assert_eq!(signature.determinism_class(), entry.determinism_class);
        assert_eq!(signature.trust_level, entry.trust_level);
        let cost = || lens.gas_cost(&input, &[], &HashMap::new());
        assert!(cost() > 0);
        assert_eq!(cost(), cost());
        if entry.trust_level != TrustLevel::Pure {
            assert!(
                lens.effect_class().is_some_and(|effect| !effect.is_empty()),
                "{}",
                entry.name
            );
        }
    }
    for name in [
        "trim",
        "lowercase",
        "uppercase",
        "split",
        "replace",
        "indent",
        "json",
        "keys",
        "values",
        "map",
        "sort_by",
        "default",
        "ensure_list",
    ] {
        let sig = registry
            .get_signature(name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(sig.trust_level, TrustLevel::Pure);
        assert!(sig.deterministic);
    }
}
