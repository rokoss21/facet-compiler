use fct_ast::{ScalarValue, ValueNode};
use fct_validator::{ToolContract, TypeChecker};
use serde_json::{json, Value};

pub fn node(value: &Value) -> ValueNode {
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

pub fn contract(source: &str) -> ToolContract {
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
