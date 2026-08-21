// ============================================================================
// UTILITY LENSES
// ============================================================================

use crate::{Lens, LensContext, LensError, LensResult, LensSignature, TrustLevel};
use fct_ast::{OrderedMap, ScalarValue, ValueNode};
use std::collections::HashMap;

/// default(value) - Return input if not null, else return default
pub struct DefaultLens;

impl Lens for DefaultLens {
    fn execute(
        &self,
        input: ValueNode,
        args: Vec<ValueNode>,
        _kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        match input {
            ValueNode::Scalar(ScalarValue::Null) => {
                if let Some(default_val) = args.first() {
                    Ok(default_val.clone())
                } else {
                    Err(LensError::ArgumentError {
                        message: "default() requires a default value argument".to_string(),
                    })
                }
            }
            other => Ok(other),
        }
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "default".to_string(),
            input_type: "any".to_string(),
            output_type: "any".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}

/// json(indent) - Format value as JSON
pub struct JsonLens;

/// Convert a FACET value into plain JSON.
///
/// Appendix A defines `json(indent: int = 0) -> string`, i.e. the JSON form of the
/// *value*. Serializing `ValueNode` directly would leak the compiler's internal
/// tagged representation (`{"kind":"Map","value":...}`) into rendered content.
fn value_node_to_json(value: &ValueNode) -> LensResult<serde_json::Value> {
    Ok(match value {
        ValueNode::String(s) => serde_json::Value::String(s.clone()),
        ValueNode::Scalar(ScalarValue::Null) => serde_json::Value::Null,
        ValueNode::Scalar(ScalarValue::Bool(b)) => serde_json::Value::Bool(*b),
        ValueNode::Scalar(ScalarValue::Int(i)) => serde_json::Value::Number((*i).into()),
        ValueNode::Scalar(ScalarValue::Float(f)) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| LensError::ExecutionError {
                message: format!("json(): non-finite float cannot be serialized: {}", f),
            })?,
        ValueNode::List(items) => serde_json::Value::Array(
            items
                .iter()
                .map(value_node_to_json)
                .collect::<LensResult<Vec<_>>>()?,
        ),
        ValueNode::Map(map) => {
            let mut obj = serde_json::Map::new();
            for (key, val) in map {
                obj.insert(key.clone(), value_node_to_json(val)?);
            }
            serde_json::Value::Object(obj)
        }
        other => {
            return Err(LensError::ExecutionError {
                message: format!(
                    "json(): value is not fully evaluated and cannot be serialized: {:?}",
                    other
                ),
            })
        }
    })
}

fn to_json_string(value: &serde_json::Value, indent: usize) -> LensResult<String> {
    if indent == 0 {
        return serde_json::to_string(value).map_err(|e| LensError::ExecutionError {
            message: format!("JSON serialization failed: {}", e),
        });
    }

    let spaces = " ".repeat(indent);
    let formatter = serde_json::ser::PrettyFormatter::with_indent(spaces.as_bytes());
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    serde::Serialize::serialize(value, &mut ser).map_err(|e| LensError::ExecutionError {
        message: format!("JSON serialization failed: {}", e),
    })?;
    String::from_utf8(buf).map_err(|e| LensError::ExecutionError {
        message: format!("JSON serialization produced invalid UTF-8: {}", e),
    })
}

impl Lens for JsonLens {
    fn execute(
        &self,
        input: ValueNode,
        args: Vec<ValueNode>,
        kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        // `indent` may be positional or named; default 0 means compact output.
        let indent_arg = kwargs.get("indent").or_else(|| args.first());
        let indent = match indent_arg {
            None => 0,
            Some(ValueNode::Scalar(ScalarValue::Int(n))) if *n >= 0 => *n as usize,
            Some(other) => {
                return Err(LensError::ArgumentError {
                    message: format!(
                        "json(indent=...) expects a non-negative int, got {:?}",
                        other
                    ),
                })
            }
        };

        let json_str = to_json_string(&value_node_to_json(&input)?, indent)?;
        Ok(ValueNode::String(json_str))
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "json".to_string(),
            input_type: "any".to_string(),
            output_type: "string".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}

/// json_parse() - Parse JSON string into structured data
pub struct JsonParseLens;

impl JsonParseLens {
    fn json_value_to_value_node(value: serde_json::Value) -> ValueNode {
        match value {
            serde_json::Value::Null => ValueNode::Scalar(ScalarValue::Null),
            serde_json::Value::Bool(b) => ValueNode::Scalar(ScalarValue::Bool(b)),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    ValueNode::Scalar(ScalarValue::Int(i))
                } else if let Some(f) = n.as_f64() {
                    ValueNode::Scalar(ScalarValue::Float(f))
                } else {
                    ValueNode::Scalar(ScalarValue::Null)
                }
            }
            serde_json::Value::String(s) => ValueNode::String(s),
            serde_json::Value::Array(arr) => {
                let items: Vec<ValueNode> = arr
                    .into_iter()
                    .map(Self::json_value_to_value_node)
                    .collect();
                ValueNode::List(items)
            }
            serde_json::Value::Object(obj) => {
                let map: OrderedMap<String, ValueNode> = obj
                    .into_iter()
                    .map(|(k, v)| (k, Self::json_value_to_value_node(v)))
                    .collect();
                ValueNode::Map(map)
            }
        }
    }
}

