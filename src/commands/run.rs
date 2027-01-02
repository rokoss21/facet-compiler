//! # Run Command
//!
//! This module implements the run command for the FACET compiler.
//! The run command executes the full pipeline: parse, resolve, validate, compute, and render.

use crate::commands::mode_profile::resolve_execution_mode;
use anyhow::{Context, Result};
use console::style;
use fct_ast::{BodyNode, FacetNode, ValueNode};
use fct_engine::{resolve_variable_ref, ExecutionGuardDecision};
use fct_parser::parse_document;
pub(super) use fct_render::request::{allocate_messages, json_to_value_node};
use fct_render::request::{
    compile_resolved, effective_layout_budget, runtime_inputs, should_emit_message_block,
};
use fct_render::{to_json_compact, to_json_string, CanonicalPayload, GuardDecision};
use fct_resolver::{Resolver, ResolverConfig};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use tracing::info;

/// The compiled result of one contract: everything the host needs for a turn.
pub(crate) struct CompiledContract {
    pub payload: CanonicalPayload,
    pub guard_decisions: Vec<GuardDecision>,
    pub tool_contracts: Vec<fct_validator::ToolContract>,
    pub computed_vars: std::collections::HashMap<String, fct_ast::ValueNode>,
    pub effective_policy: Option<fct_ast::OrderedMap<String, fct_ast::ValueNode>>,
}

impl CompiledContract {
    pub(super) fn executor(&self) -> Result<fct_engine::ToolExecutor> {
        let payload = &self.payload;
        let mut executor = fct_engine::ToolExecutor::for_edition(
            fct_ast::Edition::from_version(&payload.metadata.facet_version)
                .context("unsupported FACET edition in compiled request")?,
        );

        // The renderer filters descriptors and canonical schemas in the same pass.
        anyhow::ensure!(
            payload.tools.len() == self.tool_contracts.len(),
            "mismatched tool count"
        );
        for (tool, contract) in payload.tools.iter().zip(&self.tool_contracts) {
            let name = &tool.name;
            anyhow::ensure!(name == contract.name(), "mismatched exposed tool");
            executor.register_contract(contract.clone(), tool.description.clone())?;
        }
        Ok(executor)
    }
}

/// Run phases 1-5 for a document: resolve, type check, compute, lay out, render.
///
/// `run` and `agent` share this so a turn built by the agent loop is byte-identical
/// to the same contract compiled by `run`.
pub(crate) fn compile_contract(
    input: &std::path::Path,
    options: super::runtime::CompileOptions<'_>,
) -> Result<CompiledContract> {
    let super::runtime::CompileOptions {
        runtime_input,
        budget,
        gas_limit: context_budget,
        mode: execution_mode,
        target_provider_id,
    } = options;
    let source = fs::read_to_string(input)
        .with_context(|| format!("Failed to read input file: {:?}", input))?;
    let parsed = parse_document(&source).map_err(|e| anyhow::anyhow!("Parse error: {}", e))?;

    let base_dir = input
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or(std::env::current_dir()?);
    let mut resolver = Resolver::new(ResolverConfig {
        allowed_roots: vec![base_dir.clone()],
        base_dir,
    });
    let resolved_source_form = resolver
        .resolve_source_form(&source)
        .map_err(|e| anyhow::anyhow!("Resolution error: {}", e))?;
    let resolved = resolver
        .resolve(parsed)
        .map_err(|e| anyhow::anyhow!("Resolution error: {}", e))?;
    let document_hash = sha256_prefixed(resolved_source_form.as_bytes());

    let (exec_ctx, render_output) = compile_resolved(
        &resolved,
        document_hash,
        budget,
        context_budget,
        execution_mode,
        target_provider_id,
        || runtime_input.map(load_runtime_inputs).transpose(),
    )?;

    let guard_decisions =
        merge_guard_decisions(&exec_ctx.guard_decisions, &render_output.guard_decisions);

    Ok(CompiledContract {
        payload: render_output.payload,
        guard_decisions,
        tool_contracts: render_output.tool_contracts,
        computed_vars: exec_ctx.variables.clone(),
        effective_policy: exec_ctx.effective_policy.clone(),
    })
}

