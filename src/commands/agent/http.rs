//! Opt-in native host I/O. Only synthetic tool results are supported here.
#[cfg(test)]
mod tests;

use super::{drive, ClientError, ProviderClient, RunBounds, Transport};
pub use super::{AgentStop, ProviderStage};
use fct_adapter::{
    AnthropicMessagesAdapter, OpenAiCompatAdapter, OpenAiResponsesAdapter, ProviderAdapter,
    MAX_JSON_BYTES,
};
use fct_engine::{ActionLimits, ExecutionMode};
use fct_render::GuardDecision;
use reqwest::{
    header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, RETRY_AFTER},
    Client, StatusCode, Url,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant},
};

/// Trusted host choices only. No arbitrary URL, proxy, credentials on local
/// connections or provider-selected headers.
pub enum Endpoint<'a> {
    LocalChat(SocketAddr),
    OpenAiChat { api_key: &'a str },
    OpenAiResponses { api_key: &'a str },
    AnthropicMessages { api_key: &'a str, max_tokens: usize },
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub connect: Duration,
    pub read: Duration,
    pub total: Duration,
    pub max_bytes: usize,
    pub max_turns: usize,
    /// Only raise above one for a replay-safe model request. Never retries tools.
    pub max_initial_attempts: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            read: Duration::from_secs(15),
            total: Duration::from_secs(30),
            max_bytes: MAX_JSON_BYTES,
            max_turns: 8,
            max_initial_attempts: 1,
        }
    }
}

/// No request, URL, body, headers or underlying library error is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("F801: HTTP requires explicit exec mode")]
    Pure,
    #[error("invalid host configuration")]
    Configuration,
    #[error("host preparation failed")]
    Preparation,
    #[error("connection or TLS failed")]
    Connect,
    #[error("request timed out")]
    Timeout,
    #[error("transport failed")]
    Transfer,
    #[error("HTTP status {0}")]
    Status(u16),
    #[error("expected an unencoded JSON response")]
    MediaType,
    #[error("response exceeds byte limit")]
    TooLarge,
    #[error("invalid or ambiguous JSON response")]
    InvalidJson,
}

/// A failed later turn preserves earlier decisions and observed mock entries.
pub struct Report {
    pub stop: AgentStop,
    pub transport_error: Option<TransportError>,
    /// Includes continuation requests, unlike retried_statuses.
    pub http_attempts: usize,
    /// Statuses that triggered another POST, not the terminal error.
    pub retried_statuses: Vec<u16>,
    pub turns: usize,
    pub dispatch_count: usize,
    pub guard_decisions: Vec<GuardDecision>,
}

struct Route {
    url: Url,
    headers: HeaderMap,
    adapter: Box<dyn ProviderAdapter>,
}

impl Endpoint<'_> {
    fn route(self, model: &str) -> Result<Route, TransportError> {
        use TransportError::Configuration;
        if model.trim().is_empty() {
            return Err(Configuration);
        }
        let mut headers = HeaderMap::new();
        let (url, adapter): (String, Box<dyn ProviderAdapter>) = match self {
            Self::LocalChat(addr) => {
                if !addr.ip().is_loopback()
                    || addr.port() == 0
                    || matches!(addr, SocketAddr::V6(v6) if v6.scope_id() != 0)
                {
                    return Err(Configuration);
                }
                (
                    format!("http://{addr}/v1/chat/completions"),
                    Box::new(OpenAiCompatAdapter::new(model)),
                )
            }
            Self::OpenAiChat { api_key } => {
                headers.insert(AUTHORIZATION, secret("Bearer ", api_key)?);
                (
                    "https://api.openai.com/v1/chat/completions".into(),
                    Box::new(OpenAiCompatAdapter::new(model)),
                )
            }
            Self::OpenAiResponses { api_key } => {
                headers.insert(AUTHORIZATION, secret("Bearer ", api_key)?);
                (
                    "https://api.openai.com/v1/responses".into(),
                    Box::new(OpenAiResponsesAdapter::new(model)),
                )
            }
            Self::AnthropicMessages {
                api_key,
                max_tokens,
            } => {
                if max_tokens == 0 {
                    return Err(Configuration);
                }
                headers.insert("x-api-key", secret("", api_key)?);
                headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
                (
                    "https://api.anthropic.com/v1/messages".into(),
                    Box::new(AnthropicMessagesAdapter::new(model, max_tokens)),
                )
            }
        };
        Ok(Route {
            url: Url::parse(&url).map_err(|_| Configuration)?,
            headers,
            adapter,
        })
    }
}

fn secret(prefix: &str, key: &str) -> Result<HeaderValue, TransportError> {
    if key.is_empty() || key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(TransportError::Configuration);
    }
    let mut value = HeaderValue::from_str(&format!("{prefix}{key}"))
        .map_err(|_| TransportError::Configuration)?;
    value.set_sensitive(true);
    Ok(value)
}

struct Http {
    client: Client,
    url: Url,
    headers: HeaderMap,
    runtime: tokio::runtime::Runtime,
    error: Option<TransportError>,
    limits: Limits,
    attempts: usize,
    retried_statuses: Vec<u16>,
}

fn retry_delay(
    status: u16,
    headers: &HeaderMap,
    attempt: usize,
    remaining: Duration,
) -> Option<Duration> {
    if !matches!(status, 429 | 500 | 502 | 503 | 504) {
        return None;
    }
    let mut delay = match attempt {
        1 => Duration::from_millis(100),
        2 => Duration::from_millis(200),
        _ => return None,
    };
    // A date would require a wall clock. Never shorten an ambiguous server delay.
    let mut hints = headers.get_all(RETRY_AFTER).iter();
    if let Some(raw) = hints.next() {
        let value = raw.to_str().ok()?.trim();
        if hints.next().is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        delay = delay.max(Duration::from_secs(value.parse().ok()?));
    }
    (delay < remaining).then_some(delay)
}

