"""One synchronous Pydantic AI tool, one complete non-streamed write turn."""

import json

from pydantic_ai import RunContext, Tool
from pydantic_ai.messages import (
    ModelRequest,
    ModelResponse,
    ToolCallPart,
    UserPromptPart,
)


class UnsupportedTurn(ValueError):
    pass


def encode(value):
    return json.dumps(value, allow_nan=False, separators=(",", ":")).encode()


def single_write(ctx: RunContext):
    # This prototype has no history, mixed parts, parallel calls or follow-up writes.
    match ctx.messages:
        case [
            ModelRequest(parts=[UserPromptPart(content=str(prompt))]),
            ModelResponse(
                parts=[
                    ToolCallPart(tool_name="reserve", tool_call_id=call_id, args=args)
                ]
            ),
        ] if call_id == ctx.tool_call_id and call_id.strip():
            return prompt, call_id, args
    raise UnsupportedTurn("expected one correlated reserve call")


def guarded_tool(contract, schema, *, handler, options, run_id, snapshot):
    """The host owns all settings, including the verified snapshot and scope."""
    name = "Stock.reserve"
    contract.verify_tool_schema(
        name, encode(schema), output_schema=b'{"type":"string"}'
    )
    session = contract.bind_keyed_write(name, handler, **options)

    def invoke(ctx: RunContext, /, **decoded) -> str:
        # Never pass framework-coerced kwargs or a model-selected key to the service.
        prompt, call_id, args = single_write(ctx)
        raw = args.encode() if isinstance(args, str) else encode(args)
        capture = {
            "run_id": run_id,
            "turn": 1,
            "call_id": call_id,
            "provider_id": "offline-stock",
            "provider_version": "1",
            "provider_request": {"prompt": prompt, "tool": "reserve", "schema": schema},
            "provider_response": {"id": call_id, "name": "reserve", "arguments": args},
            "verified_snapshot": snapshot,
        }
        return json.loads(session.guarded_invoke(name, raw, recording=encode(capture)))

    return Tool.from_schema(
        invoke,
        name="reserve",
        description="Reserve one unit.",
        json_schema=schema,
        takes_ctx=True,
        sequential=True,
        max_retries=0,
    )
