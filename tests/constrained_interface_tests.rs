//! FACET 2.2 preview, §§2.3 and 13.4-6. Synthetic calls only.
use fct_ast::{BodyNode, Edition, FacetNode, OrderedMap, ScalarValue, ValueNode};
use fct_engine::{EngineError, ToolExecutor, ToolInvocation};
use fct_validator::{ToolContract, TypeChecker};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

const EDITION: &str = "@meta\n  facet_version: \"2.2.0-alpha.1\"\n";
const FIXTURE: &str = include_str!("fixtures/interface_constraints.json");
const POLICY: &str = r#"@policy
  allow: [{op: "tool_call", name: "Stock.reserve", effect: "write"}]
"#;

fn node(value: &Value) -> ValueNode {
    match value {
        Value::Null => ValueNode::Scalar(ScalarValue::Null),
        Value::Bool(v) => ValueNode::Scalar(ScalarValue::Bool(*v)),
        Value::String(s) => ValueNode::String(s.clone()),
        Value::Number(n) => ValueNode::Scalar(match n.as_i64() {
            Some(i) => ScalarValue::Int(i),
            None => ScalarValue::Float(n.as_f64().unwrap()),
        }),
        Value::Array(a) => ValueNode::List(a.iter().map(node).collect()),
        Value::Object(o) => ValueNode::Map(o.iter().map(|(k, v)| (k.clone(), node(v))).collect()),
    }
}

fn contract(source: &str) -> ToolContract {
    let doc = fct_parser::parse_document(source).unwrap();
    TypeChecker::new().validate(&doc).unwrap();
    let layout = fct_engine::TokenBoxModel::new(512)
        .allocate(vec![], &fct_std::LensRegistry::new())
        .unwrap();
    let output = fct_render::Renderer::new()
        .render_with_trace(&doc, &layout, Default::default())
        .unwrap();
    let contract = output.tool_contracts.into_iter().next().unwrap();
    let mut expected = contract.input_schema().clone();
    assert_eq!(
        expected
            .as_object_mut()
            .unwrap()
            .remove("additionalProperties"),
        Some(json!(false))
    );
    assert_eq!(
        serde_json::to_value(&output.payload.tools[0].parameters).unwrap(),
        expected
    );
    contract
}

fn stock() -> ToolContract {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    contract(fixture["source"].as_str().unwrap())
}

fn dispatch(contract: &ToolContract, value: &Value, failure_path: Option<&str>) {
    let doc = fct_parser::parse_document(POLICY).unwrap();
    let FacetNode::Policy(p) = &doc.blocks[0] else {
        unreachable!()
    };
    let BodyNode::KeyValue(entry) = &p.body[0] else {
        unreachable!()
    };
    let policy = OrderedMap::from([(entry.key.clone(), entry.value.clone())]);
    let mut executor = ToolExecutor::for_edition(Edition::Alpha1);
    executor
        .register_contract(contract.clone(), String::new())
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    executor
        .register_handler(contract.name().into(), move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(node(&json!(0)))
        })
        .unwrap();
    let ValueNode::Map(args) = node(value) else {
        unreachable!()
    };
    let invocation = ToolInvocation {
        tool_name: contract.name().into(),
        arguments: args.into_iter().collect(),
        invocation_id: None,
    };
    let mut events = vec![];
    let outcome = executor.execute_recorded(
        invocation,
        Some(&policy),
        None,
        "exec",
        "fixture",
        Some("write"),
        |event| {
            events.push(event.clone());
            Ok(())
        },
    );
    let count = usize::from(failure_path.is_none());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        count,
        "{value} -> {outcome:?}"
    );
    assert_eq!(events.len(), count);
    if let Some(path) = failure_path {
        let EngineError::InvalidArguments { violation, .. } = outcome.unwrap_err() else {
            panic!("expected typed rejection")
        };
        assert_eq!(violation.path, path, "{value}");
        assert!(!violation.to_string().contains("SENSITIVE"));
    } else {
        use sha2::{Digest, Sha256};
        let input = json!({"interface":"Stock","fn":"reserve","args":value,"host_profile_id":"fixture","facet_version":"2.2.0-alpha.1"});
        let hash = Sha256::digest(serde_json_canonicalizer::to_vec(&input).unwrap());
        assert_eq!(outcome.unwrap().1.input_hash, format!("sha256:{hash:x}"));
    }
}

