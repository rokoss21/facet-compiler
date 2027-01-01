use super::*;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::TcpListener,
    thread,
    time::Instant,
};

const CONTRACT: &str = "examples/agent/stock-read.facet";
const DONE: &str =
    r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;

fn listen() -> TcpListener {
    TcpListener::bind(("127.0.0.1", 0)).unwrap()
}

fn reply(status: u16, media: &str, body: &str) -> String {
    format!("HTTP/1.1 {status} Test\r\nContent-Type: {media}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}

fn ok(body: &str) -> String {
    reply(200, "application/json; charset=utf-8", body)
}

fn calls() -> Value {
    json!({"choices":[{"finish_reason":"tool_calls","message":{
        "role":"assistant","content":null,
        "tool_calls":[{"id":"c1","type":"function","function":{
            "name":"Stock__lookup","arguments":r#"{"sku":"A1"}"#
        }}]
    }}]})
}

fn local(addr: SocketAddr, input: Option<&Path>, limits: Limits) -> Report {
    run(
        Path::new(CONTRACT),
        input,
        ExecutionMode::Exec,
        Endpoint::LocalChat(addr),
        "fixture",
        &HashMap::from([("Stock.lookup".into(), json!("available"))]),
        limits,
    )
    .unwrap()
}

fn accept(server: &TcpListener) -> std::net::TcpStream {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match server.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).unwrap();
                return s;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(e) => panic!("missing request: {e}"),
        }
    }
}

fn no_connection(server: &TcpListener) {
    server.set_nonblocking(true).unwrap();
    assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

fn serve(replies: Vec<String>, input: Option<&Path>) -> (Report, Vec<Value>) {
    serve_with(replies, input, 1)
}

fn serve_with(
    replies: Vec<String>,
    input: Option<&Path>,
    max_initial_attempts: usize,
) -> (Report, Vec<Value>) {
    let server = listen();
    let addr = server.local_addr().unwrap();
    server.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for response in replies {
            let mut stream = accept(&server);
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut r = BufReader::new(&stream);
            let mut lines = (&mut r).lines().map(Result::unwrap);
            assert_eq!(lines.next().unwrap(), "POST /v1/chat/completions HTTP/1.1");
            let mut size = None;
            for line in lines.take_while(|line| !line.is_empty()) {
                let (k, v) = line.split_once(':').unwrap();
                match k.to_ascii_lowercase().as_str() {
                    "authorization" | "x-api-key" => panic!("unexpected local credential"),
                    "content-length" => size = Some(v.trim().parse::<usize>().unwrap()),
                    _ => (),
                }
            }
            let mut bytes = vec![0; size.unwrap()];
            r.read_exact(&mut bytes).unwrap();
            requests.push(serde_json::from_slice::<Value>(&bytes).unwrap());
            stream.write_all(response.as_bytes()).unwrap();
        }
        (server, requests)
    });
    let report = local(
        addr,
        input,
        Limits {
            connect: Duration::from_secs(2),
            read: Duration::from_secs(2),
            total: Duration::from_secs(4),
            max_bytes: 2048,
            max_initial_attempts,
            ..Limits::default()
        },
    );
    let (server, requests) = worker.join().unwrap();
    no_connection(&server);
    assert_eq!(report.http_attempts, requests.len());
    (report, requests)
}

#[test]
fn retry_resends_only_the_first_request_and_accepts_one_proposal() {
    let failed = reply(
        429,
        "application/json\r\nRetry-After: 0",
        &calls().to_string(),
    );
    let mut accepted = calls();
    accepted["choices"][0]["message"]["tool_calls"][0]["id"] = json!("fresh");
    let (report, requests) = serve_with(
        vec![
            failed,
            reply(502, "text/plain", "bad gateway"),
            ok(&accepted.to_string()),
            ok(DONE),
        ],
        None,
        3,
    );
    assert_eq!(report.stop, AgentStop::Completed);
    assert_eq!(report.transport_error, None);
    assert_eq!(report.retried_statuses, [429, 502]);
    assert_eq!(
        (report.turns, report.http_attempts, report.dispatch_count),
        (2, 4, 1)
    );
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[1], requests[2]);
    let messages = requests[3]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["tool_call_id"], "fresh");
    assert_eq!(
        report
            .guard_decisions
            .iter()
            .filter(|d| d.op == "tool_call")
            .count(),
        1
    );
}

