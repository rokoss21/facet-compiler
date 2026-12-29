use super::typed::node;
use fct_ast::{OrderedMap, ValueNode};
use fct_engine::{ExecutionMode, OperationContext, ToolInvocation};
use serde_json::Value;

pub fn object(value: &Value) -> OrderedMap<String, ValueNode> {
    let ValueNode::Map(map) = node(value) else {
        panic!()
    };
    map
}

pub fn context<'a>(
    v: &'a Value,
    policy: &'a OrderedMap<String, ValueNode>,
) -> OperationContext<'a> {
    let h = &v["handles"];
    OperationContext {
        scope_hash: h["scope"].as_str().unwrap(),
        document_hash: v["document_hash"].as_str().unwrap(),
        intent_hash: h["intent"].as_str().unwrap(),
        actor_hash: h["actor"].as_str().unwrap(),
        host_profile_id: v["host_profile_id"].as_str().unwrap(),
        mode: ExecutionMode::Exec,
        policy: Some(policy),
        computed_vars: None,
    }
}

pub fn invocation(args: &Value, id: &str) -> ToolInvocation {
    ToolInvocation {
        tool_name: "Stock.reserve".into(),
        arguments: object(args).into_iter().collect(),
        invocation_id: Some(id.into()),
    }
}