/// Core is a direct literal projection. Never enter compute, layout, guards
/// or the Hypervisor artifact writer from this path.
pub fn execute_core(input: &std::path::Path, budget: usize) -> Result<()> {
    use fct_render::{CanonicalMessage, Content, Metadata};
    use fct_validator::{validate_document_with_profile, ValidationProfile};

    let source = fs::read_to_string(input)?;
    let base_dir = input
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    let phase = Resolver::new(ResolverConfig {
        allowed_roots: vec![base_dir.clone()],
        base_dir,
    })
    .resolve_phase1(&source)?;
    let doc = phase.resolved_ast;
    let Ok(
        edition @ (fct_ast::Edition::Alpha10
        | fct_ast::Edition::Alpha11
        | fct_ast::Edition::Preview),
    ) = doc.edition()
    else {
        anyhow::bail!("F801: core requires an explicit alpha.10 through alpha.12 selector");
    };
    validate_document_with_profile(&doc, ValidationProfile::Core)?;
    let mut vars = HashMap::new();
    for block in &doc.blocks {
        if let FacetNode::Vars(block) = block {
            for item in &block.body {
                if let BodyNode::KeyValue(kv) = item {
                    vars.insert(kv.key.clone(), kv.value.clone());
                }
            }
        }
    }
    let mut messages = Vec::new();
    for block in &doc.blocks {
        let (role, body) = match block {
            FacetNode::System(body) => ("system", body),
            FacetNode::User(body) => ("user", body),
            FacetNode::Assistant(body) => ("assistant", body),
            _ => continue,
        };
        if !should_emit_message_block(body, &vars)? {
            continue;
        }
        let content = body
            .body
            .iter()
            .find_map(|node| match node {
                BodyNode::KeyValue(kv) if kv.key == "content" => Some(&kv.value),
                _ => None,
            })
            .context("F452: missing message content")?;
        let value = match content {
            ValueNode::Variable(path) => resolve_variable_ref(path, &vars)?,
            literal => literal.clone(),
        };
        let text = match value {
            ValueNode::String(s) => s,
            ValueNode::List(_) => anyhow::bail!("F801: Core has no multimodal canonicalization"),
            _ => anyhow::bail!("F451: Core content must resolve to a string"),
        };
        messages.push(CanonicalMessage {
            role: role.into(),
            content: Content::Text(text),
        });
    }
    messages.sort_by_key(|m| match m.role.as_str() {
        "system" => 0,
        "user" => 1,
        _ => 2,
    });
    let payload = CanonicalPayload {
        metadata: Metadata {
            facet_version: edition.version().into(),
            profile: "core".into(),
            mode: "pure".into(),
            host_profile_id: "local.default.v1".into(),
            policy_version: edition.policy_version().into(),
            document_hash: sha256_prefixed(phase.resolved_source_form.as_bytes()),
            policy_hash: fct_render::policy_hash_for_document(&doc)?,
            budget_units: effective_layout_budget(&doc, budget),
            target_provider_id: "unknown-provider".into(),
        },
        messages,
        tools: Vec::new(),
    };
    println!("{}", to_json_compact(&payload)?);
    Ok(())
}