fn classify(error: reqwest::Error) -> TransportError {
    if error.is_timeout() {
        TransportError::Timeout
    } else if error.is_connect() {
        TransportError::Connect
    } else {
        TransportError::Transfer
    }
}

impl Http {
    fn new(url: Url, headers: HeaderMap, limits: Limits) -> Result<Self, TransportError> {
        if limits.connect.is_zero()
            || limits.read.is_zero()
            || limits.total.is_zero()
            || limits.connect > limits.total
            || limits.read > limits.total
            || limits.total > Duration::from_secs(300)
            || !(1..=MAX_JSON_BYTES).contains(&limits.max_bytes)
            || !(1..=128).contains(&limits.max_turns)
            || !(1..=3).contains(&limits.max_initial_attempts)
            || tokio::runtime::Handle::try_current().is_ok()
        {
            return Err(TransportError::Configuration);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| TransportError::Preparation)?;
        let client = Client::builder()
            .use_rustls_tls()
            .http1_only()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(limits.connect)
            .read_timeout(limits.read)
            .timeout(limits.total)
            .build()
            .map_err(|_| TransportError::Preparation)?;
        Ok(Self {
            runtime,
            limits,
            attempts: 0,
            retried_statuses: Vec::new(),
            client,
            url,
            headers,
            error: None,
        })
    }

    fn post(&mut self, turn: usize, body: Vec<u8>, limit: usize) -> Result<Value, TransportError> {
        let deadline = Instant::now() + self.limits.total;
        let request = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header("accept", "application/json")
            .body(body);
        // Every continuation can contain tool results. Only the initial request
        // may be replayed, and only before the session accepts a proposal.
        let mut retry_of = None;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(TransportError::Timeout);
            }
            let next = request
                .try_clone()
                .ok_or(TransportError::Preparation)?
                .timeout(remaining);
            if let Some(status) = retry_of {
                self.retried_statuses.push(status);
            }
            self.attempts += 1;
            let response = self
                .runtime
                .block_on(async { next.send().await })
                .map_err(classify)?;
            if response.status() == StatusCode::OK {
                return self.runtime.block_on(Self::read_json(response, limit));
            }
            let status = response.status().as_u16();
            if turn != 0 || self.attempts >= self.limits.max_initial_attempts {
                return Err(TransportError::Status(status));
            }
            let delay = retry_delay(
                status,
                response.headers(),
                self.attempts,
                deadline.saturating_duration_since(Instant::now()),
            )
            .ok_or(TransportError::Status(status))?;
            drop(response);
            std::thread::sleep(delay);
            retry_of = Some(status);
        }
    }

    async fn read_json(
        mut response: reqwest::Response,
        limit: usize,
    ) -> Result<Value, TransportError> {
        let headers = response.headers();
        let mut types = headers.get_all(CONTENT_TYPE).iter();
        let json = types.next().and_then(|v| v.to_str().ok()).is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
        });
        if !json || types.next().is_some() || headers.contains_key(CONTENT_ENCODING) {
            return Err(TransportError::MediaType);
        }
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(TransportError::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            if chunk.len() > limit - bytes.len() {
                return Err(TransportError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        fct_adapter::decode_json(&bytes).map_err(|_| TransportError::InvalidJson)
    }
}

impl Transport for Http {
    fn exchange(
        &mut self,
        turn: usize,
        request: &Value,
        limits: &ActionLimits,
    ) -> Result<Value, ClientError> {
        limits.check_start()?;
        let body = serde_json::to_vec(request).map_err(|_| ClientError::TransportFailed)?;
        self.post(turn, body, limits.max_payload_bytes)
            .map_err(|error| {
                self.error = Some(error);
                ClientError::TransportFailed
            })
    }
}

/// Blocking native host API. Call outside a Tokio runtime. Only complete turns
/// reach the existing preflight, guard and synthetic tool executor.
pub fn run(
    input: &Path,
    runtime_input: Option<&Path>,
    mode: ExecutionMode,
    endpoint: Endpoint<'_>,
    model: &str,
    mock_results: &HashMap<String, Value>,
    limits: Limits,
) -> Result<Report, TransportError> {
    if mode != ExecutionMode::Exec {
        return Err(TransportError::Pure);
    }
    let Route {
        url,
        headers,
        adapter,
    } = endpoint.route(model)?;
    let provider = adapter.provider_id().to_owned();
    let mut client = ProviderClient {
        adapter: Some(adapter),
        session: None,
        transport: Http::new(url, headers, limits)?,
    };
    let bounds = RunBounds {
        max_payload_bytes: Some(limits.max_bytes),
        ..Default::default()
    };
    let options = crate::CompileOptions::default();
    let outcome = drive(
        input,
        runtime_input,
        options.budget,
        options.gas_limit,
        mode,
        &mut client,
        mock_results,
        &[],
        limits.max_turns,
        &bounds,
        &provider,
        None,
    );
    // Do not wait for a blocking OS resolver after a timed-out request.
    client.transport.runtime.shutdown_background();
    let outcome = outcome.map_err(|_| TransportError::Preparation)?;
    Ok(Report {
        stop: outcome.stop,
        transport_error: client.transport.error,
        http_attempts: client.transport.attempts,
        retried_statuses: client.transport.retried_statuses,
        turns: outcome.turns,
        dispatch_count: outcome.dispatch_count,
        guard_decisions: outcome.guard_decisions,
    })
}
