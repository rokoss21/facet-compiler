//! Message and layout evaluation have no I/O guard. Never dispatch non-local lenses here.
use crate::{EngineError, EngineResult, GasContext};
use fct_ast::{OrderedMap, ValueNode};
use fct_std::{LensContext, LensRegistry, TrustLevel};
use std::collections::HashMap;

pub fn resolve_message_value(
    value: &ValueNode,
    computed_vars: &HashMap<String, ValueNode>,
    lens_registry: &LensRegistry,
) -> EngineResult<ValueNode> {
    resolve_message_value_with_gas(
        value,
        computed_vars,
        lens_registry,
        &mut GasContext::default(),
    )
}

/// Charge local steps to the same execution budget as reactive computation.
pub fn resolve_message_value_with_gas(
    value: &ValueNode,
    computed_vars: &HashMap<String, ValueNode>,
    lens_registry: &LensRegistry,
    gas: &mut GasContext,
) -> EngineResult<ValueNode> {
    let mut resolve = |arg| resolve_message_value_with_gas(arg, computed_vars, lens_registry, gas);
    match value {
        ValueNode::Variable(name) => resolve_variable_ref(name, computed_vars),
        ValueNode::List(items) => items
            .iter()
            .map(resolve)
            .collect::<EngineResult<_>>()
            .map(ValueNode::List),
        ValueNode::Map(map) => map
            .iter()
            .map(|(key, item)| Ok((key.clone(), resolve(item)?)))
            .collect::<EngineResult<OrderedMap<_, _>>>()
            .map(ValueNode::Map),
        ValueNode::Pipeline(pipeline) => {
            let mut current = resolve(&pipeline.initial)?;
            let ctx = LensContext {
                variables: computed_vars.clone(),
            };
            for step in &pipeline.lenses {
                let lens =
                    lens_registry
                        .get(&step.name)
                        .ok_or_else(|| EngineError::UnknownLens {
                            name: step.name.clone(),
                        })?;
                let signature = lens.signature();
                if !signature.deterministic || signature.trust_level != TrustLevel::Pure {
                    return Err(EngineError::LensExecutionFailed {
                        message: format!(
                            "Message or layout lens '{}' must be deterministic and Level-0 (pure)",
                            step.name
                        ),
                    });
                }
                let mut resolve_arg =
                    |arg| resolve_message_value_with_gas(arg, computed_vars, lens_registry, gas);
                let args: Vec<_> = step
                    .args
                    .iter()
                    .map(&mut resolve_arg)
                    .collect::<EngineResult<_>>()?;
                let kwargs = step
                    .kwargs
                    .iter()
                    .map(|(key, arg)| Ok((key.clone(), resolve_arg(arg)?)))
                    .collect::<EngineResult<_>>()?;
                gas.consume(lens.gas_cost(&current, &args, &kwargs))?;
                current = lens.execute(current, args, kwargs, &ctx).map_err(|e| {
                    EngineError::LensExecutionFailed {
                        message: format!("Local lens '{}' failed: {e}", step.name),
                    }
                })?;
            }
            Ok(current)
        }
        ValueNode::Directive(_) => Err(EngineError::ConstraintViolation {
            message: "Unresolved directive in message or layout".into(),
        }),
        _ => Ok(value.clone()),
    }
}

pub fn resolve_variable_ref(
    var_ref: &str,
    computed_vars: &HashMap<String, ValueNode>,
) -> EngineResult<ValueNode> {
    let mut parts = var_ref.split('.');
    let base = parts.next().unwrap_or(var_ref);
    let mut current =
        computed_vars
            .get(base)
            .cloned()
            .ok_or_else(|| EngineError::VariableNotFound {
                var: base.to_string(),
            })?;

    for segment in parts {
        if segment.chars().all(|c| c.is_ascii_digit()) {
            return Err(EngineError::ConstraintViolation {
                message: format!("Numeric indexing is not standardized in v2.1.3: {var_ref}"),
            });
        }

        current = match current {
            ValueNode::Map(map) => {
                map.get(segment)
                    .cloned()
                    .ok_or_else(|| EngineError::InvalidVariablePath {
                        path: var_ref.to_string(),
                    })?
            }
            _ => {
                return Err(EngineError::InvalidVariablePath {
                    path: var_ref.to_string(),
                });
            }
        };
    }

    Ok(current)
}