impl Lens for JsonParseLens {
    fn execute(
        &self,
        input: ValueNode,
        _args: Vec<ValueNode>,
        _kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        let json_str = match input {
            ValueNode::String(s) => s,
            other => {
                return Err(LensError::TypeMismatch {
                    expected: "string".to_string(),
                    got: format!("{:?}", other),
                })
            }
        };

        let json_value: serde_json::Value =
            serde_json::from_str(&json_str).map_err(|e| LensError::ExecutionError {
                message: format!("JSON parsing failed: {}", e),
            })?;

        Ok(Self::json_value_to_value_node(json_value))
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "json_parse".to_string(),
            input_type: "string".to_string(),
            output_type: "any".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}

/// url_encode() - Encode string for URL
pub struct UrlEncodeLens;

impl Lens for UrlEncodeLens {
    fn execute(
        &self,
        input: ValueNode,
        _args: Vec<ValueNode>,
        _kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        let input_str = match input {
            ValueNode::String(s) => s,
            other => {
                return Err(LensError::TypeMismatch {
                    expected: "string".to_string(),
                    got: format!("{:?}", other),
                })
            }
        };

        // URL encode using percent encoding
        let encoded = urlencoding::encode(&input_str).into_owned();
        Ok(ValueNode::String(encoded))
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "url_encode".to_string(),
            input_type: "string".to_string(),
            output_type: "string".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}

/// url_decode() - Decode URL-encoded string
pub struct UrlDecodeLens;

impl Lens for UrlDecodeLens {
    fn execute(
        &self,
        input: ValueNode,
        _args: Vec<ValueNode>,
        _kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        let input_str = match input {
            ValueNode::String(s) => s,
            other => {
                return Err(LensError::TypeMismatch {
                    expected: "string".to_string(),
                    got: format!("{:?}", other),
                })
            }
        };

        let decoded = urlencoding::decode(&input_str)
            .map_err(|e| LensError::ExecutionError {
                message: format!("URL decoding failed: {}", e),
            })?
            .into_owned();

        Ok(ValueNode::String(decoded))
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "url_decode".to_string(),
            input_type: "string".to_string(),
            output_type: "string".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}

/// hash(algorithm) - Generate hash of input string
/// Supported algorithms: "md5", "sha256" (default), "sha512"
pub struct HashLens;

impl Lens for HashLens {
    fn execute(
        &self,
        input: ValueNode,
        args: Vec<ValueNode>,
        _kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        use sha2::{Digest, Sha256, Sha512};

        let input_str = match input {
            ValueNode::String(s) => s,
            other => {
                return Err(LensError::TypeMismatch {
                    expected: "string".to_string(),
                    got: format!("{:?}", other),
                })
            }
        };

        // Get hash algorithm (default "sha256")
        let algorithm = if let Some(ValueNode::String(algo)) = args.first() {
            algo.as_str()
        } else {
            "sha256"
        };

        let hash_hex = match algorithm {
            "md5" => {
                let digest = md5::compute(input_str.as_bytes());
                format!("{:x}", digest)
            }
            "sha256" => {
                let mut hasher = Sha256::new();
                hasher.update(input_str.as_bytes());
                format!("{:x}", hasher.finalize())
            }
            "sha512" => {
                let mut hasher = Sha512::new();
                hasher.update(input_str.as_bytes());
                format!("{:x}", hasher.finalize())
            }
            _ => {
                return Err(LensError::ArgumentError {
                    message: format!(
                        "Unsupported hash algorithm: {}. Supported: md5, sha256, sha512",
                        algorithm
                    ),
                })
            }
        };

        Ok(ValueNode::String(hash_hex))
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "hash".to_string(),
            input_type: "string".to_string(),
            output_type: "string".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}

/// template(**kwargs) - Simple template rendering with variable substitution
/// Supports {{variable}} syntax
pub struct TemplateLens;

impl Lens for TemplateLens {
    fn execute(
        &self,
        input: ValueNode,
        _args: Vec<ValueNode>,
        kwargs: HashMap<String, ValueNode>,
        _ctx: &LensContext,
    ) -> LensResult<ValueNode> {
        let template_str = match input {
            ValueNode::String(s) => s,
            other => {
                return Err(LensError::TypeMismatch {
                    expected: "string".to_string(),
                    got: format!("{:?}", other),
                })
            }
        };

        let mut result = template_str.clone();

        // Replace {{variable}} patterns with kwargs values
        for (key, value) in kwargs.iter() {
            let placeholder = format!("{{{{{}}}}}", key);
            let replacement = match value {
                ValueNode::String(s) => s.clone(),
                ValueNode::Scalar(ScalarValue::Int(n)) => n.to_string(),
                ValueNode::Scalar(ScalarValue::Float(f)) => f.to_string(),
                ValueNode::Scalar(ScalarValue::Bool(b)) => b.to_string(),
                ValueNode::Scalar(ScalarValue::Null) => "null".to_string(),
                _ => format!("{:?}", value), // Fallback for complex types
            };
            result = result.replace(&placeholder, &replacement);
        }

        Ok(ValueNode::String(result))
    }

    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "template".to_string(),
            input_type: "string".to_string(),
            output_type: "string".to_string(),
            trust_level: TrustLevel::Pure,
            deterministic: true,
        }
    }
}