/// Run command handler
#[allow(clippy::too_many_arguments)]
pub fn execute_run(
    input: std::path::PathBuf,
    runtime_input: Option<std::path::PathBuf>,
    budget: usize,
    context_budget: usize,
    format: String,
    pure: bool,
    exec: bool,
    _no_progress: bool,
    rate_limiter: &crate::commands::DefaultRateLimiter,
) -> Result<()> {
    // Check rate limit
    if rate_limiter.check().is_err() {
        eprintln!(
            "{}",
            style("L Rate limit exceeded. Please wait before running another command.").red()
        );
        std::process::exit(1);
    }

    info!("Starting full pipeline");

    let (mode, _) = resolve_execution_mode(pure, exec)?;
    let compiled = compile_contract(
        &input,
        super::runtime::CompileOptions {
            runtime_input: runtime_input.as_deref(),
            budget,
            gas_limit: context_budget,
            mode,
            target_provider_id: "unknown-provider",
        },
    )?;
    let payload = compiled.payload;
    let guard_decisions = compiled.guard_decisions;

    info!(
        "Layout budget: {} facet units (host default {}), gas limit: {}",
        payload.metadata.budget_units, budget, context_budget
    );

    let execution_artifact = build_execution_artifact(&payload, &guard_decisions)?;
    let execution_json = canonicalize_json(&execution_artifact)?;
    let execution_path = input
        .parent()
        .map(|p| p.join("execution.json"))
        .unwrap_or_else(|| std::path::PathBuf::from("execution.json"));
    // Replace a previous artifact without reusing its permissions or following its symlink.
    let dir = execution_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let mut private = tempfile::NamedTempFile::new_in(dir)?;
    private.write_all(execution_json.as_bytes())?;
    private
        .persist(&execution_path)
        .map_err(|err| err.error)
        .context("Failed to retain private execution artifact")?;

    match format.as_str() {
        "json" => println!("{}", to_json_compact(&payload)?),
        "pretty" => println!("{}", to_json_string(&payload)?),
        other => {
            return Err(anyhow::anyhow!(
                "Unsupported format '{}'. Use 'json' or 'pretty'",
                other
            ));
        }
    }

    Ok(())
}

pub(super) fn read_bounded_json(path: &std::path::Path) -> Result<serde_json::Value> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(fct_adapter::MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(fct_adapter::decode_json(&bytes)?)
}

fn load_runtime_inputs(path: &std::path::Path) -> Result<HashMap<String, ValueNode>> {
    let json = read_bounded_json(path).context("F453: invalid runtime input JSON")?;

    runtime_inputs(&json)
}

fn merge_guard_decisions(
    engine_decisions: &[ExecutionGuardDecision],
    render_decisions: &[GuardDecision],
) -> Vec<GuardDecision> {
    crate::commands::guard::merge_guard_decisions(engine_decisions, render_decisions)
}

fn build_execution_artifact(
    payload: &CanonicalPayload,
    decisions: &[GuardDecision],
) -> Result<serde_json::Value> {
    crate::commands::artifact::build_execution_artifact(payload, decisions)
}

#[allow(dead_code)]
fn build_execution_artifact_with_attestation(
    payload: &CanonicalPayload,
    decisions: &[GuardDecision],
    attestation: Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    crate::commands::artifact::build_execution_artifact_with_attestation(
        payload,
        decisions,
        attestation,
    )
}

