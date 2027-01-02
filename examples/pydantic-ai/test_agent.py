"""Run with the installed review wheel and a separately built CLI."""

import json
import os
import subprocess
import tempfile
import unittest
from importlib.metadata import version
from pathlib import Path
from types import SimpleNamespace

import demo
import facet_runtime as facet
from demo import encode
from facet_pydantic_ai import UnsupportedTurn, guarded_write
from pydantic_ai import Agent, Tool
from pydantic_ai.exceptions import ToolRetriesExceeded, UnexpectedModelBehavior
from pydantic_ai.messages import (
    ModelRequest,
    ModelResponse,
    TextPart,
    ToolCallPart,
    UserPromptPart,
)
from pydantic_ai.models.function import FunctionModel


class StockAgent(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.ledger = self.directory / "store.db"
        facet.create_ledger(self.ledger, **demo.SCOPE)
        self.warehouse = demo.Warehouse()
        self.turns = []
        self.decisions = []

    def invoke(self, *parts, permitted=True, run_id="run"):
        return demo.run(
            "facet",
            self.warehouse,
            self.ledger,
            list(parts),
            permitted=permitted,
            run_id=run_id,
            decisions=self.decisions,
            turns=self.turns,
        )

    def test_schema_drift_stops_before_registration(self):
        contract = facet.compile(demo.CONTRACT, mode="exec")
        with self.assertRaisesRegex(facet.FacetError, "invalid_schema"):
            guarded_write(
                contract,
                "Stock.reserve",
                schema={"type": "object"},
                output_schema={"type": "string"},
                description="Reserve one unit.",
                handler=None,
                options={},
                run_id="unused",
                snapshot={},
            )

    def test_denial_stops_without_an_alternate_tool_or_second_turn(self):
        with self.assertRaisesRegex(facet.FacetError, "F454"):
            self.invoke(demo.proposal({"sku": "A1"}), permitted=False)
        self.assertEqual(self.turns, [["reserve"]])
        self.assertEqual(self.warehouse.entries, [])
        (decision,) = self.decisions
        self.assertEqual(
            (decision["name"], decision["decision"]), ("Stock.reserve", "denied")
        )

    def test_model_cannot_set_host_options_or_hide_duplicate_keys(self):
        for i, args in enumerate(
            (
                '{"sku":"A1","sku":"B2"}',
                {"sku": "A1", "permitted": True},
                {"sku": "A1", "retry_of": 1},
                {"sku": "A1", "ctx": {}},
            )
        ):
            with (
                self.subTest(i=i),
                self.assertRaisesRegex(facet.FacetError, "invalid_arguments"),
            ):
                self.invoke(demo.proposal(args), run_id=f"run-{i}")
        self.assertEqual(self.warehouse.entries, [])
        self.assertEqual(self.decisions, [])

    def test_entire_unsupported_turn_is_rejected_before_first_entry(self):
        for second, error in (
            (
                ToolCallPart("reserve", {"sku": 2}, tool_call_id="call-2"),
                UnsupportedTurn,
            ),
            (
                ToolCallPart("reserve", {"sku": "A1"}, tool_call_id="call-1"),
                UnexpectedModelBehavior,
            ),
            (ToolCallPart("other", {}, tool_call_id="call-2"), ToolRetriesExceeded),
            (TextPart("also text"), UnsupportedTurn),
        ):
            with self.subTest(part=second), self.assertRaises(error):
                self.invoke(demo.proposal({"sku": "A1"}), second)
        self.assertEqual(self.warehouse.entries, [])
        self.assertEqual(self.decisions, [])

    def test_registration_excludes_direct_service_and_qualified_aliases(self):
        for alias in ("Stock.reserve", "warehouse.reserve", "dispatch", "confirm"):
            with self.subTest(alias=alias), self.assertRaises(ToolRetriesExceeded):
                self.invoke(ToolCallPart(alias, {"sku": "A1"}, tool_call_id="alias"))
        self.assertEqual(self.turns, [["reserve"]] * 4)
        self.assertEqual(self.decisions, [])
        self.assertEqual(self.warehouse.entries, [])

    def test_incomplete_or_uncorrelated_turn_cannot_enter_service(self):
        tool = demo.tools(
            "facet", self.warehouse, True, self.ledger, "first", self.decisions
        )
        self.assertEqual(tool.max_retries, 0)
        self.assertTrue(tool.sequential)
        for state, reason, call_id in (
            ("complete", "length", "call-1"),
            ("complete", "content_filter", "call-1"),
            ("complete", "error", "call-1"),
            ("complete", "tool_call", "other"),
            ("interrupted", None, "call-1"),
            ("suspended", None, "call-1"),
            ("incomplete", None, "call-1"),
        ):
            ctx = SimpleNamespace(
                tool_name="reserve",
                tool_call_id=call_id,
                messages=[
                    ModelRequest(parts=[UserPromptPart("A1")]),
                    ModelResponse(
                        parts=[demo.proposal({"sku": "A1"})],
                        state=state,
                        finish_reason=reason,
                    ),
                ],
            )
            with (
                self.subTest(state=state, reason=reason, call_id=call_id),
                self.assertRaises(UnsupportedTurn),
            ):
                tool.function(ctx, sku="A1")
        self.assertEqual(self.warehouse.entries, [])
        self.assertEqual(self.decisions, [])

    def test_non_stock_interface_uses_compiled_result_and_only_one_session(self):
        source = self.directory / "queue.facet"
        source.write_text(
            demo.CONTRACT.read_text()
            .replace("Stock", "Queue")
            .replace("reserve", "enqueue")
            .replace("sku", "ticket")
            .replace("-> string", "-> int")
            .replace("default=false", "default=true")
        )
        contract = facet.compile(source, mode="exec")

        def enqueue(ticket: str) -> int:
            raise AssertionError("only the exported schema may be used")

        schema = Tool(enqueue).tool_def.parameters_json_schema
        entered = []

        def handle(raw, key):
            entered.append((json.loads(raw), key))
            return b"7"

        def confirm(key, attempt):
            if entered == [({"ticket": "T1"}, key)]:
                return "succeeded"

        args = {
            "schema": schema,
            "description": "Queue a ticket.",
            "handler": handle,
            "options": dict(
                **demo.SCOPE,
                ledger=self.ledger,
                actor_hash=demo.digest(b"agent"),
                service="queue",
                charge=1,
                intent_hash=demo.digest(b"ticket"),
                record=lambda event: True,
                confirm=confirm,
            ),
            "run_id": "queue",
            "snapshot": {},
        }
        with self.assertRaisesRegex(facet.FacetError, "invalid_schema"):
            guarded_write(
                contract, "Queue.enqueue", output_schema={"type": "string"}, **args
            )
        tool = guarded_write(
            contract, "Queue.enqueue", output_schema={"type": "integer"}, **args
        )
        schema.clear()

        def respond(messages, info):
            self.assertEqual([t.name for t in info.function_tools], ["enqueue"])
            if len(messages) == 1:
                return ModelResponse(
                    parts=[ToolCallPart("enqueue", {"ticket": "T1"}, tool_call_id="q")]
                )
            self.assertEqual(messages[-1].parts[0].content, 7)
            return ModelResponse(parts=[TextPart("queued")])

        agent = Agent(FunctionModel(respond), tools=[tool], retries=0)
        self.assertEqual(agent.run_sync("T1").output, "queued")
        with self.assertRaisesRegex(facet.FacetError, "consumed"):
            agent.run_sync("T1")
        self.assertEqual(len(entered), 1)

    def test_direct_sdk_parity_for_each_attempt(self):
        for case, (permitted, args, fault) in demo.CASES.items():
            with self.subTest(case=case):
                direct = self.attempt(case, permitted, args, fault, direct=True)
                adapted = self.attempt(case, permitted, args, fault, direct=False)
                self.assertEqual(direct, adapted)

    def attempt(self, case, permitted, args, fault, *, direct):
        ledger = self.directory / f"{case}-{direct}.db"
        facet.create_ledger(ledger, **demo.SCOPE)
        service, decisions = demo.Warehouse(fault), []
        identity = {"run_id": case, "turn": 1, "call_id": "call-1"}
        try:
            if direct:
                snapshot = {"permitted": permitted}
                inputs = self.directory / "inputs.json"
                inputs.write_bytes(encode(snapshot))
                contract = facet.compile(
                    demo.CONTRACT, runtime_input=inputs, mode="exec"
                )
                session = contract.bind_keyed_write(
                    "Stock.reserve",
                    lambda raw, key: encode(
                        service.reserve(json.loads(raw)["sku"], key)
                    ),
                    **demo.SCOPE,
                    actor_hash=demo.digest(b"operator"),
                    intent_hash=demo.INTENT,
                    ledger=ledger,
                    charge=7,
                    service="warehouse",
                    confirm=service.confirm,
                    record=lambda event: decisions.append(json.loads(event)) is None,
                )
                schema = {
                    "type": "object",
                    "properties": {"sku": {"type": "string"}},
                    "required": ["sku"],
                    "additionalProperties": False,
                }
                recording = encode(
                    {
                        **identity,
                        "provider_id": "pydantic-ai",
                        "provider_version": version("pydantic-ai-slim"),
                        "provider_request": {
                            "prompt": "A1",
                            "tool": "reserve",
                            "schema": schema,
                        },
                        "provider_response": {
                            "id": "call-1",
                            "name": "reserve",
                            "arguments": args,
                        },
                        "verified_snapshot": snapshot,
                    }
                )
                status = json.loads(
                    session.guarded_invoke(
                        "Stock.reserve", encode(args), recording=recording
                    )
                )
            else:
                status = demo.run(
                    "facet",
                    service,
                    ledger,
                    [demo.proposal(args)],
                    permitted=permitted,
                    run_id=case,
                    decisions=decisions,
                    turns=[],
                )
        except facet.FacetError as error:
            status = error.args[0]
        receipt = facet.attempt_evidence(ledger, **demo.SCOPE, **identity)
        key = json.loads(receipt)["metadata"]["operation_id"]
        history = facet.ledger_attempts(ledger, **demo.SCOPE, operation_id=key)
        return status, decisions, service.entries, service.orders, history, receipt

    def test_invalid_result_never_reaches_a_model_continuation(self):
        self.warehouse.fault = "invalid"
        with self.assertRaisesRegex(facet.FacetError, "outcome_unknown"):
            self.invoke(demo.proposal({"sku": "A1"}))
        self.assertEqual(self.warehouse.reply, 42)
        self.assertEqual(self.turns, [["reserve"]])
        self.assertEqual(len(self.warehouse.orders), 1)
        self.assertEqual(self.decisions[0]["decision"], "allowed")

    def test_unknown_holds_claim_across_new_agent_and_model_call_id(self):
        self.warehouse.fault = "lost"
        with self.assertRaisesRegex(facet.FacetError, "outcome_unknown"):
            self.invoke(demo.proposal({"sku": "A1"}))
        self.warehouse.fault = None
        with self.assertRaisesRegex(facet.FacetError, "duplicate_operation"):
            self.invoke(
                ToolCallPart("reserve", {"sku": "A1"}, tool_call_id="new"),
                run_id="again",
            )
        self.assertEqual(self.turns, [["reserve"], ["reserve"]])
        (key,) = self.warehouse.entries
        self.assertEqual(self.warehouse.orders, {key: "A1"})
        history = json.loads(
            facet.ledger_attempts(self.ledger, operation_id=key, **demo.SCOPE)
        )
        self.assertEqual(history[0]["states"][-1], "unknown")
        self.assertEqual(history[0]["charge"], 7)

    def test_compare_three_dispatch_paths_and_replay_without_agent(self):
        folder = self.directory / "export"
        rows = list(demo.compare(folder))
        self.assertEqual(len(rows), 15)
        expected = {
            "allowed": ("reserved", "reserved", "reserved", "succeeded", "allowed"),
            "denied": ("reserved", "PermissionError", "F454", "denied", "denied"),
            "bad_args": (
                "ToolRetriesExceeded",
                "ToolRetriesExceeded",
                "invalid_arguments",
                "rejected",
                None,
            ),
            "lost": (
                "TimeoutError",
                "TimeoutError",
                "outcome_unknown",
                "unknown",
                "allowed",
            ),
            "bad_result": ("42", "TypeError", "outcome_unknown", "unknown", "allowed"),
        }
        cli = Path(
            os.environ.get(
                "FCT_BIN",
                Path(__file__).resolve().parents[2] / "target/release/facet-fct",
            )
        ).resolve()
        for row in rows:
            mode, case = row["mode"], row["case"]
            enters = int(case != "bad_args" and (case != "denied" or mode == "plain"))
            self.assertEqual((row["entries"], row["writes"]), (enters, enters))
            statuses = expected[case]
            self.assertEqual(
                row["status"], statuses[("plain", "native", "facet").index(mode)]
            )
            if mode != "facet":
                continue
            with self.subTest(case=case):
                # compare() has closed and removed every per-case SQLite store.
                cmd = [
                    cli,
                    "replay",
                    "--artifact",
                    f"{case}.json",
                    "--expected-head",
                    row["head"],
                    "--expected-snapshot",
                    row["snapshot"],
                ]
                if case == "allowed":
                    cmd += ["--result", "allowed.result.json"]
                report = json.loads(subprocess.check_output(cmd, cwd=folder, env={}))
                self.assertEqual(
                    (report["recorded_state"], report["decision"]), statuses[3:]
                )
                self.assertEqual(
                    report.get("result_verified", False), case == "allowed"
                )
                self.assertFalse(report["execution_attested"])
                self.assertNotIn("result", report)

    def test_result_and_snapshot_do_not_come_from_the_receipt(self):
        self.assertEqual(self.invoke(demo.proposal({"sku": "A1"})), "reserved")
        self.assertEqual(self.turns, [["reserve"], ["reserve"]])
        raw = facet.attempt_evidence(
            self.ledger, **demo.SCOPE, run_id="run", turn=1, call_id="call-1"
        )
        head = json.loads(raw)["provenance"]["hash_chain"]["head"]
        receipt = self.directory / "attempt.json"
        receipt.write_bytes(raw)
        result = self.directory / "reply.json"
        result.write_bytes(encode("reserved"))
        snapshot = demo.digest(encode({"permitted": True}))
        for opts in (
            {"snapshot": snapshot},
            {"snapshot": demo.digest(b"{}"), "result": result},
        ):
            with self.assertRaisesRegex(facet.FacetError, "invalid_evidence"):
                facet.replay(receipt, expected_head=head, **opts)
        modified = json.loads(raw)
        modified["metadata"]["run_id"] = "elsewhere"
        receipt.write_bytes(encode(modified))
        with self.assertRaisesRegex(facet.FacetError, "invalid_evidence"):
            facet.replay(receipt, expected_head=head, snapshot=snapshot, result=result)
        self.assertEqual(len(self.warehouse.entries), 1)

    def test_receipt_identity_cannot_be_overwritten(self):
        with self.assertRaisesRegex(facet.FacetError, "invalid_arguments"):
            self.invoke(demo.proposal({"sku": 1}))

        def export():
            return facet.attempt_evidence(
                self.ledger, **demo.SCOPE, run_id="run", turn=1, call_id="call-1"
            )

        rejected = export()
        with self.assertRaisesRegex(facet.FacetError, "ledger_unavailable"):
            self.invoke(demo.proposal({"sku": "A1"}))
        self.assertEqual(export(), rejected)
        self.assertEqual(self.warehouse.entries, [])


if __name__ == "__main__":
    unittest.main()
