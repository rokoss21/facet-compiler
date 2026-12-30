use fct_ast::{
    BodyNode, FacetBlock, FacetDocument, FacetNode, KeyValueNode, LensCallNode, OrderedMap,
    PipelineNode, Span, ValueNode,
};
use fct_engine::{
    EngineError, EnhancedMockRegistry, ExecutionContext, ExecutionMode, RDagEngine, Section,
    TokenBoxModel, ToolExecutor, ToolInvocation,
};
use fct_parser::parse_document;
use fct_resolver::{Resolver, ResolverConfig};
use fct_std::LensRegistry;
use fct_validator::{TypeChecker, ValidationProfile};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn validate_source(source: &str) -> Result<FacetDocument, String> {
    let doc = parse_document(source)?;
    let mut checker = TypeChecker::new();
    checker.validate(&doc).map_err(|e| e.to_string())?;
    Ok(doc)
}

fn execute_source(source: &str, gas_limit: usize, mode: ExecutionMode) -> Result<(), String> {
    let doc = validate_source(source)?;
    let mut engine = RDagEngine::new();
    engine.build(&doc).map_err(|e| e.to_string())?;
    engine.validate().map_err(|e| e.to_string())?;
    let mut ctx = ExecutionContext::new_with_mode(gas_limit, mode);
    engine.execute(&mut ctx).map_err(|e| e.to_string())
}

fn execute_source_with_input(
    source: &str,
    gas_limit: usize,
    mode: ExecutionMode,
    input_name: &str,
    input_value: ValueNode,
) -> Result<(), String> {
    let doc = validate_source(source)?;
    let mut engine = RDagEngine::new();
    engine.build(&doc).map_err(|e| e.to_string())?;
    engine.validate().map_err(|e| e.to_string())?;
    let mut ctx = ExecutionContext::new_with_mode(gas_limit, mode);
    ctx.set_input(input_name.to_string(), input_value);
    engine.execute(&mut ctx).map_err(|e| e.to_string())
}

fn assert_primary(message: &str, code: &str) {
    assert_eq!(
        message.split_once(':').map(|(id, _)| id),
        Some(code),
        "{message}"
    );
}

fn assert_error_code(result: Result<(), String>, code: &str) {
    let err = result.expect_err("expected error");
    assert_primary(&err, code);
}

fn span() -> Span {
    Span {
        start: 0,
        end: 0,
        line: 1,
        column: 1,
    }
}

fn llm_call_vars_doc() -> FacetDocument {
    FacetDocument {
        blocks: vec![FacetNode::Vars(FacetBlock {
            name: "vars".to_string(),
            attributes: OrderedMap::new(),
            body: vec![BodyNode::KeyValue(KeyValueNode {
                key: "out".to_string(),
                key_kind: Default::default(),
                value: ValueNode::Pipeline(PipelineNode {
                    initial: Box::new(ValueNode::String("hello".to_string())),
                    lenses: vec![LensCallNode {
                        name: "llm_call".to_string(),
                        args: vec![],
                        kwargs: OrderedMap::new(),
                        span: span(),
                    }],
                    span: span(),
                }),
                span: span(),
            })],
            span: span(),
        })],
        span: span(),
    }
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    path.push(format!(
        "facet-error-matrix-{prefix}-{}-{ts}",
        std::process::id()
    ));
    fs::create_dir_all(&path).expect("temp dir should be creatable");
    path
}

#[test]
fn matrix_f001_invalid_indentation() {
    let source = "@vars\n x: \"bad\"\n";
    let err = parse_document(source).expect_err("expected parse error");
    assert_primary(&err, "F001");
}

#[test]
fn matrix_f002_tabs_forbidden() {
    let source = "@vars\n\tx: \"bad\"\n";
    let err = parse_document(source).expect_err("expected parse error");
    assert_primary(&err, "F002");
}

#[test]
fn matrix_f003_malformed_syntax() {
    let source = "@vars\n  x: \"unterminated\n";
    let err = parse_document(source).expect_err("expected parse error");
    assert_primary(&err, "F003");
}

#[test]
fn matrix_f402_attribute_interpolation_forbidden() {
    let source = "@system(when=\"{{blocked}}\")\n  content: \"x\"\n";
    let err = parse_document(source).expect_err("expected parse error");
    assert_primary(&err, "F402");
}