#[test]
fn preview_cannot_register_an_untyped_replacement() {
    let mut executor = ToolExecutor::for_edition(Edition::Alpha1);
    let contract = stock();
    assert!(executor
        .register_tool(fct_engine::ToolDefinition {
            name: contract.name().to_owned(),
            description: String::new(),
            input_schema: contract.input_schema().clone(),
            output_schema: Some(contract.output_schema().clone()),
        })
        .is_err());
    executor.register_contract(contract, String::new()).unwrap();
}

#[test]
fn valid_args_dispatched_once() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let c = stock();
    assert_eq!(serde_json::to_value(&c).unwrap(), fixture["descriptor"]);
    assert_eq!(c.schema_hash().unwrap(), fixture["schema_hash"]);
    assert!(ToolExecutor::new()
        .register_contract(c.clone(), String::new())
        .is_err());
    for row in fixture["args"].as_array().unwrap() {
        let v: Value = serde_json::from_str(row["raw"].as_str().unwrap()).unwrap();
        let ValueNode::Map(args) = node(&v) else {
            unreachable!()
        };
        let result = c.validate_arguments(&args.into_iter().collect());
        assert_eq!(row["accept"], result.is_ok(), "{v}");
        dispatch(&c, &v, result.as_ref().err().map(|e| e.path.as_str()));
    }
    for row in fixture["results"].as_array().unwrap() {
        assert_eq!(
            row["accept"],
            c.validate_result(&node(&row["value"])).is_ok()
        );
    }
}

#[test]
fn missing_extra_wrong_type_zero_calls() {
    let c = stock();
    for (args, path) in [
        (json!({"sku":"AB1","units":1}), "/lane"),
        (
            json!({"sku":"AB1","units":1,"lane":null,"SENSITIVE":true}),
            "",
        ),
        (json!({"sku":"AB1","units":1.0,"lane":null}), "/units"),
        (json!({"sku":"AB1","units":9,"lane":null}), "/units"),
        (json!({"sku":"SENSITIVE","units":1,"lane":null}), "/sku"),
        (json!({"sku":"AB1","units":1,"lane":"SENSITIVE"}), "/lane"),
    ] {
        dispatch(&c, &args, Some(path));
    }
}

fn single(ty: &str) -> ToolContract {
    contract(&format!(
        "{EDITION}@interface Stock\n  fn reserve(x: {ty}) -> int (effect=\"write\")\n"
    ))
}

#[test]
fn nested_schema_violations_zero_calls() {
    let c = single("struct {items: list<struct {count: int<min=1,max=4>}>, tags: map<string,list<bool<enum=[true]>>>} | null");
    let valid = json!({"x":{"items":[{"count":1},{"count":4}],"tags":{"ok":[true]}}});
    dispatch(&c, &valid, None);
    for (pointer, value, path) in [
        ("/x/items/1/count", json!(0), "/x/items/1/count"),
        ("/x/items/0", json!({}), "/x/items/0/count"),
        ("/x/items/0", json!({"count":1,"SENSITIVE":1}), "/x/items/0"),
        ("/x/tags", json!({"SENSITIVE":[false]}), "/x/tags"),
        ("/x/tags", json!([]), "/x/tags"),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        dispatch(&c, &bad, Some(path));
    }
}

#[test]
fn bad_union_members_zero_calls() {
    let c = single("list<int<enum=[1,3]> | string<pattern=\"^OK$\"> | null>");
    dispatch(&c, &json!({"x":[1,"OK",null,3]}), None);
    for v in [
        json!(1.0),
        json!(2),
        json!({}),
        json!(true),
        json!("SENSITIVE"),
    ] {
        dispatch(&c, &json!({"x":[1,v]}), Some("/x/1"));
    }
}

