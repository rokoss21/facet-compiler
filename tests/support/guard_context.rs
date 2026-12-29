//! Independent, test-only interpreter for the closed RFC 0003 fixture language.
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const PROFILE: &str = "facet.guard-context/1";
const HOST_STRINGS: [&str; 5] = [
    "actor_id",
    "tenant_id",
    "environment",
    "registry_id",
    "state_version",
];

pub fn digest(value: &Value) -> String {
    let bytes = serde_json_canonicalizer::to_vec(value).unwrap();
    format!("sha256:{:x}", Sha256::digest(bytes))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Bool,
    Int,
    Text,
    Strings,
}

fn kind(value: &Value) -> Option<Kind> {
    match value {
        Value::Bool(_) => Some(Kind::Bool),
        Value::String(_) => Some(Kind::Text),
        Value::Number(n) if n.as_i64()?.unsigned_abs() <= 9_007_199_254_740_991 => Some(Kind::Int),
        Value::Array(items) if items.iter().all(Value::is_string) => Some(Kind::Strings),
        _ => None,
    }
}

fn operator(value: &Value) -> Option<(&str, &Value)> {
    let map = value.as_object()?;
    if map.len() != 1 {
        return None;
    }
    map.iter().next().map(|(k, v)| (k.as_str(), v))
}

pub(super) enum Term<'a> {
    Literal(&'a Value, Kind),
    Field(&'a str, &'a str, Kind),
}

impl<'a> Term<'a> {
    fn compile(v: &'a Value, schema: &Value, types: &Value) -> Option<Self> {
        if let Some(k) = kind(v) {
            return (k != Kind::Strings).then_some(Self::Literal(v, k));
        }
        let ("ref", path) = operator(v)? else {
            return None;
        };
        let (ns, field) = path.as_str()?.split_once('.')?;
        let ty = match ns {
            "args" => match schema["properties"][field]["type"].as_str()? {
                "integer" => Kind::Int,
                "boolean" => Kind::Bool,
                "string" => Kind::Text,
                "array" if schema["properties"][field]["items"]["type"] == "string" => {
                    Kind::Strings
                }
                _ => return None,
            },
            "host" if HOST_STRINGS.contains(&field) => Kind::Text,
            "host" if field == "observed_at" => Kind::Int,
            "state" => match types[field].as_str()? {
                "int" => Kind::Int,
                "bool" => Kind::Bool,
                "string" => Kind::Text,
                "list<string>" => Kind::Strings,
                _ => return None,
            },
            _ => return None,
        };
        Some(Self::Field(ns, field, ty))
    }

    fn ty(&self) -> Kind {
        match self {
            Self::Literal(_, k) | Self::Field(_, _, k) => *k,
        }
    }

    fn get<'b>(&'b self, args: &'b Value, host: &'b Value) -> Option<&'b Value> {
        let v = match self {
            Self::Literal(v, _) => *v,
            Self::Field("args", f, _) => args.get(*f)?,
            Self::Field("state", f, _) => host["state"].get(*f)?,
            Self::Field("host", f, _) => host.get(*f)?,
            _ => return None,
        };
        (kind(v)? == self.ty()).then_some(v)
    }
}

pub(super) enum Guard<'a> {
    Constant(bool),
    Not(Box<Self>),
    Group { all: bool, parts: Vec<Self> },
    Compare(&'a str, Term<'a>, Term<'a>),
}

impl<'a> Guard<'a> {
    pub fn compile(node: &'a Value, schema: &Value, types: &Value) -> Option<Self> {
        Self::parse(node, schema, types, 1)
    }

    fn parse(node: &'a Value, schema: &Value, types: &Value, depth: usize) -> Option<Self> {
        if depth > 16 {
            return None;
        }
        if let Some(b) = node.as_bool() {
            return Some(Self::Constant(b));
        }
        let (op, v) = operator(node)?;
        let child = |n| Self::parse(n, schema, types, depth + 1);
        if op == "not" {
            return Some(Self::Not(Box::new(child(v)?)));
        }
        let parts = v.as_array()?;
        if matches!(op, "all" | "any") && !parts.is_empty() {
            return Some(Self::Group {
                all: op == "all",
                parts: parts.iter().map(child).collect::<Option<_>>()?,
            });
        }
        let [a, b] = parts.as_slice() else {
            return None;
        };
        let left = Term::compile(a, schema, types)?;
        let right = Term::compile(b, schema, types)?;
        match (op, left.ty(), right.ty()) {
            ("eq", a, b) if a == b && a != Kind::Strings => (),
            ("lt" | "lte", Kind::Int, Kind::Int) | ("in", Kind::Text, Kind::Strings) => (),
            _ => return None,
        }
        Some(Self::Compare(op, left, right))
    }

    pub fn check(
        &self,
        args: &Value,
        host: &Value,
        expected: &Value,
        current: &Value,
    ) -> Option<bool> {
        if current != expected
            || kind(&host["observed_at"])? != Kind::Int
            || !host["state"].is_object()
        {
            return None;
        }
        for key in HOST_STRINGS {
            if host[key].as_str()?.is_empty() {
                return None;
            }
        }
        self.evaluate(args, host)
    }

    fn evaluate(&self, args: &Value, host: &Value) -> Option<bool> {
        Some(match self {
            Self::Constant(b) => *b,
            Self::Not(inner) => !inner.evaluate(args, host)?,
            Self::Group { all, parts } => {
                for part in parts {
                    if part.evaluate(args, host)? != *all {
                        return Some(!all);
                    }
                }
                *all
            }
            Self::Compare(op, lhs, rhs) => {
                let a = lhs.get(args, host)?;
                let b = rhs.get(args, host)?;
                match *op {
                    "eq" => a == b,
                    "lt" => a.as_i64()? < b.as_i64()?,
                    "lte" => a.as_i64()? <= b.as_i64()?,
                    "in" => b.as_array()?.contains(a),
                    _ => return None,
                }
            }
        })
    }
}
