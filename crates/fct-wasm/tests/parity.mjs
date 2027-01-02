// No npm dependencies, local server or remote fixtures. Run via ../check.sh.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
const native = resolve(process.argv[2]);
const dir = mkdtempSync(join(tmpdir(), "facet-parity-"));

function golden(source, input) {
  writeFileSync(join(dir, "test.facet"), source);
  writeFileSync(join(dir, "input.json"), JSON.stringify(input));
  const canonical = execFileSync(native, ["run", "test.facet", "--pure", "--input", "input.json",
    "--format", "json"], { cwd: dir, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trimEnd();
  // inspect returns resolved blocks, so compare only the fixture without merges.
  let ast;
  if (!source.includes("@vars")) {
    const view = JSON.parse(execFileSync(native, ["inspect", "test.facet", "--pure"],
      { cwd: dir, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }));
    ast = { blocks: view.ast.blocks, span: view.ast.span };
  }
  return { source, input, canonical, ast };
}

// Run the very same assertions in both engines, without Node globals.
function verify(api, cases, version) {
  const check = (ok, reason) => { if (!ok) throw new Error(reason); };
  let requests = 0;
  const fetch = globalThis.fetch;
  globalThis.fetch = () => { requests++; throw new Error("unexpected fetch"); };
  const compiler = new api.FacetCompiler();
  try {
    check(api.version() === version, "binding version");
    for (const { source, input, canonical, ast } of cases) {
      const parsed = compiler.parse(source);
      check(parsed.success && parsed.ast.blocks.length > 0, "missing AST");
      if (ast) {
        const { blocks, span } = parsed.ast;
        check(JSON.stringify({ blocks, span }) === JSON.stringify(ast), "native AST mismatch");
      }
      check(compiler.validate(parsed.ast).success, "validation");
      const staged = compiler.render(parsed.ast, input);
      const direct = compiler.compile(source, input);
      const raw = api.compile(source, JSON.stringify(input));
      for (const result of [staged, direct, raw]) {
        check(result.success, result.error);
        check(result.canonicalJson === canonical, "canonical byte mismatch: " + result.canonicalJson);
        check(JSON.stringify(result.output ?? result.rendered) === canonical, "payload mismatch");
      }
    }
    const source = cases[0].source;
    check(compiler.compile(source).rendered.tools.length === 0, "context leaked between calls");
    const fail = (result, code) => {
      check(!result.success && result.error.includes(code), code + ": " + result.error);
      check(!result.output && !result.rendered && !result.canonicalJson, "partial output");
    };
    for (const bad of [[], { query: 42 }, { query: undefined }, { query: NaN },
        '{"query":"first","query":"second"}', '{']) {
      fail(api.compile(source, bad), "F453");
    }
    fail(compiler.render(compiler.parse(source).ast, { visible: 0 }), "F453");
    fail(api.compile('@user\n\tcontent: "oops"\n'), "F002");
    fail(api.compile('@context\n  budget: 1\n@user\n  content: "too long"\n'), "F901");
    fail(api.compile('@context\n  budget: 4294967296\n@user\n  content: "x"\n'), "F452");
    for (const unsupported of [source.replace("2.2.0-alpha.12", "2.2.0-alpha.11"),
        '@import "other.facet"\n' + source,
        source + '\n@test "one"\n  assert:\n    - canonical contains "Stock"\n']) {
      const parsed = compiler.parse(unsupported);
      check(parsed.success, "parse before capability check: " + parsed.error);
      fail(compiler.validate(parsed.ast), "F801");
      fail(compiler.render(parsed.ast), "F801");
      fail(api.compile(unsupported), "F801");
    }
    check(requests === 0, "network attempt");
  } finally {
    compiler.free();
    globalThis.fetch = fetch;
  }
}

function browser(cases, version) {
  const glue = read("../pkg/fct_wasm.js");
  const bytes = readFileSync(new URL("../pkg/fct_wasm_bg.wasm", import.meta.url)).toString("base64");
  const html = join(dir, "test.html");
  const data = JSON.stringify(cases).replaceAll("<", "\\u003c");
  writeFileSync(html, `<!doctype html><meta charset="utf-8">
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' 'wasm-unsafe-eval'">
    <body>Not run<script type="module">
    ${glue}
    try {
      initSync({module: Uint8Array.from(atob("${bytes}"), c => c.charCodeAt(0))});
      (${verify})({FacetCompiler, compile, version}, ${data}, ${JSON.stringify(version)});
      document.body.textContent = "PASS";
    } catch (error) {
      document.body.textContent = String(error);
    }
    </script></body>`);
  const dom = execFileSync(process.env.CHROME_BIN || "google-chrome", [
    "--headless", "--no-first-run", "--disable-background-networking", "--disable-sync",
    "--user-data-dir=" + join(dir, "profile"), "--dump-dom", pathToFileURL(html).href,
  ], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], timeout: 60000, maxBuffer: 16 << 20 });
  if (!dom.includes("<body>PASS</body>")) throw new Error(dom.slice(0, 620));
}

try {
  const source = read("stock.facet");
  const legacy = '@context\n  budget: 5\n@user\n  content: "Cafe\u0301!"\n  shrink: 1\n';
  const cases = [
    golden(source, { visible: true, query: "  A1  " }),
    golden(source, { visible: false, query: "B2" }),
    golden(legacy.replaceAll("\n", "\r\n"), {}),
  ];
  assert.equal(cases[0].canonical, read("stock.json").trimEnd());
  assert.equal(JSON.parse(cases[1].canonical).tools.length, 0);
  assert.equal(JSON.parse(cases[1].canonical).messages[1].content, "B2");
  assert.equal(JSON.parse(cases[2].canonical).messages[0].content, "Caf\u00e9");
  const version = JSON.parse(read("../package.json")).version;
  verify(createRequire(import.meta.url)("../pkg-node/fct_wasm.js"), cases, version);
  console.log("Node: native request bytes, tools, inputs and failures passed");
  browser(cases, version);
  console.log("Chromium: native request bytes, tools, inputs and failures passed");
} finally {
  rmSync(dir, { recursive: true, force: true });
}