#[test]
fn invalid_constraints_cannot_be_silently_dropped() {
    for ty in [
        "int<min=4,max=3>",
        "int<min=1.1,max=1.9>",
        "int<min=1,min=2>",
        "int<enum=[]>",
        "int<enum=[1,1]>",
        "int<enum=[1.0]>",
        "int<enum=[1],min=2>",
        "float<enum=[1]>",
        "float<enum=[-0.0,0.0]>",
        "bool<enum=[1]>",
        "any<enum=[true]>",
        "string<min=0>",
        "int<unknown=1>",
        "int<min=9007199254740992>",
        "int<min=9223372036854775808>",
        "int<enum=[-9223372036854775809]>",
        "bool<max=1>",
        r#"string<pattern="(?i)red">"#,
        r#"string<pattern="a{256}">"#,
        r#"string<pattern="(?=x)">"#,
        r#"string<pattern="[a--b]">"#,
        r#"string<pattern="[z-a]">"#,
        r#"string<pattern="^OK$",enum=["ok"]>"#,
        "int<min=1> | float",
        "list<image>",
        "map<string,int<max=0> | int<min=1>>",
        "float<min=1.0e-999>",
        "float<min=1.0e999>",
        "struct { value: int<min=1>, value: int }",
    ] {
        for (input, output) in [(ty, "int"), ("int", ty)] {
            let src = format!(
                "{EDITION}@interface X\n  fn check(x: {input}) -> {output} (effect=\"read\")\n"
            );
            let err = fct_parser::parse_document(&src)
                .and_then(|doc| TypeChecker::new().validate(&doc).map_err(|e| e.to_string()))
                .unwrap_err();
            assert!(err.starts_with("F452"), "{ty}: {err}");
        }
    }
    for ty in ["int<>", "int<min=1,>", "string<enum=[1,]>", "int<min=$x>"] {
        let src = format!("{EDITION}@interface X\n  fn check(x: {ty}) -> int (effect=\"read\")\n");
        assert!(fct_parser::parse_document(&src)
            .unwrap_err()
            .starts_with("F003"));
    }
}

// An independent interpreter for the Appendix D subset generated below.
// A generic JSON Schema engine alone cannot distinguish 1 from 1.0.
fn schema_accepts(schema: &Value, value: &Value) -> bool {
    if let Some(n) = value.as_f64() {
        if n.abs() > 9007199254740991.0
            || schema["minimum"].as_f64().is_some_and(|lo| n < lo)
            || schema["maximum"].as_f64().is_some_and(|hi| n > hi)
        {
            return false;
        }
    }
    if schema.as_object().unwrap().is_empty() {
        return match value {
            Value::Array(xs) => xs.iter().all(|x| schema_accepts(schema, x)),
            Value::Object(m) => m.values().all(|x| schema_accepts(schema, x)),
            _ => true,
        };
    }
    if let Some(alternatives) = schema["oneOf"].as_array() {
        return alternatives
            .iter()
            .filter(|s| schema_accepts(s, value))
            .count()
            == 1;
    }
    if schema["enum"]
        .as_array()
        .is_some_and(|xs| !xs.contains(value))
    {
        return false;
    }
    match schema["type"].as_str().unwrap() {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64(),
        "number" => value.is_f64(),
        "string" => value.as_str().is_some_and(|s| {
            schema["pattern"]
                .as_str()
                .is_none_or(|p| regex::Regex::new(p).unwrap().is_match(s))
        }),
        "array" => value.as_array().is_some_and(|items| {
            if let Some(n) = schema["minItems"].as_u64() {
                assert_eq!(schema["maxItems"], n);
                assert_eq!(schema["items"], json!({"type":"number"}));
                return items.len() == n as usize
                    && items
                        .iter()
                        .all(|x| x.is_number() && schema_accepts(&json!({}), x));
            }
            items.iter().all(|x| schema_accepts(&schema["items"], x))
        }),
        "object" => value.as_object().is_some_and(|obj| {
            if let Some(fields) = schema["properties"].as_object() {
                assert_eq!(schema["additionalProperties"], false);
                return schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|key| obj.contains_key(key.as_str().unwrap()))
                    && obj
                        .iter()
                        .all(|(key, x)| fields.get(key).is_some_and(|s| schema_accepts(s, x)));
            }
            obj.values()
                .all(|x| schema_accepts(&schema["additionalProperties"], x))
        }),
        unknown => panic!("unhandled schema: {unknown}"),
    }
}

