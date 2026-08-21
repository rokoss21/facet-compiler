//! Regressions for spec conformance gaps found while writing real contracts.
//!
//! Each test pins behaviour that the specification requires and that the
//! implementation previously got wrong.

use fct_ast::{OrderedMap, ScalarValue, ValueNode};
use fct_engine::{ExecutionContext, RDagEngine, Section, TokenBoxModel};
use fct_parser::parse_document;
use fct_std::LensRegistry;
use fct_validator::TypeChecker;

fn validate_source(source: &str) -> Result<fct_ast::FacetDocument, String> {
    let doc = parse_document(source)?;
    let mut checker = TypeChecker::new();
    checker.validate(&doc).map_err(|e| e.to_string())?;
    Ok(doc)
}

fn execute_with_input(source: &str, name: &str, value: ValueNode) -> Result<(), String> {
    let doc = validate_source(source)?;
    let mut engine = RDagEngine::new();
    engine.build(&doc).map_err(|e| e.to_string())?;
    engine.validate().map_err(|e| e.to_string())?;
    let mut ctx = ExecutionContext::new(10_000);
    ctx.set_input(name.to_string(), value);
    engine.execute(&mut ctx).map_err(|e| e.to_string())
}

fn input_doc(type_expr: &str) -> String {
    format!("@vars\n  v: @input(type=\"{type_expr}\")\n")
}

// ---------------------------------------------------------------------------
// Appendix B: COMMENT = "#" *(%x20-10FFFF) NL — the body is zero-or-more chars
// ---------------------------------------------------------------------------

#[test]
fn bare_hash_comment_line_parses() {
    let source = "#\n@user\n  content: \"hi\"\n";
    assert!(
        parse_document(source).is_ok(),
        "a comment line with an empty body must parse"
    );
}

#[test]
fn bare_hash_comment_inside_body_parses() {
    let source = "@vars\n  a: \"x\"\n  #\n  b: \"y\"\n";
    assert!(parse_document(source).is_ok());
}

// ---------------------------------------------------------------------------
// §8 + §14.3: `@input` accepts every FTS type, not just primitives
// ---------------------------------------------------------------------------

#[test]
fn input_accepts_list_type() {
    let value = ValueNode::List(vec![
        ValueNode::String("a".to_string()),
        ValueNode::String("b".to_string()),
    ]);
    assert!(execute_with_input(&input_doc("list<string>"), "v", value).is_ok());
}

#[test]
fn input_accepts_map_type() {
    let mut map = OrderedMap::new();
    map.insert("a".to_string(), ValueNode::Scalar(ScalarValue::Int(1)));
    assert!(execute_with_input(&input_doc("map<string, int>"), "v", ValueNode::Map(map)).is_ok());
}

#[test]
fn input_accepts_struct_type() {
    let mut map = OrderedMap::new();
    map.insert("a".to_string(), ValueNode::Scalar(ScalarValue::Int(1)));
    assert!(execute_with_input(&input_doc("struct { a: int }"), "v", ValueNode::Map(map)).is_ok());
}

#[test]
fn input_accepts_union_with_null() {
    assert!(execute_with_input(
        &input_doc("string | null"),
        "v",
        ValueNode::Scalar(ScalarValue::Null)
    )
    .is_ok());
}

#[test]
fn input_still_rejects_wrong_element_type() {
    let value = ValueNode::List(vec![ValueNode::Scalar(ScalarValue::Int(1))]);
    let err = execute_with_input(&input_doc("list<string>"), "v", value)
        .expect_err("list<string> must reject a list of ints");
    assert!(err.contains("F453"), "expected F453, got: {err}");
}

#[test]
fn input_still_rejects_missing_struct_field() {
    let mut map = OrderedMap::new();
    map.insert("b".to_string(), ValueNode::Scalar(ScalarValue::Int(1)));
    let err = execute_with_input(&input_doc("struct { a: int }"), "v", ValueNode::Map(map))
        .expect_err("missing required struct field must be rejected");
    assert!(err.contains("F453"), "expected F453, got: {err}");
}

#[test]
fn input_widens_int_to_float() {
    assert!(execute_with_input(
        &input_doc("float"),
        "v",
        ValueNode::Scalar(ScalarValue::Int(3))
    )
    .is_ok());
}

// ---------------------------------------------------------------------------
// §11.3: `min` is a floor on retained content, never a way to exceed the budget
// ---------------------------------------------------------------------------

#[test]
fn min_larger_than_content_cannot_exceed_budget() {
    let critical = Section::new(
        "critical".to_string(),
        ValueNode::String("C".repeat(100)),
        100,
    )
    .with_limits(0, 0.0, 0.0);

    // `min` (400) is deliberately larger than the section itself (50).
    let flexible = Section::new(
        "flexible".to_string(),
        ValueNode::String("F".repeat(50)),
        50,
    )
    .with_priority(900)
    .with_limits(400, 0.0, 1.0);

    let model = TokenBoxModel::new(120);
    let result = model
        .allocate(vec![critical, flexible], &LensRegistry::new())
        .expect("critical load fits, allocation must succeed");

    assert!(
        result.total_size <= 120,
        "layout must stay within budget, got {} units",
        result.total_size
    );
}

#[test]
fn flexible_section_still_truncates_to_its_min() {
    let critical = Section::new(
        "critical".to_string(),
        ValueNode::String("C".repeat(100)),
        100,
    )
    .with_limits(0, 0.0, 0.0);

    let flexible = Section::new(
        "flexible".to_string(),
        ValueNode::String("F".repeat(50)),
        50,
    )
    .with_priority(900)
    .with_limits(0, 0.0, 1.0);

    let model = TokenBoxModel::new(120);
    let result = model
        .allocate(vec![critical, flexible], &LensRegistry::new())
        .expect("allocation must succeed");

    assert_eq!(result.total_size, 120);
    assert!(
        result.sections.iter().any(|s| s.was_truncated),
        "the flexible section should be truncated, not dropped, when min allows it"
    );
}

// ---------------------------------------------------------------------------
// §20 / integration: stdout carries machine-readable output only
// ---------------------------------------------------------------------------

#[test]
fn run_writes_only_canonical_json_to_stdout() {
    use std::process::Command;

    let dir = std::env::temp_dir().join("facet_stdout_purity_test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let contract = dir.join("stdout_purity.facet");
    std::fs::write(
        &contract,
        "@context\n  budget: 32000\n\n@user\n  content: \"hi\"\n",
    )
    .expect("write contract");

    let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .args(["run", "--input"])
        .arg(&contract)
        .args(["--exec", "--format", "json"])
        .output()
        .expect("run facet-fct");

    assert!(output.status.success(), "run must succeed");

    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    serde_json::from_str::<serde_json::Value>(stdout.trim())
        .expect("stdout must be parseable as Canonical JSON with no log lines mixed in");

    let _ = std::fs::remove_dir_all(&dir);
}
