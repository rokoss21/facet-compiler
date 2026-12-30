//! SPEC-09: compare inspect's plan with observed calls on the resolved document.
use fct_ast::{ValueNode, PREVIEW_VERSION};
use fct_engine::{ExecutionContext, ExecutionMode, RDagEngine, TestRunner};
use fct_resolver::{Resolver, ResolverConfig};
use fct_std::{Lens, LensContext, LensResult, LensSignature, TrimLens};
use std::{
    collections::HashMap,
    fs,
    process::Command,
    sync::{Arc, Mutex},
};

struct Trace(Arc<Mutex<Vec<String>>>);
impl Lens for Trace {
    fn signature(&self) -> LensSignature {
        TrimLens.signature()
    }
    fn execute(
        &self,
        input: ValueNode,
        args: Vec<ValueNode>,
        kwargs: HashMap<String, ValueNode>,
        ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        let ValueNode::String(ref text) = input else {
            panic!()
        };
        self.0.lock().unwrap().push(text.clone());
        TrimLens.execute(input, args, kwargs, ctx)
    }
}

#[test]
fn observed_order_matches_inspect_after_import_and_forward_override() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("base.facet"),
        "@vars\n  z: \"old\" |> trim()\n  a: \"first\" |> trim()\n",
    )
    .unwrap();
    for version in ["2.1.3", PREVIEW_VERSION] {
        let source = format!(
            "@meta\n  facet_version: \"{version}\"\n{}",
            r#"@import "base.facet"
@vars
  next: "later" |> trim()
  z: $a |> uppercase() |> trim()
  data: { names: [$z, $a, $z] }
@user
  content: $z
"#
        );
        fs::write(dir.path().join("entry.facet"), &source).unwrap();
        let mut resolver = Resolver::new(ResolverConfig {
            base_dir: dir.path().into(),
            allowed_roots: vec![dir.path().into()],
        });
        let doc = resolver.resolve_phase1(&source).unwrap().resolved_ast;
        fct_validator::validate_document(&doc).unwrap();
        let snapshot = doc.clone();
        let mut engine = RDagEngine::new();
        engine.build(&doc).unwrap();
        engine.validate().unwrap();
        for (flag, mode) in [
            ("--pure", ExecutionMode::Pure),
            ("--exec", ExecutionMode::Exec),
        ] {
            let result = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
                .current_dir(dir.path())
                .args(["inspect", "--input", "entry.facet", flag])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let view: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
            let mut ast = view["ast"].clone();
            let syntax = ast.as_object_mut().unwrap().remove("syntax").unwrap();
            assert!(syntax["blocks"].is_array());
            assert_eq!(ast, serde_json::to_value(&snapshot).unwrap());
            assert_eq!(
                view["dag"]["nodes"],
                serde_json::json!([
                    {"name":"z","depends_on":["a"]},{"name":"a","depends_on":[]},
                    {"name":"next","depends_on":[]},{"name":"data","depends_on":["z","a"]}
                ])
            );
            assert_eq!(
                view["dag"]["topological_order"],
                serde_json::json!(["a", "z", "next", "data"])
            );
            let calls = Arc::new(Mutex::new(vec![]));
            let mut ctx = ExecutionContext::new_with_mode(100, mode);
            ctx.lens_registry
                .override_builtin(Box::new(Trace(calls.clone())))
                .unwrap();
            engine.execute(&mut ctx).unwrap();
            assert_eq!(*calls.lock().unwrap(), ["first", "FIRST", "later"]);
            assert_eq!(
                ctx.get_variable("z"),
                Some(&ValueNode::String("FIRST".into()))
            );
            assert!(ctx.is_variables_frozen());
            assert!(ctx
                .set_variable("z".into(), ValueNode::String("new".into()))
                .is_err());
            assert_eq!(doc, snapshot);
        }
    }
}

