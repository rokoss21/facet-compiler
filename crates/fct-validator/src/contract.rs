//! Shared Appendix D mapping. RFC 0002 descriptors are host data, not §18 fields.
use crate::refinement::{Refinement, Rules};
use crate::{ValidationError, ValidationResult};
use fct_ast::{Edition, FacetDocument, FunctionSignature, TypeNode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(crate) fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn is_valid_effect_class(effect: &str) -> bool {
    if matches!(
        effect,
        "read" | "write" | "external" | "payment" | "filesystem" | "network"
    ) {
        return true;
    }
    let mut parts = effect.split('.');
    parts.next() == Some("x")
        && parts.next().is_some_and(is_identifier)
        && parts.next().is_some_and(is_identifier)
        && parts.next().is_none()
}

fn invalid(reason: &str, location: &str) -> ValidationError {
    ValidationError::ConstraintViolation {
        constraint: reason.into(),
        value: location.into(),
    }
}

pub fn document_edition(doc: &FacetDocument) -> ValidationResult<Edition> {
    doc.edition()
        .map_err(|reason| invalid(reason, "facet_version"))
}

/// Only construct from a resolved declaration. Registration consumes the
/// descriptor, so caller-provided schema JSON cannot replace its FTS types.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ToolContract {
    profile: &'static str,
    facet_version: &'static str,
    name: String,
    effect: String,
    input_schema: Value,
    output_schema: Value,
    #[serde(skip)]
    signature: FunctionSignature,
    #[serde(skip)]
    pub(crate) rules: Rules,
}

impl ToolContract {
    pub fn from_signature(
        interface: &str,
        signature: &FunctionSignature,
    ) -> ValidationResult<Self> {
        Self::for_edition(interface, signature, Edition::Legacy)
    }

    pub fn for_edition(
        interface: &str,
        signature: &FunctionSignature,
        edition: Edition,
    ) -> ValidationResult<Self> {
        let name = format!("{interface}.{}", signature.name);
        if !is_identifier(interface) || !is_identifier(&signature.name) {
            return Err(invalid("Invalid interface or function identifier", &name));
        }
        let effect = signature
            .effect
            .as_deref()
            .filter(|s| is_valid_effect_class(s))
            .ok_or_else(|| ValidationError::InvalidEffectDeclaration {
                message: format!("Missing or invalid effect for {name}"),
            })?;
        if edition == Edition::Legacy && signature.has_constraints() {
            return Err(invalid(
                "Constrained interfaces require a FACET 2.2 preview edition",
                &name,
            ));
        }
        let mut rules = Rules::new();
        let output_schema = schema_at(&signature.return_type, "return", &mut rules)?;
        let input_schema = object_schema(
            signature.params.iter().map(|p| (&p.name, &p.type_node)),
            "",
            &mut rules,
        )?;
        let contract = Self {
            profile: "facet.tool-contract/1",
            facet_version: edition.version(),
            name,
            effect: effect.into(),
            input_schema,
            output_schema,
            signature: signature.clone(),
            rules,
        };
        if edition != Edition::Legacy {
            contract.validate_dispatch()?;
        }
        Ok(contract)
    }

    pub fn facet_version(&self) -> &'static str {
        self.facet_version
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn effect(&self) -> &str {
        &self.effect
    }
    pub fn input_schema(&self) -> &Value {
        &self.input_schema
    }
    pub fn output_schema(&self) -> &Value {
        &self.output_schema
    }
    pub fn signature(&self) -> &FunctionSignature {
        &self.signature
    }

    pub fn schema_hash(&self) -> Result<String, serde_json::Error> {
        let bytes = serde_json_canonicalizer::to_vec(self)?;
        Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
    }

    /// The v2.1.3 renderer preserves oneOf. The recorded dispatch profile
    /// additionally requires disjoint JSON kinds in both directions.
    pub fn validate_dispatch(&self) -> ValidationResult<()> {
        check_unions(&self.signature.return_type)?;
        for param in &self.signature.params {
            check_unions(&param.type_node)?;
        }
        Ok(())
    }
}

