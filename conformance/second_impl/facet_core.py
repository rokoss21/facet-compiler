#!/usr/bin/env python3
"""A second FACET implementation: Core profile (§2.1.1), written from the text.

A standard with one implementation is a design. This exists to answer a
question the reference compiler cannot answer about itself: reading only the
specification, does a second implementer arrive at the same bytes?

Scope is Core (§2.1.1): phases 1, 2 and 5 — resolution, type checking, render.
No R-DAG, no Token Box Model, no interfaces, no tests, no runtime guard. `@vars`
values are literals only; anything Core disallows is `F801`, not `F003`.

Deliberately written against the specification, not against the Rust source.
Every place where the specification did not settle a question is recorded in
DIVERGENCES.md rather than resolved by reading the reference.
"""

from __future__ import annotations

import hashlib
import json
import math
import re
import sys
import unicodedata
from dataclasses import dataclass, field
from decimal import Decimal
from pathlib import Path
from typing import Any

FACET_VERSION = "2.1.3"
ALPHA1_VERSION = "2.2.0-alpha.1"
ALPHA2_VERSION = "2.2.0-alpha.2"
ALPHA3_VERSION = "2.2.0-alpha.3"
ALPHA4_VERSION = "2.2.0-alpha.4"
ALPHA5_VERSION = "2.2.0-alpha.5"
ALPHA6_VERSION = "2.2.0-alpha.6"
ALPHA7_VERSION = "2.2.0-alpha.7"
ALPHA8_VERSION = "2.2.0-alpha.8"
ALPHA9_VERSION = "2.2.0-alpha.9"
ALPHA10_VERSION = "2.2.0-alpha.10"
ALPHA11_VERSION = "2.2.0-alpha.11"
PREVIEW_VERSION = "2.2.0-alpha.12"

IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
FACET_OR_LENS = rf"(?:x\.{IDENTIFIER.pattern}\.)?{IDENTIFIER.pattern}"
LENS_CALL = re.compile(rf"\|> *{FACET_OR_LENS}\(")
NAMED_ARG = re.compile(rf"({IDENTIFIER.pattern}) *=")

# Core checks references against the CLI catalog, but cannot run a lens.
STANDARD_LENSES = {
    "trim", "lowercase", "uppercase", "split", "replace", "indent", "json",
    "keys", "values", "map", "sort_by", "default", "ensure_list",
}
HOST_LENSES = {"filter", "join", "llm_call", "embedding", "rag_search"}

# §12: facets Core must support, plus the message facets.
CORE_FACETS = {
    "meta",
    "import",
    "context",
    "system",
    "user",
    "assistant",
    "vars",
    "var_types",
    "policy",
}
MESSAGE_FACETS = ("system", "user", "assistant")
# §7.3 cardinality.
SINGLETON_FACETS = {"meta", "context", "vars", "var_types", "policy"}


class FacetError(Exception):
    def __init__(self, code: str, message: str):
        super().__init__(f"{code}: {message}")
        self.code = code


# ---------------------------------------------------------------------------
# §3 File normalization
# ---------------------------------------------------------------------------


def normalize(source: str) -> str:
    if "\t" in source:
        raise FacetError("F002", "tabs are not permitted")
    source = source.replace("\r\n", "\n").replace("\r", "\n")
    return unicodedata.normalize("NFC", source)


# ---------------------------------------------------------------------------
# §4-§5 Lexing and concrete syntax
# ---------------------------------------------------------------------------


def parse_scalar(text: str) -> Any:
    """§4.3 scalars: true/false/null, integers, floats."""
    if text == "true":
        return True
    if text == "false":
        return False
    if text == "null":
        return None
    if re.fullmatch(r"-?[0-9]+", text):
        # Keep finite integer identities exact until the wire boundary.
        if not math.isfinite(float(text)):
            raise FacetError("F003", "integer outside finite binary64 range")
        magnitude = int(text.lstrip("-0") or "0")
        return -magnitude if text.startswith("-") else magnitude
    if re.fullmatch(r"-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?", text):
        value = float(text)
        if math.isfinite(value):
            return value
    raise FacetError("F003", f"invalid scalar: {text!r}")


