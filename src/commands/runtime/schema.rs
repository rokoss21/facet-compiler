//! Host-only schema preflight. Walk the compiled tree, never expand a reference graph.
use super::{Runtime, RuntimeError};
use serde_json::{Map, Value};
use std::collections::HashSet;

impl Runtime {
    /// Check an exported argument schema and, if supplied, a result schema.
    /// Returns JCS bytes of the compiled descriptor and its §13.7 digest, not a grant.
    pub fn verify_tool_schema(
        &self,
        name: &str,
        input_schema: &[u8],
        output_schema: Option<&[u8]>,
    ) -> Result<Vec<u8>, RuntimeError> {
        if self.compiled.payload.metadata.facet_version != fct_ast::PREVIEW_VERSION {
            return Err(RuntimeError::Tool);
        }
        let executor = self.compiled.executor().map_err(|_| RuntimeError::Tool)?;
        let contract = executor.contract(name).ok_or(RuntimeError::Tool)?;
        verify(input_schema, contract.input_schema())?;
        if let Some(raw) = output_schema {
            verify(raw, contract.output_schema())?;
        }
        let schema_hash = contract.schema_hash().map_err(|_| RuntimeError::Internal)?;
        serde_json_canonicalizer::to_vec(&serde_json::json!({
            "descriptor": contract,
            "schema_hash": schema_hash,
            "output_checked": output_schema.is_some()
        }))
        .map_err(|_| RuntimeError::Internal)
    }
}

fn verify(raw: &[u8], expected: &Value) -> Result<(), RuntimeError> {
    let mut schema = fct_adapter::decode_json(raw).map_err(|_| RuntimeError::Schema)?;
    let root = schema.as_object_mut().ok_or(RuntimeError::Schema)?;
    let defs = match root.remove("$defs") {
        Some(Value::Object(defs)) => defs,
        None => Map::new(),
        _ => return Err(RuntimeError::Schema),
    };
    let mut used = HashSet::new();
    if !matches_schema(&schema, expected, &defs, &mut used) || used.len() != defs.len() {
        return Err(RuntimeError::Schema);
    }
    Ok(())
}

fn matches_schema<'a>(
    export: &'a Value,
    expected: &Value,
    defs: &'a Map<String, Value>,
    used: &mut HashSet<&'a str>,
) -> bool {
    let (Some(node), Some(target)) = (export.as_object(), expected.as_object()) else {
        return false;
    };
    let fields = node
        .iter()
        .filter(|(k, v)| !matches!(k.as_str(), "title" | "description") || !v.is_string());
    if let Some(reference) = node.get("$ref") {
        let Some(name) = reference.as_str().and_then(|s| s.strip_prefix("#/$defs/")) else {
            return false;
        };
        if !fct_ast::lens_signatures::is_identifier(name) || fields.count() != 1 {
            return false;
        }
        // Only direct references to concrete definitions. Recursive structures cannot
        // match a finite compiled tree; every further hop must consume a child.
        used.insert(name);
        return defs.get(name).is_some_and(|def| {
            def.get("$ref").is_none() && matches_schema(def, expected, defs, used)
        });
    }

    // Only registered contracts reach here: §13.5 enforces disjoint JSON kinds.
    if node.contains_key("anyOf") && node.contains_key("oneOf") {
        return false;
    }
    let mut count = 0;
    for (key, value) in fields {
        count += 1;
        let key = if key == "anyOf" {
            "oneOf"
        } else {
            key.as_str()
        };
        let Some(bound) = target.get(key) else {
            return false;
        };
        let matches = match key {
            "properties" => value.as_object().is_some_and(|properties| {
                bound.as_object().is_some_and(|declared| {
                    properties.len() == declared.len()
                        && properties.iter().all(|(name, child)| {
                            declared
                                .get(name)
                                .is_some_and(|ty| matches_schema(child, ty, defs, used))
                        })
                })
            }),
            "oneOf" => value.as_array().is_some_and(|branches| {
                bound.as_array().is_some_and(|types| {
                    branches.len() == types.len()
                        && branches
                            .iter()
                            .zip(types)
                            .all(|(child, ty)| matches_schema(child, ty, defs, used))
                })
            }),
            "items" | "additionalProperties" if bound.is_object() => {
                matches_schema(value, bound, defs, used)
            }
            _ => value == bound,
        };
        if !matches {
            return false;
        }
    }
    count == target.len()
}
