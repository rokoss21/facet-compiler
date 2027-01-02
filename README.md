# FACET Compiler

[![CI](https://github.com/rokoss21/facet-compiler/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/rokoss21/facet-compiler/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/rokoss21/facet-compiler?sort=semver)](https://github.com/rokoss21/facet-compiler/releases/latest)
[![Default language](https://img.shields.io/badge/FACET-2.1.3-196c68)](./FACET-v2.1.3-Production-Language-Specification.md)
[![Preview](https://img.shields.io/badge/preview-2.2.0--alpha.12-935119)](./FACET-v2.2.0-alpha.12-Language-Specification.md)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-44546a)](#license)

**Build and test an AI request before it reaches a model.** The Rust CLI
`facet-fct` turns a `.facet` contract and typed inputs into Canonical JSON:
ordered messages, permitted tool schemas and metadata. Inspect the request in
CI, then pass it to your own provider adapter. No API key is needed below.

[Quick start](#first-request) · [CLI reference](./docs/06-cli.md) · [Examples](./examples/spec/) · [Documentation](https://rokoss21.github.io/facet-compiler/) · [Language standard](https://github.com/rokoss21/facet-standard)

## Install

With Rust and Cargo, install the current **review build** from `review/provider-turn-safety`:

```bash
cargo install --locked --git https://github.com/rokoss21/facet-compiler --branch review/provider-turn-safety --bin facet-fct
facet-fct --version
# fct 0.2.0-alpha.12
```

**Prefer a released binary?** [Download v0.1.4](https://github.com/rokoss21/facet-compiler/releases/tag/v0.1.4)
for Linux x86-64, macOS Intel or Apple Silicon, or Windows x86-64. Extract the
archive and run `./facet-fct --version` (Windows: `.\facet-fct.exe --version`).
The first request below uses the default language, not preview features.

| What you choose | Version | How to select it |
|---|---|---|
| Compiler | `0.2.0-alpha.12` on `review/provider-turn-safety` | Install from Git or [build locally](#build-and-verify) |
| Default language | [FACET 2.1.3](./FACET-v2.1.3-Production-Language-Specification.md) | Omit the edition selector |
| Preview language | [FACET 2.2.0-alpha.12](./FACET-v2.2.0-alpha.12-Language-Specification.md) | Set `@meta.facet_version` in the entry document only |

The compiler version is not the language version. The preview is opt-in;
it does not replace the production recommendation. Production and previews through alpha.11 use policy `"1"`.
Alpha.12 uses policy `"2"`: a tool schema is hidden unless an active
`tool_expose` rule allows it. [See the migration example](./docs/11-security.md#explicit-tool-exposure).
Permission to display a schema is not permission to call the tool.

## First request

Create `hello.facet`:

```facet
@context
  budget: 256

@vars
  query: @input(type="string") |> trim()

@system
  content: "Answer in one sentence."

@user
  content: $query
```

Validate the contract and render a request locally:

```bash
printf '%s\n' '{"query":"  Where is order 42?  "}' > input.json
facet-fct build --input hello.facet
facet-fct run --input hello.facet --runtime-input input.json --pure --format pretty
```

The `messages` array is:

```json
[
  {"role": "system", "content": "Answer in one sentence."},
  {"role": "user", "content": "Where is order 42?"}
]
```

Try `{"query":42}` instead. The input fails with **F453** before a request is
returned. The model never has to guess whether a number was meant to be text.
The budget is measured in normalized UTF-8 bytes, not provider tokens.

`run` constructs the request, not an answer. On success it also writes a
separate `execution.json` next to the contract. Use a dedicated working
directory if you need to keep previous artifacts. See [error codes](./docs/12-errors.md).

The [review CLI](./docs/06-cli.md#reference-commands) also accepts the
§20 shorthand: `facet-fct run hello.facet --input input.json --pure`.
With a positional contract, `--input` names the runtime JSON. The longer
form above remains valid.

## Choose a workflow

| Goal | Start here |
|---|---|
| Preview a single request locally in Node or a browser | [Build the standalone WASM binding](./crates/fct-wasm/README.md) (Pure, review only; no imports or tool dispatch) |
| Compile literal messages without running lenses or layout | [Portable Core](./docs/06-cli.md#portable-core) for alpha.10 through alpha.12 |
| Assemble a request from retrieved excerpts | [Retrieval example](./docs/05-examples-guide.md) with typed runtime input |
| Declare tools and control their exposure | [Interfaces and policy](./examples/spec/06_interfaces_policy.facet) |
| Trace a value to its source before and after overrides | [Inspect the syntax tree and merged blocks](./docs/06-cli.md#inspect) |
| Test contracts without a provider | [Isolated tests](./docs/09-testing.md) and [example suite](./examples/spec/08_test_suite.facet) |
| Run guarded Python reads or a ledger-backed write without a model | [Local wheel and example](./bindings/python/README.md) (review only, not on PyPI) |
| Keep a Pydantic AI agent and guard one write | [Install the optional adapter](./bindings/pydantic-ai/README.md) or [compare three dispatch paths](./examples/pydantic-ai/README.md) and replay five synthetic outcomes (review only) |
| Build and verify a local Python wheel | [CPython 3.14 with the GIL, macOS arm64 or Linux x86-64](./bindings/python/README.md#check-the-wheel) |
| Check an exported Pydantic v2 or JSON Schema against a compiled tool | [Verify the input and optional result schema](./bindings/python/README.md#check-a-tool-schema-before-binding) before binding a handler |
| Embed the review compiler and guard tool calls in Rust | [Native host API](./docs/19-agent-loop.md#native-read-session) |
| Estimate local policy overhead | [M5 Max measurements and raw samples](./docs/17-benchmark-report.md) for 100 rules and 20,000-byte arguments, excluding inference |
| Replay a recorded conversation | [Agent loop](./docs/19-agent-loop.md) and [adapter compatibility matrix](./docs/20-adapters.md#adapter-compatibility) |
| Test model requests without API keys | [Loopback HTTP tests](./docs/20-adapters.md#optional-native-http-transport) and [initial request retries](./docs/20-adapters.md#retrying-the-initial-request) (Rust review feature) |
| See a local Qwen4 run | [oMLX: Chat and Messages](./docs/20-adapters.md#local-qwen-check). One handler entry when allowed, zero on denial or truncation in each format (two trials per case). |
| Investigate failures without retrying a tool | [Offline replay](./docs/06-cli.md#offline-replay), [checkpoints](./docs/19-agent-loop.md#run-checkpoints) and [private evidence](./docs/06-cli.md#private-evidence) |

### What changes in the preview?

The preview adds [constrained signatures](./docs/04-type-system.md#preview-constrained-interfaces),
[typed outcomes](./docs/19-agent-loop.md#tool-outcomes) and a way for native Rust hosts
to [bind dispatch to trusted state](./docs/conformance/offline-review.md#trusted-dispatch).
A host can configure a [durable operation ledger](./docs/conformance/offline-review.md#durable-operation-ledger),
[explicit operation retries](./docs/conformance/offline-review.md#retry-safety) and
[one-use human approval](./docs/conformance/offline-review.md#one-use-human-approval).
A document cannot turn on a database or grant itself approval.

```facet
@meta
  facet_version: "2.2.0-alpha.12"

@vars
  prompt: "Ready"

@user
  content: $prompt
```

For this example in `preview.facet`, run `facet-fct core --input preview.facet`.
Core resolves literal references and reports the budget without packing.
Hypervisor (`run`) enforces it. Before changing editions, review
[compatibility](./docs/conformance/offline-review.md#version-decision),
[host lens names](./docs/08-lenses.md#host-extension-names) and
[the change to replace()](./docs/08-lenses.md#replacement-in-the-review-compiler).
In the review branch, alpha.11 and alpha.12 use `x.fct.join` rather than `join`.
Use the same qualified name in calls and policy rules. Standard lenses
such as `trim` do not change names.
Rebuild edition-bound evidence; do not relabel old artifacts.

**Embedding fct in a host?** Rebuild [typed media cache entries](./docs/08-lenses.md#media-cache-identity)
after upgrading. A different image or audio limit now causes a Pure cache
miss even when the bytes are unchanged. Old execution records remain valid
inputs to their original verifier; do not use event hashes as cache keys.

## Build and verify

```bash
git clone --branch review/provider-turn-safety https://github.com/rokoss21/facet-compiler
cd facet-compiler
cargo build --locked --release --features streaming --bin facet-fct
bin=./target/release/facet-fct
"$bin" --version
"$bin" test --input examples/spec/08_test_suite.facet --exec
python3 scripts/demo_provider_rejection.py "$bin"
```

Example 08 uses a local mock, not a weather service. Use `--exec` for its
tool call; `--pure` intentionally rejects that call with F801.
The demo uses synthetic recordings and local handlers. An allow decision
does not prove a tool ran. A missing acknowledgement does not prove an
action failed. The host must reconcile uncertain outcomes before retrying.

For contributors, use the [pinned Rust toolchain](./rust-toolchain.toml) and
Python 3.11 or newer. The comparison checks both accepted requests and
profile rejections; no provider account is required.

```bash
cargo test -q --workspace
python3 conformance/second_impl/cross_check.py "$bin" examples/spec
python3 scripts/check_doc_examples.py "$bin" .
```

[Coverage report](./docs/conformance/coverage-report.md) · [What the checks prove](./docs/conformance/README.md) · [Contributing](./CONTRIBUTING.md) · [Issues](https://github.com/rokoss21/facet-compiler/issues)

FACET controls request construction and guarded operations within the host.
It does not guarantee the truth of a model response, external service behavior
or exactly-once delivery. Keep application authorization and business checks
in the host. See the [integration guide](./docs/18-integration-guide.md).

## Project

Created by [Emil Rokossovskiy](https://github.com/rokoss21) · [facetcore.dev](https://facetcore.dev/) · [ecsiar@gmail.com](mailto:ecsiar@gmail.com)

Related projects: [FACET Standard](https://github.com/rokoss21/facet-standard) · [IOSM](https://github.com/rokoss21/IOSM) · [IOSM CLI](https://github.com/rokoss21/iosm-cli)

## License

Dual-licensed under [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE).
