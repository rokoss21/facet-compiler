"""Two offline calls with trusted test data, no model and no remote I/O."""
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory

import facet_runtime as facet

source = Path(__file__).resolve().parents[2] / "examples/agent/stock-read.facet"
name = "Stock.lookup"


def digest(label):
    return "sha256:" + hashlib.sha256(label.encode()).hexdigest()


def lookup(raw):
    calls.append(json.loads(raw))
    return b'"available"'


def record(raw):
    events.append(json.loads(raw))
    return True


with TemporaryDirectory() as tmp:
    inputs = Path(tmp) / "input.json"
    for permitted in (False, True):
        calls, events = [], []
        inputs.write_text(json.dumps({"permitted": permitted}))
        contract = facet.compile(source, runtime_input=inputs, mode="exec")
        session = contract.bind_read(
            name, lookup, record=record, scope_hash=digest("demo"),
            actor_hash=digest("operator"), intent_hash=digest(f"lookup-{permitted}"),
        )
        try:
            result = json.loads(session.guarded_invoke(name, b'{"sku":"A1"}'))
        except facet.FacetError as exc:
            if exc.args != ("F454",):
                raise
            result = exc.args[0]
        evidence = json.loads(session.execution_bytes())
        assert events == evidence["provenance"]["events"][-1:]
        assert result == ("available" if permitted else "F454")
        assert calls == ([{"sku": "A1"}] if permitted else [])
        print(events[0]["decision"], result, "entries:", len(calls))