#[test]
fn test_overrides_and_failed_runs_do_not_mutate_the_validated_ast() {
    let doc = fct_parser::parse_document(
        r#"@meta
  facet_version: "2.2.0-alpha.11"
@vars
  value: @input(type="string")
  message: $value |> trim()
@user
  content: $message
@test "override"
  vars:
    value: " local "
  assert:
    - canonical.messages[0].content == "local"
@test "input"
  input:
    value: " fresh "
  assert:
    - canonical.messages[0].content == "fresh"
"#,
    )
    .unwrap();
    fct_validator::validate_document(&doc).unwrap();
    let before = doc.clone();
    let mut engine = RDagEngine::new();
    engine.build(&doc).unwrap();
    engine.validate().unwrap();
    for mode in [ExecutionMode::Pure, ExecutionMode::Exec] {
        let mut ctx = ExecutionContext::new_with_mode(100, mode);
        assert!(engine
            .execute(&mut ctx)
            .unwrap_err()
            .to_string()
            .contains("F453"));
        assert_eq!(doc, before);
        let results = TestRunner::new_with_mode(100, 4096, mode).run_all(&doc);
        assert_eq!(results.len(), 2);
        for r in results {
            assert!(r.passed, "{:?}", r.error);
        }
        assert_eq!(doc, before);
    }
}

#[test]
fn cli_reports_the_first_failing_phase_before_rendering() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("entry.facet");
    let artifact = dir.path().join("execution.json");
    let source = r#"@meta
  facet_version: "2.2.0-alpha.11"
@import "layout.facet"
@vars
  message: @input(type="string") |> trim()
@user
  content: $message
  strategy: "" |> indent(1)
"#;
    fs::write(&entry, source).unwrap();
    let run = |code: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(dir.path())
            .args(["run", "--input", "entry.facet", "--pure"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        if code.is_empty() {
            assert!(out.status.success(), "{stderr}");
            let request: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let evidence: serde_json::Value =
                serde_json::from_slice(&fs::read(&artifact).unwrap()).unwrap();
            assert_eq!(request["messages"][0]["content"], "é");
            assert_eq!(
                request["metadata"]["document_hash"],
                evidence["metadata"]["document_hash"]
            );
            assert_eq!(evidence["provenance"]["events"][0]["op"], "message_emit");
        } else {
            assert!(
                !out.status.success() && stderr.contains(code),
                "{code}: {stderr}"
            );
            assert!(out.stdout.is_empty());
            assert!(!artifact.exists());
        }
    };
    run("F601");
    let layout = dir.path().join("layout.facet");
    fs::write(&layout, "@context\n  budget: 1\n").unwrap();
    run("F452");
    let corrected = source.replace("indent(1)", "trim()");
    fs::write(&entry, &corrected).unwrap();
    run("F453");
    fs::write(
        &entry,
        corrected.replace("type=\"string\"", "type=\"string\", default=\" é \""),
    )
    .unwrap();
    run("F901");
    fs::write(&layout, "@context\n  budget: 2\n").unwrap();
    run("");
}

#[test]
fn graph_errors_precede_first_lens_even_in_nested_arguments() {
    for (expr, code) in [
        (r#""x" |> replace("x", $missing)"#, "F401"),
        (r#""x" |> replace(pattern="x", replacement=$last)"#, "F505"),
        (r#"{ nested: [$last] }"#, "F505"),
    ] {
        let source=format!("@meta\n  facet_version: \"{PREVIEW_VERSION}\"\n@vars\n  eager: \"unused\" |> trim()\n  last: {expr}\n");
        let doc = fct_parser::parse_document(&source).unwrap();
        let mut engine = RDagEngine::new();
        engine.build(&doc).unwrap();
        let mut ctx = ExecutionContext::new_with_mode(100, ExecutionMode::Pure);
        let err = engine
            .validate()
            .and_then(|()| engine.execute(&mut ctx))
            .unwrap_err();
        assert!(err.to_string().contains(code), "{expr}: {err}");
        assert!(ctx.variables.is_empty());
        assert_eq!(ctx.gas.consumed, 0);
    }
}
