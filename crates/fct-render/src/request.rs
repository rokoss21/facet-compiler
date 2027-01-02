//! In-memory Hypervisor phases shared by the CLI and the standalone WASM binding.
use crate::{RenderContext, RenderOutput, Renderer};
use anyhow::{Context, Result};
use fct_ast::{
    BodyNode, FacetDocument, FacetNode, OrderedMap, PipelineNode, ScalarValue, ValueNode,
};
use fct_engine::{
    count_facet_units_in_value, derive_message_section_id, ExecutionContext, RDagEngine, Section,
    TokenBoxModel,
};
use fct_engine::{resolve_message_value_with_gas, resolve_variable_ref, GasContext};
use fct_std::LensRegistry;
use fct_validator::TypeChecker;
use std::collections::HashMap;

/// Defer loading runtime data until the contract and its graph have passed validation.
pub fn compile_resolved(
    resolved: &FacetDocument,
    document_hash: String,
    budget: usize,
    context_budget: usize,
    execution_mode: fct_engine::ExecutionMode,
    target_provider_id: &str,
    load_inputs: impl FnOnce() -> Result<Option<HashMap<String, ValueNode>>>,
) -> Result<(ExecutionContext, RenderOutput)> {
    let mode = match execution_mode {
        fct_engine::ExecutionMode::Pure => "pure",
        fct_engine::ExecutionMode::Exec => "exec",
    };
    let mut checker = TypeChecker::new();
    checker
        .validate(resolved)
        .map_err(|e| anyhow::anyhow!("Validation error: {}", e))?;

    let mut engine = RDagEngine::new();
    engine.build(resolved)?;
    engine.validate()?;
    let mut exec_ctx = ExecutionContext::new_with_mode(context_budget, execution_mode);
    if let Some(runtime_inputs) = load_inputs()? {
        exec_ctx.set_inputs(runtime_inputs);
    }
    engine.execute(&mut exec_ctx)?;

    let effective_budget = effective_layout_budget(resolved, budget);
    let allocation = allocate_messages(resolved, &mut exec_ctx, effective_budget)?;

    let renderer = Renderer::new();
    let render_output = renderer.render_with_trace(
        resolved,
        &allocation,
        RenderContext {
            document_hash: Some(document_hash),
            policy_hash: exec_ctx.policy_hash.clone(),
            profile: Some("hypervisor".to_string()),
            mode: Some(mode.to_string()),
            host_profile_id: Some(exec_ctx.host_profile_id.clone()),
            budget_units: Some(effective_budget),
            target_provider_id: Some(target_provider_id.to_string()),
            computed_vars: Some(exec_ctx.variables.clone()),
        },
    )?;

    Ok((exec_ctx, render_output))
}

pub fn effective_layout_budget(doc: &FacetDocument, host_budget: usize) -> usize {
    context_budget_from_doc(doc).unwrap_or(host_budget)
}

