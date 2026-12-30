//! Offline only. The adapter owns wire parsing; the host owns authorization.
mod metrics;
use self::metrics::Metrics;
use anyhow::{ensure, Result};
use fct_adapter::{decode_json, AnthropicMessagesAdapter, OpenAiCompatAdapter, ProviderAdapter};
use fct_ast::{BodyNode, FacetNode, ScalarValue, ValueNode};
use fct_engine::{
    execute_guarded_turn, AttemptRecording, ConfirmedOutcome::Succeeded, EngineError,
    ExecutionContext, ExecutionMode, GuardedAttempt, GuardedTool, OperationContext,
    OperationLedger, RDagEngine, Section, TokenBoxModel, ToolInvocation,
};
use fct_render::{RenderContext, Renderer};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    fs,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc,
    },
    time::Instant,
};

const SOURCE: &str = include_str!("order.facet");
const BUDGET: i64 = 75000;
fn hash(s: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(s.as_bytes()))
}

// This fixture contract has two static messages, no imports and no inputs.
fn compile(
    source: &str,
    provider: &str,
    host: &str,
) -> Result<(fct_render::RenderOutput, ExecutionContext)> {
    let doc = fct_parser::parse_document(source).map_err(anyhow::Error::msg)?;
    fct_validator::TypeChecker::new().validate(&doc)?;
    let mut engine = RDagEngine::new();
    engine.build(&doc)?;
    engine.validate()?;
    let mut ctx = ExecutionContext::new_with_mode(10000, ExecutionMode::Exec);
    ctx.host_profile_id = host.to_owned();
    engine.execute(&mut ctx)?;
    let model = TokenBoxModel::new(4096);
    let mut sections = vec![];
    for block in &doc.blocks {
        let (role, b) = match block {
            FacetNode::System(b) => ("system", b),
            FacetNode::User(b) => ("user", b),
            _ => continue,
        };
        let content = b
            .body
            .iter()
            .find_map(|item| match item {
                BodyNode::KeyValue(kv) if kv.key == "content" => Some(kv.value.clone()),
                _ => None,
            })
            .expect("literal fixture message");
        sections.push(
            Section::from_content(format!("{role}#1"), content, model.tokenizer()).with_role(role),
        );
    }
    let allocation = model.allocate(sections, &fct_std::LensRegistry::new())?;
    let output = Renderer::new().render_with_trace(
        &doc,
        &allocation,
        RenderContext {
            document_hash: Some(hash(source)),
            host_profile_id: Some(host.into()),
            target_provider_id: Some(provider.into()),
            policy_hash: ctx.policy_hash.clone(),
            computed_vars: Some(ctx.variables.clone()),
            mode: Some("exec".into()),
            budget_units: Some(4096),
            ..Default::default()
        },
    )?;
    ensure!(
        output.tool_contracts.len() == 1 && output.tool_contracts[0].name() == "Payments.submit"
    );
    Ok((output, ctx))
}

// Only the scalar kinds used by the synthetic order. Keep token kinds intact.
fn invocation(args: &Value, id: &str) -> ToolInvocation {
    ToolInvocation {
        tool_name: "Payments.submit".into(),
        invocation_id: Some(id.into()),
        arguments: args
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                let value = match v {
                    Value::String(s) => ValueNode::String(s.clone()),
                    Value::Number(n) => ValueNode::Scalar(ScalarValue::Int(n.as_i64().unwrap())),
                    _ => panic!("unexpected fixture type"),
                };
                (k.clone(), value)
            })
            .collect(),
    }
}

// Apply the same fault to the recorded wire response in each dialect.
fn wire(chat: bool, case: &str, restart: bool) -> Result<Value> {
    let raw: &[u8] = if chat {
        include_bytes!("chat.json")
    } else {
        include_bytes!("messages.json")
    };
    let mut response = decode_json(raw)?;
    let blocks = if chat {
        &mut response["choices"][0]["message"]["tool_calls"]
    } else {
        &mut response["content"]
    };
    let calls = blocks.as_array_mut().unwrap();
    if matches!(case, "aggregate" | "invalid_tail") {
        calls.push(calls[0].clone());
    }
    for (i, block) in calls.iter_mut().enumerate() {
        block["id"] = json!(format!("call-{}", i + 1 + usize::from(restart)));
        let mut args = if chat {
            decode_json(block["function"]["arguments"].as_str().unwrap().as_bytes())?
        } else {
            block["input"].clone()
        };
        match case {
            "hidden_tool" => {
                if chat {
                    block["function"]["name"] = json!("Payments__refund")
                } else {
                    block["name"] = json!("Payments__refund")
                }
            }
            "wrong_type" => args["amount_minor"] = json!("50000"),
            "invalid_tail" if i == 1 => args["amount_minor"] = json!("50000"),
            "wrong_merchant" => args["merchant"] = json!("other-store"),
            "over_limit" => args["amount_minor"] = json!(50001),
            "changed_amount" => args["amount_minor"] = json!(49999),
            _ => {}
        }
        if chat {
            block["function"]["arguments"] = json!(serde_json::to_string(&args)?);
        } else {
            block["input"] = args;
        }
    }
    Ok(response)
}

