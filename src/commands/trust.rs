//! Local verifier policy, never sourced from the artifact or model.
use super::run::read_bounded_json;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    version: String,
    facet_version: String,
    host_profile_id: String,
    not_before: u64,
    expires_at: u64,
    keys: Vec<Key>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    key_id: String,
    public_key: String,
    revoked: bool,
}

pub(super) fn verify(path: &Path, artifact: &Value, head: &str) -> Result<()> {
    let envelope = &artifact["attestation"];
    ensure!(
        envelope["algo"] == "ed25519",
        "expected signed Ed25519 Appendix F artifact"
    );
    let policy: Trust = read_bounded_json(path)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .context("invalid local trust policy")?;
    let metadata = &artifact["metadata"];
    ensure!(
        policy.version == "fct.appendix-f-trust/1"
            && metadata["facet_version"] == policy.facet_version
            && metadata["host_profile_id"] == policy.host_profile_id
            && (1..=128).contains(&policy.keys.len()),
        "inapplicable trust policy"
    );

    // F.5 signs the head, not key_id. Reject aliases, including revoked ones.
    let mut ids = HashSet::new();
    let mut material = HashSet::new();
    let mut selected = None;
    for key in &policy.keys {
        let public: [u8; 32] = URL_SAFE_NO_PAD
            .decode(&key.public_key)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .context("invalid public key")?;
        ensure!(
            !key.key_id.trim().is_empty() && ids.insert(&key.key_id) && material.insert(public),
            "ambiguous trust policy"
        );
        if envelope["key_id"] == key.key_id && !key.revoked {
            selected = Some(public);
        }
    }
    let public = selected.context("untrusted signing key")?;
    let signature = URL_SAFE_NO_PAD
        .decode(envelope["sig"].as_str().context("missing signature")?)
        .context("invalid signature encoding")?;
    // The UTF-8 head includes the sha256: prefix. Only use keys dedicated to F.5.
    UnparsedPublicKey::new(&ED25519, public)
        .verify(head.as_bytes(), &signature)
        .map_err(|_| anyhow::anyhow!("invalid Appendix F signature"))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    ensure!(
        (policy.not_before..policy.expires_at).contains(&now)
            && policy.expires_at <= 9_007_199_254_740_991,
        "trust policy is not current"
    );
    Ok(())
}
