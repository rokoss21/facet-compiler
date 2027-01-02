"""Bind a single synchronous Pydantic AI write tool to the native FACET guard."""

import json
from collections.abc import Callable
from importlib.metadata import version
from typing import Any

from facet_runtime import Contract
from pydantic_ai import RunContext, Tool
from pydantic_ai.messages import (
    ModelRequest,
    ModelResponse,
    ToolCallPart,
    UserPromptPart,
)

__all__ = ["UnsupportedTurn", "guarded_write", "single_write"]


class UnsupportedTurn(ValueError):
    """The proposed turn cannot be dispatched by the single-write adapter."""


def _encode(value: Any) -> bytes:
    return json.dumps(value, allow_nan=False, separators=(",", ":")).encode()


def single_write(ctx: RunContext, tool_name: str) -> tuple[str, str, str | dict]:
    """Accept only a complete, correlated first turn; never split a batch."""
    match ctx.messages:
        case [
            ModelRequest(state="complete", parts=[UserPromptPart(content=str(prompt))]),
            ModelResponse(
                state="complete",
                finish_reason=None | "tool_call" | "stop",
                parts=[
                    ToolCallPart(tool_name=name, tool_call_id=str(call_id), args=args)
                ],
            ),
        ] if (
            name == tool_name == ctx.tool_name
            and call_id == ctx.tool_call_id
            and call_id.strip()
            and isinstance(args, (str, dict))
        ):
            return prompt, call_id, args
    raise UnsupportedTurn("expected one complete, correlated tool call")


def guarded_write(
    contract: Contract,
    name: str,
    *,
    schema: dict,
    output_schema: dict,
    handler: Callable[[bytes, str], bytes],
    options: dict,
    run_id: str,
    snapshot: Any,
    description: str,
) -> Tool:
    """Register only this tool. Scope, ledger, callbacks and snapshot are host inputs."""
    tool_name = name.rsplit(".", 1)[-1]
    schema_bytes = _encode(schema)
    contract.verify_tool_schema(
        name, schema_bytes, output_schema=_encode(output_schema)
    )
    # Keep the checked profile separate from mutable framework and caller objects.
    profile = json.loads(schema_bytes)
    verified = json.loads(_encode(snapshot))
    framework_version = version("pydantic-ai-slim")
    session = contract.bind_keyed_write(name, handler, **options)

    def invoke(ctx: RunContext, /, **decoded) -> Any:
        # Use the original proposal, not potentially coerced or deduplicated kwargs.
        prompt, call_id, args = single_write(ctx, tool_name)
        raw = args.encode() if isinstance(args, str) else _encode(args)
        capture = {
            "run_id": run_id,
            "turn": 1,
            "call_id": call_id,
            "provider_id": "pydantic-ai",
            "provider_version": framework_version,
            "provider_request": {
                "prompt": prompt,
                "tool": tool_name,
                "schema": profile,
            },
            "provider_response": {"id": call_id, "name": tool_name, "arguments": args},
            "verified_snapshot": verified,
        }
        return json.loads(session.guarded_invoke(name, raw, recording=_encode(capture)))

    tool = Tool.from_schema(
        invoke,
        name=tool_name,
        description=description,
        json_schema=json.loads(schema_bytes),
        takes_ctx=True,
        sequential=True,
    )
    # 2.84 exposes this field but does not accept it in from_schema().
    tool.max_retries = 0
    return tool