fn sha256_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn canonicalize_json(value: &serde_json::Value) -> Result<String> {
    crate::commands::canonical::canonicalize_json(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fct_ast::{LensCallNode, OrderedMap, PipelineNode, Span};
    use fct_engine::resolve_message_value;
    use fct_render::Metadata;
    use fct_std::LensRegistry;
    use governor::{Quota, RateLimiter};
    use nonzero_ext::nonzero;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_payload() -> CanonicalPayload {
        CanonicalPayload {
            metadata: Metadata {
                facet_version: "2.1.3".to_string(),
                profile: "hypervisor".to_string(),
                mode: "exec".to_string(),
                host_profile_id: "local.default.v1".to_string(),
                policy_version: "1".to_string(),
                document_hash: "sha256:abc".to_string(),
                policy_hash: Some("sha256:def".to_string()),
                budget_units: 32000,
                target_provider_id: "generic-llm".to_string(),
            },
            tools: Vec::new(),
            messages: Vec::new(),
        }
    }

    #[test]
    fn resolve_message_value_evaluates_pipeline_from_computed_vars() {
        let value = ValueNode::Pipeline(PipelineNode {
            initial: Box::new(ValueNode::Variable("name".to_string())),
            lenses: vec![LensCallNode {
                name: "uppercase".to_string(),
                args: vec![],
                kwargs: OrderedMap::new(),
                span: Span {
                    start: 0,
                    end: 0,
                    line: 1,
                    column: 1,
                },
            }],
            span: Span {
                start: 0,
                end: 0,
                line: 1,
                column: 1,
            },
        });
        let computed_vars =
            HashMap::from([("name".to_string(), ValueNode::String("world".to_string()))]);
        let lens_registry = LensRegistry::new();

        let resolved = resolve_message_value(&value, &computed_vars, &lens_registry)
            .expect("message pipeline should resolve");
        assert_eq!(resolved, ValueNode::String("WORLD".to_string()));
    }

    #[test]
    fn resolve_message_value_rejects_non_pure_lens_in_message_content() {
        let value = ValueNode::Pipeline(PipelineNode {
            initial: Box::new(ValueNode::String("hello".to_string())),
            lenses: vec![LensCallNode {
                name: "llm_call".to_string(),
                args: vec![],
                kwargs: OrderedMap::new(),
                span: Span {
                    start: 0,
                    end: 0,
                    line: 1,
                    column: 1,
                },
            }],
            span: Span {
                start: 0,
                end: 0,
                line: 1,
                column: 1,
            },
        });
        let computed_vars = HashMap::new();
        let lens_registry = LensRegistry::new();

        let err = resolve_message_value(&value, &computed_vars, &lens_registry)
            .expect_err("non-pure message lens must be rejected");
        let text = err.to_string();
        assert!(text.contains("F801"));
        assert!(text.contains("Level-0 (pure)"));
    }

    #[test]
    fn execute_run_writes_execution_json_artifact() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!("facet-run-artifact-{}", nonce));
        std::fs::create_dir_all(&test_dir).expect("create temp dir");

        let input_path = test_dir.join("input.facet");
        let source = r#"
@system
  content: "You are a helpful assistant."

@user
  content: "Hello"
"#;
        std::fs::write(&input_path, source).expect("write facet file");

        let limiter = RateLimiter::direct(Quota::per_second(nonzero!(10u32)));
        execute_run(
            input_path.clone(),
            None,
            1024,
            2048,
            "json".to_string(),
            false,
            true,
            true,
            &limiter,
        )
        .expect("run should succeed");

        let artifact_path = test_dir.join("execution.json");
        assert!(artifact_path.exists(), "execution.json must be written");

        let artifact = std::fs::read_to_string(&artifact_path).expect("read execution.json");
        let parsed: serde_json::Value = serde_json::from_str(&artifact).expect("valid JSON");
        assert!(parsed.get("metadata").is_some(), "metadata section missing");
        assert!(
            parsed.get("provenance").is_some(),
            "provenance section missing"
        );
        assert!(
            parsed
                .get("provenance")
                .and_then(|v| v.get("hash_chain"))
                .is_some(),
            "hash_chain missing"
        );

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn execute_run_fails_closed_with_f455_for_undecidable_lens_guard() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!("facet-run-f455-{}", nonce));
        std::fs::create_dir_all(&test_dir).expect("create temp dir");

        let input_path = test_dir.join("input.facet");
        let source = r#"
@vars
  gate: @input(type="any", default="not-bool")
  out: "hello" |> llm_call()

@policy
  allow: [{ op: "lens_call", name: "llm_call", when: $gate }]
"#;
        std::fs::write(&input_path, source).expect("write facet file");

        let limiter = RateLimiter::direct(Quota::per_second(nonzero!(10u32)));
        let err = execute_run(
            input_path.clone(),
            None,
            1024,
            2048,
            "json".to_string(),
            false,
            true,
            true,
            &limiter,
        )
        .expect_err("undecidable guard must fail closed");
        let text = err.to_string();
        assert!(text.contains("F455"), "expected F455, got: {text}");

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn execute_run_rejects_non_level0_message_lens_with_f801() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!("facet-run-f801-message-{}", nonce));
        std::fs::create_dir_all(&test_dir).expect("create temp dir");

        let input_path = test_dir.join("input.facet");
        let source = r#"
@user
  content: "hello" |> llm_call()