def parse_string(text: str, index: int) -> tuple[str, int]:
    """§4.2 double-quoted strings with escapes."""
    if text[index] != '"':
        raise FacetError("F003", "expected a string")
    out: list[str] = []
    index += 1
    while index < len(text):
        char = text[index]
        if char == "\\":
            index += 1
            if index >= len(text):
                break
            escape = text[index]
            mapping = {'"': '"', "\\": "\\", "n": "\n", "t": "\t", "r": "\r"}
            if escape in mapping:
                out.append(mapping[escape])
                index += 1
                continue
            if escape == "u":
                digits = text[index + 1 : index + 5]
                if not re.fullmatch(r"[0-9a-fA-F]{4}", digits) or 0xD800 <= int(digits, 16) <= 0xDFFF:
                    raise FacetError("F003", "invalid Unicode escape")
                out.append(chr(int(digits, 16)))
                index += 5
                continue
            raise FacetError("F003", f"invalid escape: \\{escape}")
        if char == '"':
            return "".join(out), index + 1
        out.append(char)
        index += 1
    raise FacetError("F003", "unclosed string")


@dataclass
class VarRef:
    """A `$name.path` reference (§5.4)."""

    path: str


@dataclass
class Pipeline:
    """A lens pipeline (§5.5). Core rejects these in `@vars` with F801."""

    source: str


def parse_value(text: str) -> Any:
    """Parse one right-hand-side value."""
    value, index = parse_value_at(text, 0)
    rest = text[index:].strip()
    if rest:
        raise FacetError("F003", f"trailing characters in value: {rest!r}")
    return value


def parse_value_at(text: str, index: int) -> tuple[Any, int]:
    start = index
    value, index = parse_atom(text, index)
    while True:
        while index < len(text) and text[index] == " ":
            index += 1
        if not text.startswith("|>", index):
            return value, index
        call = LENS_CALL.match(text, index)
        if not call:
            raise FacetError("F003", "expected lens call")
        _, index = parse_arguments(text, call.end(), attributes=False)
        value = Pipeline(text[start:index].strip())


def parse_atom(text: str, index: int) -> tuple[Any, int]:
    while index < len(text) and text[index] == " ":
        index += 1
    if index >= len(text):
        raise FacetError("F003", "expected a value")

    char = text[index]
    if char == '"':
        return parse_string(text, index)
    if char == "[":
        return parse_inline_list(text, index)
    if char == "{":
        return parse_inline_map(text, index)
    if char == "$":
        match = re.match(r"\$([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*)", text[index:])
        if not match:
            raise FacetError("F003", "malformed variable reference")
        if re.match(r"\.[0-9]", text[index + match.end():]):
            raise FacetError("F452", "numeric variable indexing")
        return VarRef(match.group(1)), index + match.end()
    if text.startswith("@input(", index):
        _, end = parse_arguments(text, index + len("@input("), attributes=True)
        return Pipeline(text[index:end]), end

    end = index
    while end < len(text) and text[end] not in ",]})\n" and not text.startswith(" |>", end):
        end += 1
    return parse_scalar(text[index:end].strip()), end


def inline_gap(text: str, index: int, closer: str) -> int:
    """After a value accept a delimiter, a comma, or a physical break."""
    start = index
    while index < len(text) and text[index] in " \n":
        index += 1
    if index >= len(text):
        raise FacetError("F003", "unclosed collection")
    if text[index] == closer:
        return index
    if text[index] == ",":
        index += 1
        while index < len(text) and text[index] in " \n":
            index += 1
        if index >= len(text) or text[index] in ",]}":
            raise FacetError("F003", "missing item after comma")
        return index
    if "\n" not in text[start:index]:
        raise FacetError("F003", "expected comma or newline")
    return index


