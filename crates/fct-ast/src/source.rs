//! Source AST (§6). Entries are sequences, not dictionaries: two occurrences
//! can have the same decoded key but different spelling and source coordinates.
//! Only the compact execution tree folds these occurrences into ordered maps.
use super::{ImportNode, InterfaceNode, MapKeyKind, OrderedMap, ScalarValue, Span, VarRefNode};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FacetDocument {
    pub blocks: Vec<FacetNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "content")]
pub enum FacetNode {
    Block(FacetBlock),
    Import(ImportNode),
    Interface(InterfaceNode),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FacetBlock {
    pub name: String,
    pub attributes: OrderedMap<String, ValueNode>,
    pub body: Vec<BodyNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum BodyNode {
    KeyValue(KeyValueNode),
    ListItem(ListItemNode),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyValueNode {
    pub key: String,
    pub key_kind: MapKeyKind,
    pub value: ValueNode,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListItemNode {
    pub value: ValueNode,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind")]
pub enum ValueNode {
    Scalar {
        value: ScalarValue,
        span: Span,
    },
    String {
        value: String,
        span: Span,
    },
    Variable(VarRefNode),
    Pipeline(PipelineNode),
    List {
        items: Vec<ValueNode>,
        span: Span,
    },
    Map {
        entries: Vec<KeyValueNode>,
        span: Span,
    },
    Directive(DirectiveNode),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PipelineNode {
    pub initial: Box<ValueNode>,
    pub lenses: Vec<LensCallNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LensCallNode {
    pub name: String,
    pub args: Vec<ValueNode>,
    pub kwargs: OrderedMap<String, ValueNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DirectiveNode {
    pub name: String,
    pub args: OrderedMap<String, ValueNode>,
    pub span: Span,
}

fn lower_args(args: OrderedMap<String, ValueNode>) -> OrderedMap<String, super::ValueNode> {
    args.into_iter()
        .map(|(key, value)| (key, value.into()))
        .collect()
}

impl From<ValueNode> for super::ValueNode {
    fn from(node: ValueNode) -> Self {
        match node {
            ValueNode::Scalar { value, .. } => Self::Scalar(value),
            ValueNode::String { value, .. } => Self::String(value),
            ValueNode::Variable(reference) => {
                let mut name = reference.name;
                for segment in reference.path_segments {
                    name.push('.');
                    name.push_str(&segment);
                }
                Self::Variable(name)
            }
            ValueNode::List { items, .. } => {
                Self::List(items.into_iter().map(Into::into).collect())
            }
            ValueNode::Map { entries, .. } => Self::Map(
                entries
                    .into_iter()
                    .map(|entry| (entry.key, entry.value.into()))
                    .collect(),
            ),
            ValueNode::Directive(d) => Self::Directive(super::DirectiveNode {
                name: d.name,
                args: lower_args(d.args),
                span: d.span,
            }),
            ValueNode::Pipeline(p) => Self::Pipeline(super::PipelineNode {
                initial: Box::new((*p.initial).into()),
                lenses: p
                    .lenses
                    .into_iter()
                    .map(|call| super::LensCallNode {
                        name: call.name,
                        args: call.args.into_iter().map(Into::into).collect(),
                        kwargs: lower_args(call.kwargs),
                        span: call.span,
                    })
                    .collect(),
                span: p.span,
            }),
        }
    }
}

impl From<FacetBlock> for super::FacetBlock {
    fn from(block: FacetBlock) -> Self {
        Self {
            name: block.name,
            attributes: lower_args(block.attributes),
            body: block
                .body
                .into_iter()
                .map(|node| match node {
                    BodyNode::KeyValue(kv) => super::BodyNode::KeyValue(super::KeyValueNode {
                        key: kv.key,
                        key_kind: kv.key_kind,
                        value: kv.value.into(),
                        span: kv.span,
                    }),
                    BodyNode::ListItem(item) => super::BodyNode::ListItem(super::ListItemNode {
                        value: item.value.into(),
                        span: item.span,
                    }),
                })
                .collect(),
            span: block.span,
        }
    }
}
