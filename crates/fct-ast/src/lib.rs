use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub type OrderedMap<K, V> = IndexMap<K, V>;
pub const FACET_VERSION: &str = "2.1.3";
pub const ALPHA1_VERSION: &str = "2.2.0-alpha.1";
pub const ALPHA2_VERSION: &str = "2.2.0-alpha.2";
pub const ALPHA3_VERSION: &str = "2.2.0-alpha.3";
pub const ALPHA4_VERSION: &str = "2.2.0-alpha.4";
pub const ALPHA5_VERSION: &str = "2.2.0-alpha.5";
pub const ALPHA6_VERSION: &str = "2.2.0-alpha.6";
pub const ALPHA7_VERSION: &str = "2.2.0-alpha.7";
pub const ALPHA8_VERSION: &str = "2.2.0-alpha.8";
pub const ALPHA9_VERSION: &str = "2.2.0-alpha.9";
pub const ALPHA10_VERSION: &str = "2.2.0-alpha.10";
pub const ALPHA11_VERSION: &str = "2.2.0-alpha.11";
pub const PREVIEW_VERSION: &str = "2.2.0-alpha.12";
pub const PREVIEW_POLICY_VERSION: &str = "2";
pub const POLICY_VERSION: &str = "1";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Edition {
    #[default]
    Legacy,
    Alpha1,
    Alpha2,
    Alpha3,
    Alpha4,
    Alpha5,
    Alpha6,
    Alpha7,
    Alpha8,
    Alpha9,
    Alpha10,
    Alpha11,
    Preview,
}