fn smaller(v: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    match v {
        Value::Array(xs) => {
            for (i, item) in xs.iter().enumerate() {
                let mut without = xs.clone();
                without.remove(i);
                out.push(Value::Array(without));
                for child in smaller(item) {
                    let mut next = v.clone();
                    next[i] = child;
                    out.push(next);
                }
            }
        }
        Value::Object(m) => {
            for (key, item) in m {
                let mut without = m.clone();
                without.remove(key);
                out.push(Value::Object(without));
                for child in smaller(item) {
                    let mut next = v.clone();
                    next[key] = child;
                    out.push(next);
                }
            }
        }
        Value::Null => return out,
        _ => {}
    }
    out.extend([Value::Null, json!(false), json!(0), json!(0.0), json!("")]);
    let rank = |x: &Value| (x.to_string().len(), x.to_string());
    out.retain(|x| rank(x) < rank(v));
    out.sort_by_key(rank);
    out
}

fn compare(c: &ToolContract, ty: &str, value: &Value) {
    let evaluate = |v: &Value| {
        let raw = node(v);
        let args = std::collections::HashMap::from([("x".to_owned(), raw.clone())]);
        [
            schema_accepts(c.input_schema(), &json!({"x":v})),
            schema_accepts(c.output_schema(), v),
            fct_validator::validate_tool_arguments(c.signature(), &args).is_ok(),
            c.validate_arguments(&args).is_ok(),
            fct_validator::validate_tool_result(c.signature(), &raw).is_ok(),
            c.validate_result(&raw).is_ok(),
        ]
    };
    let diverges = |v: &Value| {
        let checks = evaluate(v);
        checks.iter().any(|ok| *ok != checks[0])
    };
    if diverges(value) {
        let mut v = value.clone();
        while let Some(next) = smaller(&v).into_iter().find(&diverges) {
            v = next;
        }
        panic!(
            "reduced case: {ty}, x={v}, schema/FTS/compiled decisions: {:?}",
            evaluate(&v)
        );
    }
}

fn mirror(ty: &str) -> ToolContract {
    contract(&format!(
        "{EDITION}@interface Stock\n  fn reserve(x: {ty}) -> {ty} (effect=\"write\")\n"
    ))
}

#[test]
fn generated_values_agree_across_fts_schema_and_typed_dispatch() {
    let atoms = [
        json!(null),
        json!(false),
        json!(true),
        json!(-1),
        json!(0),
        json!(1),
        json!(2),
        json!(1.0),
        json!(-0.5),
        json!(0.5),
        json!(2.5),
        json!(""),
        json!("A"),
        json!("AB"),
        json!("xAB"),
        json!("AB\n"),
        json!("7"),
        json!(9007199254740991_i64),
        json!(9007199254740992_i64),
        json!(-9007199254740992.0),
    ];
    for ty in [
        "int",
        "float",
        "bool",
        "string",
        "null",
        "any",
        "int<enum=[-1,1]>",
        "float<min=-0.5,max=2.0>",
        "float<enum=[0.5,1.0]>",
        "bool<enum=[false]>",
        "null<enum=[null]>",
        r#"string<pattern="^[A-Z]{1,2}$">"#,
        r#"string<pattern="AB">"#,
        r#"string<enum=["","A"]> | int<min=1> | null"#,
        "embedding<size=2>",
        "list<float<max=1.0> | null>",
        "map<string,list<int<min=1>>>",
        "struct {n: int<min=1>, flag: bool | null} | null",
        "list<struct {n: int<max=1>, flag: bool<enum=[true]> | null}>",
    ] {
        let c = mirror(ty);
        for v in &atoms {
            for x in [
                v.clone(),
                json!([0, v]),
                json!({"q":[v]}),
                json!({"n":v}),
                json!({"n":v,"flag":null}),
                json!({"n":1,"flag":v}),
                json!({"n":1,"flag":null,"extra":v}),
                json!([{"n":v,"flag":true}]),
            ] {
                compare(&c, ty, &x);
            }
        }
        for v in [json!({}), json!([]), json!([1]), json!([1, 1, 1])] {
            compare(&c, ty, &v);
        }
    }
}

