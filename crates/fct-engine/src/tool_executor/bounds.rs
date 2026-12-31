//! Native host limits. These are not part of the FACET wire format.
use super::{value_node_map_to_json, value_node_to_json, DurableHandler, ToolInvocation};
use crate::{ActionLimit, EngineError, EngineResult};
use fct_ast::ValueNode;
use serde::Serialize;
use std::{
    io::{self, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[derive(Debug, Default, Clone)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone)]
pub struct ActionLimits {
    pub max_calls_per_turn: usize,
    pub max_payload_bytes: usize,
    pub max_result_bytes: usize,
    pub action_timeout: Duration,
    pub cancellation: Cancellation,
}

impl Default for ActionLimits {
    fn default() -> Self {
        Self {
            max_calls_per_turn: 32,
            max_payload_bytes: 1 << 20,
            max_result_bytes: 1 << 18,
            action_timeout: Duration::from_secs(30),
            cancellation: Cancellation::default(),
        }
    }
}

// Count compact JSON without allocating another copy of an oversized body.
struct Remaining(usize);
impl Write for Remaining {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ActionLimits {
    pub fn check_start(&self) -> Result<(), ActionLimit> {
        self.check_wait(Duration::ZERO)
    }

    fn check_wait(&self, elapsed: Duration) -> Result<(), ActionLimit> {
        if self.cancellation.is_cancelled() {
            return Err(ActionLimit::Cancelled);
        }
        if elapsed >= self.action_timeout {
            return Err(ActionLimit::ActionTimeout);
        }
        Ok(())
    }

    pub fn check_count(&self, count: usize) -> Result<(), ActionLimit> {
        if count > self.max_calls_per_turn {
            return Err(ActionLimit::CallsPerTurn);
        }
        Ok(())
    }

    pub fn check_payload(&self, value: &impl Serialize) -> Result<(), ActionLimit> {
        serde_json::to_writer(Remaining(self.max_payload_bytes), value)
            .map_err(|_| ActionLimit::PayloadBytes)
    }
}

pub(super) fn check_calls<'a>(
    calls: impl Iterator<Item = &'a ToolInvocation>,
    bytes: usize,
) -> EngineResult<()> {
    let mut remaining = Remaining(bytes);
    for call in calls {
        let args = value_node_map_to_json(&call.arguments)?;
        serde_json::to_writer(
            &mut remaining,
            &serde_json::json!({
                "id": call.invocation_id, "name": call.tool_name, "arguments": args,
            }),
        )
        .map_err(|_| ActionLimit::PayloadBytes)?;
    }
    Ok(())
}

pub(super) struct BoundedHandler {
    limits: ActionLimits,
    handler: DurableHandler,
    busy: AtomicBool,
}

struct Lease(Arc<BoundedHandler>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl BoundedHandler {
    pub(super) fn new(limits: ActionLimits, handler: DurableHandler) -> Self {
        Self {
            limits,
            handler,
            busy: AtomicBool::new(false),
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    pub(super) fn invoke(
        self: &Arc<Self>,
        invocation: &ToolInvocation,
        key: Option<&str>,
    ) -> EngineResult<ValueNode> {
        let start = Instant::now();
        self.limits.check_start()?;
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err(ActionLimit::HandlerBusy.into());
        }
        // The worker owns the slot, even after the caller stops waiting.
        let lease = Lease(self.clone());
        let request = invocation.clone();
        let key = key.map(str::to_owned);
        let failed = || EngineError::HandlerFailed {
            name: invocation.tool_name.clone(),
        };
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .spawn(move || {
                let result = lease.0.call(&request, start, key.as_deref());
                drop(lease);
                let _ = send.send(result);
            })
            .map_err(|_| failed())?;
        loop {
            let elapsed = start.elapsed();
            self.limits.check_wait(elapsed)?;
            let wait = (self.limits.action_timeout - elapsed).min(Duration::from_millis(5));
            let response = receive.recv_timeout(wait);
            self.limits.check_wait(start.elapsed())?;
            match response {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed()),
            }
        }
    }

    fn call(
        &self,
        invocation: &ToolInvocation,
        start: Instant,
        key: Option<&str>,
    ) -> EngineResult<ValueNode> {
        self.limits.check_wait(start.elapsed())?;
        let value = (self.handler)(invocation, key).map_err(|_| EngineError::HandlerFailed {
            name: invocation.tool_name.clone(),
        })?;
        let json = value_node_to_json(&value).map_err(|_| EngineError::HandlerFailed {
            name: invocation.tool_name.clone(),
        })?;
        serde_json::to_writer(Remaining(self.limits.max_result_bytes), &json)
            .map_err(|_| ActionLimit::ResultBytes)?;
        Ok(value)
    }
}
