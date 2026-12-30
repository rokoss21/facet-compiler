//! Shared edition-aware decision order for calls and canonical visibility.
use crate::r_dag::ExecutionGuardDecision;
use fct_ast::{OrderedMap, ScalarValue, ValueNode};
use std::collections::HashMap;

/// §16.4.2: profile belongs to the operation context, not the Appendix F event.
#[derive(Clone, Copy)]
pub(crate) struct OpDesc<'a> {
    pub op: &'static str,
    pub edition: fct_ast::Edition,
    pub name: &'a str,
    pub effect_class: Option<&'a str>,
    pub mode: &'a str,
    pub profile: &'a str,
}

impl OpDesc<'_> {
    pub fn event(self, guard: &CallDecision, input_hash: String) -> ExecutionGuardDecision {
        ExecutionGuardDecision {
            seq: 0,
            op: self.op.into(),
            name: self.name.into(),
            effect_class: self.effect_class.map(str::to_owned),
            mode: self.mode.into(),
            decision: if guard.allowed { "allowed" } else { "denied" }.into(),
            policy_rule_id: guard.policy_rule_id.clone(),
            input_hash,
            error_code: guard.error_code.clone(),
        }
    }
}

pub(crate) struct CallDecision {
    pub allowed: bool,
    pub policy_rule_id: Option<String>,
    pub error_code: Option<String>,
}

impl CallDecision {
    pub fn denied(code: &str, id: Option<String>) -> Self {
        Self {
            allowed: false,
            policy_rule_id: id,
            error_code: Some(code.into()),
        }
    }
}

pub(crate) fn evaluate_call(
    policy: Option<&OrderedMap<String, ValueNode>>,
    desc: OpDesc<'_>,
    variables: Option<&HashMap<String, ValueNode>>,
) -> CallDecision {
    let op = desc.op;
    if !valid_op(op)
        || !matches!(desc.mode, "pure" | "exec")
        || !matches!(desc.profile, "core" | "hypervisor")
    {
        return CallDecision::denied("F455", None);
    }
    // Level-1 pure cache lookups are not guarded dispatches.
    if matches!(op, "tool_call" | "lens_call") && (desc.mode == "pure" || desc.profile == "core") {
        return CallDecision::denied("F801", None);
    }
    let Some(policy) = policy else {
        return default_decision(desc, None);
    };
    // Public Rust callers can pass a raw map without running Phase 2.
    if policy
        .keys()
        .any(|k| !matches!(k.as_str(), "allow" | "deny" | "defaults"))
    {
        return CallDecision::denied("F455", None);
    }
    for list in ["deny", "allow"] {
        let Some(rules) = policy.get(list) else {
            continue;
        };
        let ValueNode::List(rules) = rules else {
            return CallDecision::denied("F455", None);
        };
        for rule in rules {
            let ValueNode::Map(fields) = rule else {
                return CallDecision::denied("F455", None);
            };
            let id = match fields.get("id") {
                Some(ValueNode::String(s)) => Some(s.clone()),
                None => None,
                _ => return CallDecision::denied("F455", None),
            };
            match rule_matches(fields, op, desc.name, desc.effect_class, variables) {
                Err(()) => return CallDecision::denied("F455", id),
                Ok(false) => continue,
                Ok(true) if list == "deny" => return CallDecision::denied("F454", id),
                Ok(true) => {
                    if !valid_defaults(policy.get("defaults")) {
                        return CallDecision::denied("F455", None);
                    }
                    return CallDecision {
                        allowed: true,
                        policy_rule_id: id,
                        error_code: None,
                    };
                }
            }
        }
    }
    default_decision(desc, policy.get("defaults"))
}

fn default_decision(desc: OpDesc<'_>, defaults: Option<&ValueNode>) -> CallDecision {
    if !valid_defaults(defaults) {
        return CallDecision::denied("F455", None);
    }
    let op = desc.op;
    // RFC 0018: only an active allow rule can disclose a schema.
    if op == "tool_expose" && desc.edition.requires_explicit_exposure() {
        return CallDecision::denied("F454", None);
    }
    if matches!(op, "message_emit" | "tool_expose") {
        let visible = match defaults {
            Some(ValueNode::Map(map)) => match map.get(op) {
                Some(ValueNode::String(s)) => s == "allow",
                Some(ValueNode::Scalar(ScalarValue::Bool(b))) => *b,
                _ => true,
            },
            _ => true,
        };
        if visible {
            return CallDecision {
                allowed: true,
                policy_rule_id: None,
                error_code: None,
            };
        }
    }
    CallDecision::denied("F454", None)
}