impl Edition {
    pub fn policy_version(self) -> &'static str {
        match self {
            Self::Preview => PREVIEW_POLICY_VERSION,
            Self::Legacy
            | Self::Alpha1
            | Self::Alpha2
            | Self::Alpha3
            | Self::Alpha4
            | Self::Alpha5
            | Self::Alpha6
            | Self::Alpha7
            | Self::Alpha8
            | Self::Alpha9
            | Self::Alpha10
            | Self::Alpha11 => POLICY_VERSION,
        }
    }

    pub fn requires_explicit_exposure(self) -> bool {
        self.policy_version() != POLICY_VERSION
    }

    pub fn uses_v2_lens_catalog(self) -> bool {
        matches!(self, Self::Alpha11 | Self::Preview)
    }

    pub fn from_version(value: &str) -> Option<Self> {
        match value {
            FACET_VERSION => Some(Self::Legacy),
            ALPHA1_VERSION => Some(Self::Alpha1),
            ALPHA2_VERSION => Some(Self::Alpha2),
            ALPHA3_VERSION => Some(Self::Alpha3),
            ALPHA4_VERSION => Some(Self::Alpha4),
            ALPHA5_VERSION => Some(Self::Alpha5),
            ALPHA6_VERSION => Some(Self::Alpha6),
            ALPHA7_VERSION => Some(Self::Alpha7),
            ALPHA8_VERSION => Some(Self::Alpha8),
            ALPHA9_VERSION => Some(Self::Alpha9),
            ALPHA10_VERSION => Some(Self::Alpha10),
            ALPHA11_VERSION => Some(Self::Alpha11),
            PREVIEW_VERSION => Some(Self::Preview),
            _ => None,
        }
    }

    pub fn version(self) -> &'static str {
        match self {
            Self::Legacy => FACET_VERSION,
            Self::Alpha1 => ALPHA1_VERSION,
            Self::Alpha2 => ALPHA2_VERSION,
            Self::Alpha3 => ALPHA3_VERSION,
            Self::Alpha4 => ALPHA4_VERSION,
            Self::Alpha5 => ALPHA5_VERSION,
            Self::Alpha6 => ALPHA6_VERSION,
            Self::Alpha7 => ALPHA7_VERSION,
            Self::Alpha8 => ALPHA8_VERSION,
            Self::Alpha9 => ALPHA9_VERSION,
            Self::Alpha10 => ALPHA10_VERSION,
            Self::Alpha11 => ALPHA11_VERSION,
            Self::Preview => PREVIEW_VERSION,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FacetDocument {
    pub blocks: Vec<FacetNode>,
    pub span: Span,
}

impl FacetDocument {
    /// Read before merging singleton blocks so no selector can be overwritten.
    pub fn declared_edition(&self) -> Result<Option<Edition>, &'static str> {
        let mut selected = None;
        for block in &self.blocks {
            let FacetNode::Meta(meta) = block else {
                continue;
            };
            for node in &meta.body {
                let BodyNode::KeyValue(kv) = node else {
                    continue;
                };
                if kv.key != "facet_version" {
                    continue;
                }
                if selected.is_some() {
                    return Err("Duplicate facet_version");
                }
                selected = Some(match &kv.value {
                    ValueNode::String(v) => {
                        Edition::from_version(v).ok_or("Unsupported facet_version")?
                    }
                    _ => return Err("Unsupported facet_version"),
                });
            }
        }
        Ok(selected)
    }

    pub fn edition(&self) -> Result<Edition, &'static str> {
        Ok(self.declared_edition()?.unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content")]
pub enum FacetNode {
    Meta(FacetBlock),
    System(FacetBlock),
    User(FacetBlock),
    Assistant(FacetBlock),
    Vars(FacetBlock),
    VarTypes(FacetBlock),
    Context(FacetBlock),
    Policy(FacetBlock),
    Import(ImportNode),
    Interface(InterfaceNode),
    Test(TestBlock),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FacetBlock {
    pub name: String,
    pub attributes: OrderedMap<String, ValueNode>,
    pub body: Vec<BodyNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportNode {
    pub path: String,
    pub span: Span,
}

/// Normative AST alias for import directives (`@import`).
pub type ImportDirectiveNode = ImportNode;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterfaceNode {
    pub name: String,
    pub functions: Vec<FunctionSignature>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionSignature {
    pub name: String,
    pub params: Vec<Parameter>,
    pub return_type: TypeNode,
    pub effect: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    pub type_node: TypeNode,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestBlock {
    pub name: String,
    pub vars: OrderedMap<String, ValueNode>,
    #[serde(default)]
    pub input: OrderedMap<String, ValueNode>,
    pub mocks: Vec<MockDefinition>,
    pub assertions: Vec<Assertion>,
    pub body: Vec<BodyNode>, // Keep for backward compatibility
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MockDefinition {
    pub target: String, // e.g., "WeatherAPI.get_current"
    pub return_value: ValueNode,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assertion {
    pub kind: AssertionKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content")]
pub enum AssertionKind {
    Contains { target: String, text: String },
    NotContains { target: String, text: String },
    Equals { target: String, expected: ValueNode },
    NotEquals { target: String, expected: ValueNode },
    LessThan { field: String, value: f64 },
    GreaterThan { field: String, value: f64 },
    Sentiment { target: String, expected: String },
    Matches { target: String, pattern: String },
    NotMatches { target: String, pattern: String },
    True { target: String },
    False { target: String },
    Null { target: String },
    NotNull { target: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BodyNode {
    KeyValue(KeyValueNode),
    ListItem(ListItemNode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MapKeyKind {
    #[default]
    Identifier,
    String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyValueNode {
    pub key: String,
    #[serde(default)]
    pub key_kind: MapKeyKind,
    pub value: ValueNode,
    pub span: Span,
}

/// Ordered map node used by normative AST model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapNode {
    pub entries: OrderedMap<String, ValueNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListItemNode {
    pub value: ValueNode,
    pub span: Span,
}

/// Ordered list node used by normative AST model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListNode {
    pub items: Vec<ValueNode>,
    pub span: Span,
}

/// Structured variable reference node (`$name.path.to.field`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VarRefNode {
    pub name: String,
    pub path_segments: Vec<String>,
    pub span: Span,
}

impl VarRefNode {
    pub fn from_dotted(var_ref: &str, span: Span) -> Self {
        let trimmed = var_ref.strip_prefix('$').unwrap_or(var_ref);
        let mut parts = trimmed.split('.');
        let name = parts.next().unwrap_or_default().to_string();
        let path_segments = parts.map(ToString::to_string).collect();
        Self {
            name,
            path_segments,
            span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value")]
pub enum ValueNode {
    Scalar(ScalarValue),
    String(String),
    Variable(String), // $foo.bar
    Pipeline(PipelineNode),
    List(Vec<ValueNode>),
    Map(OrderedMap<String, ValueNode>),
    Directive(DirectiveNode),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ScalarValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineNode {
    pub initial: Box<ValueNode>,
    pub lenses: Vec<LensCallNode>,
    pub span: Span,
}

/// Normative AST alias for lens pipelines.
pub type LensPipelineNode = PipelineNode;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LensCallNode {
    pub name: String,
    pub args: Vec<ValueNode>,
    pub kwargs: OrderedMap<String, ValueNode>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectiveNode {
    pub name: String,
    pub args: OrderedMap<String, ValueNode>,
    pub span: Span,
}

/// Normative AST alias for `@input(...)` directive-expressions.
pub type InputExprNode = DirectiveNode;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypeNode {
    Primitive(String),
    Constrained {
        primitive: String,
        // Keep duplicate names visible until Phase 2.
        constraints: Vec<(String, ValueNode)>,
    },
    Struct(OrderedMap<String, TypeNode>),
    List(Box<TypeNode>),
    Map(Box<TypeNode>),
    Union(Vec<TypeNode>),
    Image {
        max_dim: Option<u32>,
        format: Option<String>,
    },
    Audio {
        max_duration: Option<f64>,
        format: Option<String>,
    },
    Embedding {
        size: usize,
    },
}

impl TypeNode {
    pub fn has_constraints(&self) -> bool {
        match self {
            Self::Constrained { .. } => true,
            Self::List(t) | Self::Map(t) => t.has_constraints(),
            Self::Struct(fields) => fields.values().any(Self::has_constraints),
            Self::Union(members) => members.iter().any(Self::has_constraints),
            _ => false,
        }
    }
}

impl FunctionSignature {
    pub fn has_constraints(&self) -> bool {
        self.return_type.has_constraints()
            || self.params.iter().any(|p| p.type_node.has_constraints())
    }
}

// Export type system and lens signature system
pub mod lens_signatures;
pub mod source;
pub mod types;

pub use lens_signatures::{LensSignature, LensSignatureProvider, LensSignatureRegistry};
pub use types::{FacetType, ParameterSignature, PrimitiveType, StructField};

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Span {
        Span {
            start: 0,
            end: 0,
            line: 1,
            column: 1,
        }
    }

    #[test]
    fn var_ref_node_parses_dotted_reference() {
        let node = VarRefNode::from_dotted("$user.profile.name", span());
        assert_eq!(node.name, "user");
        assert_eq!(node.path_segments, vec!["profile", "name"]);
    }

    #[test]
    fn var_ref_node_parses_single_name_reference() {
        let node = VarRefNode::from_dotted("$query", span());
        assert_eq!(node.name, "query");
        assert!(node.path_segments.is_empty());
    }

    #[test]
    fn map_node_preserves_insertion_order() {
        let mut entries = OrderedMap::new();
        entries.insert("b".to_string(), ValueNode::String("2".to_string()));
        entries.insert("a".to_string(), ValueNode::String("1".to_string()));
        let node = MapNode {
            entries,
            span: span(),
        };
        let keys: Vec<_> = node.entries.keys().cloned().collect();
        assert_eq!(keys, vec!["b".to_string(), "a".to_string()]);
    }
}
