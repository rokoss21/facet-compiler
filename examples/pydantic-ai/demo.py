"""Offline stock agent. All orders, service receipts and model turns are synthetic."""

import argparse
import hashlib
import json
import os
import tempfile
from pathlib import Path
from uuid import uuid4

os.environ["PYDANTIC_AI_NO_VERSION_CHECK"] = "1"
os.environ["PYDANTIC_AI_NO_BANNER"] = "1"

import facet_runtime as facet
from facet_pydantic_ai import guarded_write, single_write
from pydantic_ai import Agent, RunContext, Tool, models
from pydantic_ai.exceptions import UnexpectedModelBehavior
from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import FunctionModel

models.ALLOW_MODEL_REQUESTS = False
CONTRACT = Path(__file__).with_name("stock.facet")


def encode(value):
    return json.dumps(value, allow_nan=False, separators=(",", ":")).encode()


def digest(raw):
    return "sha256:" + hashlib.sha256(raw).hexdigest()


# One authenticated actor and order in a synthetic tenant, not provider-supplied IDs.
SCOPE = {"scope_hash": digest(b"tenant"), "budget": 10}
INTENT = digest(b"order-17")


class Warehouse:
    def __init__(self, fault=None):
        self.fault = fault
        self.entries = []
        self.orders = {}
        self.reply = None

    def reserve(self, sku, key):
        self.entries.append(key)
        if self.orders.setdefault(key, sku) != sku:
            raise ValueError("conflicting order")
        if self.fault == "lost":
            raise TimeoutError
        self.reply = 42 if self.fault == "invalid" else "reserved"
        return self.reply

    def confirm(self, key, attempt):
        return "succeeded" if key in self.orders else None


def tools(mode, service, permitted, ledger, run_id, decisions):
    def reserve(sku: str) -> str:
        """Reserve one unit."""
        return service.reserve(sku, INTENT)

    def native(ctx: RunContext, sku: str) -> str:
        single_write(ctx, "reserve")
        if not permitted:
            raise PermissionError
        result = reserve(sku)
        if not isinstance(result, str):
            raise TypeError("invalid result")
        return result

    if mode == "plain":
        return Tool(reserve)
    if mode == "native":
        return Tool(native, name="reserve", description="Reserve one unit.")
    if mode != "facet":
        raise ValueError(mode)

    snapshot = {"permitted": permitted}
    with tempfile.TemporaryDirectory() as folder:
        inputs = Path(folder) / "inputs.json"
        inputs.write_bytes(encode(snapshot))
        contract = facet.compile(CONTRACT, runtime_input=inputs, mode="exec")

    def record(raw):
        decisions.append(json.loads(raw))
        return True

    def dispatch(raw, key):
        return encode(service.reserve(json.loads(raw)["sku"], key))

    return guarded_write(
        contract,
        "Stock.reserve",
        schema=Tool(reserve).tool_def.parameters_json_schema,
        output_schema={"type": "string"},
        description="Reserve one unit.",
        handler=dispatch,
        options=dict(
            **SCOPE,
            actor_hash=digest(b"operator"),
            intent_hash=INTENT,
            ledger=ledger,
            charge=7,
            service="warehouse",
            record=record,
            confirm=service.confirm,
        ),
        run_id=run_id,
        snapshot=snapshot,
    )


def run(mode, service, ledger, calls, *, permitted, run_id, decisions, turns):
    def respond(messages, info):
        turns.append([tool.name for tool in info.function_tools])
        if len(messages) == 1:
            return ModelResponse(parts=calls)
        (part,) = messages[-1].parts
        if not isinstance(part, ToolReturnPart):
            raise UnexpectedModelBehavior("no tool result")
        return ModelResponse(parts=[TextPart(str(part.content))])

    tool = tools(mode, service, permitted, ledger, run_id, decisions)
    agent = Agent(FunctionModel(respond), tools=[tool], retries=0)
    return agent.run_sync("A1").output


def proposal(args):
    return ToolCallPart("reserve", args, tool_call_id="call-1")


CASES = {
    "allowed": (True, {"sku": "A1"}, None),
    "denied": (False, {"sku": "A1"}, None),
    "bad_args": (True, {"sku": 42}, None),
    "lost": (True, {"sku": "A1"}, "lost"),
    "bad_result": (True, {"sku": "A1"}, "invalid"),
}


def compare(export=None):
    if export:
        export.mkdir(mode=0o700)
    for case, (permitted, args, fault) in CASES.items():
        for mode in ("plain", "native", "facet"):
            service = Warehouse(fault)
            with tempfile.TemporaryDirectory() as folder:
                ledger = Path(folder) / "orders.db"
                if mode == "facet":
                    facet.create_ledger(ledger, **SCOPE)
                run_id = uuid4().hex
                try:
                    status = run(
                        mode,
                        service,
                        ledger,
                        [proposal(args)],
                        permitted=permitted,
                        run_id=run_id,
                        decisions=[],
                        turns=[],
                    )
                except facet.FacetError as error:
                    status = error.args[0]
                except (
                    PermissionError,
                    UnexpectedModelBehavior,
                    TimeoutError,
                    TypeError,
                ) as error:
                    status = type(error).__name__
                row = {
                    "case": case,
                    "mode": mode,
                    "status": status,
                    "entries": len(service.entries),
                    "writes": len(service.orders),
                }
                if mode == "facet":
                    raw = facet.attempt_evidence(
                        ledger, **SCOPE, run_id=run_id, turn=1, call_id="call-1"
                    )
                    receipt = json.loads(raw)
                    row["state"] = receipt["provenance"]["events"][-1]["state"]
                    if export:
                        (export / f"{case}.json").write_bytes(raw)
                        if row["state"] == "succeeded":
                            (export / f"{case}.result.json").write_bytes(
                                encode(service.reply)
                            )
                        row["head"] = receipt["provenance"]["hash_chain"]["head"]
                        row["snapshot"] = digest(encode({"permitted": permitted}))
            yield row


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--export", type=Path, help="new directory for synthetic receipts only"
    )
    for result in compare(parser.parse_args().export):
        print(json.dumps(result))