fn valid_op(op: &str) -> bool {
    matches!(
        op,
        "tool_call" | "tool_expose" | "lens_call" | "message_emit"
    )
}

fn valid_defaults(defaults: Option<&ValueNode>) -> bool {
    match defaults {
        None => true,
        Some(ValueNode::Map(map)) => map.iter().all(|(op, value)| {
            valid_op(op)
                && match value {
                    ValueNode::Scalar(ScalarValue::Bool(_)) => true,
                    ValueNode::String(v) => matches!(v.as_str(), "allow" | "deny"),
                    _ => false,
                }
        }),
        _ => false,
    }
}

fn rule_matches(
    fields: &OrderedMap<String, ValueNode>,
    op: &str,
    name: &str,
    effect: Option<&str>,
    variables: Option<&HashMap<String, ValueNode>>,
) -> Result<bool, ()> {
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "id" | "op" | "name" | "effect" | "when" | "unless"
        )
    }) {
        return Err(());
    }
    let Some(ValueNode::String(kind)) = fields.get("op") else {
        return Err(());
    };
    if !valid_op(kind) {
        return Err(());
    }
    if kind != op {
        return Ok(false);
    }
    if let Some(pattern) = fields.get("name") {
        if !matches_pattern(pattern, Some(name))? {
            return Ok(false);
        }
    } else if op != "message_emit" {
        return Err(());
    }
    if let Some(pattern) = fields.get("effect") {
        if !matches_pattern(pattern, effect)? {
            return Ok(false);
        }
    }
    if let Some(when) = fields.get("when") {
        if !eval_policy_cond(when, variables)? {
            return Ok(false);
        }
    }
    if let Some(unless) = fields.get("unless") {
        if eval_policy_cond(unless, variables)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn matches_pattern(pattern: &ValueNode, value: Option<&str>) -> Result<bool, ()> {
    let ValueNode::String(pattern) = pattern else {
        return Err(());
    };
    let prefix = pattern.strip_suffix(".*");
    let stem = prefix.unwrap_or(pattern);
    if stem.is_empty() || stem.contains('*') || stem.chars().any(char::is_whitespace) {
        return Err(());
    }
    Ok(value.is_some_and(|s| match prefix {
        Some(_) => s
            .strip_prefix(stem)
            .is_some_and(|tail| tail.starts_with('.')),
        None => s == pattern,
    }))
}

pub(crate) fn eval_policy_cond(
    cond: &ValueNode,
    computed_vars: Option<&HashMap<String, ValueNode>>,
) -> Result<bool, ()> {
    match cond {
        ValueNode::Scalar(ScalarValue::Bool(v)) => Ok(*v),
        ValueNode::Variable(var_ref) => {
            let vars = computed_vars.ok_or(())?;
            let value = resolve_policy_var(var_ref, vars)?;
            match value {
                ValueNode::Scalar(ScalarValue::Bool(v)) => Ok(*v),
                _ => Err(()),
            }
        }
        ValueNode::Map(map) => {
            if map.len() != 1 {
                return Err(());
            }

            let (op, arg) = map.iter().next().ok_or(())?;
            match op.as_str() {
                "not" => Ok(!eval_policy_cond(arg, computed_vars)?),
                "all" => {
                    let items = match arg {
                        ValueNode::List(items) if !items.is_empty() => items,
                        _ => return Err(()),
                    };
                    for item in items {
                        if !eval_policy_cond(item, computed_vars)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
                "any" => {
                    let items = match arg {
                        ValueNode::List(items) if !items.is_empty() => items,
                        _ => return Err(()),
                    };
                    for item in items {
                        if eval_policy_cond(item, computed_vars)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
                _ => Err(()),
            }
        }
        _ => Err(()),
    }
}

fn resolve_policy_var<'a>(
    var_ref: &str,
    vars: &'a HashMap<String, ValueNode>,
) -> Result<&'a ValueNode, ()> {
    let mut parts = var_ref.split('.');
    let base = parts.next().ok_or(())?;
    let mut current = vars.get(base).ok_or(())?;

    for seg in parts {
        if seg.chars().all(|c| c.is_ascii_digit()) {
            return Err(());
        }
        current = match current {
            ValueNode::Map(map) => map.get(seg).ok_or(())?,
            _ => return Err(()),
        };
    }

    Ok(current)
}