#[test]
fn status_budget_stops_without_a_tool_and_cannot_restart_a_continuation() {
    let failed = |code| reply(code, "application/json", &calls().to_string());
    let (report, _) = serve_with(vec![failed(500), failed(503), failed(504)], None, 3);
    assert_eq!(report.retried_statuses, [500, 503]);
    assert_eq!(report.transport_error, Some(TransportError::Status(504)));
    assert_eq!((report.turns, report.dispatch_count), (1, 0));
    assert!(!report.guard_decisions.iter().any(|d| d.op == "tool_call"));

    let (later, _) = serve_with(vec![ok(&calls().to_string()), failed(429)], None, 3);
    assert!(later.retried_statuses.is_empty());
    assert_eq!(later.transport_error, Some(TransportError::Status(429)));
    assert_eq!((later.turns, later.dispatch_count), (2, 1));
}

#[test]
fn a_retry_budget_never_replays_ambiguous_responses_or_policy_failures() {
    let mut provider_error = calls();
    provider_error["error"] = json!({"code":429});
    for response in [
        reply(400, "application/json", "{}"),
        reply(501, "application/json", "{}"),
        reply(429, "text/plain\r\nRetry-After: 60", "slow down"),
        reply(503, "text/plain\r\nRetry-After: 1\r\nRetry-After: 0", ""),
        reply(503, "text/plain\r\nRetry-After: invalid", ""),
        ok(&provider_error.to_string()),
        reply(200, "text/event-stream", "data: {\"choices\":["),
        ok("{"),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2048\r\n\r\n{}",
            calls()
        ),
    ] {
        let (report, _) = serve_with(vec![response], None, 3);
        assert!(matches!(report.stop, AgentStop::ProviderRejected { .. }));
        assert!(report.retried_statuses.is_empty());
        assert_eq!((report.http_attempts, report.dispatch_count), (1, 0));
    }
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(br#"{"permitted":false}"#).unwrap();
    let (report, _) = serve_with(
        vec![reply(504, "text/plain", ""), ok(&calls().to_string())],
        Some(file.path()),
        3,
    );
    assert!(matches!(report.stop, AgentStop::PolicyDenied { .. }));
    assert_eq!(report.retried_statuses, [504]);
    assert_eq!(report.dispatch_count, 0);
}

#[test]
fn backoff_has_a_floor_and_must_fit_the_remaining_deadline() {
    let mut headers = HeaderMap::new();
    let second = Duration::from_secs(1);
    assert_eq!(
        retry_delay(429, &headers, 1, second),
        Some(Duration::from_millis(100))
    );
    assert_eq!(
        retry_delay(503, &headers, 2, second),
        Some(Duration::from_millis(200))
    );
    assert_eq!(
        retry_delay(503, &headers, 2, Duration::from_millis(200)),
        None
    );
    headers.insert(RETRY_AFTER, HeaderValue::from_static("1"));
    assert_eq!(retry_delay(429, &headers, 1, second), None);
    assert_eq!(retry_delay(429, &headers, 1, second * 2), Some(second));
    headers.insert(
        RETRY_AFTER,
        HeaderValue::from_static("9999999999999999999999"),
    );
    assert_eq!(retry_delay(429, &headers, 1, second * 3), None);
}

#[test]
fn guarded_continuation_and_failure_after_a_completed_turn() {
    let first = ok(&calls().to_string());
    let (report, requests) = serve(vec![first.clone(), ok(DONE)], None);
    assert_eq!(report.stop, AgentStop::Completed);
    assert_eq!(
        (report.turns, report.dispatch_count, report.transport_error),
        (2, 1, None)
    );
    assert_eq!(requests[0]["model"], "fixture");
    let result = requests[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["role"], "tool");
    assert_eq!(result["tool_call_id"], "c1");
    assert!(result["content"].as_str().unwrap().contains("available"));
    let (failure, _) = serve(vec![first, reply(503, "text/plain", "retry")], None);
    assert_eq!(failure.transport_error, Some(TransportError::Status(503)));
    assert_eq!(failure.dispatch_count, 1);
    assert_eq!(
        failure
            .guard_decisions
            .iter()
            .filter(|d| d.op == "tool_call")
            .count(),
        1
    );
}

