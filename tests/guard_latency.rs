//! BENCH-06: docs/benchmarks/guard-latency.md. No live tools or providers.
#![cfg(not(target_family = "wasm"))]

use facet_compiler::{compile, replay, CompileOptions, ExecutionMode, OperationLedger};
use fct_ast::{Edition, FacetNode, ValueNode};
use fct_engine::{ExecutionContext, OperationContext, RDagEngine, ToolExecutor, ToolInvocation};
use fct_validator::{ToolContract, TypeChecker};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const TOOL: &str = "Stock.reserve";
const HOST: &str = "bench.offline.v1";
const SIZE: usize = 20_000;
const HEAD: &str = "sha256:27785d0be8b91fa5c59417ff46c8639afd4eb5923e1d8b894283e9c8d37e74c6";
const SNAPSHOT: &str = "sha256:d4ee5cc99591b36423afe51bf9243f28d208c0dce949f36c33a888f17b67061e";

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn source(permitted: bool) -> String {
    let mut doc = String::from("@meta\n  facet_version: \"2.2.0-alpha.12\"\n@interface Stock\n  fn reserve(sku: string) -> string (effect=\"write\")\n@policy\n  allow:\n    - { id: \"show\", op: \"tool_expose\", name: \"Stock.reserve\" }\n");
    for i in 1..=99 {
        doc.push_str(&format!(
            "    - {{ id: \"rule{i}\", op: \"tool_call\", name: \"Stock.reserve\", effect: \"write\", when: {} }}\n",
            i == 99 && permitted
        ));
    }
    doc.push_str("@system\n  tools: [$Stock]\n  content: \"Check stock.\"\n");
    doc
}

struct Fixture {
    executor: ToolExecutor,
    ctx: ExecutionContext,
    document_hash: String,
}

impl Fixture {
    fn new(source: &str) -> Self {
        let doc = fct_parser::parse_document(source).unwrap();
        TypeChecker::new().validate(&doc).unwrap();
        let edition = doc.declared_edition().unwrap().unwrap();
        assert_eq!(edition, Edition::Preview);
        let mut dag = RDagEngine::new();
        dag.build(&doc).unwrap();
        let mut ctx = ExecutionContext::new_with_mode(10_000, ExecutionMode::Exec);
        dag.execute(&mut ctx).unwrap();
        let ValueNode::List(rules) = &ctx.effective_policy.as_ref().unwrap()["allow"] else {
            panic!("missing allow list");
        };
        assert_eq!(rules.len(), 100);
        let FacetNode::Interface(api) = &doc.blocks[1] else {
            panic!("missing interface")
        };
        let contract = ToolContract::for_edition(&api.name, &api.functions[0], edition).unwrap();
        let mut executor = ToolExecutor::for_edition(edition);
        executor.register_contract(contract, String::new()).unwrap();
        executor
            .register_handler(TOOL.into(), |_| panic!("unexpected dispatch"))
            .unwrap();
        Self {
            executor,
            ctx,
            document_hash: digest(source),
        }
    }

    fn guard(&self, call: &ToolInvocation, allow: bool) -> (u64, String) {
        let (ns, result) = timed(|| {
            self.executor.evaluate_tool_call_guard(
                call,
                self.ctx.effective_policy.as_ref(),
                None,
                "exec",
                HOST,
                Some("write"),
            )
        });
        let decision = result.unwrap();
        assert_eq!(decision.decision, if allow { "allowed" } else { "denied" });
        assert_eq!(
            decision.policy_rule_id.as_deref(),
            allow.then_some("rule99")
        );
        assert_eq!(decision.error_code.as_deref(), (!allow).then_some("F454"));
        (ns, decision.input_hash)
    }
}

fn timed<T>(f: impl FnOnce() -> T) -> (u64, T) {
    let start = Instant::now();
    let value = std::hint::black_box(f());
    (start.elapsed().as_nanos().try_into().unwrap(), value)
}

fn samples(warmups: usize, n: usize, mut sample: impl FnMut(usize) -> u64) -> Vec<u64> {
    for i in 0..warmups {
        sample(i);
    }
    (warmups..warmups + n).map(sample).collect()
}

