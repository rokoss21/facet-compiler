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

/// Debug-format every body value in the document, ignoring source spans, which
/// legitimately differ between two spellings of the same content.
fn body_values(source: &str) -> String {
    use fct_ast::{BodyNode, FacetNode};

    let doc = parse_document(source).expect("document parses");
    let mut out = String::new();

    for block in &doc.blocks {
        let body = match block {
            FacetNode::Vars(b)
            | FacetNode::System(b)
            | FacetNode::User(b)
            | FacetNode::Assistant(b)
            | FacetNode::Context(b)
            | FacetNode::Meta(b) => &b.body,
            FacetNode::Test(t) => {
                // Assertions are parsed into their own list, so compare those.
                for assertion in &t.assertions {
                    out.push_str(&format!("assert={:?};", assertion.kind));
                }
                &t.body
            }
            _ => continue,
        };
        for node in body {
            match node {
                BodyNode::KeyValue(kv) => out.push_str(&format!("{}={:?};", kv.key, kv.value)),
                BodyNode::ListItem(item) => out.push_str(&format!("-{:?};", item.value)),
            }
        }
    }

    out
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

// ---------------------------------------------------------------------------
// §5.1–§5.2: facet bodies are block-form maps and may nest maps and lists
// ---------------------------------------------------------------------------

#[test]
fn context_defaults_in_block_form_parses() {
    // This is the minimal `@context` schema exactly as §12.2 prints it.
    let source = "@context\n  budget: 32000\n  defaults:\n    priority: 500\n    min: 0\n    grow: 0\n    shrink: 0\n\n@user\n  content: \"hi\"\n";
    assert!(parse_document(source).is_ok());
}

#[test]
fn block_list_parses() {
    // §5.2 list form.
    let source = "@vars\n  items:\n    - \"a\"\n    - \"b\"\n";
    let doc = parse_document(source).expect("block list must parse");
    assert!(format!("{doc:?}").contains('a'));
}

#[test]
fn block_and_inline_nesting_agree() {
    let block = "@vars\n  cfg:\n    a: 1\n    b: \"x\"\n";
    let inline = "@vars\n  cfg: { a: 1, b: \"x\" }\n";

    assert_eq!(
        body_values(block),
        body_values(inline),
        "block and inline nesting must produce the same values"
    );
}

#[test]
fn policy_rules_as_block_list_of_maps() {
    let source = concat!(
        "@interface WeatherAPI\n",
        "  fn get_current(city: string) -> string (effect=\"read\")\n",
        "\n",
        "@policy\n",
        "  allow:\n",
        "    - id: \"allow-read\"\n",
        "      op: \"tool_call\"\n",
        "      name: \"WeatherAPI.get_current\"\n",
        "      effect: \"read\"\n",
        "\n",
        "@user\n",
        "  content: \"hi\"\n",
    );
    assert!(
        validate_source(source).is_ok(),
        "a policy rule list in block form must validate"
    );
}

#[test]
fn nested_block_still_rejects_dangling_key() {
    // `key:` with nothing under it is not a block and must stay an error.
    let source = "@vars\n  cfg:\n\n@user\n  content: \"hi\"\n";
    assert!(parse_document(source).is_err());
}

// ---------------------------------------------------------------------------
// §15.1: assertions are written as bare expressions
// ---------------------------------------------------------------------------

#[test]
fn unquoted_assertions_parse() {
    let source = "@user\n  content: \"hello\"\n\n@test \"basic\"\n  assert:\n    - canonical contains \"hello\"\n";
    assert!(
        parse_document(source).is_ok(),
        "§15.1 writes assertions unquoted"
    );
}

#[test]
fn quoted_and_unquoted_assertions_agree() {
    let quoted =
        "@user\n  content: \"hello\"\n\n@test \"t\"\n  assert:\n    - \"canonical contains \\\"hello\\\"\"\n";
    let unquoted =
        "@user\n  content: \"hello\"\n\n@test \"t\"\n  assert:\n    - canonical contains \"hello\"\n";

    assert_eq!(
        body_values(quoted),
        body_values(unquoted),
        "both spellings must produce the same assertion"
    );
}

// ---------------------------------------------------------------------------
// §18.1 + §16.2.6: canonical tools are provider-agnostic and keep the identity
// that policy rules match on
// ---------------------------------------------------------------------------

#[test]
fn canonical_tools_use_the_canonical_identifier_form() {
    use std::process::Command;

    let dir = std::env::temp_dir().join("facet_tool_identity");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let contract = dir.join("tools.facet");

    // Two interfaces, both with a function called `get`. Under a bare function
    // name these are indistinguishable in `canonical.tools`, so a call could not
    // be attributed to the rule that governs it — and one interface's allow rule
    // would answer for the other's.
    std::fs::write(
        &contract,
        concat!(
            "@context\n  budget: 32000\n\n",
            "@interface WeatherAPI\n  fn get(city: string) -> string (effect=\"read\")\n\n",
            "@interface StockAPI\n  fn get(ticker: string) -> string (effect=\"read\")\n\n",
            "@policy\n  allow:\n",
            "    - id: \"expose-weather\"\n      op: \"tool_expose\"\n      name: \"WeatherAPI.get\"\n      effect: \"read\"\n",
            "    - id: \"expose-stock\"\n      op: \"tool_expose\"\n      name: \"StockAPI.get\"\n      effect: \"read\"\n\n",
            "@system\n  tools: [$WeatherAPI, $StockAPI]\n  content: \"two tools\"\n\n",
            "@user\n  content: \"hi\"\n",
        ),
    )
    .expect("write contract");

    let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .args(["run", "--input"])
        .arg(&contract)
        .args(["--exec", "--format", "json"])
        .output()
        .expect("run facet-fct");
    assert!(output.status.success());

    let payload: serde_json::Value =
        serde_json::from_str(String::from_utf8(output.stdout).expect("utf-8").trim())
            .expect("canonical JSON");

    let names: Vec<&str> = payload["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["name"].as_str().expect("tool name"))
        .collect();

    assert_eq!(names, vec!["WeatherAPI.get", "StockAPI.get"]);

    // No vendor envelope in the provider-agnostic payload (§18.1).
    assert!(
        payload["tools"][0].get("function").is_none(),
        "canonical tools must not carry a provider's tool wrapper"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
