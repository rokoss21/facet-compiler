use crate::EngineResult;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn digest(value: &Value) -> EngineResult<String> {
    let bytes = serde_json_canonicalizer::to_vec(value)?;
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

/// Appendix F.4. Hash the exact ordered events returned to the caller.
pub fn execution_provenance(seed: &Value, events: Vec<Value>) -> EngineResult<Value> {
    let mut head = digest(seed)?;
    for event in &events {
        head = digest(&json!({ "prev": head, "event": event }))?;
    }
    Ok(json!({
        "events": events,
        "hash_chain": { "algo": "sha256", "head": head }
    }))
}