def parse_inline_list(text: str, index: int) -> tuple[list[Any], int]:
    index += 1  # consume [
    items: list[Any] = []
    while True:
        while index < len(text) and text[index] in " \n":
            index += 1
        if index < len(text) and text[index] == "]":
            return items, index + 1
        value, index = parse_value_at(text, index)
        items.append(value)
        index = inline_gap(text, index, "]")


def parse_inline_map(text: str, index: int) -> tuple[dict[str, Any], int]:
    index += 1  # consume {
    out: dict[str, Any] = {}
    quoted = False
    while True:
        while index < len(text) and text[index] in " \n":
            index += 1
        if index >= len(text):
            raise FacetError("F003", "unclosed inline map")
        if text[index] == "}":
            if quoted:
                raise FacetError("F452", "string keys require @meta")
            return out, index + 1
        if text[index] == '"':
            quoted = True
            key, index = parse_string(text, index)
        else:
            match = IDENTIFIER.match(text, index)
            if not match:
                raise FacetError("F003", "invalid map key")
            key, index = match.group(0), match.end()
        while index < len(text) and text[index] == " ":
            index += 1
        if index >= len(text) or text[index] != ":":
            raise FacetError("F003", "expected ':' in inline map")
        index += 1
        value, index = parse_value_at(text, index)
        out[key] = value
        index = inline_gap(text, index, "}")


@dataclass
class Block:
    name: str
    attributes: dict[str, Any] = field(default_factory=dict)
    body: Any = field(default_factory=dict)


def parse_arguments(text: str, index: int, *, attributes: bool) -> tuple[dict[str, Any], int]:
    """Parse through the closing parenthesis, without executing lens calls."""
    out = {}
    while index < len(text) and text[index] == " ":
        index += 1
    if text.startswith(")", index):
        return out, index + 1
    while True:
        named = NAMED_ARG.match(text, index)
        if attributes and not named:
            raise FacetError("F003", "expected a named attribute")
        value, index = parse_value_at(text, named.end() if named else index)
        if attributes and isinstance(value, (list, dict, Pipeline)):
            raise FacetError("F003", "expected attribute atom")
        if attributes and isinstance(value, str) and ("{{" in value or "}}" in value):
            raise FacetError("F402", "attribute interpolation is forbidden")
        if named:
            out[named.group(1)] = value
        if text.startswith(")", index):
            return out, index + 1
        if not text.startswith(",", index):
            raise FacetError("F003", "expected ',' or ')'")
        index += 1
        while index < len(text) and text[index] == " ":
            index += 1


def parse_attributes(text: str) -> dict[str, Any]:
    """§5.1.1 `@facet(k=v, ...)` with atom values only."""
    if "{{" in text or "}}" in text:
        raise FacetError("F402", "attribute interpolation is forbidden")
    attrs, end = parse_arguments(text + ")", 0, attributes=True)
    if end != len(text) + 1:
        raise FacetError("F003", "unexpected text after attributes")
    return attrs


def strip_comment_lines(source: str) -> list[tuple[int, str]]:
    """Return (indent, content) for lines that carry content.

    §Appendix B: a comment is a whole line beginning with `#`, and its body may
    be empty.

    Retain physical separators inside collections, not comment contents.
    """
    lines: list[tuple[int, str]] = []
    pending: tuple[int, list[str]] | None = None

    for raw in source.split("\n"):
        stripped = raw.strip()
        if pending is None:
            if not stripped or stripped.startswith("#"):
                continue
            indent = len(raw) - len(raw.lstrip(" "))
            if indent % 2 != 0:
                raise FacetError("F001", f"indentation must be a multiple of 2: {raw!r}")
            if unbalanced(stripped):
                pending = (indent, [stripped])
                continue
            lines.append((indent, stripped))
            continue

        if not stripped or stripped.startswith("#"):
            continue
        if (len(raw) - len(raw.lstrip(" "))) % 2:
            raise FacetError("F001", "odd continuation indentation")
        pending[1].append(stripped)
        joined = "\n".join(pending[1])
        if not unbalanced(joined):
            lines.append((pending[0], joined))
            pending = None

    if pending is not None:
        raise FacetError("F003", "unclosed inline literal")
    return lines