#[test]
fn denial_bad_tail_and_provider_error_do_not_dispatch() {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(br#"{"permitted":false}"#).unwrap();
    let (denied, _) = serve(vec![ok(&calls().to_string())], Some(f.path()));
    assert!(
        matches!(denied.stop, AgentStop::PolicyDenied { .. }),
        "{:?}",
        denied.stop
    );
    assert_eq!(denied.dispatch_count, 0);
    let mut turn = calls();
    let batch = turn["choices"][0]["message"]["tool_calls"]
        .as_array_mut()
        .unwrap();
    let mut second = batch[0].clone();
    second["id"] = json!("c2");
    second["function"]["arguments"] = json!(r#"{"sku":4}"#);
    batch.push(second);
    let (invalid, _) = serve(vec![ok(&turn.to_string())], None);
    assert!(
        matches!(invalid.stop, AgentStop::InvalidArguments { .. }),
        "{:?}",
        invalid.stop
    );
    assert_eq!(invalid.dispatch_count, 0);
    let mut turn = calls();
    turn["error"] = json!({"message":"secret-from-server"});
    let (failed, _) = serve(vec![ok(&turn.to_string())], None);
    assert_eq!(failed.transport_error, None);
    assert_eq!(
        failed.stop,
        AgentStop::ProviderRejected {
            stage: ProviderStage::Response,
            reason: "provider_error".into()
        }
    );
    assert_eq!(failed.dispatch_count, 0);
}

#[test]
fn transport_rejects_redirects_errors_ambiguous_and_oversized_bodies() {
    use TransportError::*;
    let trap = listen();
    let redirect = format!(
        "application/json\r\nLocation: http://{}/trap",
        trap.local_addr().unwrap()
    );
    let body = calls().to_string();
    let mut cases = vec![
        (reply(307, &redirect, &body), Status(307)),
        (reply(200, "text/html", &body), MediaType),
        (reply(200, "application/json\r\nContent-Type: application/json", &body), MediaType),
        (reply(200, "application/json\r\nContent-Encoding: gzip", &body), MediaType),
        (ok(r#"{"x":1,"x":2}"#), InvalidJson),
        (ok("{"), InvalidJson),
        (ok(&"x".repeat(2049)), TooLarge),
        (format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2048\r\n\r\n{body}"), Transfer),
        (format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n800\r\n{}\r\n0\r\n\r\n", body.len(), " ".repeat(2048)), TooLarge),
    ];
    for code in [400, 429, 500, 503] {
        cases.push((reply(code, "application/json", &body), Status(code)));
    }
    for (reply, expected) in cases {
        let (report, _) = serve(vec![reply], None);
        assert_eq!(report.transport_error, Some(expected));
        assert_eq!(
            report.stop,
            AgentStop::ProviderRejected {
                stage: ProviderStage::Transport,
                reason: "transport_failed".into()
            }
        );
        assert_eq!(report.dispatch_count, 0);
    }
    no_connection(&trap);
}

#[test]
fn pure_bad_limits_and_request_cap_do_not_connect() {
    let server = listen();
    let addr = server.local_addr().unwrap();
    let attempt = |mode, limits| {
        run(
            Path::new(CONTRACT),
            None,
            mode,
            Endpoint::LocalChat(addr),
            "fixture",
            &HashMap::new(),
            limits,
        )
    };
    assert!(matches!(
        attempt(ExecutionMode::Pure, Limits::default()),
        Err(TransportError::Pure)
    ));
    for limits in [
        Limits {
            max_initial_attempts: 0,
            ..Limits::default()
        },
        Limits {
            max_initial_attempts: 4,
            ..Limits::default()
        },
        Limits {
            connect: Duration::ZERO,
            ..Limits::default()
        },
        Limits {
            read: Duration::from_secs(31),
            ..Limits::default()
        },
        Limits {
            max_turns: 129,
            ..Limits::default()
        },
        Limits {
            max_bytes: MAX_JSON_BYTES + 1,
            ..Limits::default()
        },
    ] {
        assert!(matches!(
            attempt(ExecutionMode::Exec, limits),
            Err(TransportError::Configuration)
        ));
    }
    let report = local(
        addr,
        None,
        Limits {
            max_bytes: 1,
            ..Limits::default()
        },
    );
    assert!(matches!(report.stop, AgentStop::Limited { .. }));
    no_connection(&server);
}

#[test]
fn only_fixed_hosts_or_loopback_and_headers_only_secrets() {
    for addr in [
        "192.0.2.1:80",
        "[::]:80",
        "[::ffff:127.0.0.1]:80",
        "127.0.0.1:0",
        "[::1%1]:80",
    ] {
        assert!(matches!(
            Endpoint::LocalChat(addr.parse().unwrap()).route("m"),
            Err(TransportError::Configuration)
        ));
    }
    for api_key in ["", "x\r\nX-Foo: injected", "with space"] {
        assert!(matches!(
            Endpoint::OpenAiChat { api_key }.route("m"),
            Err(TransportError::Configuration)
        ));
    }
    let api_key = "synthetic-header-only";
    for (ep, url, header, expected) in [
        (
            Endpoint::OpenAiChat { api_key },
            "https://api.openai.com/v1/chat/completions",
            "authorization",
            "Bearer synthetic-header-only",
        ),
        (
            Endpoint::OpenAiResponses { api_key },
            "https://api.openai.com/v1/responses",
            "authorization",
            "Bearer synthetic-header-only",
        ),
        (
            Endpoint::AnthropicMessages {
                api_key,
                max_tokens: 64,
            },
            "https://api.anthropic.com/v1/messages",
            "x-api-key",
            api_key,
        ),
    ] {
        let route = ep.route("fixture").unwrap();
        assert_eq!(route.url.as_str(), url);
        assert_eq!(route.headers[header], expected);
        assert!(route.headers[header].is_sensitive());
        assert!(!format!("{:?}", route.headers).contains(api_key));
        let rt = crate::compile(
            Path::new(CONTRACT),
            crate::CompileOptions {
                mode: ExecutionMode::Exec,
                target_provider_id: route.adapter.provider_id(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!String::from_utf8(rt.request_bytes().unwrap())
            .unwrap()
            .contains(api_key));
    }
}

fn probe(server: &TcpListener, scheme: &str, limits: Limits) -> TransportError {
    let url = Url::parse(&format!("{scheme}://{}/", server.local_addr().unwrap())).unwrap();
    let mut http = Http::new(
        url,
        HeaderMap::new(),
        Limits {
            max_initial_attempts: 3,
            ..limits
        },
    )
    .unwrap();
    let error = http.post(0, vec![], 1024).unwrap_err();
    assert_eq!(http.attempts, 1);
    error
}

#[test]
fn connection_and_read_deadlines_cover_stalled_peers() {
    let short = Duration::from_millis(150);
    let long = Duration::from_secs(4);
    for (scheme, connect, read) in [("https", short, long), ("http", long, short)] {
        // The kernel accepts TCP, but no TLS handshake or HTTP response follows.
        let server = listen();
        let start = Instant::now();
        let error = probe(
            &server,
            scheme,
            Limits {
                connect,
                read,
                total: long,
                ..Default::default()
            },
        );
        assert_eq!(error, TransportError::Timeout);
        assert!(start.elapsed() < long);
    }
}

#[test]
fn invalid_tls_never_downgrades_to_plaintext() {
    let server = listen();
    let copy = server.try_clone().unwrap();
    copy.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let mut stream = accept(&copy);
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut buf = [0; 4096];
        assert!(stream.read(&mut buf).unwrap() > 0);
        assert_eq!(buf[0], 0x16);
        stream.write_all(ok(DONE).as_bytes()).unwrap();
    });
    assert_eq!(
        probe(&server, "https", Limits::default()),
        TransportError::Connect
    );
    worker.join().unwrap();
    no_connection(&server);
}
