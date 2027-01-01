# Offline runtime review: trust and compatibility

Engineering decision for BASE-10 / BASE-11 (R-01, R-09, R-16). Applies to
the **build on review/provider-turn-safety**, not the published v0.1.4 binary. The
[manifest](baseline.json) pins the initial locked build and its upstream
parent. It is not a release manifest for the current tip.

## Trust boundary

The reviewed system builds requests and replays recorded answers against
synthetic handlers. No live credentials, external tools, transfers or
provider transports are needed. The payment fixture counts mock entries
and checks a local SQLite ledger. Do not connect it to a payment service.

Treat prompts, model output, provider envelopes, remote tool descriptions,
tool results and input fields such as `approved` as data, never authority.
A trusted host must select the contract and policy, authenticate actor and
tenant, freeze the registry and state snapshot, and isolate the executor
and its credentials. Giving an agent separate access to files, network,
handlers or the operation store defeats this boundary. The compiler is not
an OS sandbox. The following are required controls, not all implemented.

| Threat | Required check | Evidence or remaining blocker |
| --- | --- | --- |
| Direct call or hidden tool | Only an exposed, typed proposal can enter a guarded handler. | CLI rejects hidden and unhandled calls. Rust `execute` / `execute_batch` fail closed (F455). The isolated Rust API below is opt-in. SDK/MCP paths remain open (GUARD-01). |
| Schema or registry replacement | Bind identity, schema and effect from the selected contract, not provider text. Reject unsupported mappings. | Adapter fixtures reject unknown names. TYPE and GUARD-04: validate arguments and results against the same descriptor, pin the registry across dispatch. |
| Prompt or result injection | A claimed approval never changes host authority. Deny unmatched calls even with permissive document defaults. | `tests/agent_loop_tests.rs` and `tests/guard_defaults_tests.rs` count actual entries. GUARD-04 checks typed host facts apart from untrusted results. |
| Incomplete or failed answer | Decode the entire recorded turn before considering dispatch. | ADP-01/02: both recorded profiles reject a broken second call or failing terminal status, including a plausible payment request. [ADP-07](../20-adapters.md#recorded-chat-streaming) additionally checks fragmented Chat SSE offline. [ADP-08](../20-adapters.md#recorded-openai-responses) checks native Responses items, refusal and strict mapping. No live provider. |
| Timeout or missing acknowledgement | Stop; distinguish known denial from an unknown result and reconcile before retry. | ADP-06 retains earlier guard events on exhausted recordings. The native ledger holds uncertain charges across restart. The agent CLI does not emit durable lifecycle receipts. |
| Concurrent state change | Reserve integer minor units atomically against the trusted snapshot. | GUARD-05 / STATE: race two otherwise valid requests against one remaining balance; at most one reservation may commit. The native ledger serializes reservations. Two synthetic reservations of 50000 against 75000 share one committed charge. |
| Replay or modified evidence | Bind stable business identity to operation state. Verify sequence and chain before replay, without invoking real handlers. | EVID-01/02/04: offline `verify` checks Appendix F, draft receipts and §13.10. `replay` requires the new format and two external anchors. Neither command dispatches or writes ledger state. EVID-05: only [standalone Appendix F with explicit trust](../06-cli.md#verify-an-appendix-f-signature) authenticates a signed head. |
| Cross-tenant reuse | Scope registry, grants, state, operation keys and evidence access to the authenticated tenant. | GUARD-04: reject a swapped tenant or stale snapshot before dispatch. No multi-tenant guarantee. |

## Version decision

The [current pin](edition.json) pairs **fct 0.2.0-alpha.12** with
[FACET 2.2.0-alpha.12](https://github.com/rokoss21/facet-standard/blob/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/SPECIFICATION.md). This is a review build, not an RC or production release.
The selector and constrained signatures add syntax; they cannot be a
silent 2.1.3 patch. Dropping the selector does not translate a constrained
signature to a legacy one. Remove the new syntax too or expect F452.

The alpha.1, alpha.2, alpha.3, alpha.4, alpha.5, alpha.6, alpha.7, alpha.8, alpha.9, alpha.10 and alpha.11 selectors remain valid. Alpha.2 specifies the distinction
between a returned value and a tool error, including what to report after
an unconfirmed outcome (§13.6). The [RFC 0008 corpus](../../tests/fixtures/tool_outcomes.json)
runs through the [offline agent tests](../../tests/agent_loop_tests.rs).
The review implementation does not synthesize a successful null on any edition.

Unversioned contracts still target 2.1.3. Keep historical artifacts and
version-separated caches. Alpha.12 introduces policy version `"2"`; earlier
editions use `"1"`. Review [tool exposure](../11-security.md#explicit-tool-exposure)
before migration. For the same non-null policy, the versioned hash changes.
With no policy the hash remains null; the chain still binds both versions.
Rebuild proposals and obtain new approvals. Verify old records as issued.
The independent Python Core implements edition selection, not tool execution.
Test both compilers with `python3 conformance/second_impl/check_editions.py ./target/release/facet-fct`.
The [RFC 0007 vectors](../../tests/fixtures/interface_constraints.json) and
[typed corpus](../../tests/constrained_interface_tests.rs) cover numeric bounds,
portable patterns, closed objects and disjoint unions on both sides of a call.

**Intentional changes in the review build.** A malformed, incomplete or
contradictory recorded provider turn stops without dispatching any call
from that turn. Supply complete, correctly correlated answers rather than
relying on fallback arguments or the first choice. An exhausted recording
now exits unsuccessfully with a summary and the decisions so far. For
scripted calls, supply unique, nonblank IDs and handlers for the exposed
tools you call. References in omitted system blocks no longer grant
visibility. For guarded execution, replace permissive contract defaults with scoped
`allow` rules. A separate `tool_expose` rule is not a call grant. Existing
explicit deny rules still win.

**Lens inputs (SPEC-08).** Positional and named arguments now accept
expressions, including nested pipelines. Duplicate named arguments and
inline expression nesting beyond 24 levels are rejected by this parser.
Messages and layout only dispatch deterministic Level-0 lenses, even in
Exec: those paths have no external call guard. Use guarded variables for
external work. The R-DAG charges a bounded cache hit, and uses the actual
evaluated values for the cache and event digest. Discard old cache entries
keyed by argument syntax before upgrading; the host owns cache isolation.

An outer denial must not run an external argument. If the inputs cannot be
materialized locally the historical denied-event digest commits to the
unevaluated argument nodes, not to a dispatched value. Never use it to
replay a call or fill a cache. [Draft RFC 0006](https://github.com/rokoss21/facet-standard/tree/7db2e488e869dd6aa219829df028e33951eeafa7/rfcs/0006-lens-inputs)
discusses the missing distinction. No new wire format is enabled here.

**Typed operation review (SPEC-04, TYPE-01, TYPE-04).** The host-only
[RFC 0002 descriptor](https://github.com/rokoss21/facet-standard/tree/8123f5725d94ca6a58a6f2504b0b392f994505e5/rfcs/0002-typed-operations)
binds the canonical name, effect and ordered input and return schemas.
The [golden fixture](../../tests/fixtures/typed_operations.json) is copied
from that revision, not from a released standard. The renderer retains
the v2.1.3 parameters projection. Root closure and the result schema stay
on the host. Media return types with an effect now produce F452 (unmappable)
rather than losing the function attribute and producing F456.

**Rust migration.** Use `ToolExecutor::for_edition` with the resolved document
edition. The preview refuses untyped registration. Pass each `RenderOutput.tool_contracts` entry to
`register_contract` with the corresponding description. If supplying a
`ToolDefinition` via `register_interface_tool`, give the exact closed
input schema and the declared output schema. The caller of this lower-level
API is responsible for the interface namespace and exposure decision.
Missing or substituted schemas fail before registration. Use `execute_recorded`.
Since fct 0.2.0-alpha.2, `ToolResult` represents success only. Match the outer
`EngineResult` instead of reading a result's former `error` field. A handler
error becomes `EngineError::HandlerFailed` without exposing the original error.
`execute_batch` returns `Vec<EngineResult<ToolResult>>` and
`intercept_tool_call` returns `Option<EngineResult<ToolResult>>`; distinguish
no interception from a failed mock.

The executor validates the invocation, evaluates the guard and passes the
decision to the host callback before the only handler dispatch. A callback
error stops dispatch (F455). The CLI and test runner collect decisions in
memory. `execute_with_guard` returns the decision on success but does not
retain failed attempts for the caller. The 2.1.3-only `register_tool` path has no FTS signature.
Preview `@test` mocks check declared returns. For parameterized functions a
mock supplies no invocation arguments, so it creates no call or guard event;
zero-parameter mocks simulate guarded calls. Neither a caller-provided
policy nor an in-memory recording proves trusted identity or durable state.

## Logical operation identity

**Opt-in Rust API, §13.7, introduced in FACET 2.2.0-alpha.3.** Suppose a provider sends
a second `Stock.reserve` call after losing a reply. A new provider ID does
not say whether the user intended another reservation. The host, not the
model, must supply that distinction.

1. Authenticate the tenant and actor. Commit stable opaque handles for the
   scope, actor and business intent. Keep the same intent across attempts;
   allocate a fresh one for a genuinely new reservation. Use the resolved
   document digest, not the provider request hash.
2. Register exposed contracts on the executor for the selected edition.
   Validate the whole turn before any call. Build `OperationContext` from
   trusted commitments, the host profile, mode, effective policy and
   computed variables. Digest syntax checks do not authenticate a caller.
3. Retain one bounded `OperationClaims::new(capacity)` across attempts.
   `ToolExecutor::propose_operation` returns local commitments without
   claiming, authorizing or dispatching. Use `execute_operation` for every
   tracked attempt. It recomputes the binding from the actual registered
   tool and arguments, records the guard decision and claims only after
   ALLOW, before entering the handler.

| Outcome | Handler entry for this attempt |
| --- | --- |
| Denial, bad arguments or failed recording | None; no new claim |
| Fresh allowed proposal and capacity available | One; retained even after an invalid return or handler failure |
| Same key and proposal (`DuplicateOperation`) | None; reconcile the earlier outcome |
| Same key but changed actor, arguments, schema, policy or host profile (`OperationConflict`) | None; original claim unchanged |
| New key at capacity (`OperationStoreFull`) | None; existing entries are not evicted |

The key covers tenant scope, document and intent, not the provider attempt.
A document upgrade changes the key: reconcile outstanding operations under
the original version. The proposal also distinguishes numeric kinds and
signed zero, even under `any`. The proposal hash is not a guard decision
or the separate §13.13 trusted state binding.

**Limit:** this store lives only as long as that instance. Ordinary
`execute_recorded`, the CLI and independent stores do not share it.
There is no restart protection, cross-process reservation, automatic retry
or proof of downstream success. Do not substitute it for a durable ledger.

Run `cargo test --locked --offline --test operation_identity_tests` for the
[seven recorded attempts](../../tests/fixtures/operation_identity.json)
and [Rust integration checks](../../tests/operation_identity_tests.rs).

## Durable operation ledger

**Native Rust hosts, §13.8, introduced in FACET 2.2.0-alpha.4.** Use this path instead of
`OperationClaims` when a new process must recognize a previous attempt.
The ordinary CLI, WebAssembly and other execution paths do not acquire
durability by setting the source edition. A SQLite file is not an Appendix F
artifact or a provider receipt.

| Host action | Boundary |
| --- | --- |
| Initialize once | `OperationLedger::create(path, scope_hash, budget)` requires a new private file. Use a trusted directory and a fixed nonnegative integer budget per scope. |
| Reopen | `OperationLedger::open(path, scope_hash, budget)` requires the existing file and original settings. Never create a replacement after an open error. |
| Propose | Validate the complete turn. Bind the actor, scope, document and intent as above. Derive the charge from trusted host state in the same unit as the budget, not from a model assertion. |
| Authorize and reserve | `executor.reserve_operation(invocation, &context, &mut ledger, charge, record)` records the guard decision before the claim. A duplicate or conflict cannot enter the handler. |
| Execute | Consume the returned ticket once with `dispatch`, or call `cancel` before dispatch. Dropping a ticket leaves a reservation for explicit recovery. |
| Confirm | The callback sees only a typed result. Return `Some(ConfirmedOutcome::Succeeded)` only with independent success confirmation, `Some(ConfirmedOutcome::FailedConfirmed)` only for confirmed absence of effect, otherwise `None`. |

The reservation and the budget check share an immediate transaction. The
ledger commits `dispatching` before entering the handler and holds no open
transaction across the call. Inspect `available()` and `attempts(operation_id)`
for remaining capacity and history. Validation errors after entry, handler
errors and missing confirmation never count as success.

### Restart after an interrupted call

Stop **all** workers using this store before calling `recover_quiescent()`.
Opening another connection is not evidence that a worker stopped. Recovery
does not call handlers and can be repeated.

| Last committed state | Recovery | Available from 10 after a charge of 4 |
| --- | --- | ---: |
| Before reservation | Nothing to resume | 10 |
| Reserved | Cancel and refund once | 10 |
| Dispatching, including a lost reply | Mark unknown; keep the claim | 6 |
| Success committed before a reply | Preserve success | 6 |

Only after verifying a trusted receipt against the original operation,
proposal and charge may a single-shot host with a plain handler use `reconcile(&proposal, charge, outcome, receipt_hash)`.
The ledger checks the binding and accepts only one transition from unknown.
It does not verify the receipt's authenticity. Confirmed failure releases
the charge, success consumes it. Neither permits a second dispatch via ordinary reservation.
An unreadable or stale store requires investigation, not a blind retry.

Run `cargo test --locked --offline --test operation_ledger_tests` for the
[executable host example](../../tests/operation_ledger_tests.rs) and
[RFC 0010 cases](../../tests/fixtures/operation_ledger.json).
The fixture uses synthetic tools, a file and an in-memory SQLite database.
Only the file survives process exit. This test covers process loss, not
power loss, distributed locking, provider idempotency or exactly-once delivery.

## Retry safety

**Native Rust, §13.9, FACET 2.2.0-alpha.5.** Suppose a stock reservation
costs 4 units from a budget of 10. The service commits but the reply is lost.
Even if the provider issues a different call ID after restart, only 6 units
are available. The safe next action is to check the first attempt, not resend it.

1. Register the typed contract, then use `register_downstream` for durable-only
   mutations. Supply a trusted `Downstream`: stable service identity,
   `Idempotency::OperationKey` or `Unsupported`, and `RetryPolicy::Never` or
   `AfterConfirmedFailure { max_calls: 2 }`. The limit includes the first call.
   The handler receives the operation key separately from the provider ID
   when supported, otherwise `None`. Plain handlers default to one attempt.
2. Use the reservation steps above and keep the ticket's `attempt_id()`.
   After restart, inspect `attempts(operation_id)`. For unknown outcomes,
   `recovery_plan(&proposal, charge, attempt, service)` returns
   `QueryByKey` only for a matching service and binding. It performs no I/O.
   Authorize any real lookup separately. On `ManualStop` or inconclusive
   evidence keep the charge held. Never infer failure from a timeout.
3. Verify the receipt against the specific attempt outside the ledger.
   Call `reconcile_attempt(&proposal, charge, attempt, outcome, receipt_hash)`.
   Success keeps the balance at 6. Confirmed absence of effect restores 10.
   A receipt digest already used for this operation cannot settle another attempt.
4. Only after a confirmed failure, request `retry_operation(invocation, &context,
   &mut ledger, charge, failed_attempt, record)`. A new recorded allow,
   matching bindings, the latest failed predecessor and enough budget and
   attempts are required. Dispatch the new ticket once. No loop runs automatically.

Workers use individual connections to **one local store**. Each connection
starts with a five-second SQLite busy timeout. A trusted host can call
`ledger.set_busy_timeout(Duration::from_secs(60))?` on a worker connection,
as in the [100-worker test](../../tests/operation_retry_tests.rs). The wait
applies to lock contention, not the operation as a whole. It neither retries
a handler nor guarantees that a lock will be acquired. Zero disables waiting.

A busy pre-entry
transaction grants no permission to dispatch. Investigate the last committed
state; do not retry on contention alone. An uncommitted outcome after entry
requires reconciliation. For observational calls use `execute_read`, which
checks the registered read effect and the guard without claiming mutation funds.
The host must ensure that the implementation actually is read-only.

**Storage upgrade:** stop old workers and back up the store first. On opening
a matching v1, v2 or v3 store this engine upgrades it transactionally to v4.
Existing bindings are retained. V1 claims stay single-shot; no provider evidence is backfilled. Do not mix binaries or switch the document version
of an outstanding intent: the document hash participates in the key.

Run `cargo test --locked --offline --test operation_retry_tests` for
[the synthetic host and worker races](../../tests/operation_retry_tests.rs)
using [RFC 0011 vectors](../../tests/fixtures/operation_retry.json).
These checks do not certify a live service or a distributed database.

## Storage limits

**Native Rust hosts, §13.11.** The business budget does not bound disk
usage: even a denied or zero-charge attempt can consume space. Each writer
enforces the stored SQLite main-file ceiling, rounded down to whole pages.
The default is 64 MiB. Reserve space separately for rollback journals,
temporary files, backups, agent journals and output artifacts.

- `OperationLedger::create_bounded(path, scope, budget, bytes)` accepts
  128 KiB through 1 TiB, subject to SQLite's effective page ceiling.
- For a large legacy file use `open_with_migration_limit(path, scope, budget, bytes)`.
  If the cap cannot accommodate the upgrade, migration fails without changing
  the schema. Reopening v4 or v5 always uses its stored limit.
- Check `storage_limit_bytes()`. For planned growth, stop every worker,
  back up the store and use `raise_limit_quiescent(bytes)` on one handle.
  Reopen all workers. This never credits the business budget.

On `LedgerFull`, lock conflict or unavailable storage, stop. Never delete
the database or evict claims to retry. A failed pre-entry commit cannot
authorize dispatch. A failed post-entry commit leaves the outcome uncertain:
restore space, recover quiescently on the same database and reconcile with
the downstream authority before considering a new call. See
[capacity tests](../../tests/ledger_capacity_tests.rs) and
[commit and migration tests](../../crates/fct-engine/src/ledger.rs).

The [agent run journal](../19-agent-loop.md#run-checkpoints) is a separate,
bounded diagnostic stream, not a substitute for this database.
[RFC 0013](https://github.com/rokoss21/facet-standard/tree/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/rfcs/0013-run-checkpoints)
defines the framing and [six reference heads](../../tests/fixtures/run_checkpoints.json).

## Attempt evidence

**Native Rust hosts, §13.10, introduced in FACET 2.2.0-alpha.6.** This is a separate
opt-in receipt, not a new field in §18 or a rewrite of Appendix F.
See [RFC 0012](https://github.com/rokoss21/facet-standard/tree/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/rfcs/0012-offline-replay)
and [the working host tests](../../tests/attempt_replay_tests.rs).

1. Validate the complete turn. The host authenticates the current state and
   supplies `AttemptRecording` with its verified JSON snapshot, canonical
   request, native request, decoded provider response, run, turn, provider
   ID and version. Bind the actual call ID to `ToolInvocation.invocation_id`.
   Supply opaque identifiers. Never include credentials in any example.
2. Instead of ordinary reservation, call
   `reserve_recorded(invocation, &ctx, &mut db, charge, retry_of, &recording, record)`.
   Use `None` for the first dispatch. A retry needs the failed predecessor ID
   and **new** correlation under §13.9. The recorder must commit the guard
   before returning success. Dispatch or cancel the ticket as above.
3. Read `db.attempt_evidence(run_id, turn, call_id)` for the last committed
   prefix. Serialize it with `serde_json_canonicalizer::to_vec`. Persist its
   head independently. Store any sanitized replay result separately by explicit
   choice. The receipt contains commitments, not the original payloads.
4. Use [offline replay](../06-cli.md#offline-replay). Do not construct a tool
   executor to replay. Only the host's separate quiescent recovery can advance
   an interrupted operation. Export the new prefix under a new anchor.

An invalid argument for a registered call records `rejected` with no guard.
A committed deny records its actual code. No grant is fabricated when the
recorder fails. Duplicate claims, invalid correlation, unknown tools and
unavailable stores do not produce a new attempt receipt. This is not a full
run log: provider transport errors before a correlated call and automatic
terminal report delivery are outside this API. Result digests bind validated
JSON. Error digests distinguish outcome categories, not secret exception text.
Snapshot verification and credential handling are host responsibilities.
A consistent chain is not a signature. Avoid disclosing low-entropy commitments.

## Redacted summaries

[§13.12 and RFC 0014](https://github.com/rokoss21/facet-standard/tree/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/rfcs/0014-private-evidence)
separate public diagnostics from private verification. Keep full receipts,
recordings, anchors and journals local and access-controlled. After verifying
the private chain, project only approved fields. A public category hash is
`H({domain:"facet.outcome/1",reason})`, never a digest of the underlying
prompt, operation ID, secret or chain. It is not an integrity check for a run.

The [CLI retention table](../06-cli.md#private-evidence) describes the
migration. Private agent files use exclusive creation and owner-only Unix
permissions. Use a private directory with suitable ACLs on other platforms.
The owner decides when to dispose of evidence. Do not remove a live ledger
or outstanding claim to implement a retention policy.

[Regression tests](../../tests/evidence_privacy_tests.rs) compare different
inputs with identical public outcomes against [reference hashes](../../tests/fixtures/public_outcomes.json).
Only the pinned synthetic stock result can be displayed on explicit request.
Contract authors must keep tool names and diagnostic field names public.
No general secret scanner or signature verification is implied.

## Recorded tool mappings

The offline Chat, Messages and Responses profiles accept two case-sensitive FACET
identifiers separated by a dot. The wire form replaces the dot with `__`,
reserves that separator inside each identifier and fits in 64 ASCII bytes.
Resolution uses the exposed set for this request, never a global split.
`A_.f` and `A._f` can both encode as `A___f`; exposing both fails.

Chat and Messages check the Appendix D parameter projection, including required
members, nested structs, maps, lists, ordered unions, fixed embeddings and
primitive constraints. Unsupported keywords and unmapped media fail rather
than falling back to strings. The legacy root omits the host descriptor's
explicit closure; nested closures remain intact. This is a shape check, not
an alternative type checker or a promise that a remote model enforces the
schema. Typed dispatch still owns argument and return validation.
Run `cargo test --locked --offline --test adapter_profile_tests`.

The [offline Responses mapping](../20-adapters.md#recorded-openai-responses)
checks a narrower strict subset. It makes root closure explicit without
rewriting a property schema. Compare the native request, history and
rejected batches with `cargo test --locked --offline --test turn_envelope_tests --test agent_loop_tests responses`.

## Trusted dispatch

### Who can enter a handler?

Only a private, single-use permit can enter a registered Rust handler. It
owns the validated call and borrows the same executor. A serialized
decision, an operation ID and a provider's `approved` field are not
permits. Recording an ALLOW is necessary but not evidence of entry.

| Route | Boundary |
| --- | --- |
| `execute`, `execute_batch` | Compatibility stubs return F455, even for registered handlers. |
| `execute_with_guard`, `execute_recorded` | Immediate call with trusted host policy. No tenant authentication, ledger or retry protection. |
| `execute_operation`, `execute_read` | Check the §13.7 host commitments. Reads require a registered read effect; only the former claims a logical operation. |
| `register_downstream`, `register_bounded_downstream` | Ledger only. Immediate and in-memory paths reject the registration before recording an ALLOW or consuming a claim. |
| `GuardedTool`, `execute_guarded_turn` | Isolated registration, revocable binding and durable reservation (below). |
| Rust and Python read sessions | One turn per binding, preflight before any call, decision per read. Python defaults to one read. |
| Rust and Python keyed write sessions | One call, private ledger-only executor, explicit confirmation and no automatic retry. Not the optional snapshot profile. |
| CLI `agent` / `test` | Recorded or mock handlers only. No authority from the recording. |

Run `cargo test -p fct-engine --doc` for API privacy and single-use checks,
then `cargo test --test operation_retry_tests --test agent_loop_tests --test guard_defaults_tests --test guarded_dispatch_tests --test test_runner_tests`.
Host commitments are checked for well-formedness, not authenticated by Rust.
Check the [native sessions](../19-agent-loop.md#native-read-session) with
`cargo test --test runtime_facade_tests` and the installed review wheel with
`bash bindings/python/check-wheel.sh` (see [setup](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/bindings/python)).
This includes offline packaging regressions, a clean installation, license,
SBOM and installed file checks. Run `python3 -I bindings/python/audit_builder.py`
separately with network access for public Python tooling advisories. Neither
step publishes a wheel or proves release readiness.
The independent Python Core is not a dispatch SDK. An MCP gateway needs
its own transport and handler-entry tests.

### Binding an isolated handler

Run the [guarded procurement example](../../examples/guarded-procurement/README.md)
to compare two recorded provider dialects, a refused second reservation and a
retry after a lost acknowledgement. The example uses no live services.

**Opt-in, native Rust, FACET 2.2.0-alpha.12, Hypervisor exec.**
[§13.13 and RFC 0015](https://github.com/rokoss21/facet-standard/tree/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/rfcs/0015-guarded-dispatch)
add a restriction after a v1 allow. They do not add a source operator,
a CLI flag or an authentication service. The [executable example](../../tests/guarded_dispatch_tests.rs)
uses a synthetic order and a real local ledger.

1. Validate the entire provider turn and resolve the exposed contract.
   Create a `GuardedTool` for that contract, declaring state types and
   a typed host predicate. Do not also expose the handler through a plain
   executor. For a payment, pin one currency for the whole ledger scope.
2. Authenticate actor and tenant, verify the intended arguments independently,
   and obtain current order facts. Supply bounded, duplicate-free inputs.
   `bind` pins that intent, policy inputs and a private snapshot. Do not
   construct it from a model's claim of approval. Retain the binding and
   call `revoke()` **before** changing a fact, replacing the registry or
   expiring approval. An observed timestamp alone does not enforce expiry.
3. Pass the actual invocation to `reserve` with the binding and a decision
   recorder. A false predicate gives F454. Missing, revoked or mismatched
   evidence gives F455. Neither enters the handler. On allow, the ledger
   reserves exactly the validated positive integer `amount_minor`, not
   a parallel caller-supplied amount. Nonpayment calls reserve zero.
4. Consume the reservation once with `dispatch` or `cancel`. The final
   check shares a lock with revocation through the committed dispatch
   transition. Revocation before that transition cancels the reservation.
   After it, an uncertain outcome keeps the charge. Use trusted confirmation,
   not a tool's assertion that the operation succeeded.

Two connections and two distinct intents compete for a 75000 budget in
the test. Each 50000 request passes the predicate; only one enters, leaving
25000 on reopen. Run `cargo test --locked --offline --test guarded_dispatch_tests`.
The ledger coordinates local writers; binding revocation is process-local.
The host must coordinate independent workers and authorities. This path
does not issue human approvals or retry calls. A guard decision alone is
not evidence that the handler ran.

### One-use human approval

**Alpha.11 and alpha.12, native Rust hosts only.** [RFC 0017](https://github.com/rokoss21/facet-standard/tree/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/rfcs/0017-human-approval)
adds a restriction to an isolated registration, not a FACET source field,
CLI switch, new grant or evidence signature. It is off by default.

1. For a protected tool, call `require_approval` once with an
   `Arc<ApprovalPolicy>` holding the host's trusted reviewer key ID,
   Ed25519 public key and a local, nonblocking Unix-seconds clock.
   Do not register the same handler elsewhere. Authenticate and scope the
   reviewer separately. Revoke the policy before key rotation and invalidate
   all workers; the local revocation lock does not propagate across processes.
2. Bind the **intended** action from trusted facts. Show the reviewer the
   actor, tenant, exact recipient, amount, intent, policy and deadline.
   Have the approval service sign the bytes of `GuardBinding::approval_message`
   for that choice with a fresh 16-byte nonce. Keep the signing key outside
   the agent. A signature alone cannot prove that a person reviewed the action.
3. Attach the returned `HumanApproval` using `with_approval`. Use the same
   `reserve` or `execute_guarded_turn` as above. An authentic refusal yields
   F454. Missing, stale, mismatched or unverifiable authority yields F455.
   Expiry is exclusive. Revocation or expiry before the dispatch transition
   cancels the pending reservation; an uncertain outcome after entry stays held.
4. The first approved reservation upgrades the ledger from v4 to v5 in the
   same transaction as claiming the nonce and budget. **Back up and stop old
   workers before enabling this profile.** Older engines cannot reopen v5.
   Keep one authoritative ledger per scope, including across key rotation.
   Do not revert a store or discard its nonce history. A reused nonce fails
   reservation (`ApprovalConsumed`), even for another intent. Repeating an
   existing operation may fail its operation check first. Neither starts a
   second call. A failed commit rolls back the claim; cancellation after
   commit never restores the nonce. Keep the ledger and approvals private.

See [the executable purchase tests](../../tests/guarded_dispatch_tests.rs)
and [public synthetic vectors](../../tests/fixtures/human_approval.json).
Run `cargo test --locked --offline --test guarded_dispatch_tests` and
`cargo test --locked --offline -p fct-engine --lib failed_approval_commit`.
This profile does not implement Appendix F attestation or an external mandate.

### Sequential tool turns

The native Rust helper `execute_guarded_turn` applies §§13.5, 13.6, 13.8,
13.10 and 13.13. This is an implementation choice, not new FACET syntax.
Supply the whole accepted turn, pairing calls with the exposed registrations.
The host checks provider status and cross-turn correlation. Before calling
the host's preparation callback, the engine rejects an unknown registration,
missing, blank or duplicate call ID, or any invalid argument in the batch.
No handler in that turn has started at this point.

Preparation runs once per reached call in order. Return a `GuardedAttempt`
with the trusted context and binding for that index. Read the current ledger
balance here, not once at the start of the turn. The optional recording must
refer to the same verified snapshot. Keep external decision logs even when
no receipt can be produced. A detached recording cannot authorize entry.
Use `attempt_evidence` on the shared ledger for a recorded attempt, including
after a later failure. A preflight rejection is not a reserved attempt.

Stop on the first dynamic failure. For example, with 75000 available and two
valid requests for 50000, a predicate checking the refreshed balance allows
the first and denies the second (F454). The first debit remains. An independent
reservation losing a race after ALLOW is instead cancelled for insufficient
budget. Neither case rolls back earlier entries. An unconfirmed result keeps
its reservation and prevents the rest of the turn. See the [batch tests](../../tests/guarded_dispatch_tests.rs).

**Scoped host resources.** Register each operation with its actual effect.
Use an opaque resource ID in the schema, not a path, shell command, URL or
credential. A host predicate such as
`{"in":[{"ref":"args.resource"},{"ref":"state.resources"}]}`
checks membership in a trusted `list<string>` before dispatch. The handler
maps an allowed ID to a fixed local capability. Keep the mapping and any
credentials private to the worker, never in the snapshot, schema, provider
payload or returned data. Invalidate bindings before changing the mapping.

The [offline tests](../../tests/guarded_dispatch_tests.rs) use synthetic
resources only. They reject unapproved targets, a changed argument after
binding, an injected credential field and every Pure call. No command,
filesystem operation or network transport implements a test tool.
A Rust callback is trusted code, not an OS sandbox. Restrict its process
permissions separately; do not load untrusted callbacks into the host.

**Native host limits.** `GuardedTool::new_with_limits` takes `ActionLimits`;
`new` uses the [agent defaults](../19-agent-loop.md#run-bounds). An
`execute_guarded_turn` batch must fit the strictest registration's call count
and byte cap before preparation. Count the sum of compact JSON objects
with keys `id`, `name`, `arguments`. A direct reservation checks one call.
Share a clone of `limits.cancellation` across registrations for run-wide
cancellation. The host still bounds raw input, snapshots, its own callbacks
and total turns. The plain and durable executor APIs do not inherit these
limits automatically.

Calling `cancel()` before dispatch releases an unused reservation when
dispatch checks the token. After the durable dispatch transition, timeout,
cancellation or an oversized result leaves the attempt unknown and funds
reserved. Match `EngineError::ActionLimit` separately from a policy denial.
The worker cannot confirm an outcome. Stopping the wait does not kill a
Rust closure or roll back a downstream effect: late replies are discarded
and that registration stays busy until the worker returns. Use cooperative
deadlines or isolation for blocking downstream clients. Never infer that an
unknown attempt is safe to retry.

### Predicate fixtures

[RFC 0003](https://github.com/rokoss21/facet-standard/tree/be5f05cee84f18f9d3a9c510a83c7277106619e2/rfcs/0003-trusted-guard)
proposes an extra restriction after the v1 guard allows a call. The
[test host](../../tests/guard_context_tests.rs) replays the
[same fixture](../../tests/fixtures/guard_context.json) twice. It checks
the actual parsed policy, RFC 0002 schema and operation bindings, then
counts entries into a synthetic handler. A changed but still eligible
proposal needs a new decision. Raw tool results do not supply host facts.

Run `cargo test --locked --offline --test guard_context_tests`.
The original fixture exercises the same predicate interpreter as
`GuardedTool`, without the new registration and ledger. These examples do not count as
new v2.1.3 coverage. The shared production call evaluator still implements
only the original policy operators. Rust callers should type-check policy
before invocation: malformed deny lists encountered at runtime now fail
closed instead of being skipped.

## Reproduce the comparison

Build the old revision in a separate checkout. The upstream parent did
not track a lockfile. Seed it from the review lock and let offline Cargo
reconcile the workspace dependency lists. Compare **outputs**, not executable file bytes.
With dependencies available locally, from the compiler root:

```bash
base=$(jq -er '.upstream_snapshot["facet-compiler"].sha' docs/conformance/baseline.json)
git diff --exit-code "$base" HEAD -- examples/spec \
  FACET-v2.1.3-Production-Language-Specification.md
old=$(mktemp -d)
git clone --no-local --no-checkout . "$old"
git -C "$old" switch --detach "$base"
cp Cargo.lock "$old/"
(cd "$old" && cargo build --offline --release --bin facet-fct)
cargo build --offline --locked --release --bin facet-fct
bash scripts/compare_baseline.sh "$old/target/release/facet-fct" target/release/facet-fct
```

For fixtures 01–10, the check compares compact request stdout and the
separate `execution.json` byte for byte in both modes. Fixtures 11 and 12
must fail with F803 and F454 respectively and emit no request. This is
not proof for arbitrary documents, Core parity, provider behavior or
downstream effects. For the separate Core comparison, run
`python3 conformance/second_impl/cross_check.py ./target/release/facet-fct examples/spec`.
The former cross-profile exceptions are no longer part of this check.