def unbalanced(text: str) -> bool:
    """True while a line has more opening brackets than closing ones."""
    depth = 0
    in_string = False
    escaped = False
    for char in text:
        if in_string:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
            continue
        if char == '"':
            in_string = True
        elif char in "[{":
            depth += 1
        elif char in "]}":
            depth -= 1
    return depth > 0


def parse_body(
    lines: list[tuple[int, str]], start: int, indent: int, *, meta: bool = False
) -> tuple[Any, int]:
    """Parse a block body at `indent`: a map, or a list of `- ` items (§5.2)."""
    mapping: dict[str, Any] = {}
    items: list[Any] = []
    index = start

    while index < len(lines):
        line_indent, content = lines[index]
        if line_indent < indent:
            break
        if line_indent > indent:
            raise FacetError("F001", f"unexpected indentation: {content!r}")

        if content.startswith("- "):
            item_text = content[2:].strip()
            if item_text.startswith('"'):
                _, end = parse_string(item_text, 0)
                if item_text[end:].lstrip().startswith(":"):
                    raise FacetError("F452", "string keys require @meta")
            if ":" in item_text and not item_text.startswith(('"', "[", "{")):
                key, _, rest = item_text.partition(":")
                entry: dict[str, Any] = {}
                if IDENTIFIER.fullmatch(key.strip()):
                    entry[key.strip()] = parse_value(rest.strip())
                    index += 1
                    nested, index = parse_body(lines, index, indent + 2)
                    if isinstance(nested, dict):
                        entry.update(nested)
                    items.append(entry)
                    continue
            items.append(parse_value(item_text))
            index += 1
            continue

        if content.startswith('"'):
            key, offset = parse_string(content, 0)
            if not meta:
                raise FacetError("F452", "string keys require @meta")
            rest = content[offset:]
            if not rest.startswith(":"):
                raise FacetError("F003", "expected ':' after key")
            rest = rest[1:].strip()
        else:
            key, separator, rest = content.partition(":")
            key, rest = key.strip(), rest.strip()
            if not separator or not IDENTIFIER.fullmatch(key):
                raise FacetError("F003", f"invalid line: {content!r}")

        if meta and key == "facet_version" and key in mapping:
            raise FacetError("F452", "duplicate edition selector")
        index += 1
        if rest == "":
            nested, index = parse_body(lines, index, indent + 2)
            mapping[key] = nested
        else:
            mapping[key] = parse_value(rest)

    if items and mapping:
        raise FacetError("F003", "a body is either a map or a list, not both")
    return (items if items else mapping), index


def parse_document(source: str, base_dir: Path) -> tuple[list[Block], str]:
    """Phase 1: normalize, expand imports, parse (§3, §5, §7)."""
    resolved_source = expand_imports(source, base_dir, set())
    lines = strip_comment_lines(resolved_source)

    blocks: list[Block] = []
    selected = False
    index = 0
    while index < len(lines):
        indent, content = lines[index]
        if indent != 0 or not content.startswith("@"):
            raise FacetError("F003", f"expected a facet at top level: {content!r}")

        # §2.1.1: Core parses the full concrete syntax and only then enforces the
        # profile, so a construct Core lacks is F801 rather than a syntax error.
        # `@interface` and `@test` carry their own body subgrammars (§5.1), which
        # Core never interprets — it only has to get past them.
        subgrammar = re.match(r'@(interface|test)\b', content)
        if subgrammar:
            index += 1
            index = skip_opaque_body(lines, index, 2)
            blocks.append(Block(name=subgrammar.group(1), attributes={}, body={}))
            continue

        match = re.fullmatch(rf"@({FACET_OR_LENS})(\((.*)\))?", content)
        if not match:
            raise FacetError("F003", f"malformed facet header: {content!r}")
        name = match.group(1)
        if name not in CORE_FACETS:
            raise FacetError("F452", "unknown facet cardinality")
        attributes = parse_attributes(match.group(3) or "")
        index += 1
        body, index = parse_body(lines, index, 2, meta=name == "meta")
        if name == "meta" and isinstance(body, dict) and "facet_version" in body:
            if selected or body["facet_version"] not in (FACET_VERSION, ALPHA1_VERSION, ALPHA2_VERSION, ALPHA3_VERSION, ALPHA4_VERSION, ALPHA5_VERSION, ALPHA6_VERSION, ALPHA7_VERSION, ALPHA8_VERSION, ALPHA9_VERSION, ALPHA10_VERSION, ALPHA11_VERSION, PREVIEW_VERSION):
                raise FacetError("F452", "duplicate or unsupported edition selector")
            selected = True
        blocks.append(Block(name=name, attributes=attributes, body=body))

    return blocks, resolved_source