"#;
        std::fs::write(&input_path, source).expect("write facet file");

        let limiter = RateLimiter::direct(Quota::per_second(nonzero!(10u32)));
        let err = execute_run(
            input_path.clone(),
            None,
            1024,
            2048,
            "json".to_string(),
            false,
            true,
            true,
            &limiter,
        )
        .expect_err("message content non-level0 lens must be rejected");
        let text = err.to_string();
        assert!(text.contains("F801"), "expected F801, got: {text}");

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn execute_run_pure_mode_rejects_bounded_lens_with_f803() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!("facet-run-f803-pure-{}", nonce));
        std::fs::create_dir_all(&test_dir).expect("create temp dir");

        let input_path = test_dir.join("input.facet");
        let source = r#"
@vars
  out: "hello" |> llm_call()
"#;
        std::fs::write(&input_path, source).expect("write facet file");

        let limiter = RateLimiter::direct(Quota::per_second(nonzero!(10u32)));
        let err = execute_run(
            input_path.clone(),
            None,
            1024,
            2048,
            "json".to_string(),
            true,
            false,
            true,
            &limiter,
        )
        .expect_err("pure mode bounded lens must require cache hit");
        let text = err.to_string();
        assert!(text.contains("F803"), "expected F803, got: {text}");

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn execution_artifact_metadata_has_required_fields() {
        let payload = sample_payload();
        let artifact = build_execution_artifact(&payload, &[]).expect("artifact must build");

        let md = artifact
            .get("metadata")
            .and_then(|v| v.as_object())
            .expect("metadata object");

        assert_eq!(md.get("facet_version").unwrap(), "2.1.3");
        assert_eq!(md.get("host_profile_id").unwrap(), "local.default.v1");
        assert_eq!(md.get("document_hash").unwrap(), "sha256:abc");
        assert_eq!(md.get("policy_hash").unwrap(), "sha256:def");
        assert_eq!(md.get("policy_version").unwrap(), "1");
        assert_eq!(
            md.len(),
            5,
            "metadata should contain only Appendix F fields"
        );
    }

    #[test]
    fn execution_artifact_events_are_resequenced_without_gaps() {
        let payload = sample_payload();
        let decisions = vec![
            GuardDecision {
                seq: 7,
                op: "message_emit".to_string(),
                name: "system#1".to_string(),
                effect_class: None,
                mode: "exec".to_string(),
                decision: "allowed".to_string(),
                policy_rule_id: None,
                input_hash: "sha256:a".to_string(),
                error_code: None,
            },
            GuardDecision {
                seq: 42,
                op: "lens_call".to_string(),
                name: "trim".to_string(),
                effect_class: Some("read".to_string()),
                mode: "exec".to_string(),
                decision: "denied".to_string(),
                policy_rule_id: Some("r1".to_string()),
                input_hash: "sha256:b".to_string(),
                error_code: Some("F454".to_string()),
            },
        ];

        let artifact = build_execution_artifact(&payload, &decisions).expect("artifact");
        let events = artifact
            .get("provenance")
            .and_then(|v| v.get("events"))
            .and_then(|v| v.as_array())
            .expect("events array");

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].get("seq").unwrap(), 1);
        assert_eq!(events[1].get("seq").unwrap(), 2);
    }

    #[test]
    fn execution_artifact_event_has_required_schema_fields() {
        let payload = sample_payload();
        let decisions = vec![GuardDecision {
            seq: 99,
            op: "tool_expose".to_string(),
            name: "WeatherAPI.get_current".to_string(),
            effect_class: Some("read".to_string()),
            mode: "exec".to_string(),
            decision: "allowed".to_string(),
            policy_rule_id: Some("allow-1".to_string()),
            input_hash: "sha256:abc123".to_string(),
            error_code: None,
        }];

        let artifact = build_execution_artifact(&payload, &decisions).expect("artifact");
        let event = artifact
            .get("provenance")
            .and_then(|v| v.get("events"))
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_object())
            .expect("first event object");

        let required = [
            "seq",
            "op",
            "name",
            "effect_class",
            "mode",
            "decision",
            "policy_rule_id",
            "input_hash",
        ];

        for key in required {
            assert!(
                event.contains_key(key),
                "missing required event key '{}'",
                key
            );
        }
    }

    #[test]
    fn execution_artifact_preserves_input_hash_values() {
        let payload = sample_payload();
        let decisions = vec![
            GuardDecision {
                seq: 4,
                op: "tool_call".to_string(),
                name: "WeatherAPI.get_current".to_string(),
                effect_class: Some("read".to_string()),
                mode: "exec".to_string(),
                decision: "allowed".to_string(),
                policy_rule_id: Some("allow-tool".to_string()),
                input_hash: "sha256:tool".to_string(),
                error_code: None,
            },
            GuardDecision {
                seq: 1,
                op: "lens_call".to_string(),
                name: "trim".to_string(),
                effect_class: Some("read".to_string()),
                mode: "exec".to_string(),
                decision: "allowed".to_string(),
                policy_rule_id: Some("allow-lens".to_string()),
                input_hash: "sha256:lens".to_string(),
                error_code: None,
            },
            GuardDecision {
                seq: 20,
                op: "tool_expose".to_string(),
                name: "WeatherAPI.get_current".to_string(),
                effect_class: Some("read".to_string()),
                mode: "exec".to_string(),
                decision: "allowed".to_string(),
                policy_rule_id: Some("allow-expose".to_string()),
                input_hash: "sha256:expose".to_string(),
                error_code: None,
            },
            GuardDecision {
                seq: 8,
                op: "message_emit".to_string(),
                name: "user#1".to_string(),
                effect_class: None,
                mode: "exec".to_string(),
                decision: "allowed".to_string(),
                policy_rule_id: Some("allow-message".to_string()),
                input_hash: "sha256:message".to_string(),
                error_code: None,
            },
        ];

        let artifact = build_execution_artifact(&payload, &decisions).expect("artifact");
        let events = artifact
            .get("provenance")
            .and_then(|v| v.get("events"))
            .and_then(|v| v.as_array())
            .expect("events array");

        let hashes: Vec<&str> = events
            .iter()
            .map(|e| {
                e.get("input_hash")
                    .and_then(|v| v.as_str())
                    .expect("input_hash string")
            })
            .collect();
        assert_eq!(
            hashes,
            vec![
                "sha256:tool",
                "sha256:lens",
                "sha256:expose",
                "sha256:message"
            ]
        );
    }

    #[test]
    fn execution_artifact_hash_chain_replay_matches_head() {
        let payload = sample_payload();
        let decisions = vec![
            GuardDecision {
                seq: 3,
                op: "tool_expose".to_string(),
                name: "WeatherAPI.get_current".to_string(),
                effect_class: Some("read".to_string()),
                mode: "exec".to_string(),
                decision: "allowed".to_string(),
                policy_rule_id: Some("allow-expose".to_string()),
                input_hash: "sha256:aaa".to_string(),
                error_code: None,
            },
            GuardDecision {
                seq: 9,
                op: "message_emit".to_string(),
                name: "user#1".to_string(),
                effect_class: None,
                mode: "exec".to_string(),
                decision: "denied".to_string(),
                policy_rule_id: None,
                input_hash: "sha256:bbb".to_string(),
                error_code: Some("F454".to_string()),
            },
        ];

        let artifact = build_execution_artifact(&payload, &decisions).expect("artifact");
        let events = artifact
            .get("provenance")
            .and_then(|v| v.get("events"))
            .and_then(|v| v.as_array())
            .expect("events array");
        let emitted_head = artifact
            .get("provenance")
            .and_then(|v| v.get("hash_chain"))
            .and_then(|v| v.get("head"))
            .and_then(|v| v.as_str())
            .expect("head");

        let h0_input = serde_json::json!({
            "facet_version": payload.metadata.facet_version,
            "host_profile_id": payload.metadata.host_profile_id,
            "document_hash": payload.metadata.document_hash,
            "policy_hash": payload.metadata.policy_hash,
            "policy_version": payload.metadata.policy_version,
            "profile": payload.metadata.profile,
            "mode": payload.metadata.mode,
        });

        let mut replay_head = sha256_prefixed(canonicalize_json(&h0_input).unwrap().as_bytes());
        for event in events {
            let chain_input = serde_json::json!({
                "prev": replay_head,
                "event": event,
            });
            replay_head = sha256_prefixed(canonicalize_json(&chain_input).unwrap().as_bytes());
        }

        assert_eq!(replay_head, emitted_head);
    }

    #[test]
    fn execution_artifact_hash_chain_changes_on_event_tamper() {
        let payload = sample_payload();
        let decisions = vec![GuardDecision {
            seq: 1,
            op: "tool_call".to_string(),
            name: "WeatherAPI.get_current".to_string(),
            effect_class: Some("read".to_string()),
            mode: "exec".to_string(),
            decision: "allowed".to_string(),
            policy_rule_id: None,
            input_hash: "sha256:toolhash".to_string(),
            error_code: None,
        }];

        let artifact = build_execution_artifact(&payload, &decisions).expect("artifact");
        let original_head = artifact
            .get("provenance")
            .and_then(|v| v.get("hash_chain"))
            .and_then(|v| v.get("head"))
            .and_then(|v| v.as_str())
            .expect("head")
            .to_string();

        let mut tampered_event = artifact
            .get("provenance")
            .and_then(|v| v.get("events"))
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .cloned()
            .expect("event");
        tampered_event["name"] = serde_json::Value::String("WeatherAPI.refund".to_string());

        let h0_input = serde_json::json!({
            "facet_version": payload.metadata.facet_version,
            "host_profile_id": payload.metadata.host_profile_id,
            "document_hash": payload.metadata.document_hash,
            "policy_hash": payload.metadata.policy_hash,
            "policy_version": payload.metadata.policy_version,
            "profile": payload.metadata.profile,
            "mode": payload.metadata.mode,
        });

        let h0 = sha256_prefixed(canonicalize_json(&h0_input).unwrap().as_bytes());
        let tampered_chain_input = serde_json::json!({
            "prev": h0,
            "event": tampered_event,
        });
        let tampered_head =
            sha256_prefixed(canonicalize_json(&tampered_chain_input).unwrap().as_bytes());

        assert_ne!(tampered_head, original_head);
    }

    #[test]
    fn execution_artifact_includes_valid_attestation_envelope() {
        let payload = sample_payload();
        let signature = "A".repeat(86);
        let artifact = build_execution_artifact_with_attestation(
            &payload,
            &[],
            Some(serde_json::json!({
                "algo": "ed25519",
                "key_id": "k1",
                "sig": signature,
            })),
        )
        .expect("artifact with attestation");

        let attestation = artifact
            .get("attestation")
            .and_then(|v| v.as_object())
            .expect("attestation object");
        assert_eq!(attestation.get("algo").unwrap(), "ed25519");
        assert_eq!(attestation.get("key_id").unwrap(), "k1");
        assert_eq!(attestation.get("sig").unwrap(), &signature);
    }

    #[test]
    fn execution_artifact_rejects_invalid_attestation_algo() {
        let payload = sample_payload();
        let err = build_execution_artifact_with_attestation(
            &payload,
            &[],
            Some(serde_json::json!({
                "algo": "rsa2048",
                "key_id": "k1",
                "sig": "AbCdEf0123_-",
            })),
        )
        .unwrap_err();

        assert!(err.to_string().contains("Attestation.algo"));
    }

    #[test]
    fn execution_artifact_rejects_invalid_attestation_sig() {
        let payload = sample_payload();
        let err = build_execution_artifact_with_attestation(
            &payload,
            &[],
            Some(serde_json::json!({
                "algo": "x.acme.ed25519",
                "key_id": "k2",
                "sig": "not+base64url",
            })),
        )
        .unwrap_err();

        assert!(err.to_string().contains("Attestation.sig"));
    }
}
