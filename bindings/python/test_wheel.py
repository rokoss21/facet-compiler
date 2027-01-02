"""Offline tests of the installed wheel. No Rust toolchain or source imports."""
import base64
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import threading
import tomllib
import unittest
from importlib import metadata
from pathlib import Path

import facet_runtime as facet

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "examples/agent/stock-read.facet"
NAME = "Stock.lookup"
ARGS = b'{"sku":"A1"}'
SCOPE = {key: "sha256:" + str(i) * 64 for i, key in enumerate(
    ("scope_hash", "actor_hash", "intent_hash"), 1
)}


class Wheel(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.path = self.dir / "stock.facet"
        self.path.write_bytes(SOURCE.read_bytes())
        self.inputs = self.dir / "input.json"
        self.calls = []
        self.log = []

    def record(self, raw):
        self.log.append(json.loads(raw))
        return not self.calls

    def lookup(self, raw):
        self.calls.append(json.loads(raw))
        return b'"available"'

    def bind(self, *, mode="exec", permitted=True, handler=None, record=None, **scope):
        self.inputs.write_text(json.dumps({"permitted": permitted}))
        contract = facet.compile(self.path, runtime_input=self.inputs, mode=mode)
        self.request = contract.request_bytes()
        self.contract = contract
        return contract.bind_read(NAME, handler or self.lookup, record=record or self.record,
                                  **(SCOPE | scope))

    def expect(self, code, call, *args, **kwargs):
        with self.assertRaises(facet.FacetError) as error:
            call(*args, **kwargs)
        self.assertEqual(error.exception.args, (code,))

    def batch(self, n=3):
        return [{"id": str(i), "name": NAME, "arguments": {"sku": str(i)}} for i in range(n)]

    def test_pydantic_export_matches_the_compiled_descriptor(self):
        # Frozen validation schema so the offline wheel job needs no Pydantic.
        schema = {
            "$defs": {
                "Item": {
                    "additionalProperties": False,
                    "properties": {
                        "sku": {"pattern": "^[A-Z]+$", "title": "Sku", "type": "string"},
                        "units": {"maximum": 8, "minimum": 1, "title": "Units", "type": "integer"},
                    },
                    "required": ["sku", "units"], "title": "Item", "type": "object",
                },
                "Lane": {"enum": ["normal", "rush"], "title": "Lane", "type": "string"},
            },
            "additionalProperties": False,
            "properties": {
                "items": {"items": {"$ref": "#/$defs/Item"}, "title": "Items", "type": "array"},
                "lane": {"anyOf": [{"$ref": "#/$defs/Lane"}, {"type": "null"}]},
                "tags": {"additionalProperties": {"type": "integer"}, "title": "Tags", "type": "object"},
                "title": {"anyOf": [{"type": "string"}, {"type": "integer"}], "title": "Title"},
            },
            "required": ["items", "lane", "tags", "title"], "title": "Order", "type": "object",
        }
        params = ('items: list<struct {sku: string<pattern="^[A-Z]+$">, units: int<min=1,max=8>}>, '
                  'lane: string<enum=["normal","rush"]> | null, tags: map<string,int>, title: string | int')
        self.path.write_text(SOURCE.read_text().replace("sku: string", params))
        contract = facet.compile(self.path)
        verify = contract.verify_tool_schema
        raw = json.dumps(schema).encode()
        report = json.loads(verify(NAME, raw, output_schema=b'{"type":"string"}'))
        self.assertTrue(report["output_checked"])
        descriptor = report["descriptor"]
        canonical = json.dumps(descriptor, sort_keys=True, separators=(",", ":")).encode()
        self.assertEqual(report["schema_hash"], "sha256:" + hashlib.sha256(canonical).hexdigest())
        compiled = descriptor["input_schema"]
        self.assertEqual(compiled["properties"]["lane"]["oneOf"], [
            {"type": "string", "enum": ["normal", "rush"]}, {"type": "null"}])
        self.assertEqual(json.loads(verify(NAME, json.dumps(compiled).encode()))["descriptor"], descriptor)

        for path, replacement in [
            ("required", ["items", "tags", "title"]),
            ("required", ["items", "lane", "tags", "tags"]),
            ("additionalProperties", True),
            ("$defs.Item.additionalProperties", True),
            ("$defs.Item.properties.extra", {"type": "string"}),
            ("$defs.Item.properties.units.minimum", 0),
            ("$defs.Item.properties.units.exclusiveMaximum", 10),
            ("$defs.Item.properties.sku.pattern", ".*"),
            ("$defs.Item.properties.sku.format", "email"),
            ("$defs.Item.properties.sku", {"$ref": "#/$defs/Item"}),
            ("$defs.Lane.enum", ["normal"]),
            ("$defs.Lane", {"$ref": "#/$defs/Lane"}),
            ("$defs.Unused", {"$ref": "https://invalid.example/secret"}),
            ("properties.lane", {"$ref": "#/$defs/Lane"}),
            ("properties.lane.default", None),
            ("properties.title.oneOf", []),
            ("properties.title.anyOf", [{"type": "string"}, {"type": "string"}]),
            ("properties.tags.additionalProperties", False),
            ("properties.items.items.$ref", "#/$defs/Missing"),
            ("properties.items.items.$ref", "https://invalid.example/private"),
            ("properties.items.items.$ref", "#/$defs/Item/properties/sku"),
            ("properties.items.items.allOf", []),
        ]:
            with self.subTest(path=path, replacement=replacement):
                altered = node = json.loads(raw)
                *keys, field = path.split(".")
                for key in keys:
                    node = node[key]
                node[field] = replacement
                self.expect("invalid_schema", verify, NAME, json.dumps(altered).encode())

    def test_schema_preflight_is_strict_and_does_not_authorize(self):
        self.inputs.write_text('{"permitted":false}')
        contract = facet.compile(self.path, runtime_input=self.inputs, mode="exec")
        verify = contract.verify_tool_schema
        raw = (b'{"properties":{"sku":{"type":"string"}},"required":["sku"],'
               b'"type":"object","additionalProperties":false}')
        for bad in (b'{}', b'[]', b' ' * (1 << 20) + raw,
                    raw.replace(b',"additionalProperties":false', b''),
                    raw.replace(b'"type":"string"', b'"type":"string","type":"string"')):
            self.expect("invalid_schema", verify, NAME, bad)
        self.expect("invalid_schema", verify, NAME, raw, output_schema=b'{"type":"boolean"}')
        self.expect("unavailable_tool", verify, "Stock.other", raw)
        self.assertFalse(json.loads(verify(NAME, raw))["output_checked"])
        session = contract.bind_read(NAME, self.lookup, record=self.record, **SCOPE)
        self.expect("consumed", verify, NAME, raw)
        self.expect("F454", session.guarded_invoke, NAME, ARGS)
        self.assertEqual(self.calls, [])

    def test_read_permissions_do_not_expand_without_host_opt_in(self):
        raw = json.dumps(self.batch(2)).encode()
        self.expect("action_limit", self.bind().guarded_batch, raw)
        for n in (0, 33):
            self.expect("action_limit", self.bind, max_reads=n)
        self.assertEqual((self.calls, self.log), ([], []))

    def test_batch_preflights_every_call_and_consumes_binding(self):
        a, b = self.batch(2)
        for bad in [[], {}, [a, a], [a, b | {"id": " "}], [a, b | {"arguments": {"sku": 5}}],
                    [a, b | {"arguments": []}], [a, b | {"grant": True}], [a, list(b.values())]]:
            session = self.bind(max_reads=32)
            self.expect("invalid_arguments", session.guarded_batch, json.dumps(bad).encode())
            self.expect("consumed", session.guarded_invoke, NAME, ARGS)
        raw = json.dumps([a, b]).encode().replace(b'"sku": "1"', b'"sku":"X","sku":"1"')
        self.expect("invalid_arguments", self.bind(max_reads=32).guarded_batch, raw)
        self.expect("unavailable_tool", self.bind(max_reads=32).guarded_batch,
                    json.dumps([a, b | {"name": "Stock.write"}]).encode())
        self.expect("action_limit", self.bind(max_reads=32).guarded_batch, json.dumps(self.batch(33)).encode())
        self.assertEqual((self.calls, self.log), ([], []))

    def test_batch_records_each_call_before_ordered_entry(self):
        def record(raw):
            self.log.append(json.loads(raw))
            return len(self.log) == len(self.calls) + 1

        def lookup(raw):
            self.calls.append(json.loads(raw))
            return json.dumps(self.calls[-1]["sku"]).encode()

        session = self.bind(max_reads=3, record=record, handler=lookup)
        raw = json.dumps(self.batch()).encode()
        self.assertEqual(json.loads(session.guarded_batch(raw)), ["0", "1", "2"])
        self.assertEqual(self.log, json.loads(session.execution_bytes())["provenance"]["events"][-3:])
        self.expect("consumed", session.guarded_batch, raw)

    def test_batch_stops_on_denial_recorder_failure_and_cancellation(self):
        raw = json.dumps(self.batch()).encode()
        self.expect("F454", self.bind(max_reads=3, permitted=False).guarded_batch, raw)
        self.assertEqual(self.calls, [])
        self.log.clear()
        # The default recorder stops acknowledging after the first callback.
        self.expect("F455", self.bind(max_reads=32).guarded_batch, raw)
        self.assertEqual((len(self.calls), len(self.log)), (1, 2))

        def stop(raw):
            self.calls.append(json.loads(raw))
            cancel.cancel()
            return b'"late"'

        session = self.bind(max_reads=3, handler=stop, record=lambda raw: True)
        cancel = session.cancellation
        self.expect("cancelled", session.guarded_batch, raw)
        self.assertEqual(self.calls, [{"sku": "0"}, {"sku": "0"}])

    def setup_store(self):
        self.path.write_text(SOURCE.read_text().replace("lookup", "reserve").replace('"read"', '"write"'))
        self.name = "Stock.reserve"
        self.store = self.dir / "ledger.db"
        self.settings = {"scope_hash": SCOPE["scope_hash"], "budget": 10}
        facet.create_ledger(self.store, **self.settings)

    def write(self, *, permitted=True, mode="exec", handler=None, **overrides):
        self.inputs.write_text(json.dumps({"permitted": permitted}))
        self.contract = facet.compile(self.path, runtime_input=self.inputs, mode=mode)
        self.request = self.contract.request_bytes()

        def reserve(raw, key):
            self.calls.append((json.loads(raw), key))
            return b'"reserved"'

        options = dict(**SCOPE, ledger=self.store, budget=10, charge=7, service="warehouse",
                       record=lambda raw: self.log.append(json.loads(raw)) is None,
                       confirm=lambda key, attempt: "succeeded")
        return self.contract.bind_keyed_write(self.name, handler or reserve, **(options | overrides))

    def history(self, key):
        return json.loads(facet.ledger_attempts(self.store, operation_id=key, **self.settings))

    def test_write_no_alternate_dispatch_and_no_entry_on_rejection(self):
        self.setup_store()
        self.expect("F801", self.write, mode="pure")
        self.expect("unavailable_tool", facet.compile(SOURCE, mode="exec").bind_keyed_write,
                    NAME, self.lookup, **SCOPE, ledger=self.store, budget=10, charge=7,
                    service="warehouse", record=self.record, confirm=self.record)

        async def async_receipt(key, attempt):
            return "succeeded"

        with self.assertRaises(TypeError):
            self.write(confirm=async_receipt)
        session = self.write(permitted=False)
        for attr in ("handler", "executor", "confirm", "execute", "guarded_batch"):
            self.assertFalse(hasattr(session, attr))
        self.expect("F454", session.guarded_invoke, self.name, ARGS)
        self.expect("consumed", session.guarded_invoke, self.name, ARGS)
        self.assertEqual(json.loads(session.execution_bytes())["provenance"]["events"][-1],
                         self.log[-1])
        self.expect("F455", self.write(record=lambda raw: 1).guarded_invoke, self.name, ARGS)
        self.expect("unavailable_tool", self.write().guarded_invoke, NAME, ARGS)
        for bad in (b'{"sku":"X","sku":"A"}', b'{"sku":1}', b'{"sku":"X","retry_of":1}'):
            self.expect("invalid_arguments", self.write().guarded_invoke, self.name, bad)
        self.expect("insufficient_budget", self.write(charge=11).guarded_invoke, self.name, ARGS)
        self.expect("ledger_unavailable", self.write(ledger=self.dir / "missing").guarded_invoke,
                    self.name, ARGS)
        self.assertFalse((self.dir / "missing").exists())
        self.assertEqual(self.calls, [])

    def test_only_confirmed_failure_allows_explicit_same_key_retry(self):
        self.setup_store()
        receipts = []

        def confirm(key, attempt):
            receipts.append((key, attempt))
            return "failed_confirmed" if len(receipts) == 1 else "succeeded"

        def attempt(**kwargs):
            return self.write(max_calls=2, confirm=confirm, **kwargs).guarded_invoke

        self.expect("failed_confirmed", attempt(), self.name, ARGS)
        key, previous = receipts[0]
        self.expect("duplicate_operation", attempt(), self.name, ARGS)
        self.expect("retry_rejected", attempt(retry_of=previous + 1), self.name, ARGS)
        self.expect("operation_conflict", attempt(retry_of=previous), self.name, b'{"sku":"Y"}')
        self.expect("operation_conflict", attempt(retry_of=previous, service="other"), self.name, ARGS)
        self.expect("F454", attempt(retry_of=previous, permitted=False), self.name, ARGS)
        self.assertEqual(len(self.calls), 1)
        self.assertEqual(attempt(retry_of=previous)(self.name, ARGS), b'"reserved"')
        self.expect("retry_rejected", attempt(retry_of=previous), self.name, ARGS)
        self.assertEqual(self.calls, [({"sku": "A1"}, key)] * 2)
        self.assertEqual(receipts[1][0], key)
        self.assertGreater(receipts[1][1], previous)
        states = [a["states"][-1] for a in self.history(key)]
        self.assertEqual(states, ["failed_confirmed", "denied", "succeeded"])
        self.expect("insufficient_budget", attempt(intent_hash="sha256:" + "4" * 64), self.name, ARGS)

    def test_no_retry_by_default_even_after_confirmed_failure(self):
        self.setup_store()
        self.expect("failed_confirmed", self.write(confirm=lambda *_: "failed_confirmed").guarded_invoke,
                    self.name, ARGS)
        previous = self.history(self.calls[0][1])[0]["id"]
        self.expect("retry_rejected", self.write(retry_of=previous).guarded_invoke, self.name, ARGS)
        self.assertEqual(len(self.calls), 1)

    def test_lost_receipt_invalid_result_and_handler_exception_hold_claim(self):
        self.setup_store()

        def lost(*args):
            raise RuntimeError("private")

        for i, failure in enumerate(("receipt", "handler", "invalid", "ambiguous", "oversize"), 4):
            def dispatch(raw, key, failure=failure):
                self.calls.append(key)
                if failure == "handler":
                    lost()
                if failure == "oversize":
                    return b'"' + b'x' * (1 << 18) + b'"'
                return b'42' if failure == "invalid" else b'"typed"'

            options = {"handler": dispatch, "max_calls": 2, "charge": 2,
                       "intent_hash": "sha256:" + str(i) * 64}
            if failure in ("receipt", "ambiguous"):
                options["confirm"] = lost if failure == "receipt" else lambda *_: True
            self.expect("outcome_unknown", self.write(**options).guarded_invoke, self.name, ARGS)
            row, = self.history(self.calls[-1])
            self.assertEqual(row["states"][-1], "unknown")
            self.expect("retry_rejected", self.write(**options, retry_of=row["id"]).guarded_invoke,
                        self.name, ARGS)
        self.expect("insufficient_budget", self.write().guarded_invoke, self.name, ARGS)
        self.assertEqual(len(self.calls), 5)

    def test_recorded_write_replays_after_removing_the_store(self):
        self.setup_store()
        identity = {"run_id": "r", "turn": 1, "call_id": "c"}
        capture = dict(**identity, provider_id="offline", provider_version="1",
                       provider_request={"prompt": "private request"},
                       provider_response={"args": {"sku": "A1"}}, verified_snapshot={"n": 1})

        def reserve(raw, key):
            self.calls.append((json.loads(raw), key))
            return b'"private reply"'

        session = self.write(handler=reserve)
        result = session.guarded_invoke(self.name, ARGS, recording=json.dumps(capture).encode())
        raw = facet.attempt_evidence(self.store, **self.settings, **identity)
        self.assertNotIn(b"private request", raw)
        self.assertNotIn(b"A1", raw)
        self.assertNotIn(b"private reply", raw)
        self.assertEqual(len(self.calls), 1)
        self.expect("ledger_unavailable", facet.attempt_evidence, self.store, **self.settings,
                    **(identity | {"call_id": "unrelated"}))
        receipt = json.loads(raw)
        self.assertEqual(receipt["metadata"]["operation_id"], self.calls[0][1])
        self.assertEqual(receipt["guard"]["decision"], "allowed")
        self.assertEqual(receipt["metadata"]["canonical_request_hash"],
                         "sha256:" + hashlib.sha256(self.request).hexdigest())
        self.store.unlink()
        path, reply = self.dir / "attempt.json", self.dir / "result.json"
        path.write_bytes(raw)
        reply.write_bytes(result)
        args = {"expected_head": receipt["provenance"]["hash_chain"]["head"],
                "snapshot": "sha256:" + hashlib.sha256(b'{"n":1}').hexdigest(), "result": reply}
        self.assertTrue(json.loads(facet.replay(path, **args))["result_verified"])
        reply.write_bytes(b'"different"')
        self.expect("invalid_evidence", facet.replay, path, **args)
        self.assertEqual(len(self.calls), 1)

    def test_bad_recording_cannot_downgrade_to_unrecorded_dispatch(self):
        self.setup_store()
        fields = {"run_id": "run", "turn": 1, "call_id": "call", "provider_id": "offline",
                  "provider_version": "1", "provider_request": {}, "provider_response": {},
                  "verified_snapshot": {"n": 1}}
        raw = json.dumps(fields).encode()
        for bad in (b"{}", b'{"turn":2,' + raw[1:], b'{"canonical_request":{},' + raw[1:],
                    raw.replace(b'"call"', b'" "'), raw.replace(b'"turn": 1', b'"turn": 0'),
                    json.dumps(fields | {"call_id": "c" * 257}).encode(),
                    b" " * (1 << 20) + raw):
            session = self.write()
            self.expect("invalid_context", session.guarded_invoke, self.name, ARGS, recording=bad)
            self.expect("consumed", session.guarded_invoke, self.name, ARGS)
        self.assertEqual(self.calls, [])
        self.assertEqual(self.log, [])

    def test_cancellation_before_and_after_write_entry(self):
        self.setup_store()
        session = self.write(record=lambda raw: token.cancel() is None)
        token = session.cancellation
        self.expect("cancelled", session.guarded_invoke, self.name, ARGS)
        self.assertEqual(self.calls, [])

        def cancel(raw, key):
            self.calls.append(key)
            token.cancel()
            return b'"late"'

        session = self.write(handler=cancel)
        token = session.cancellation
        self.expect("outcome_unknown", session.guarded_invoke, self.name, ARGS)
        self.assertEqual([a["states"][-1] for a in self.history(self.calls[0])],
                         ["cancelled", "unknown"])
        self.expect("duplicate_operation", self.write().guarded_invoke, self.name, ARGS)
        self.assertEqual(len(self.calls), 1)

    def test_recover_exited_worker_never_redispatches(self):
        self.setup_store()
        script = """
import facet_runtime as facet, json, os, sys
def crash(raw, key):
    print(key, flush=True)
    os._exit(77)
contract = facet.compile(sys.argv[1], mode="exec")
session = contract.bind_keyed_write("Stock.reserve", crash, **json.loads(sys.argv[3]),
    ledger=sys.argv[2], service="warehouse", budget=10, charge=7, max_calls=2,
    record=lambda raw: True, confirm=lambda *_: "succeeded")
session.guarded_invoke("Stock.reserve", b'{"sku":"A1"}')
"""
        child = subprocess.run([sys.executable, "-I", "-c", script, self.path, self.store,
                                json.dumps(SCOPE)], capture_output=True, text=True, timeout=20, check=False)
        self.assertEqual(child.returncode, 77, child.stderr)
        key = child.stdout.strip()
        self.assertEqual(self.history(key)[0]["states"][-1], "dispatching")
        for count in (1, 0):
            self.assertEqual(facet.recover_quiescent(self.store, **self.settings), count)
        row, = self.history(key)
        self.assertEqual(row["states"][-1], "unknown")
        self.expect("ledger_unavailable", facet.create_ledger, self.store, **self.settings)
        self.expect("duplicate_operation", self.write(max_calls=2).guarded_invoke, self.name, ARGS)
        self.expect("retry_rejected", self.write(max_calls=2, retry_of=row["id"]).guarded_invoke,
                    self.name, ARGS)
        self.assertEqual(self.calls, [])

    def test_installed_distribution(self):
        self.assertNotEqual(sys.prefix, sys.base_prefix)
        for tool in ("cargo", "rustc", "maturin", "facet-fct", "cc", "clang", "gcc"):
            self.assertIsNone(shutil.which(tool))
        dist = metadata.distribution("facet-runtime")
        self.assertIn(Path(facet.__file__).resolve(),
                      [Path(dist.locate_file(p)).resolve() for p in dist.files])
        self.assertEqual(dist.version, facet.__version__)
        self.assertEqual(facet.compiler_version, tomllib.loads(
            (ROOT / "Cargo.toml").read_text())["package"]["version"])
        self.assertFalse(dist.requires)
        self.assertEqual(dist.metadata["License-Expression"], "MIT OR Apache-2.0")
        self.assertEqual(dist.metadata["Requires-Python"], ">=3.14, <3.15")
        self.assertEqual({p.name for p in dist.files if "licenses" in p.parts},
                         {"LICENSE-MIT", "LICENSE-APACHE"})
        for path in dist.files:
            if "licenses" in path.parts:
                self.assertEqual(path.read_binary(), (ROOT / path.name).read_bytes())
            if path.suffix == ".so" or "sboms" in path.parts:
                data = path.read_binary()
                self.assertEqual(path.size, len(data))
                self.assertEqual(path.hash.mode, "sha256")
                digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest())
                self.assertEqual(path.hash.value, digest.decode().rstrip("="))
                for marker in (str(ROOT), str(Path.home()), "/.cargo/", "file://"):
                    self.assertFalse(marker.encode() in data, f"build path in {path.name}")
        sbom, = [p for p in dist.files if p.name.endswith(".cyclonedx.json")]
        bom = json.loads(sbom.read_text())
        self.assertEqual((bom["bomFormat"], bom["specVersion"]), ("CycloneDX", "1.5"))
        self.assertEqual(bom["metadata"]["component"]["version"], facet.compiler_version)
        self.assertNotIn("file://", sbom.read_text())

    def test_same_request_and_chains_as_cli_with_one_callback(self):
        # Pinned by tests/runtime_facade_tests.rs against CLI run and agent.
        for allow, head in [
            (False, "591d52d05f8885b44e7375bbcb6ed0a549d5c343b9bba7b34417ff5a78e39d1f"),
            (True, "c61404e735030b291c352dc8286fd32655b927d0c685b68bc8f3000943155dc6"),
        ]:
            session = self.bind(permitted=allow)
            self.assertEqual(hashlib.sha256(self.request).hexdigest(),
                             "045db3e45ef2793efcbb0f067db2aec2a5d9c7a0d64a331f8f942b2e4cd9fa18")
            if allow:
                self.assertEqual(session.guarded_invoke(NAME, ARGS), b'"available"')
            else:
                self.expect("F454", session.guarded_invoke, NAME, ARGS)
            self.expect("consumed", session.guarded_invoke, NAME, ARGS)
            self.expect("consumed", self.contract.bind_read, NAME, self.lookup,
                        record=self.record, **SCOPE)
            self.assertEqual(self.calls, [{"sku": "A1"}] if allow else [])
            raw = session.execution_bytes()
            evidence = json.loads(raw)["provenance"]
            self.assertEqual(self.log[-1], evidence["events"][-1])
            self.assertEqual(evidence["hash_chain"]["head"], "sha256:" + head)
            self.assertFalse((self.dir / "execution.json").exists())
            path = self.dir / "private.json"
            path.write_bytes(raw)
            report = facet.verify(path, context=("hypervisor", "exec"), expected_head="sha256:" + head)
            self.assertTrue(json.loads(report)["matches_expected_head"])
            self.expect("invalid_evidence", facet.verify, path, context=("hypervisor", "exec"),
                        expected_head="sha256:" + "0" * 64)

    def test_no_dispatch_on_invalid_identity_ambiguous_args_or_substitution(self):
        for key in SCOPE:
            self.expect("invalid_context", self.bind(**{key: ""}).guarded_invoke, NAME, ARGS)
        for raw in [b'{"sku":"A","sku":"B"}', b'{"sku":1}', b'[]', b'{}',
                    b'{"sku":"A","permitted":true}', b'{"sku":"A","effect":"read"}',
                    b" " * (1 << 20) + ARGS]:
            self.expect("action_limit" if len(raw) > 1 << 20 else "invalid_arguments",
                        self.bind().guarded_invoke, NAME, raw)
        self.expect("unavailable_tool", self.bind().guarded_invoke, "Stock.other", ARGS)
        self.assertEqual(self.log, [])
        self.assertEqual(self.calls, [])

    def test_callbacks_are_private_and_cannot_be_forged(self):
        session = self.bind()
        for cls in (facet.ReadSession, facet.Contract):
            with self.assertRaises(TypeError):
                cls()
        for key in ("handler", "executor", "record", "execute", "execute_batch", "policy"):
            self.assertFalse(hasattr(session, key))
            with self.assertRaises(AttributeError):
                setattr(session, key, self.lookup)
        with self.assertRaises(TypeError):
            session.guarded_invoke(NAME, ARGS, record=lambda _: True)
        self.assertEqual(self.calls, [])

    def test_recorder_requires_true_and_failure_is_redacted(self):
        def fail(_):
            raise ValueError("private sentinel")

        for record in (lambda _: False, lambda _: 1, lambda _: "allowed", fail):
            session = self.bind(record=record)
            self.expect("F455", session.guarded_invoke, NAME, ARGS)
            self.expect("consumed", session.guarded_invoke, NAME, ARGS)
        self.expect("F801", self.bind(mode="pure").guarded_invoke, NAME, ARGS)
        self.assertEqual(self.calls, [])

    def test_cancel_before_dispatch_and_at_recorder(self):
        session = self.bind()
        session.cancellation.cancel()
        self.expect("cancelled", session.guarded_invoke, NAME, ARGS)
        self.assertEqual(self.log, [])

        def stop(raw):
            token.cancel()
            return self.record(raw)

        session = self.bind(record=stop)
        token = session.cancellation
        self.expect("cancelled", session.guarded_invoke, NAME, ARGS)
        self.assertEqual(self.log[-1]["decision"], "allowed")
        self.assertEqual(self.calls, [])

    def test_cancel_wait_does_not_claim_to_undo_callback(self):
        started, release, finished = (threading.Event() for _ in range(3))

        def worker(raw):
            self.lookup(raw)
            started.set()
            release.wait(5)
            finished.set()
            return b'"available"'

        session = self.bind(handler=worker)
        token = session.cancellation
        thread = threading.Thread(target=lambda: (started.wait(5), token.cancel()))
        thread.start()
        try:
            self.expect("cancelled", session.guarded_invoke, NAME, ARGS)
            self.assertFalse(finished.is_set())
        finally:
            release.set()
            thread.join(6)
        self.assertTrue(finished.wait(5))
        self.assertEqual(self.calls, [{"sku": "A1"}])

    def test_reentrant_recorder_fails_closed(self):
        def nested(_):
            session.guarded_invoke(NAME, ARGS)
            return True

        session = self.bind(record=nested)
        self.expect("F455", session.guarded_invoke, NAME, ARGS)
        self.assertEqual(self.calls, [])

    def test_wrong_effect_hidden_and_legacy_tools(self):
        source = SOURCE.read_text()
        for old, new in [('effect="read"', 'effect="write"'),
                         ('"tool_expose"', '"tool_call"'), ('2.2.0-alpha.12', '2.1.3')]:
            self.path.write_text(source.replace(old, new))
            self.expect("unavailable_tool", self.bind)
        self.assertEqual(self.calls, [])

    def test_handler_cannot_forge_guard_failure_or_return_ambiguous_json(self):
        def fail(_):
            raise facet.FacetError("F454", "private sentinel")

        for handler, code in [(fail, "handler_failed"), (lambda _: b"42", "invalid_result"),
                              (lambda _: b'{"k":0,"k":1}', "handler_failed")]:
            self.expect(code, self.bind(handler=handler).guarded_invoke, NAME, ARGS)
            self.assertEqual(self.log[-1]["decision"], "allowed")
        self.expect("F453", self.bind, permitted="private sentinel")

    def test_async_callbacks_are_not_silently_accepted(self):
        async def async_function(_):
            return True

        class AsyncCallable:
            async def __call__(self, _):
                return True

        for invalid in (async_function, AsyncCallable()):
            with self.assertRaises(TypeError):
                self.bind(handler=invalid)
            with self.assertRaises(TypeError):
                self.bind(record=invalid)
        self.assertEqual(self.calls, [])

    def test_replay_requires_independent_anchors_and_verified_result(self):
        path = ROOT / "examples/replay"
        args = {"expected_head": "sha256:27785d0be8b91fa5c59417ff46c8639afd4eb5923e1d8b894283e9c8d37e74c6",
                "snapshot": "sha256:d4ee5cc99591b36423afe51bf9243f28d208c0dce949f36c33a888f17b67061e",
                "result": path / "result.json"}
        report = json.loads(facet.replay(path / "attempt.json", **args))
        self.assertTrue(report["result_verified"])
        self.assertNotIn("result", report)
        for key, value in [("snapshot", "wrong"), ("expected_head", "wrong"), ("result", None)]:
            self.expect("invalid_evidence", facet.replay, path / "attempt.json", **(args | {key: value}))


if __name__ == "__main__":
    unittest.main()
