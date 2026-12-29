//! FACET 2.2 §13.4: compile primitive constraints before exposing a tool.
use crate::{checker::scalar_type, TypeConstraints, ValidationError, ValidationResult};
use fct_ast::{ScalarValue, ValueNode};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

fn invalid(reason: &str) -> ValidationError {
    ValidationError::ConstraintViolation {
        constraint: reason.into(),
        value: "interface type".into(),
    }
}

fn literal(node: &ValueNode) -> ValidationResult<Value> {
    const LIMIT: i64 = (1 << 53) - 1;
    Ok(match node {
        ValueNode::String(s) => json!(s),
        ValueNode::Scalar(ScalarValue::Bool(b)) => json!(b),
        ValueNode::Scalar(ScalarValue::Null) => Value::Null,
        ValueNode::Scalar(ScalarValue::Int(n)) if (-LIMIT..=LIMIT).contains(n) => json!(n),
        ValueNode::Scalar(ScalarValue::Float(n)) if n.abs() <= LIMIT as f64 => json!(n),
        _ => return Err(invalid("Expected an interoperable scalar literal")),
    })
}

fn pattern(source: &str) -> ValidationResult<Regex> {
    // Keep the portable grammar narrower than the host regex dialect.
    static GRAMMAR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^\^?(?:(?:[a-zA-Z0-9_ -]|\[[a-zA-Z0-9_ -]+\])(?:[?*+]|\{[0-9]+(?:,[0-9]+)?\})?)+\$?$",
        )
        .unwrap()
    });
    if source.len() > 256
        || !GRAMMAR.is_match(source)
        || source
            .split('[')
            .skip(1)
            .any(|s| s.split(']').next().unwrap_or_default().contains("--"))
        || source.split('{').skip(1).any(|s| {
            s.split('}')
                .next()
                .unwrap_or_default()
                .split(',')
                .any(|n| n.parse::<u8>().is_err())
        })
    {
        return Err(invalid("Unsupported interface pattern"));
    }
    Regex::new(source).map_err(|_| invalid("Invalid interface pattern"))
}

pub(crate) type Rules = std::collections::HashMap<String, Refinement>;

#[derive(Debug, Clone)]
pub(crate) struct Refinement {
    rules: TypeConstraints,
    pattern: Option<Regex>,
}

impl Refinement {
    pub(crate) fn compile(
        primitive: &str,
        entries: &[(String, ValueNode)],
        schema: &mut Value,
    ) -> ValidationResult<Self> {
        if entries.is_empty() || !matches!(primitive, "int" | "float" | "bool" | "null" | "string")
        {
            return Err(invalid("Expected a constrained primitive"));
        }
        let mut rules = TypeConstraints::new();
        let mut regex = None;
        let mut enumeration = None;
        for (key, node) in entries {
            let keyword = match key.as_str() {
                "min" => "minimum",
                "max" => "maximum",
                "enum" => "enum",
                "pattern" => "pattern",
                _ => return Err(invalid("Unknown constraint")),
            };
            if schema.get(keyword).is_some() {
                return Err(invalid("Duplicate constraint"));
            }
            schema[keyword] = match (keyword, node) {
                ("minimum" | "maximum", _) if matches!(primitive, "int" | "float") => {
                    let bound = literal(node)?;
                    let n = bound
                        .as_f64()
                        .ok_or_else(|| invalid("Expected a numeric bound"))?;
                    if keyword == "minimum" {
                        rules.min = Some(n)
                    } else {
                        rules.max = Some(n)
                    }
                    bound
                }
                ("pattern", ValueNode::String(s)) if primitive == "string" => {
                    regex = Some(pattern(s)?);
                    json!(s)
                }
                ("enum", ValueNode::List(values)) if !values.is_empty() => {
                    enumeration = Some(values);
                    Value::Array(
                        values
                            .iter()
                            .map(literal)
                            .collect::<ValidationResult<_>>()?,
                    )
                }
                _ => return Err(invalid("Constraint does not apply to this primitive")),
            };
        }
        if let (Some(lo), Some(hi)) = (rules.min, rules.max) {
            if lo > hi || (primitive == "int" && lo.ceil() > hi.floor()) {
                return Err(invalid("Empty numeric range"));
            }
        }
        let mut compiled = Self {
            rules,
            pattern: regex,
        };
        if let Some(values) = enumeration {
            let mut seen = std::collections::HashSet::new();
            for v in values {
                let key = serde_json_canonicalizer::to_vec(&literal(v)?)
                    .map_err(|_| invalid("Invalid enum literal"))?;
                if scalar_type(v).is_none_or(|t| t.to_string() != primitive)
                    || !seen.insert(key)
                    || compiled.violation(v).is_some()
                {
                    return Err(invalid("Duplicate or incompatible enum literal"));
                }
            }
            compiled.rules.enum_values = Some(values.clone());
        }
        Ok(compiled)
    }

    // Never propagate raw constraint errors: they may contain both the value and the rule.
    pub(crate) fn violation(&self, value: &ValueNode) -> Option<&'static str> {
        if let (Some(pattern), ValueNode::String(s)) = (&self.pattern, value) {
            if !pattern.is_match(s) {
                return Some("pattern");
            }
        }
        if self.rules.validate_enum_value(value).is_err() {
            return Some("enum");
        }
        let number = match value {
            ValueNode::Scalar(ScalarValue::Int(n)) => *n as f64,
            ValueNode::Scalar(ScalarValue::Float(n)) => *n,
            _ => return None,
        };
        self.rules.bound_violation(number).map(|(key, _)| key)
    }
}