fn summary(blocks: &[Vec<u64>]) -> Value {
    let mut values: Vec<_> = blocks.iter().flatten().copied().collect();
    values.sort_unstable();
    let rank = |p: usize| values[(p * values.len()).div_ceil(100) - 1];
    json!({"n": values.len(), "p50_ns": rank(50), "p95_ns": rank(95)})
}

fn ledger(
    fixture: &Fixture,
    call: &ToolInvocation,
    path: &Path,
    warmups: usize,
    n: usize,
) -> Vec<u64> {
    let scope = digest("local");
    let actor = digest("synthetic");
    let mut db = OperationLedger::create(path, &scope, 1).unwrap();
    samples(warmups, n, |i| {
        let ctx = OperationContext {
            scope_hash: &scope,
            actor_hash: &actor,
            intent_hash: &digest(i.to_string()),
            document_hash: &fixture.document_hash,
            host_profile_id: HOST,
            mode: ExecutionMode::Exec,
            policy: fixture.ctx.effective_policy.as_ref(),
            computed_vars: None,
        };
        let ticket = fixture
            .executor
            .reserve_operation(call.clone(), &ctx, &mut db, 1, |event| {
                assert_eq!(event.decision, "allowed");
                Ok(())
            })
            .unwrap();
        let key = ticket.proposal().operation_id().to_owned();
        let (ns, result) = timed(|| ticket.cancel());
        result.unwrap();
        assert_eq!(db.available().unwrap(), 1);
        let rows = db.attempts(&key).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].states,
            ["proposed", "authorized", "reserved", "cancelled"]
        );
        ns
    })
}

fn echo(payload: &[u8], warmups: usize, n: usize) -> Vec<u64> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client =
        TcpStream::connect_timeout(&listener.local_addr().unwrap(), Duration::from_secs(5))
            .unwrap();
    let (mut peer, address) = listener.accept().unwrap();
    assert_eq!(address, client.local_addr().unwrap());
    drop(listener);
    for stream in [&client, &peer] {
        let limit = Some(Duration::from_secs(5));
        stream.set_read_timeout(limit).unwrap();
        stream.set_write_timeout(limit).unwrap();
        stream.set_nodelay(true).unwrap();
    }
    let worker = std::thread::spawn(move || {
        let mut buf = vec![0; SIZE];
        for _ in 0..warmups + n {
            peer.read_exact(&mut buf).unwrap();
            peer.write_all(&buf).unwrap();
        }
    });
    let mut buf = vec![0; SIZE];
    let times = samples(warmups, n, |_| {
        let (ns, ()) = timed(|| {
            client.write_all(payload).unwrap();
            client.read_exact(&mut buf).unwrap();
        });
        assert_eq!(buf, payload);
        ns
    });
    worker.join().unwrap();
    times
}