def skip_opaque_body(lines: list[tuple[int, str]], start: int, indent: int) -> int:
    """Consume a body whose internal grammar this profile does not interpret."""
    index = start
    while index < len(lines) and lines[index][0] >= indent:
        index += 1
    return index


def expand_imports(source: str, base_dir: Path, seen: set[Path]) -> str:
    """§7.1-§7.2: expand in place, in source order, inside the sandbox."""
    source = normalize(source)
    if seen:
        # After expansion a module's selector could be mistaken for the entry's.
        lines = strip_comment_lines(source)
        for i, (indent, header) in enumerate(lines):
            if indent == 0 and re.fullmatch(r"@meta(?:\(.*\))?", header):
                body, _ = parse_body(lines, i + 1, 2, meta=True)
                if isinstance(body, dict) and "facet_version" in body:
                    raise FacetError("F452", "imported modules inherit the entry edition")
    out: list[str] = []
    # Only LF is structural; a Unicode separator can be part of a string.
    lines = source.split("\n")
    for index, line in enumerate(lines):
        if line.startswith("@import"):
            operand = line[len("@import"):].strip()
            if not operand:
                raise FacetError("F003", "missing @import path")
            target, end = parse_string(operand, 0)
            if end != len(operand):
                raise FacetError("F003", "malformed @import")
            if target.startswith("/") or ".." in target or "://" in target:
                raise FacetError("F601", f"import outside the sandbox: {target}")
            path = (base_dir / target).resolve()
            if path in seen:
                raise FacetError("F602", f"import cycle: {target}")
            if not path.is_file():
                raise FacetError("F601", f"import not found: {target}")
            nested = path.read_text(encoding="utf-8")
            expanded = expand_imports(nested, path.parent, seen | {path})
            # §7.2 also applies when the directive itself is at EOF without LF.
            out.append(expanded.rstrip("\n") + "\n")
            continue
        out.append(line)
        if index + 1 < len(lines):
            out.append("\n")
    return "".join(out)


# ---------------------------------------------------------------------------
# §2.1.1 Core profile enforcement
# ---------------------------------------------------------------------------


def enforce_core_profile(blocks: list[Block]) -> None:
    keys = {b.name: b.attributes["key"] for b in blocks
            if b.name in SINGLETON_FACETS and isinstance(b.attributes.get("key"), str)}
    for block in blocks:
        if block.name in keys and isinstance(block.body, dict):
            for name, rows in block.body.items():
                if block.name == "policy" and name in ("allow", "deny"):
                    continue
                if isinstance(rows, list) and any(not isinstance(row, dict) or keys[block.name] not in row
                                                  for row in rows):
                    raise FacetError("F452", "missing keyed list field")
        if block.name not in CORE_FACETS:
            raise FacetError("F801", f"@{block.name} is not available in the Core profile")
        if block.name == "vars":
            for key, value in (block.body or {}).items():
                if contains_non_literal(value):
                    raise FacetError(
                        "F801",
                        f"@vars value for '{key}' must be a literal in the Core profile",
                    )