fn context_budget_from_doc(doc: &FacetDocument) -> Option<usize> {
    for block in &doc.blocks {
        if let FacetNode::Context(ctx) = block {
            for body in &ctx.body {
                if let BodyNode::KeyValue(kv) = body {
                    if kv.key == "budget" {
                        if let ValueNode::Scalar(ScalarValue::Int(v)) = kv.value {
                            if v >= 0 {
                                return Some(v as usize);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn runtime_inputs(json: &serde_json::Value) -> Result<HashMap<String, ValueNode>> {
    let obj = json
        .as_object()
        .context("F453: runtime input JSON root must be an object")?;

    let mut out = HashMap::new();
    for (k, v) in obj {
        let value = json_to_value_node(v).context("F453: invalid runtime input value")?;
        fct_validator::validate_json_domain(&value)
            .map_err(|_| anyhow::anyhow!("F453: runtime input number out of range"))?;
        out.insert(k.clone(), value);
    }
    Ok(out)
}

pub fn json_to_value_node(value: &serde_json::Value) -> Result<ValueNode> {
    Ok(match value {
        serde_json::Value::Null => ValueNode::Scalar(ScalarValue::Null),
        serde_json::Value::Bool(b) => ValueNode::Scalar(ScalarValue::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ValueNode::Scalar(ScalarValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                ValueNode::Scalar(ScalarValue::Float(f))
            } else {
                return Err(anyhow::anyhow!("Unsupported JSON number"));
            }
        }
        serde_json::Value::String(s) => ValueNode::String(s.clone()),
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_value_node(item)?);
            }
            ValueNode::List(out)
        }
        serde_json::Value::Object(map) => {
            let mut out = OrderedMap::new();
            for (k, v) in map {
                out.insert(k.clone(), json_to_value_node(v)?);
            }
            ValueNode::Map(out)
        }
    })
}

pub fn allocate_messages(
    doc: &FacetDocument,
    ctx: &mut ExecutionContext,
    budget: usize,
) -> Result<fct_engine::AllocationResult> {
    let sections = doc_to_sections(doc, &ctx.variables, &ctx.lens_registry, &mut ctx.gas)?;
    Ok(TokenBoxModel::new(budget).allocate_with_gas(
        sections,
        &ctx.lens_registry,
        ctx.mode,
        &mut ctx.gas,
    )?)
}

fn doc_to_sections(
    doc: &FacetDocument,
    computed_vars: &HashMap<String, ValueNode>,
    lens_registry: &LensRegistry,
    gas: &mut GasContext,
) -> Result<Vec<Section>> {
    let mut sections = Vec::new();
    let defaults = context_layout_defaults_from_doc(doc);
    let mut system_count = 0usize;
    let mut user_count = 0usize;
    let mut assistant_count = 0usize;

    for block in &doc.blocks {
        let (role, derived_id, body) = match block {
            FacetNode::System(b) => {
                system_count += 1;
                (
                    "system",
                    derive_message_section_id("system", system_count),
                    b,
                )
            }
            FacetNode::User(b) => {
                user_count += 1;
                ("user", derive_message_section_id("user", user_count), b)
            }
            FacetNode::Assistant(b) => {
                assistant_count += 1;
                (
                    "assistant",
                    derive_message_section_id("assistant", assistant_count),
                    b,
                )
            }
            _ => continue,
        };

        if !should_emit_message_block(body, computed_vars)? {
            continue;
        }

        let layout = resolve_section_layout(body, &defaults, &derived_id);
        let content = block_content_or_default(body, computed_vars, lens_registry, gas)?;
        let base_size = count_facet_units_in_value(&content);
        let mut section = Section::new(layout.id, content, base_size)
            .with_role(role)
            .with_priority(layout.priority)
            .with_limits(layout.min, layout.grow, layout.shrink);
        if let Some(strategy) = layout.strategy {
            section = section.with_strategy(strategy);
        }
        sections.push(section);
    }

    Ok(sections)
}

#[derive(Debug, Clone, Copy)]
struct LayoutDefaults {
    priority: i32,
    min: usize,
    grow: f64,
    shrink: f64,
}

#[derive(Debug, Clone)]
struct SectionLayout {
    id: String,
    priority: i32,
    min: usize,
    grow: f64,
    shrink: f64,
    strategy: Option<PipelineNode>,
}

fn context_layout_defaults_from_doc(doc: &FacetDocument) -> LayoutDefaults {
    let mut out = LayoutDefaults {
        priority: 500,
        min: 0,
        grow: 0.0,
        shrink: 0.0,
    };

    for block in &doc.blocks {
        let FacetNode::Context(ctx) = block else {
            continue;
        };
        for body in &ctx.body {
            let BodyNode::KeyValue(kv) = body else {
                continue;
            };
            if kv.key != "defaults" {
                continue;
            }
            let ValueNode::Map(defaults) = &kv.value else {
                continue;
            };
            if let Some(v) = defaults.get("priority").and_then(value_as_i32) {
                out.priority = v;
            }
            if let Some(v) = defaults.get("min").and_then(value_as_usize) {
                out.min = v;
            }
            if let Some(v) = defaults.get("grow").and_then(value_as_f64) {
                out.grow = v;
            }
            if let Some(v) = defaults.get("shrink").and_then(value_as_f64) {
                out.shrink = v;
            }
        }
    }

    out
}

fn resolve_section_layout(
    block: &fct_ast::FacetBlock,
    defaults: &LayoutDefaults,
    derived_id: &str,
) -> SectionLayout {
    let mut layout = SectionLayout {
        id: derived_id.to_string(),
        priority: defaults.priority,
        min: defaults.min,
        grow: defaults.grow,
        shrink: defaults.shrink,
        strategy: None,
    };

    for body in &block.body {
        let BodyNode::KeyValue(kv) = body else {
            continue;
        };
        match kv.key.as_str() {
            "id" => {
                if let ValueNode::String(v) = &kv.value {
                    layout.id = v.clone();
                }
            }
            "priority" => {
                if let Some(v) = value_as_i32(&kv.value) {
                    layout.priority = v;
                }
            }
            "min" => {
                if let Some(v) = value_as_usize(&kv.value) {
                    layout.min = v;
                }
            }
            "grow" => {
                if let Some(v) = value_as_f64(&kv.value) {
                    layout.grow = v;
                }
            }
            "shrink" => {
                if let Some(v) = value_as_f64(&kv.value) {
                    layout.shrink = v;
                }
            }
            "strategy" => {
                if let ValueNode::Pipeline(p) = &kv.value {
                    layout.strategy = Some(p.clone());
                }
            }
            _ => {}
        }
    }

    layout
}

fn value_as_i32(value: &ValueNode) -> Option<i32> {
    match value {
        ValueNode::Scalar(ScalarValue::Int(v)) => Some((*v).clamp(0, i32::MAX as i64) as i32),
        _ => None,
    }
}

fn value_as_usize(value: &ValueNode) -> Option<usize> {
    match value {
        ValueNode::Scalar(ScalarValue::Int(v)) if *v >= 0 => Some(*v as usize),
        _ => None,
    }
}

fn value_as_f64(value: &ValueNode) -> Option<f64> {
    match value {
        ValueNode::Scalar(ScalarValue::Int(v)) if *v >= 0 => Some(*v as f64),
        ValueNode::Scalar(ScalarValue::Float(v)) if *v >= 0.0 => Some(*v),
        _ => None,
    }
}

pub fn should_emit_message_block(
    block: &fct_ast::FacetBlock,
    computed_vars: &HashMap<String, ValueNode>,
) -> Result<bool> {
    let attr_when = match block.attributes.get("when") {
        Some(v) => eval_when_atom(v, computed_vars)?,
        None => true,
    };

    let mut body_when = true;
    for body in &block.body {
        let BodyNode::KeyValue(kv) = body else {
            continue;
        };
        if kv.key == "when" {
            body_when = eval_when_atom(&kv.value, computed_vars)?;
        }
    }

    Ok(attr_when && body_when)
}

fn eval_when_atom(
    when_value: &ValueNode,
    computed_vars: &HashMap<String, ValueNode>,
) -> Result<bool> {
    match when_value {
        ValueNode::Scalar(ScalarValue::Bool(v)) => Ok(*v),
        ValueNode::Variable(var_ref) => match resolve_variable_ref(var_ref, computed_vars)? {
            ValueNode::Scalar(ScalarValue::Bool(v)) => Ok(v),
            _ => Err(anyhow::anyhow!(
                "F451: Type mismatch: 'when' must evaluate to bool"
            )),
        },
        _ => Err(anyhow::anyhow!(
            "F451: Type mismatch: 'when' must be bool or variable reference"
        )),
    }
}

fn block_content_or_default(
    block: &fct_ast::FacetBlock,
    computed_vars: &HashMap<String, ValueNode>,
    lens_registry: &LensRegistry,
    gas: &mut GasContext,
) -> Result<ValueNode> {
    for body in &block.body {
        if let BodyNode::KeyValue(kv) = body {
            if kv.key == "content" {
                return Ok(resolve_message_value_with_gas(
                    &kv.value,
                    computed_vars,
                    lens_registry,
                    gas,
                )?);
            }
        }
    }
    Ok(ValueNode::String(format!("{} block", block.name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fct_parser::parse_document;

    #[test]
    fn effective_layout_budget_prefers_context_budget() {
        let source = r#"
@context
  budget: 123

@user
  content: "hello"
"#;
        let doc = parse_document(source).expect("doc should parse");
        assert_eq!(effective_layout_budget(&doc, 4096), 123);
    }

    #[test]
    fn effective_layout_budget_uses_host_budget_when_context_absent() {
        let source = r#"
@user
  content: "hello"
"#;
        let doc = parse_document(source).expect("doc should parse");
        assert_eq!(effective_layout_budget(&doc, 4096), 4096);
    }

    #[test]
    fn doc_to_sections_applies_context_defaults_and_message_overrides() {
        let source = r#"
@context
  budget: 500
  defaults: { priority: 610, min: 3, grow: 0.7, shrink: 0.4 }

@user
  content: "first"

@user
  id: "u.custom"
  priority: 10
  min: 1
  grow: 2
  shrink: 0
  strategy: " text " |> trim()
  content: "second"
"#;
        let doc = parse_document(source).expect("doc should parse");
        let sections = doc_to_sections(
            &doc,
            &HashMap::new(),
            &LensRegistry::new(),
            &mut GasContext::default(),
        )
        .expect("sections should build");

        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].id, "user#1");
        assert_eq!(sections[0].role.as_deref(), Some("user"));
        assert_eq!(sections[0].priority, 610);
        assert_eq!(sections[0].min, 3);
        assert_eq!(sections[0].grow, 0.7);
        assert_eq!(sections[0].shrink, 0.4);

        assert_eq!(sections[1].id, "u.custom");
        assert_eq!(sections[1].role.as_deref(), Some("user"));
        assert_eq!(sections[1].priority, 10);
        assert_eq!(sections[1].min, 1);
        assert_eq!(sections[1].grow, 2.0);
        assert_eq!(sections[1].shrink, 0.0);
        assert!(sections[1].strategy.is_some());
        assert!(sections[1].is_critical);
    }

    #[test]
    fn doc_to_sections_applies_body_when_gating() {
        let source = r#"
@user
  when: false
  content: "hidden"

@user
  content: "visible"
"#;
        let doc = parse_document(source).expect("doc should parse");
        let sections = doc_to_sections(
            &doc,
            &HashMap::new(),
            &LensRegistry::new(),
            &mut GasContext::default(),
        )
        .expect("sections should build");

        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].id, "user#2");
        assert_eq!(sections[0].role.as_deref(), Some("user"));
    }
}