#[test]
fn generated_bounds_match_variable_constraints_and_handler_counts() {
    for lo in -2..=2 {
        for hi in lo..=2 {
            let ty = format!("int<min={lo},max={hi}>");
            let c = mirror(&ty);
            let callable = single(&ty);
            for n in -3..=3 {
                let expected = (lo..=hi).contains(&n);
                let src = format!("{EDITION}@var_types\n  x: {{ type: \"int\", min: {lo}, max: {hi} }}\n@vars\n  x: {n}\n");
                let doc = fct_parser::parse_document(&src).unwrap();
                assert_eq!(
                    TypeChecker::new().validate(&doc).is_ok(),
                    expected,
                    "{ty}: {n}"
                );
                assert_eq!(
                    schema_accepts(c.output_schema(), &json!(n)),
                    expected,
                    "{ty}: {n}"
                );
                compare(&c, &ty, &json!(n));
                dispatch(&callable, &json!({"x":n}), (!expected).then_some("/x"));
            }
        }
    }
}

#[test]
fn deterministic_diagnostic_order_and_paths_in_rust() {
    let c = contract(
        r#"@meta
  facet_version: "2.2.0-alpha.2"
@interface Stock
  fn reserve() -> struct { zed: list<map<string,int<min=1,max=5>>>, alpha: string } | null (effect="write")
"#,
    );
    let mut entries = [
        ("zSENSITIVE".to_owned(), node(&json!(9))),
        ("aSENSITIVE".to_owned(), node(&json!(0))),
    ];
    let diagnostic = |items| {
        let result = ValueNode::Map(OrderedMap::from([
            ("alpha".into(), node(&json!(true))),
            (
                "zed".into(),
                ValueNode::List(vec![
                    node(&json!({})),
                    ValueNode::Map(items),
                    node(&json!(null)),
                ]),
            ),
        ]));
        let err = c.validate_result(&result).unwrap_err();
        assert_eq!(err.path, "/zed/1");
        assert_eq!(err.constraint, Some("min"));
        let encoded = serde_json::to_string(&err).unwrap();
        assert!(!encoded.contains("SENSITIVE"));
        encoded
    };
    let first = diagnostic(OrderedMap::from(entries.clone()));
    entries.reverse();
    assert_eq!(first, diagnostic(OrderedMap::from(entries)));
}

#[test]
fn constrained_syntax_requires_explicit_hypervisor_preview() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let source = fixture["source"].as_str().unwrap();
    let legacy = source.strip_prefix(EDITION).unwrap();
    for prefix in ["", "@meta\n  facet_version: \"2.1.3\"\n"] {
        let doc = fct_parser::parse_document(&format!("{prefix}{legacy}")).unwrap();
        let error = TypeChecker::new().validate(&doc).unwrap_err();
        assert!(error.to_string().contains("F452"));
    }
    let doc = fct_parser::parse_document(source).unwrap();
    assert!(fct_validator::validate_document_with_profile(
        &doc,
        fct_validator::ValidationProfile::Core
    )
    .unwrap_err()
    .to_string()
    .contains("F801"));
}
