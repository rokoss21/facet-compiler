//! FACET §13.7. Host commitments never come from a provider turn.
use crate::evidence::digest;
use crate::r_dag::compute_policy_hash;
use crate::{value_node_map_to_json, EngineError, EngineResult, ExecutionMode, ToolInvocation};
use fct_ast::{OrderedMap, ValueNode};
use fct_validator::ToolContract;
use serde_json::{json, Value};
use std::collections::{hash_map::Entry, HashMap};

/// Trusted, precommitted values for a single logical operation. The host
/// authenticates these and supplies the resolved document and policy.
pub struct OperationContext<'a> {
    pub scope_hash: &'a str,
    pub document_hash: &'a str,
    pub intent_hash: &'a str,
    pub actor_hash: &'a str,
    pub host_profile_id: &'a str,
    pub mode: ExecutionMode,
    pub policy: Option<&'a OrderedMap<String, ValueNode>>,
    pub computed_vars: Option<&'a HashMap<String, ValueNode>>,
}

impl OperationContext<'_> {
    pub(crate) fn validated_id(&self) -> EngineResult<String> {
        check_digest(self.actor_hash)?;
        if self.host_profile_id.trim().is_empty() {
            return Err(EngineError::InvalidOperationContext);
        }
        operation_id(self.scope_hash, self.document_hash, self.intent_hash)
    }
}

pub(crate) fn check_digest(value: &str) -> EngineResult<()> {
    if value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    }) {
        Ok(())
    } else {
        Err(EngineError::InvalidOperationContext)
    }
}

/// The same key is used by historical RFC 0005 receipts and live proposals.
/// Caller-supplied correlation IDs are deliberately not parameters.
pub fn operation_id(
    scope_hash: &str,
    document_hash: &str,
    intent_hash: &str,
) -> EngineResult<String> {
    for hash in [scope_hash, document_hash, intent_hash] {
        check_digest(hash)?;
    }
    digest(&json!({
        "domain": "facet.operation/1", "scope_hash": scope_hash,
        "document_hash": document_hash, "intent_hash": intent_hash
    }))
}

// JCS alone does not distinguish integer 1 from float 1.0 or -0.0 from 0.0.
fn collect_floats(value: &Value, path: &str, tags: &mut Vec<(String, &'static str)>) {
    match value {
        Value::Number(n) if n.is_f64() => {
            let tag = if n.as_f64().is_some_and(|f| f == 0.0 && f.is_sign_negative()) {
                "-0"
            } else {
                "float"
            };
            tags.push((path.into(), tag));
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                collect_floats(item, &format!("{path}/{i}"), tags);
            }
        }
        Value::Object(items) => {
            for (key, item) in items {
                let key = key.replace('~', "~0").replace('/', "~1");
                collect_floats(item, &format!("{path}/{key}"), tags);
            }
        }
        _ => {}
    }
}

/// Read-only commitments for one validated call. Not a grant, a claim or
/// proof of dispatch. Only the executor builds these from registered schemas.
pub struct OperationProposal {
    operation_id: String,
    proposal_hash: String,
}

impl OperationProposal {
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    pub fn proposal_hash(&self) -> &str {
        &self.proposal_hash
    }

    pub(crate) fn for_validated_call(
        context: &OperationContext<'_>,
        contract: &ToolContract,
        invocation: &ToolInvocation,
    ) -> EngineResult<Self> {
        let id = context.validated_id()?;
        let args = value_node_map_to_json(&invocation.arguments)?;
        let mut tags = vec![];
        collect_floats(&args, "", &mut tags);
        tags.sort_unstable();
        let proposal = digest(&json!({
            "domain": "facet.proposal/1", "operation_id": id,
            "actor_hash": context.actor_hash, "host_profile_id": context.host_profile_id,
            "schema_hash": contract.schema_hash()?, "policy_version": contract.policy_version(),
            "policy_hash": compute_policy_hash(contract.policy_version(), context.policy)?,
            "args_hash": digest(&args)?, "float_tags": tags,
        }))?;
        Ok(Self {
            operation_id: id,
            proposal_hash: proposal,
        })
    }
}

/// Bounded, process-local claims. Share the same instance for the complete
/// retry window. No eviction, implicit retry or restart protection.
pub struct OperationClaims {
    capacity: usize,
    proposals: HashMap<String, String>,
}

impl OperationClaims {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            proposals: HashMap::new(),
        }
    }

    pub fn proposal_hash(&self, id: &str) -> Option<&str> {
        self.proposals.get(id).map(String::as_str)
    }

    /// Only called after recording a successful guard decision.
    pub(crate) fn claim(&mut self, candidate: OperationProposal) -> EngineResult<()> {
        let OperationProposal {
            operation_id: id,
            proposal_hash: proposal,
        } = candidate;
        let full = self.proposals.len() >= self.capacity;
        match self.proposals.entry(id) {
            Entry::Occupied(e) if e.get() == &proposal => Err(EngineError::DuplicateOperation),
            Entry::Occupied(_) => Err(EngineError::OperationConflict),
            Entry::Vacant(_) if full => Err(EngineError::OperationStoreFull),
            Entry::Vacant(e) => {
                e.insert(proposal);
                Ok(())
            }
        }
    }
}