#[test]
fn matrix_f401_unknown_variable() {
    let source = "@vars\n  out: $missing\n";
    assert_error_code(execute_source(source, 1000, ExecutionMode::Exec), "F401");
}

#[test]
fn matrix_f405_invalid_variable_path() {
    let source = "@vars\n  obj: { a: \"ok\" }\n  out: $obj.missing\n";
    assert_error_code(execute_source(source, 1000, ExecutionMode::Exec), "F405");
}

#[test]
fn matrix_f451_type_mismatch() {
    let source = "@var_types\n  age: \"int\"\n@vars\n  age: \"oops\"\n";
    let err = validate_source(source).expect_err("expected validation error");
    assert_primary(&err, "F451");
}

#[test]
fn matrix_f452_constraint_violation() {
    let source = "@vars\n  cfg: {\"x-y\": 1}\n";
    let err = validate_source(source).expect_err("expected validation error");
    assert_primary(&err, "F452");
}

#[test]
fn matrix_f453_runtime_input_validation() {
    let source = "@vars\n  n: @input(type=\"int\")\n";
    assert_error_code(
        execute_source_with_input(
            source,
            1000,
            ExecutionMode::Exec,
            "n",
            ValueNode::String("oops".to_string()),
        ),
        "F453",
    );
}

#[test]
fn matrix_f454_policy_deny() {
    let doc = llm_call_vars_doc();
    let mut engine = RDagEngine::new();
    engine.build(&doc).expect("build should succeed");
    engine.validate().expect("graph should validate");
    let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Exec);
    let err = engine.execute(&mut ctx).expect_err("expected policy deny");
    let msg = err.to_string();
    assert_primary(&msg, "F454");
}

#[test]
fn matrix_f455_guard_undecidable() {
    let mut rule = OrderedMap::new();
    rule.insert("op".to_string(), ValueNode::String("lens_call".to_string()));
    rule.insert(
        "name".to_string(),
        ValueNode::String("llm_call".to_string()),
    );
    rule.insert(
        "when".to_string(),
        ValueNode::Variable("missing.flag".to_string()),
    );

    let doc = FacetDocument {
        blocks: vec![
            FacetNode::Policy(FacetBlock {
                name: "policy".to_string(),
                attributes: OrderedMap::new(),
                body: vec![BodyNode::KeyValue(KeyValueNode {
                    key: "allow".to_string(),
                    key_kind: Default::default(),
                    value: ValueNode::List(vec![ValueNode::Map(rule)]),
                    span: span(),
                })],
                span: span(),
            }),
            FacetNode::Vars(FacetBlock {
                name: "vars".to_string(),
                attributes: OrderedMap::new(),
                body: vec![BodyNode::KeyValue(KeyValueNode {
                    key: "out".to_string(),
                    key_kind: Default::default(),
                    value: ValueNode::Pipeline(PipelineNode {
                        initial: Box::new(ValueNode::String("hello".to_string())),
                        lenses: vec![LensCallNode {
                            name: "llm_call".to_string(),
                            args: vec![],
                            kwargs: OrderedMap::new(),
                            span: span(),
                        }],
                        span: span(),
                    }),
                    span: span(),
                })],
                span: span(),
            }),
        ],
        span: span(),
    };

    let mut engine = RDagEngine::new();
    engine.build(&doc).expect("build should succeed");
    engine.validate().expect("graph should validate");
    let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Exec);
    let err = engine
        .execute(&mut ctx)
        .expect_err("expected guard undecidable");
    let msg = err.to_string();
    assert_primary(&msg, "F455");
}

#[test]
fn matrix_f456_invalid_effect_declaration() {
    let source = "@interface WeatherAPI\n  fn get_current(city: string) -> string\n";
    let err = validate_source(source).expect_err("expected validation error");
    assert_primary(&err, "F456");
}

#[test]
fn matrix_f505_cycle_detected() {
    let source = "@vars\n  a: $b\n  b: $a\n";
    assert_error_code(execute_source(source, 1000, ExecutionMode::Exec), "F505");
}

#[test]
fn matrix_f601_import_not_found() {
    let source = "@import \"missing___error_matrix___not_found.facet\"\n";
    let err = validate_source(source).expect_err("expected validation error");
    assert_primary(&err, "F601");
}

