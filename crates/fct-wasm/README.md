# fct-wasm: preview a request locally

Turn one FACET document and a JSON object into a provider-independent
request in a browser or Node.js. The module builds the request; it never
sends it to a model or dispatches a tool.

**Source build only.** Binding `0.2.0-alpha.1` is a review build, not a
published npm package. It uses the same Rust request pipeline as the
review CLI (`0.2.0-alpha.12`). The language defaults to FACET `2.1.3`;
select `2.2.0-alpha.12` explicitly with `@meta.facet_version`.

## Build and try it

From the repository root, with the [pinned Rust toolchain](../../rust-toolchain.toml)
and Node.js 22 or newer:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.130
bash crates/fct-wasm/build.sh
cd crates/fct-wasm
node <<'JS'
const { compile } = require("./pkg-node/fct_wasm.js");
const source = `@vars
  query: @input(type="string") |> trim()
@user
  content: $query
`;
const result = compile(source, { query: "  Is A1 in stock?  " });
if (!result.success) throw new Error(result.error);
console.log(result.rendered.messages[0].content); // Is A1 in stock?
JS
```

For the [browser example](example/index.html), run
`python3 -m http.server 8080 --bind 127.0.0.1` from `crates/fct-wasm`,
then open [the local page](http://127.0.0.1:8080/example/).
The browser loads the JS glue and WASM from that server. In your own
ES module, use `import load, { compile } from "./pkg/fct_wasm.js"`
and `await load()` once before calling `compile`.

## Contract

- `compile(source, context?)` and `new FacetCompiler().compile(...)`
  return `{ success, ast, rendered, canonicalJson, errors }` on success.
  Use `rendered` for inspection and `canonicalJson` for exact canonical
  bytes (UTF-8). Do not reconstruct those bytes with `JSON.stringify`.
- Pass runtime inputs by variable **name**, not by path. Omit context
  to use declared defaults. Use a plain JSON data object or, for untrusted
  input, raw JSON object text. Only text can preserve duplicate keys and
  number spelling for the bounded decoder (1 MiB). Passing a JS object
  can invoke its getters or `toJSON`; do not pass untrusted executable objects.
- `compiler.parse(source)` returns a syntax view in `.ast`. After parsing,
  `compiler.validate(ast)` checks the standalone scope and types without
  requiring inputs. `compiler.render(ast, context?)` returns the request
  as `.output` plus `.canonicalJson`. Both reparse `ast.source`: editing
  the displayed nodes cannot change the compiled contract. Call
  `compiler.free()` when finished.
- On failure, check `success === false` and read `error` or `errors[0]`.
  For example, `{ query: 42 }` fails with `F453` in the example above.
  There is no partial request. An incompatible profile is not a syntax error.

## Supported boundary

Standalone Hypervisor **Pure** only, with the CLI defaults: gas limit
10,000, fallback budget 4,096 FACET Units, target `unknown-provider`.
The [shared Rust path](../fct-render/src/request.rs) validates the resolved
document, evaluates variables, applies layout and renders the request.
The binding supports policy-filtered **exposure** of tool schemas, not
permission to **call** tools. Layout sizes must fit wasm32.

No file loader, `@test` runner, external lens host, cache seeding, provider
transport, execution artifact, replay or tool execution is exposed.
`@import`, `@test` and earlier recognized preview selectors fail with
`F801` during validation/compilation. Use the [native CLI](../../docs/06-cli.md)
for those workflows. This is not a full Hypervisor conformance claim.

## Verify the boundary

From the repository root, run `bash crates/fct-wasm/check.sh`. Set
`CHROME_BIN` to a Chromium executable if `google-chrome` is not on PATH.
The [test](tests/parity.mjs) compares Node and headless Chromium with
`facet-fct run --pure` and a [fixed canonical request](tests/stock.json).
It checks the [stock contract](tests/stock.facet) with two contexts,
including a denied exposure, plus a legacy Unicode layout case against
`inspect`. Negative cases cover malformed inputs, layout, imports and tests.
Neither a provider nor an API key is needed.
