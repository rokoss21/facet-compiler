"""Offline tests of the installed wheel. No Rust toolchain or source imports."""
import hashlib
import json
import shutil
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

    def test_installed_distribution(self):
        self.assertNotEqual(sys.prefix, sys.base_prefix)
        for tool in ("cargo", "rustc", "maturin", "facet-fct"):
            self.assertIsNone(shutil.which(tool))
        dist = metadata.distribution("facet-runtime")
        self.assertIn(Path(facet.__file__).resolve(),
                      [Path(dist.locate_file(p)).resolve() for p in dist.files])
        self.assertEqual(dist.version, facet.__version__)
        self.assertEqual(facet.compiler_version, tomllib.loads(
            (ROOT / "Cargo.toml").read_text())["package"]["version"])
        self.assertFalse(dist.requires)
        self.assertEqual({p.name for p in dist.files if "licenses" in p.parts},
                         {"LICENSE-MIT", "LICENSE-APACHE"})
        sbom, = [p for p in dist.files if p.name.endswith(".cyclonedx.json")]
        self.assertEqual(json.loads(sbom.read_text())["bomFormat"], "CycloneDX")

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
        args = dict(expected_head="sha256:27785d0be8b91fa5c59417ff46c8639afd4eb5923e1d8b894283e9c8d37e74c6",
                    snapshot="sha256:d4ee5cc99591b36423afe51bf9243f28d208c0dce949f36c33a888f17b67061e",
                    result=path / "result.json")
        report = json.loads(facet.replay(path / "attempt.json", **args))
        self.assertTrue(report["result_verified"])
        self.assertNotIn("result", report)
        for key, value in [("snapshot", "wrong"), ("expected_head", "wrong"), ("result", None)]:
            self.expect("invalid_evidence", facet.replay, path / "attempt.json", **(args | {key: value}))


if __name__ == "__main__":
    unittest.main()