#[test]
fn matrix_f602_import_cycle() {
    let dir = unique_temp_dir("f602");
    let root_source = "@import \"a.facet\"\n";
    fs::write(dir.join("a.facet"), "@import \"b.facet\"\n").expect("write a.facet");
    fs::write(dir.join("b.facet"), "@import \"a.facet\"\n").expect("write b.facet");

    let parsed = parse_document(root_source).expect("root document should parse");
    let canonical_dir = fs::canonicalize(&dir).expect("temp dir should canonicalize");
    let mut resolver = Resolver::new(ResolverConfig {
        allowed_roots: vec![canonical_dir.clone()],
        base_dir: canonical_dir,
    });

    let err = resolver
        .resolve(parsed)
        .expect_err("expected resolver cycle error");
    let msg = err.to_string();
    assert_primary(&msg, "F602");

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn matrix_f801_profile_disallow() {
    let source = "@vars\n  x: $y\n";
    let doc = parse_document(source).expect("source should parse");
    let mut checker = TypeChecker::new().with_profile(ValidationProfile::Core);
    let err = checker
        .validate(&doc)
        .expect_err("expected core profile violation");
    let msg = err.to_string();
    assert_primary(&msg, "F801");
}

#[test]
fn matrix_f802_unknown_lens() {
    let source = "@vars\n  x: \"hello\" |> unknown_lens()\n";
    let err = validate_source(source).expect_err("expected validation error");
    assert_primary(&err, "F802");
}

#[test]
fn matrix_f803_pure_cache_miss() {
    let doc = llm_call_vars_doc();
    let mut engine = RDagEngine::new();
    engine.build(&doc).expect("build should succeed");
    engine.validate().expect("graph should validate");
    let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Pure);
    let err = engine
        .execute(&mut ctx)
        .expect_err("expected pure cache miss");
    let msg = err.to_string();
    assert_primary(&msg, "F803");
}

#[test]
fn matrix_f901_critical_overflow() {
    let section = Section::new(
        "critical".to_string(),
        ValueNode::String("x".repeat(100)),
        100,
    )
    .with_limits(100, 0.0, 0.0);
    let model = TokenBoxModel::new(10);
    let err = model
        .allocate(vec![section], &LensRegistry::new())
        .expect_err("expected critical overflow");
    let msg = err.to_string();
    assert_primary(&msg, "F901");
}

#[test]
fn matrix_f902_gas_exhausted() {
    let source = "@vars\n  a: \"1\"\n  b: \"2\"\n";
    assert_error_code(execute_source(source, 1, ExecutionMode::Exec), "F902");
}

#[test]
fn host_errors_never_impersonate_cache_misses_or_quoted_codes() {
    let mut tools = ToolExecutor::new();
    let call = ToolInvocation {
        tool_name: "F803".into(),
        arguments: Default::default(),
        invocation_id: None,
    };
    let definition = fct_engine::ToolDefinition {
        name: call.tool_name.clone(),
        description: String::new(),
        input_schema: serde_json::json!({}),
        output_schema: None,
    };
    let unknown = tools.validate_invocation(&call).unwrap_err();
    tools.register_tool(definition.clone()).unwrap();
    let duplicate = tools.register_tool(definition).unwrap_err();
    let missing_handler = tools.validate_invocation(&call).unwrap_err();
    let mut mocks = EnhancedMockRegistry::new();
    let missing_mock = mocks
        .execute_tool_mock("F803", &call.arguments)
        .unwrap_err();
    mocks.enabled = false;
    let disabled = mocks
        .execute_lens_mock("F455", &call.arguments)
        .unwrap_err();
    for error in [unknown, duplicate, missing_handler, missing_mock, disabled] {
        assert_primary(&error.to_string(), "X.engine.EXECUTION");
    }
}

#[test]
fn host_diagnostics_keep_primary_namespace_and_typed_outcomes() {
    use fct_adapter::AdapterError;
    use fct_engine::ActionLimit;
    use fct_resolver::ResolverError;
    use fct_validator::ValidationError;

    let path = "F803: auxiliary text".to_owned();
    let timeout = ResolverError::FileReadTimeout {
        path: path.clone(),
        seconds: 1,
    };
    let inference = ValidationError::TypeInferenceFailed {
        message: path.clone(),
    };
    let adapter = AdapterError::MalformedResponse(path);
    let io = ResolverError::Io(std::io::Error::other("F803"));
    assert_primary(&io.to_string(), "X.resolver.IO");
    assert_primary(&timeout.to_string(), "X.resolver.FILE_TIMEOUT");
    assert_primary(&inference.to_string(), "X.validator.TYPE_INFERENCE");
    assert_primary(&adapter.to_string(), "X.adapter.MALFORMED_RESPONSE");
    assert_eq!(adapter.public_reason(), "malformed_response");
    let limit = ActionLimit::ActionTimeout;
    assert_primary(
        &EngineError::from(limit).to_string(),
        "X.engine.ACTION_LIMIT",
    );
    assert_eq!(
        serde_json::to_string(&limit).unwrap(),
        r#""action_timeout""#
    );
    assert_primary(&EngineError::LedgerBusy.to_string(), "X.engine.LEDGER_BUSY");
    let handler = EngineError::HandlerFailed {
        name: "F454".into(),
    };
    assert_primary(&handler.to_string(), "X.engine.HANDLER_FAILED");
}

