//! Closed interface values (Appendix D), distinct from open struct assignability.
use crate::checker::scalar_type;
use crate::refinement::{Refinement, Rules};
use crate::ToolContract;
use fct_ast::{FunctionSignature, ScalarValue, TypeNode, ValueNode};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ToolViolation {
    pub path: String,
    pub expected: String,
    pub actual: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraint: Option<&'static str>,
}

impl std::fmt::Display for ToolViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = if self.path.is_empty() {
            "<root>"
        } else {
            &self.path
        };
        write!(f, "{path}: expected {}, got {}", self.expected, self.actual)?;
        if let Some(key) = self.constraint {
            write!(f, "; check the declared {key} constraint")?;
        }
        Ok(())
    }
}

impl std::error::Error for ToolViolation {}

fn ordered_values(
    map: &fct_ast::OrderedMap<String, ValueNode>,
) -> impl Iterator<Item = &ValueNode> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_unstable_by_key(|(key, _)| *key);
    entries.into_iter().map(|(_, value)| value)
}

fn mismatch(path: &str, expected: &str, actual: &str) -> ToolViolation {
    ToolViolation {
        path: path.into(),
        expected: expected.into(),
        actual: actual.into(),
        constraint: None,
    }
}

pub fn validate_json_domain(value: &ValueNode) -> Result<(), ToolViolation> {
    check(value, &TypeNode::Primitive("any".into()), "", "", None)
}

pub fn validate_tool_arguments(
    signature: &FunctionSignature,
    arguments: &HashMap<String, ValueNode>,
) -> Result<(), ToolViolation> {
    arguments_at(signature, arguments, None)
}

impl ToolContract {
    pub fn validate_arguments(
        &self,
        args: &HashMap<String, ValueNode>,
    ) -> Result<(), ToolViolation> {
        arguments_at(self.signature(), args, Some(&self.rules))
    }

    pub fn validate_result(&self, value: &ValueNode) -> Result<(), ToolViolation> {
        check(
            value,
            &self.signature().return_type,
            "",
            "return",
            Some(&self.rules),
        )
    }
}

fn arguments_at(
    signature: &FunctionSignature,
    arguments: &HashMap<String, ValueNode>,
    rules: Option<&Rules>,
) -> Result<(), ToolViolation> {
    for param in &signature.params {
        let path = format!("/{}", param.name);
        let value = arguments
            .get(&param.name)
            .ok_or_else(|| mismatch(&path, "required parameter", "missing"))?;
        check(value, &param.type_node, &path, &path, rules)?;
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
    check(value, &signature.return_type, "", "return", None)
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

fn check(
    value: &ValueNode,
    ty: &TypeNode,
    path: &str,
    schema: &str,
    rules: Option<&Rules>,
) -> Result<(), ToolViolation> {
    let actual = kind(value, path)?;
    let actual = actual.as_str();
    match ty {
        TypeNode::Primitive(name) if name == "any" => match value {
            ValueNode::Map(map) => {
                for item in ordered_values(map) {
                    check(item, ty, path, schema, rules).map_err(|err| ToolViolation {
                        path: path.into(),
                        ..err
                    })?;
                }
            }
            ValueNode::List(items) => {
                for (index, item) in items.iter().enumerate() {
                    check(item, ty, &format!("{path}/{index}"), schema, rules)?;
                }
            }
            _ => {}
        },
        TypeNode::Primitive(name) => {
            if scalar_type(value).is_none() || actual != name {
                return Err(mismatch(path, name, actual));
            }
        }
        TypeNode::Constrained {
            primitive,
            constraints,
        } => {
            if actual != primitive || scalar_type(value).is_none() {
                return Err(mismatch(path, primitive, actual));
            }
            // Standalone signature checks have no compiled descriptor.
            let standalone;
            let rule = match rules {
                Some(compiled) => compiled
                    .get(schema)
                    .ok_or_else(|| mismatch(path, "compiled constraint", actual))?,
                None => {
                    standalone =
                        Refinement::compile(primitive, constraints, &mut serde_json::json!({}))
                            .map_err(|_| mismatch(path, "valid constraint", actual))?;
                    &standalone
                }
            };
            if let Some(keyword) = rule.violation(value) {
                return Err(ToolViolation {
                    constraint: Some(keyword),
                    ..mismatch(path, primitive, actual)
                });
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
                check(item, field_type, &child, &format!("{schema}/{name}"), rules)?;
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
            let child_schema = format!("{schema}/*");
            for item in ordered_values(map) {
                check(item, item_type, path, &child_schema, rules).map_err(|err| {
                    ToolViolation {
                        path: path.into(),
                        ..err
                    }
                })?;
            }
        }
        TypeNode::List(item_type) => {
            let ValueNode::List(items) = value else {
                return Err(mismatch(path, "list", actual));
            };
            let child_schema = format!("{schema}/*");
            for (index, item) in items.iter().enumerate() {
                check(
                    item,
                    item_type,
                    &format!("{path}/{index}"),
                    &child_schema,
                    rules,
                )?;
            }
        }
        TypeNode::Union(members) => {
            let mut matched = false;
            let mut nested = None;
            for (i, member) in members.iter().enumerate() {
                match check(value, member, path, &format!("{schema}/{i}"), rules) {
                    Ok(()) if matched => return Err(mismatch(path, "one union member", actual)),
                    Ok(()) => matched = true,
                    Err(err)
                        if err.path != path
                            || err.constraint.is_some()
                            || matches!(
                                (actual, member),
                                ("object", TypeNode::Struct(_) | TypeNode::Map(_))
                                    | ("list", TypeNode::List(_) | TypeNode::Embedding { .. })
                            ) =>
                    {
                        nested = Some(err)
                    }
                    Err(_) => {}
                }
            }
            if !matched {
                return Err(nested.unwrap_or_else(|| mismatch(path, "one union member", actual)));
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