def contains_non_literal(value: Any) -> bool:
    if isinstance(value, (VarRef, Pipeline)):
        return True
    if isinstance(value, dict):
        return any(contains_non_literal(v) for v in value.values())
    if isinstance(value, list):
        return any(contains_non_literal(v) for v in value)
    return False


# ---------------------------------------------------------------------------
# §18 Canonical JSON
# ---------------------------------------------------------------------------


def sha256_prefixed(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def jcs_number(number: float) -> str:
    """Use shortest round-trip digits with the ECMAScript notation thresholds."""
    if not math.isfinite(number):
        raise ValueError("non-finite JCS number")
    if number == 0:
        return "0"
    digits = repr(number)
    if 1e-6 <= abs(number) < 1e21:
        return format(Decimal(digits), "f").removesuffix(".0")
    mantissa, exponent = digits.split("e")
    return f"{mantissa}e{int(exponent):+d}"


def jcs(value: Any) -> str:
    """RFC 8785 §3.2: sort raw UTF-16 units recursively, never array elements."""
    if isinstance(value, dict):
        keys = sorted(value, key=lambda key: key.encode("utf-16-be"))
        return "{" + ",".join(jcs(key) + ":" + jcs(value[key]) for key in keys) + "}"
    if isinstance(value, list):
        return "[" + ",".join(jcs(item) for item in value) + "]"
    if type(value) in (int, float):
        return jcs_number(float(value))
    if isinstance(value, str):
        value.encode("utf-8")  # Reject lone surrogates even before a caller hashes the text.
    return json.dumps(value, allow_nan=False, ensure_ascii=False)


def merge_policy_rules(previous: list, incoming: list) -> list:
    """§16.2.3: only string IDs participate, separately within each rule list."""
    result = list(previous)
    positions = {rule["id"]: i for i, rule in enumerate(result)
                 if isinstance(rule, dict) and isinstance(rule.get("id"), str)}
    for rule in incoming:
        if not isinstance(rule, dict) or "id" not in rule:
            result.append(rule)
            continue
        key = rule["id"]
        if not isinstance(key, str):
            raise FacetError("F452", "invalid policy rule id")
        if key in positions:
            i = positions[key]
            result[i] = deep_merge(result[i], rule)
        else:
            positions[key] = len(result)
            result.append(rule)
    return result


def merged_singleton(blocks: list[Block], name: str) -> dict[str, Any] | None:
    """§7.4.1 deep merge, first-insertion order preserved."""
    merged: dict[str, Any] | None = None
    field = None
    for block in blocks:
        if block.name != name:
            continue
        field = block.attributes.get("key", field)
        if not isinstance(block.body, dict):
            raise FacetError("F452", f"expected @{name} map")
        body = block.body or {}
        if name == "policy" and merged:
            body = dict(body)
            for key in ("allow", "deny"):
                if isinstance(merged.get(key), list) and isinstance(body.get(key), list):
                    body[key] = merge_policy_rules(merged[key], body[key])
        if merged and isinstance(field, str):
            body = dict(body)
            for key, rows in body.items():
                if name == "policy" and key in ("allow", "deny"):
                    continue
                if isinstance(rows, list) and isinstance(merged.get(key), list):
                    ordered = {}
                    for row in [*merged[key], *rows]:
                        # Merge identities are source values, not binary64 wire numbers.
                        identity = row[field] if isinstance(row[field], str) else json.dumps(
                            row[field], sort_keys=True, separators=(",", ":"), ensure_ascii=False
                        )
                        ordered[identity] = deep_merge(ordered.get(identity, {}), row)
                    body[key] = list(ordered.values())
        merged = deep_merge(merged or {}, body)
    return merged


def deep_merge(base: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    base = dict(base)
    for key, value in overlay.items():
        if key in base and isinstance(base[key], dict) and isinstance(value, dict):
            base[key] = deep_merge(base[key], value)
        else:
            base[key] = value
    return base


def strip_refs(value: Any) -> Any:
    if isinstance(value, VarRef):
        return f"${value.path}"
    if isinstance(value, Pipeline):
        return value.source
    if isinstance(value, dict):
        return {k: strip_refs(v) for k, v in value.items()}
    if isinstance(value, list):
        return [strip_refs(v) for v in value]
    return value


def lookup_literal(value: Any, variables: dict[str, Any]) -> Any:
    if isinstance(value, Pipeline):
        raise FacetError("F801", "Core cannot execute pipelines")
    if not isinstance(value, VarRef):
        return value
    name, *path = value.path.split(".")
    if name not in variables:
        raise FacetError("F401", "unknown literal")
    result = variables[name]
    for key in path:
        if key.isdigit():
            raise FacetError("F452", "numeric indexing")
        if not isinstance(result, dict) or key not in result:
            raise FacetError("F405", "invalid literal path")
        result = result[key]
    return result


def policy_condition(cond: Any, variables: dict[str, Any], reachable: bool = True) -> bool:
    if isinstance(cond, VarRef):
        if not reachable:
            return False
        cond = lookup_literal(cond, variables)
        if not isinstance(cond, bool):
            raise FacetError("F451", "policy path must select a boolean")
    if isinstance(cond, bool):
        return cond
    if isinstance(cond, (Pipeline, list)):
        raise FacetError("F452", "expected a policy condition")
    if not isinstance(cond, dict):
        raise FacetError("F451", "expected a boolean")
    if len(cond) != 1:
        raise FacetError("F452", "expected one condition operator")
    op, value = next(iter(cond.items()))
    if op == "not":
        return not policy_condition(value, variables, reachable)
    if op not in ("all", "any") or not isinstance(value, list) or not value:
        raise FacetError("F452", "expected a nonempty all or any")
    stop = op == "any"
    result = not stop
    for child in value:
        active = reachable and result != stop
        part = policy_condition(child, variables, active)
        if active:
            result = part
    return result


def validate_policy(policy: dict, variables: dict, edition: str) -> None:
    """Core checks the merged rules, but never dispatches or filters a call."""
    if edition in (ALPHA11_VERSION, PREVIEW_VERSION):
        lenses = STANDARD_LENSES | {"x.fct." + name for name in HOST_LENSES}
    else:
        lenses = STANDARD_LENSES | HOST_LENSES | {"reduce", "to_string", "to_number"}
    if not isinstance(policy, dict) or policy.keys() - {"defaults", "allow", "deny"}:
        raise FacetError("F452", "invalid policy keys")
    if not isinstance(policy.get("defaults", {}), dict):
        raise FacetError("F452", "expected a policy defaults map")
    for key in ("allow", "deny"):
        rules = policy.get(key, [])
        if not isinstance(rules, list):
            raise FacetError("F452", "expected a policy rule list")
        for rule in rules:
            if not isinstance(rule, dict) or rule.keys() - {"op", "id", "name", "effect", "when", "unless"}:
                raise FacetError("F452", "invalid policy rule")
            if "id" in rule and not isinstance(rule["id"], str):
                raise FacetError("F452", "invalid policy rule id")
            op = rule.get("op")
            if op not in ("tool_expose", "tool_call", "lens_call", "message_emit"):
                raise FacetError("F452", "invalid policy operation")
            if op != "message_emit" and "name" not in rule:
                raise FacetError("F452", "missing operation name")
            for field in ("name", "effect"):
                if field in rule:
                    matcher = rule[field]
                    if not isinstance(matcher, str) or not re.fullmatch(r"[^\s*]+(?:\.\*)?", matcher):
                        raise FacetError("F452", "invalid policy matcher")
            if op == "lens_call":
                name = rule["name"]
                if name.endswith(".*"):
                    known = any(lens.startswith(name[:-1]) for lens in lenses)
                else:
                    known = name in lenses
                if not known:
                    raise FacetError("F452", "unknown lens matcher")
            for field in ("when", "unless"):
                if field in rule:
                    policy_condition(rule[field], variables)


def validate_context(context: dict[str, Any] | None, host_budget: int) -> int:
    if context is None:
        return host_budget
    budget = context.get("budget")
    if set(context) - {"budget", "defaults"} or type(budget) is not int or budget < 0:
        raise FacetError("F452", "expected @context with non-negative integer budget")
    defaults = context.get("defaults", {})
    if not isinstance(defaults, dict):
        raise FacetError("F452", "expected @context.defaults map")
    for key, value in defaults.items():
        if key in ("min", "priority"):
            valid = type(value) is int
        else:
            valid = key in ("grow", "shrink") and type(value) in (int, float)
        if not valid or value < 0:
            raise FacetError("F452", "invalid layout default")
    return budget


def render(
    blocks: list[Block],
    resolved_source: str,
    host_profile_id: str,
    target_provider_id: str,
    host_budget: int,
) -> dict[str, Any]:
    """Phase 5 (§18.1). Core emits no tools: `@interface` is out of profile."""
    meta = merged_singleton(blocks, "meta") or {}
    for key, value in meta.items():
        if re.search(r"[\x00-\x1f\x7f]", key) or isinstance(value, (VarRef, Pipeline, list, dict)):
            raise FacetError("F452", "invalid @meta key or non-atomic value")
    budget = validate_context(merged_singleton(blocks, "context"), host_budget)

    variables = merged_singleton(blocks, "vars") or {}
    edition = meta.get("facet_version", FACET_VERSION)
    policy_version = "2" if edition == PREVIEW_VERSION else "1"
    policy = merged_singleton(blocks, "policy")
    policy_hash = None
    if policy is not None:
        validate_policy(policy, variables, edition)
        effective = strip_refs(policy)
        policy_hash = sha256_prefixed(
            jcs({"policy_version": policy_version, "policy": effective}).encode("utf-8")
        )

    # §18.1.2: system blocks, then user, then assistant; source order within each.
    messages = []
    for role in MESSAGE_FACETS:
        for block in blocks:
            if block.name != role:
                continue
            body = block.body or {}
            if any(isinstance(v, Pipeline) for v in body.values()) or isinstance(body.get("content"), list):
                raise FacetError("F801", "unsupported Core message")
            gates = [lookup_literal(source.get("when", True), variables)
                     for source in (block.attributes, body)]
            if not all(isinstance(gate, bool) for gate in gates):
                raise FacetError("F451", "expected a boolean gate")
            if not all(gates):
                continue  # §12.6
            if "content" not in body:
                raise FacetError("F452", f"@{role} requires content")
            content = lookup_literal(body["content"], variables)
            if isinstance(content, list):
                # §2.1.1: no multimodal canonicalization in Core.
                raise FacetError(
                    "F801",
                    f"@{role} multimodal content is not available in the Core profile",
                )
            if not isinstance(content, str):
                raise FacetError("F451", "expected text content")
            messages.append({"role": role, "content": content})

    return {
        "metadata": {
            "facet_version": edition,
            "profile": "core",
            "mode": "pure",
            "host_profile_id": host_profile_id,
            "document_hash": sha256_prefixed(resolved_source.encode("utf-8")),
            "policy_hash": policy_hash,
            "policy_version": policy_version,
            "budget_units": budget,
            "target_provider_id": target_provider_id,
        },
        "tools": [],
        "messages": messages,
    }


def compile_file(
    path: Path,
    host_profile_id: str = "local.default.v1",
    target_provider_id: str = "unknown-provider",
    host_budget: int = 4096,
) -> dict[str, Any]:
    source = path.read_text(encoding="utf-8")
    blocks, resolved_source = parse_document(source, path.parent)
    enforce_core_profile(blocks)
    return render(blocks, resolved_source, host_profile_id, target_provider_id, host_budget)


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    try:
        payload = compile_file(Path(sys.argv[1]))
    except FacetError as error:
        print(str(error), file=sys.stderr)
        return 1
    sys.stdout.buffer.write(jcs(payload).encode("utf-8") + b"\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
