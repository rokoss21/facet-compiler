//! Native §13.14. No provider-facing serialization or private signing keys.
use super::{GuardBinding, GuardedTool};
use crate::{EngineError, EngineResult};
use fct_ast::Edition;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde_json::json;
use std::sync::{Arc, Mutex};

const MAX_TIME: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy)]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

/// Private host input. Neither this value nor its signature is a guard permit.
pub struct HumanApproval {
    pub nonce: [u8; 16],
    pub expires_at: u64,
    pub decision: ApprovalDecision,
    pub signature: [u8; 64],
}

/// Trusted reviewer and local time source. Share one authority across workers.
/// The clock must be bounded, nonblocking and non-reentrant; return None on failure.
pub struct ApprovalPolicy {
    key_id: String,
    public_key: [u8; 32],
    now: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    pub(super) trusted: Mutex<bool>,
}

impl ApprovalPolicy {
    pub fn new(
        key_id: String,
        public_key: [u8; 32],
        now: impl Fn() -> Option<u64> + Send + Sync + 'static,
    ) -> EngineResult<Self> {
        if !(1..=128).contains(&key_id.len())
            || !key_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(EngineError::InvalidOperationContext);
        }
        Ok(Self {
            key_id,
            public_key,
            now: Box::new(now),
            trusted: Mutex::new(true),
        })
    }

    /// Irreversible for this authority. Revoke before replacing the trusted key.
    pub fn revoke(&self) {
        *self.trusted.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    pub(super) fn current(&self, pin: &GuardBinding) -> bool {
        pin.approval.as_ref().is_some_and(|a| {
            a.expires_at <= MAX_TIME && (self.now)().is_some_and(|now| now < a.expires_at)
        })
    }

    pub(super) fn verify(&self, pin: &GuardBinding) -> Option<bool> {
        let a = pin.approval.as_ref()?;
        let message = pin
            .approval_message(self, a.nonce, a.expires_at, a.decision)
            .ok()?;
        UnparsedPublicKey::new(&ED25519, self.public_key)
            .verify(&message, &a.signature)
            .ok()?;
        if !*self.trusted.lock().ok()? || !self.current(pin) {
            return None;
        }
        Some(matches!(a.decision, ApprovalDecision::Allow))
    }
}

impl GuardBinding {
    /// Exact signing bytes for an independently reviewed action (§13.14).
    pub fn approval_message(
        &self,
        authority: &ApprovalPolicy,
        nonce: [u8; 16],
        expires_at: u64,
        decision: ApprovalDecision,
    ) -> EngineResult<Vec<u8>> {
        if expires_at == 0 || expires_at > MAX_TIME {
            return Err(EngineError::InvalidOperationContext);
        }
        let decision = match decision {
            ApprovalDecision::Allow => "allow",
            ApprovalDecision::Deny => "deny",
        };
        let nonce = format!("{:032x}", u128::from_be_bytes(nonce));
        Ok(serde_json_canonicalizer::to_vec(&json!({
            "domain": "facet.human-approval/1", "key_id": authority.key_id,
            "policy_version": self.policy_version, "proposal_hash": self.proposal,
            "binding_hash": self.binding, "nonce": nonce, "expires_at": expires_at, "decision": decision
        }))?)
    }

    /// Attach the host response. Verification happens on the actual invocation.
    pub fn with_approval(mut self, approval: HumanApproval) -> Self {
        self.approval = Some(approval);
        self
    }
}

impl GuardedTool {
    /// Require approval on every call to this registration. No downgrade path.
    pub fn require_approval(mut self, policy: Arc<ApprovalPolicy>) -> EngineResult<Self> {
        if !matches!(self.executor.edition, Edition::Alpha11 | Edition::Preview)
            || self.approval.is_some()
        {
            return Err(EngineError::InvalidOperationContext);
        }
        self.registration = Arc::new(());
        self.approval = Some(policy);
        Ok(self)
    }
}
