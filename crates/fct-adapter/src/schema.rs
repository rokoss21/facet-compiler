//! Accept the shape emitted by the Appendix D projector. This is not an
//! argument validator: the original typed descriptor still owns dispatch.
use crate::{AdapterError, AdapterResult};
use fct_render::ParametersSchema;
use serde_json::{Map, Value};
use std::collections::HashSet;

pub(super) fn identifier(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn fields<'a>(properties: &Map<String, Value>, required: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    for name in required {
        if !identifier(name) || !properties.contains_key(name) || !seen.insert(name) {
            return false;
        }
    }
    seen.len() == properties.len()
}

fn unsupported() -> AdapterError {
    AdapterError::UnsupportedRequest("parameters outside the Appendix D projection".into())
}

pub(super) fn check(schema: &ParametersSchema) -> AdapterResult<()> {
    if schema.schema_type != "object"
        || !fields(
            &schema.properties,
            schema.required.iter().map(String::as_str),
        )
    {
        return Err(unsupported());
    }
    let mut pending: Vec<_> = schema.properties.values().collect();
    while let Some(value) = pending.pop() {
        let node = value.as_object().ok_or_else(unsupported)?;
        if node.is_empty() {
            continue;
        } // any
        if let Some(branches) = node.get("oneOf") {
            let members = branches.as_array().ok_or_else(unsupported)?;
            if node.len() != 1 || members.is_empty() {
                return Err(unsupported());
            }
            pending.extend(members);
            continue;
        }
        let kind = value["type"].as_str().ok_or_else(unsupported)?;
        match kind {
            "object" if node.len() == 2 && node.contains_key("additionalProperties") => {
                pending.push(&value["additionalProperties"]);
            }
            "object" => {
                let props = value["properties"].as_object().ok_or_else(unsupported)?;
                let names = value["required"].as_array().ok_or_else(unsupported)?;
                if node.len() != 4
                    || value["additionalProperties"] != false
                    || !fields(props, names.iter().map(|v| v.as_str().unwrap_or_default()))
                {
                    return Err(unsupported());
                }
                pending.extend(props.values());
            }
            "array" => {
                let items = node.get("items").ok_or_else(unsupported)?;
                if node.len() != 2 {
                    // Only fixed-size numeric embeddings carry length bounds.
                    if node.len() != 4
                        || !value["minItems"]
                            .as_u64()
                            .is_some_and(|n| n > 0 && n < (1 << 53))
                        || value["minItems"] != value["maxItems"]
                        || items != &serde_json::json!({"type":"number"})
                    {
                        return Err(unsupported());
                    }
                }
                pending.push(items);
            }
            "integer" | "number" | "boolean" | "string" | "null" => {
                for (key, rule) in node {
                    let valid = match key.as_str() {
                        "type" => true,
                        "minimum" | "maximum" => {
                            matches!(kind, "integer" | "number") && rule.is_number()
                        }
                        "pattern" => kind == "string" && rule.is_string(),
                        "enum" => rule.as_array().is_some_and(|a| {
                            !a.is_empty()
                                && a.iter().all(|v| match kind {
                                    "integer" => v.is_i64() || v.is_u64(),
                                    "number" => v.is_number(),
                                    "boolean" => v.is_boolean(),
                                    "string" => v.is_string(),
                                    "null" => v.is_null(),
                                    _ => false,
                                })
                        }),
                        _ => false,
                    };
                    if !valid {
                        return Err(unsupported());
                    }
                }
            }
            _ => return Err(unsupported()),
        }
    }
    Ok(())
}