#[test]
fn render_preserves_standard_gate_errors_and_namespaces_host_failures() {
    use fct_render::{RenderError, Renderer};
    let invalid = parse_document("@system(when=1)\n  content: \"bad\"\n").unwrap();
    let allocation = TokenBoxModel::new(100)
        .allocate(vec![], &LensRegistry::new())
        .unwrap();
    let gate = Renderer::new().render(&invalid, &allocation).unwrap_err();
    assert_primary(&gate.to_string(), "F451");
    let failure = EngineError::from(RenderError::ConversionError("F451: secondary".into()));
    assert_primary(&failure.to_string(), "X.render.CONVERSION");
}

#[test]
fn sandbox_errors_take_priority_over_host_path_checks() {
    let mut resolver = Resolver::new(ResolverConfig::default());
    for path in [
        "../F803%private",
        "/F803%private",
        "https://invalid/%private",
        "..//foo",
    ] {
        let source = format!("@import \"{path}\"\n");
        let err = resolver.resolve_source_form(&source).unwrap_err();
        assert_primary(&err.to_string(), "F601");
    }
    let err = resolver
        .resolve_source_form("@import \"F601%private\"\n")
        .unwrap_err();
    assert_primary(&err.to_string(), "X.resolver.SUSPICIOUS_ENCODING");
}

#[test]
fn lens_failures_are_not_mode_or_cache_errors() {
    for (name, input, code) in [
        ("split", ValueNode::String("text".into()), "F452"),
        ("trim", ValueNode::List(vec![]), "F451"),
        ("first", ValueNode::List(vec![]), "X.engine.EXECUTION"),
        ("llm_call", ValueNode::String("text".into()), "F801"),
    ] {
        let value = ValueNode::Pipeline(PipelineNode {
            initial: Box::new(input),
            lenses: vec![LensCallNode {
                name: name.into(),
                args: vec![],
                kwargs: OrderedMap::new(),
                span: span(),
            }],
            span: span(),
        });
        let err =
            fct_engine::resolve_message_value(&value, &Default::default(), &LensRegistry::new())
                .unwrap_err();
        assert_primary(&err.to_string(), code);
    }
    for mode in [ExecutionMode::Pure, ExecutionMode::Exec] {
        assert_error_code(
            execute_source("@vars\n  v: \"text\" |> split()\n", 1000, mode),
            "F452",
        );
    }
}

#[test]
fn agent_only_exports_trusted_primary_codes_not_private_paths() {
    let dir = tempfile::tempdir().unwrap();
    let contract = dir.path().join("source.facet");
    let script = dir.path().join("script.json");
    fs::write(&script, r#"{"turns":[{"text":"ignored"}]}"#).unwrap();
    for (source, expected) in [
        (
            "@import \"F803%private.facet\"\n",
            "X.resolver.SUSPICIOUS_ENCODING",
        ),
        ("@import \"../F803-private.facet\"\n", "F601"),
        ("@import \"../F803%private.facet\"\n", "F601"),
        ("@vars\n  x: \"F803-private\" |> split()\n", "F452"),
    ] {
        fs::write(&contract, source).unwrap();
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(dir.path())
            .args([
                "agent",
                "--input",
                "source.facet",
                "--script",
                "script.json",
                "--exec",
            ])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let text = String::from_utf8(result.stderr).unwrap();
        assert!(
            text.contains(&format!("{expected}: agent contract rejected")),
            "{text}"
        );
        assert!(
            !text.contains("private") && !text.contains("F803"),
            "{text}"
        );
        assert!(!dir.path().join("execution.json").exists());
    }
}