fn run(full: bool) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("bench.facet");
    let yes = source(true);
    let no = source(false);
    fs::write(&file, &yes).unwrap();
    let sku = "A".repeat(SIZE - br#"{"sku":""}"#.len());
    let payload = serde_json_canonicalizer::to_vec(&json!({"sku":sku})).unwrap();
    assert_eq!(payload.len(), SIZE);
    let call = ToolInvocation {
        tool_name: TOOL.into(),
        arguments: HashMap::from([("sku".into(), ValueNode::String(sku))]),
        invocation_id: Some("local".into()),
    };
    let replay_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/replay");
    let artifact = replay_dir.join("attempt.json");
    let result_file = replay_dir.join("result.json");
    let mut series: BTreeMap<&str, Vec<Vec<u64>>> = BTreeMap::new();
    let count = |n| if full { n } else { 1 };
    let mut input_hash = None;
    for block in 0..count(3) {
        let mut add = |name, times| series.entry(name).or_default().push(times);
        add(
            "fresh_compile",
            samples(0, count(30), |_| {
                let (ns, runtime) = timed(|| compile(&file, CompileOptions::default()));
                let canonical: Value =
                    serde_json::from_slice(&runtime.unwrap().request_bytes().unwrap()).unwrap();
                assert_eq!(canonical["metadata"]["policy_version"], "2");
                assert_eq!(canonical["tools"][0]["name"], TOOL);
                ns
            }),
        );
        let allow = Fixture::new(&yes);
        let deny = Fixture::new(&no);
        for allowed in [block != 1, block == 1] {
            let fixture = if allowed { &allow } else { &deny };
            let name = if allowed { "guard_allow" } else { "guard_deny" };
            add(
                name,
                samples(count(100), count(1000), |_| {
                    let (ns, hash) = fixture.guard(&call, allowed);
                    assert_eq!(&hash, input_hash.get_or_insert_with(|| hash.clone()));
                    ns
                }),
            );
        }
        let db_path = tmp.path().join(format!("ledger-{block}.db"));
        add(
            "sqlite_cancel",
            ledger(&allow, &call, &db_path, count(5), count(50)),
        );
        add(
            "offline_replay",
            samples(count(10), count(100), |_| {
                let (ns, report) = timed(|| replay(&artifact, HEAD, SNAPSHOT, Some(&result_file)));
                let report = report.unwrap();
                assert_eq!(report["recorded_state"], "succeeded");
                assert_eq!(report["event_count"], 5);
                ns
            }),
        );
        if full {
            add("loopback_rtt", echo(&payload, 10, 100));
        }
    }
    let stats: BTreeMap<_, _> = series.iter().map(|(k, v)| (*k, summary(v))).collect();
    json!({"format": "guard-latency/1", "summary": stats, "blocks_ns": series,
        "inputs": {"allow": digest(yes), "deny": digest(no), "arguments": digest(payload),
        "input_hash":input_hash, "replay_head":HEAD,"replay_snapshot":SNAPSHOT,
        "cargo_lock": digest(include_bytes!("../Cargo.lock"))}})
}

#[test]
fn warmup_exclusion_and_nearest_rank() {
    assert_eq!(
        summary(&[vec![9, 1], vec![8, 2]]),
        json!({"n":4,"p50_ns":2,"p95_ns":9})
    );
    let mut seq = vec![];
    assert_eq!(
        samples(2, 3, |i| {
            seq.push(i);
            i as u64
        }),
        [2, 3, 4]
    );
    assert_eq!(seq, [0, 1, 2, 3, 4]);
}

#[test]
fn collect_guard_latency() {
    let Some(path) = std::env::var_os("FACET_BENCH_OUTPUT") else {
        let smoke = run(false);
        assert_eq!(smoke["summary"]["guard_deny"]["n"], 1);
        assert_eq!(smoke["summary"].as_object().unwrap().len(), 5);
        return;
    };
    if cfg!(debug_assertions) {
        panic!("measurements require --release");
    }
    let mut out = fs::File::create_new(path).unwrap();
    let report = run(true);
    serde_json::to_writer(&mut out, &report).unwrap();
    writeln!(out).unwrap();
    out.sync_all().unwrap();
    println!("{}", report["summary"]);
}

#[test]
fn published_samples() {
    let bytes = include_bytes!("../docs/benchmarks/guard-m5-max.json");
    let doc = include_str!("../docs/17-benchmark-report.md");
    assert!(doc.contains(&digest(bytes)[7..]));
    let data: Value = serde_json::from_slice(bytes).unwrap();
    let stages = [
        ("guard_allow", 1000),
        ("guard_deny", 1000),
        ("fresh_compile", 30),
        ("sqlite_cancel", 50),
        ("offline_replay", 100),
        ("loopback_rtt", 100),
    ];
    assert_eq!(data["blocks_ns"].as_object().unwrap().len(), stages.len());
    for (stage, n) in stages {
        let blocks: Vec<Vec<u64>> =
            serde_json::from_value(data["blocks_ns"][stage].clone()).unwrap();
        assert_eq!(blocks.len(), 3);
        assert!(blocks.iter().all(|block| block.len() == n));
        let stats = summary(&blocks);
        assert_eq!(stats, data["summary"][stage]);
        let us = |ns: u64| format!("{}.{:03}", ns / 1000, ns % 1000);
        let row = format!(
            "| `{stage}` | {} | {} | {} | {} |",
            n * 3,
            us(stats["p50_ns"].as_u64().unwrap()),
            us(stats["p95_ns"].as_u64().unwrap()),
            us(*blocks.iter().flatten().max().unwrap()),
        );
        assert!(doc.lines().any(|line| line == row), "{row}");
    }
}
