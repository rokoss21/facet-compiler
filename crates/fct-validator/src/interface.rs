//! Closed interface values (Appendix D), distinct from open struct assignability.
use crate::checker::scalar_type;
use fct_ast::{FunctionSignature, ScalarValue, TypeNode, ValueNode};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, thiserror::Error)]
#[error("{path}: expected {expected}, got {actual}")]
pub struct ToolViolation {
    pub path: String,
    pub expected: String,
    pub actual: String,
}

fn mismatch(path: &str, expected: &str, actual: &str) -> ToolViolation {
    ToolViolation {
        path: path.into(),
        expected: expected.into(),
        actual: actual.into(),
    }
}

pub fn validate_json_domain(value: &ValueNode) -> Result<(), ToolViolation> {
    check(value, &TypeNode::Primitive("any".into()), "")
}

pub fn validate_tool_arguments(
    signature: &FunctionSignature,
    arguments: &HashMap<String, ValueNode>,
) -> Result<(), ToolViolation> {
    for param in &signature.params {
        let path = format!("/{}", param.name);
        let value = arguments
            .get(&param.name)
            .ok_or_else(|| mismatch(&path, "required parameter", "missing"))?;
        check(value, &param.type_node, &path)?;
    }
    if arguments.len() != signature.params.len() {
        return Err(mismatch("", "declared parameters", "extra field"));
    }
    Ok(())
}

pub fn validate_tool_result(
    signature: &FunctionSignature,
    value: &ValueNode,
) -> Result<(), ToolViolation> {
    check(value, &signature.return_type, "")
}

// Recorded calls cross JSON number implementations. Reject integral values
// outside the interoperable range, including those already decoded as floats.
fn kind(value: &ValueNode, path: &str) -> Result<String, ToolViolation> {
    const MAX_INT: i64 = (1 << 53) - 1;
    match value {
        ValueNode::Scalar(ScalarValue::Int(i)) if !(-MAX_INT..=MAX_INT).contains(i) => {
            Err(mismatch(path, "safe integer", "out-of-range int"))
        }
        ValueNode::Scalar(ScalarValue::Float(f)) if !f.is_finite() || f.abs() > MAX_INT as f64 => {
            Err(mismatch(path, "finite safe number", "out-of-range float"))
        }
        ValueNode::Map(_) => Ok("object".into()),
        ValueNode::List(_) => Ok("list".into()),
        _ => scalar_type(value)
            .map(|ty| ty.to_string())
            .ok_or_else(|| mismatch(path, "JSON value", "non-JSON value")),
    }
}

fn check(value: &ValueNode, ty: &TypeNode, path: &str) -> Result<(), ToolViolation> {
    let actual = kind(value, path)?;
    let actual = actual.as_str();
    match ty {
        TypeNode::Primitive(name) if name == "any" => match value {
            ValueNode::Map(map) => {
                for item in map.values() {
                    check(item, ty, path)?;
                }
            }
            ValueNode::List(items) => {
                for (index, item) in items.iter().enumerate() {
                    check(item, ty, &format!("{path}/{index}"))?;
                }
            }
            _ => {}
        },
        TypeNode::Primitive(name) => {
            if scalar_type(value).is_none() || actual != name {
                return Err(mismatch(path, name, actual));
            }
        }
        TypeNode::Struct(fields) => {
            let ValueNode::Map(map) = value else {
                return Err(mismatch(path, "struct", actual));
            };
            for (name, field_type) in fields {
                let child = format!("{path}/{name}");
                let item = map
                    .get(name)
                    .ok_or_else(|| mismatch(&child, "required field", "missing"))?;
                check(item, field_type, &child)?;
            }
            if fields.len() != map.len() {
                return Err(mismatch(path, "declared fields", "extra field"));
            }
        }
        TypeNode::Map(item_type) => {
            let ValueNode::Map(map) = value else {
                return Err(mismatch(path, "map", actual));
            };
            // Map keys are user data. Only disclose the trusted container path.
            for item in map.values() {
                check(item, item_type, path)?;
            }
        }
        TypeNode::List(item_type) => {
            let ValueNode::List(items) = value else {
                return Err(mismatch(path, "list", actual));
            };
            for (index, item) in items.iter().enumerate() {
                check(item, item_type, &format!("{path}/{index}"))?;
            }
        }
        TypeNode::Union(members) => {
            if members
                .iter()
                .filter(|member| check(value, member, path).is_ok())
                .take(2)
                .count()
                != 1
            {
                return Err(mismatch(path, "one union member", actual));
            }
        }
        TypeNode::Embedding { size } => {
            let ValueNode::List(items) = value else {
                return Err(mismatch(path, "embedding", actual));
            };
            if *size == 0 || items.len() != *size {
                return Err(mismatch(
                    path,
                    &format!("embedding<size={size}>"),
                    "wrong length",
                ));
            }
            for (index, item) in items.iter().enumerate() {
                let child = format!("{path}/{index}");
                let element = kind(item, &child)?;
                if !matches!(element.as_str(), "int" | "float") {
                    return Err(mismatch(&child, "number", &element));
                }
            }
        }
        TypeNode::Image { .. } | TypeNode::Audio { .. } => {
            return Err(mismatch(path, "mappable interface type", actual));
        }
    }
    Ok(())
}
