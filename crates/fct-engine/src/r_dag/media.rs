//! Appendix C host projection. Track declarations by value path, never by
//! global digest: two arguments may contain the same bytes under different limits.
use crate::{EngineError, EngineResult};
use fct_ast::{OrderedMap, ScalarValue, ValueNode};
use fct_validator::{FacetType, MultimodalType};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const SLOT: &str = "x.fct.media/1";

#[derive(Default, Clone)]
pub(super) struct Media(BTreeMap<Vec<String>, Vec<Value>>);

impl Media {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn extend(&mut self, prefix: &[&str], child: Self) {
        for (path, declarations) in child.0 {
            let key = prefix.iter().map(|s| s.to_string()).chain(path).collect();
            self.0.entry(key).or_default().extend(declarations);
        }
    }

    pub fn select(&self, path: &[&str]) -> Self {
        Self(
            self.0
                .iter()
                .filter(|(key, _)| key.get(..path.len()).is_some_and(|prefix| prefix == path))
                .map(|(key, decl)| (key[path.len()..].to_vec(), decl.clone()))
                .collect(),
        )
    }

    // Carry typed leaves through standard structural lenses. New computed
    // values take their declarations from the output signature instead.
    pub fn project(
        self,
        lens: &str,
        input: &ValueNode,
        named: &OrderedMap<String, ValueNode>,
    ) -> Self {
        if self.is_empty() {
            return self;
        }
        match (lens, input) {
            ("default", ValueNode::Scalar(ScalarValue::Null)) => self.select(&["args", "0"]),
            ("default", _) | ("ensure_list", ValueNode::List(_)) => self.select(&["input"]),
            ("ensure_list", _) => {
                let mut result = Media::default();
                result.extend(&["0"], self.select(&["input"]));
                result
            }
            ("values", ValueNode::Map(values)) => {
                let index: BTreeMap<_, _> =
                    values.keys().enumerate().map(|(i, k)| (k, i)).collect();
                self.relocate(|path| {
                    let i = index.get(path.first()?)?;
                    path[0] = i.to_string();
                    Some(())
                })
            }
            ("map", ValueNode::List(_)) => {
                let Some(ValueNode::String(field)) = named.get("field") else {
                    return Media::default();
                };
                self.relocate(|path| {
                    if path.get(1)? != field {
                        return None;
                    }
                    path.remove(1);
                    Some(())
                })
            }
            _ => Self::default(),
        }
    }

    // Stable list operations preserve the occurrence order of equal items.
    // Only inspect their materialized result, never replay the lens.
    pub fn reordered(self, before: &ValueNode, after: &ValueNode) -> EngineResult<Self> {
        let (ValueNode::List(src), ValueNode::List(dst)) = (before, after) else {
            return Ok(Self::default());
        };
        let identity =
            |item: &ValueNode| super::canonicalize_json(&super::value_node_to_json(item)?);
        let mut positions = BTreeMap::new();
        for (i, item) in src.iter().enumerate().rev() {
            positions
                .entry(identity(item)?)
                .or_insert_with(Vec::new)
                .push(i);
        }
        let mut dest = BTreeMap::new();
        for (i, item) in dst.iter().enumerate() {
            if let Some(old) = positions.get_mut(&identity(item)?).and_then(Vec::pop) {
                dest.insert(old.to_string(), i.to_string());
            }
        }
        Ok(self.relocate(|path| {
            path[0] = dest.get(path.first()?)?.clone();
            Some(())
        }))
    }

    fn relocate(self, mut f: impl FnMut(&mut Vec<String>) -> Option<()>) -> Self {
        Self(
            self.0
                .into_iter()
                .filter_map(|(mut path, decl)| {
                    if path.first()?.as_str() != "input" {
                        return None;
                    }
                    path.remove(0);
                    f(&mut path)?;
                    Some((path, decl))
                })
                .collect(),
        )
    }

    pub fn declare_signature(&mut self, ty: &str, value: &ValueNode) -> EngineResult<()> {
        if ty.contains("image") || ty.contains("audio") || ty.contains("embedding") {
            let parsed = fct_validator::checker::parse_type_expr(ty).map_err(|e| {
                EngineError::ConstraintViolation {
                    message: e.to_string(),
                }
            })?;
            self.declare(&parsed, value);
        }
        Ok(())
    }

    pub fn declare(&mut self, ty: &FacetType, value: &ValueNode) {
        use FacetType::{List, Map, Multimodal, Struct, Union};
        let mut child = |name: &str, ty: &FacetType, value: &ValueNode| {
            let mut media = Media::default();
            media.declare(ty, value);
            self.extend(&[name], media);
        };
        match (ty, value) {
            (Multimodal(media), _) => {
                let mut decl = match media {
                    MultimodalType::Image(i) => {
                        json!({"kind":"image", "format":i.format, "max_dim":i.max_dim})
                    }
                    MultimodalType::Audio(a) => {
                        json!({"kind":"audio", "format":a.format, "max_duration":a.max_duration})
                    }
                    MultimodalType::Embedding(e) => json!({"kind":"embedding", "size":e.size}),
                };
                decl.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                self.0.entry(Vec::new()).or_default().push(decl);
            }
            (List(item), ValueNode::List(items)) => {
                for (i, v) in items.iter().enumerate() {
                    child(&i.to_string(), item, v);
                }
            }
            (Map(item), ValueNode::Map(items)) => {
                for (k, v) in items {
                    child(k, item, v);
                }
            }
            (Struct(fields), ValueNode::Map(items)) => {
                for f in fields {
                    if let Some(v) = items.get(&f.name) {
                        child(&f.name, &f.field_type, v);
                    }
                }
            }
            (Union(members), _) => {
                for member in members {
                    if fct_validator::checker::matches_parsed_type(value, member).unwrap_or(false) {
                        self.declare(member, value);
                    }
                }
            }
            _ => {}
        }
    }

    // Resolve declarations against the already evaluated envelope. No source
    // evaluation, handler calls, or changes to Appendix F.3 evidence here.
    pub fn bind(&self, envelope: &mut Value) -> EngineResult<()> {
        if envelope["named_args"].get(SLOT).is_some() {
            return Err(EngineError::ConstraintViolation {
                message: "Reserved media cache argument".into(),
            });
        }
        if self.is_empty() {
            return Ok(());
        }
        let mut bindings = serde_json::Map::new();
        for (path, declarations) in &self.0 {
            let pointer = path
                .iter()
                .map(|s| format!("/{}", s.replace('~', "~0").replace('/', "~1")))
                .collect::<String>();
            let value =
                envelope
                    .pointer(&pointer)
                    .ok_or_else(|| EngineError::ConstraintViolation {
                        message: "Missing typed media value".into(),
                    })?;
            let mut unique = BTreeMap::new();
            for decl in declarations {
                if decl["kind"] != "embedding"
                    && (value["kind"] != decl["kind"]
                        || value["digest"]["algo"] != "sha256"
                        || value["digest"]["value"]
                            .as_str()
                            .is_none_or(|s| s.trim().is_empty()))
                {
                    return Err(EngineError::ConstraintViolation {
                        message: "A cached image or audio value requires a semantic SHA-256 digest"
                            .into(),
                    });
                }
                unique.insert(serde_json_canonicalizer::to_string(decl)?, decl.clone());
            }
            bindings.insert(pointer, Value::Array(unique.into_values().collect()));
        }
        envelope["named_args"][SLOT] = Value::Object(bindings);
        Ok(())
    }
}