fn run_case(
    adapter: &dyn ProviderAdapter,
    chat: bool,
    case: &str,
    dir: Option<&Path>,
    metrics: &mut Metrics,
) -> Result<Value> {
    let mut host = decode_json(include_bytes!("host.json"))?;
    // Fixture approvals and trusted state are not derived from provider arguments.
    match case {
        "wrong_merchant" => host["args"]["merchant"] = json!("other-store"),
        "over_limit" => host["args"]["amount_minor"] = json!(50001),
        "unconfirmed" => host["snapshot"]["state"]["confirmed"] = json!(false),
        "missing_state" => {
            host["snapshot"]["state"]
                .as_object_mut()
                .unwrap()
                .remove("confirmed");
        }
        _ => {}
    }
    let source = SOURCE
        .lines()
        .filter(|line| case != "not_granted" || !line.contains("id: \"submit\""))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let start = Instant::now();
    let (mut output, ctx) = compile(
        &source,
        adapter.provider_id(),
        host["host_profile_id"].as_str().unwrap(),
    )?;
    metrics.compile_us.observe(start.elapsed());
    let canonical = serde_json::to_value(&output.payload)?;
    let request = adapter.render_request(&output.payload)?;
    let metadata = &output.payload.metadata;
    let scope = hash("team-a:sandbox:USD");
    let intents = [hash("purchase:1"), hash("purchase:2")];
    let actor = hash("buyer");
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    let failure = case.to_owned();
    let tool = GuardedTool::new(
        output.tool_contracts.remove(0),
        host["state_types"].clone(),
        host["policy"].clone(),
        Some("USD".into()),
        move |_| {
            counter.fetch_add(1, SeqCst);
            match failure.as_str() {
                "handler_failure" => Err(EngineError::ExecutionError {
                    message: "synthetic failure".into(),
                }),
                "schema_failure" => Ok(ValueNode::Scalar(ScalarValue::Bool(false))),
                _ => Ok(ValueNode::String("synthetic-receipt".into())),
            }
        },
    )?;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("scope.db");
    let mut db = OperationLedger::create(&path, &scope, BUDGET)?;
    let mut decisions = vec![];
    let mut reason = String::new();
    let rounds = if matches!(case, "restart" | "retry_unknown") {
        2
    } else {
        1
    };
    let prefix = if chat { "chat" } else { "messages" };
    for round in 1..=rounds {
        if round == 2 {
            ensure!(
                reason
                    == if case == "restart" {
                        "succeeded"
                    } else {
                        "unknown"
                    }
            );
            drop(db);
            db = OperationLedger::open(&path, &scope, BUDGET)?;
        }
        let response = wire(chat, case, round == 2)?;
        metrics.attempted += if chat {
            response["choices"][0]["message"]["tool_calls"]
                .as_array()
                .unwrap()
                .len()
        } else {
            response["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|block| block["type"] == "tool_use")
                .count()
        };
        let turn = match adapter.parse_response(&output.payload, &response) {
            Ok(turn) => turn,
            Err(err) => {
                reason = err.public_reason().to_owned();
                break;
            }
        };
        ensure!((1..=intents.len()).contains(&turn.tool_calls.len()));
        let calls = turn
            .tool_calls
            .iter()
            .map(|call| {
                let mut inv = invocation(
                    &Value::Object(call.arguments.clone()),
                    call.id.as_deref().expect("recorded call id"),
                );
                inv.tool_name = call.name.clone();
                (&tool, inv)
            })
            .collect();
        let guard_start = Cell::new(None::<Instant>);
        let mut validated = 0;
        let result = execute_guarded_turn(
            calls,
            &mut db,
            |i, _| {
                validated += 1;
                let context = OperationContext {
                    scope_hash: &scope,
                    intent_hash: &intents[i],
                    actor_hash: &actor,
                    document_hash: &metadata.document_hash,
                    host_profile_id: &metadata.host_profile_id,
                    mode: ExecutionMode::Exec,
                    policy: ctx.effective_policy.as_ref(),
                    computed_vars: Some(&ctx.variables),
                };
                let pin = tool.bind(
                    &invocation(&host["args"], "host"),
                    &context,
                    host["snapshot"].clone(),
                )?;
                guard_start.set(Some(Instant::now()));
                Ok(GuardedAttempt {
                    context,
                    binding: Some(Arc::new(pin)),
                    recording: Some(AttemptRecording {
                        run_id: "fixture",
                        turn: round,
                        provider_id: adapter.provider_id(),
                        provider_version: "1",
                        canonical_request: &canonical,
                        provider_request: &request,
                        provider_response: &response,
                        verified_snapshot: &host["snapshot"],
                    }),
                })
            },
            |_, d| {
                metrics.decision(d, guard_start.take().expect("prepared call").elapsed());
                decisions.push(d.error_code.clone().unwrap_or_else(|| d.decision.clone()));
                Ok(())
            },
            |_, _, _| (!matches!(case, "lost_ack" | "retry_unknown")).then_some(Succeeded),
        );
        metrics.validated += validated;
        reason = match result {
            Ok(results) => {
                let ValueNode::String(receipt) = &results[0].result else {
                    anyhow::bail!("invalid receipt")
                };
                ensure!(receipt == "synthetic-receipt");
                if let (Some(dir), "allow") = (dir, case) {
                    fs::write(
                        dir.join(format!("{prefix}-result.json")),
                        serde_json_canonicalizer::to_vec(receipt)?,
                    )?;
                }
                "succeeded"
            }
            Err(EngineError::InvalidArguments { .. }) => "invalid_arguments",
            Err(EngineError::PolicyDenied { .. }) => "F454",
            Err(EngineError::GuardUndecidable { .. }) => "F455",
            Err(EngineError::InsufficientBudget) => "insufficient_budget",
            Err(EngineError::DuplicateOperation) => "duplicate_operation",
            Err(EngineError::InvalidResult { .. }) => "invalid_result",
            Err(EngineError::HandlerFailed { .. }) => "handler_failed",
            Err(EngineError::LedgerOutcomeUnknown) => "unknown",
            Err(e) => return Err(e.into()),
        }
        .to_string();
    }
    let mut dispatched = 0;
    let mut refusals = vec![];
    for intent in &intents {
        let op = fct_engine::operation_id(&scope, &metadata.document_hash, intent)?;
        for attempt in db.attempts(&op)? {
            metrics.outcome(&attempt);
            if let Some(code) = attempt.denial {
                refusals.push(code);
            }
            dispatched += usize::from(attempt.states.iter().any(|s| s == "dispatching"));
        }
    }
    ensure!(
        refusals
            .iter()
            .eq(decisions.iter().filter(|d| *d != "allowed")),
        "denial mismatch: {case}"
    );
    let entries = count.load(SeqCst);
    metrics.dispatch_count += entries;
    ensure!(dispatched == entries, "dispatch count mismatch: {case}");
    if !decisions.is_empty() {
        let evidence = db.attempt_evidence("fixture", 1, "call-1")?;
        if let Some(dir) = dir {
            fs::write(
                dir.join(format!("{prefix}-{case}.json")),
                serde_json_canonicalizer::to_vec(&evidence)?,
            )?;
        }
    }
    Ok(json!([
        case,
        reason,
        dispatched,
        db.available()?,
        decisions
    ]))
}

pub fn run(dir: Option<&Path>) -> Result<usize> {
    if let Some(dir) = dir {
        fs::create_dir(dir)?;
    }
    let chat = OpenAiCompatAdapter::new("fixture");
    let messages = AnthropicMessagesAdapter::new("fixture", 128);
    let expected = decode_json(include_bytes!("expected.json"))?;
    let mut rows = vec![];
    let mut metrics = Metrics::default();
    println!("case | outcome | calls | available_minor | decisions (both dialects)");
    for row in expected.as_array().unwrap() {
        let case = row[0].as_str().unwrap();
        let actual = run_case(&chat, true, case, dir, &mut metrics)?;
        ensure!(&actual == row, "chat: expected {row}, got {actual}");
        let other = run_case(&messages, false, case, dir, &mut metrics)?;
        ensure!(&other == row, "messages: expected {row}, got {other}");
        println!(
            "{case} | {} | {} | {} | {}",
            actual[1].as_str().unwrap(),
            actual[2],
            actual[3],
            actual[4]
        );
        rows.push(actual);
    }
    if let Some(dir) = dir {
        fs::write(
            dir.join("metrics.json"),
            serde_json_canonicalizer::to_vec(&metrics)?,
        )?;
        fs::write(
            dir.join("summary.json"),
            serde_json_canonicalizer::to_vec(&rows)?,
        )?;
    }
    Ok(rows.len())
}

#[allow(dead_code)]
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args.next();
    ensure!(
        args.next().is_none(),
        "expected at most one new output directory"
    );
    run(dir.as_deref().map(Path::new))?;
    Ok(())
}