fn object_schema<'a>(
    fields: impl Iterator<Item = (&'a String, &'a TypeNode)>,
    prefix: &str,
    rules: &mut Rules,
) -> ValidationResult<Value> {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for (name, ty) in fields {
        if !is_identifier(name) || properties.contains_key(name) {
            return Err(invalid("Invalid or duplicate parameter or field", name));
        }
        properties.insert(
            name.clone(),
            schema_at(ty, &format!("{prefix}/{name}"), rules)?,
        );
        required.push(name);
    }
    Ok(
        json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false}),
    )
}

pub fn type_node_to_json_schema(ty: &TypeNode) -> ValidationResult<Value> {
    schema_at(ty, "", &mut Rules::new())
}

// A schema path never contains provider keys or concrete array indices.
fn schema_at(ty: &TypeNode, prefix: &str, rules: &mut Rules) -> ValidationResult<Value> {
    let unsupported = || {
        invalid(
            "Interface type is not mappable to JSON Schema",
            "Appendix D",
        )
    };
    Ok(match ty {
        TypeNode::Primitive(name) => match name.as_str() {
            "string" | "null" => json!({"type":name}),
            "int" => json!({"type":"integer"}),
            "float" => json!({"type":"number"}),
            "bool" => json!({"type":"boolean"}),
            "any" => json!({}),
            _ => return Err(unsupported()),
        },
        TypeNode::Constrained {
            primitive,
            constraints,
        } => {
            let mut schema = type_node_to_json_schema(&TypeNode::Primitive(primitive.clone()))?;
            let rule = Refinement::compile(primitive, constraints, &mut schema)?;
            rules.insert(prefix.to_owned(), rule);
            schema
        }
        TypeNode::Struct(fields) => object_schema(fields.iter(), prefix, rules)?,
        TypeNode::List(item) => {
            json!({"type":"array","items":schema_at(item, &format!("{prefix}/*"), rules)?})
        }
        TypeNode::Map(item) => {
            json!({"type":"object","additionalProperties":schema_at(item, &format!("{prefix}/*"), rules)?})
        }
        TypeNode::Union(types) if !types.is_empty() => {
            let members = types
                .iter()
                .enumerate()
                .map(|(i, member)| schema_at(member, &format!("{prefix}/{i}"), rules))
                .collect::<ValidationResult<Vec<_>>>()?;
            json!({"oneOf":members})
        }
        TypeNode::Embedding { size } if *size > 0 && (*size as u64) < (1_u64 << 53) => {
            json!({"type":"array", "items":{"type":"number"}, "minItems":size, "maxItems":size})
        }
        TypeNode::Image { .. }
        | TypeNode::Audio { .. }
        | TypeNode::Embedding { .. }
        | TypeNode::Union(_) => return Err(unsupported()),
    })
}

fn check_unions(ty: &TypeNode) -> ValidationResult<()> {
    match ty {
        TypeNode::Union(members) => {
            let mut kinds = HashSet::new();
            for member in members {
                let kind = match member {
                    TypeNode::Primitive(name)
                    | TypeNode::Constrained {
                        primitive: name, ..
                    } => match name.as_str() {
                        "int" | "float" => "number",
                        "any" => return Err(invalid("Overlapping union", "any")),
                        other => other,
                    },
                    TypeNode::List(_) | TypeNode::Embedding { .. } => "array",
                    TypeNode::Struct(_) | TypeNode::Map(_) => "object",
                    _ => return Err(invalid("Unsupported nested union member", "oneOf")),
                };
                if !kinds.insert(kind) {
                    return Err(invalid("Overlapping union", kind));
                }
                check_unions(member)?;
            }
        }
        TypeNode::Struct(fields) => {
            for field in fields.values() {
                check_unions(field)?;
            }
        }
        TypeNode::List(child) | TypeNode::Map(child) => check_unions(child)?,
        _ => {}
    }
    Ok(())
}
