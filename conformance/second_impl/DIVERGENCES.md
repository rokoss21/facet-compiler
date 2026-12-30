# Profile comparison and resolved questions

Run from the compiler checkout after building the release binary:

```bash
python3 conformance/second_impl/cross_check.py ./target/release/facet-fct examples/spec
python3 conformance/second_impl/check_portable_core.py ./target/release/facet-fct
```

The first check uses all twelve repository examples. It fails on missing or
unclassified files. There is no exception list or substitution of one
implementation's message for another's.

| Input | What the check requires |
|---|---|
| Original files, no edition selector | Python Core and Rust Hypervisor Pure satisfy separate expectations for 01, 05 and 10, including the same pinned source hashes. Python Core rejects the other nine with F801. |
| Temporary copies with an alpha.10, alpha.11 or alpha.12 entry selector | Rust Core and Python Core emit byte-identical requests for 01, 05 and 10. The other nine require exit 1, a primary F801, no stdout and no Core artifact. Hypervisor Pure is checked against its own message and budget expectations. |

Rust `core` requires a portable edition selector. An explicit selector changes
the document hash. Never compare the original hash with a selected copy's
hash. The Python code is a second implementation of a subset, not a second
Hypervisor or an external certification.

## 1. Import expansion (§7.2)

Replace each import line with its recursively resolved source ending in
exactly one LF. No extra separator is added. This matters even when both
requests display the same words. For unmodified `05_imports_merge.facet`
the resulting document hash is
`sha256:3bd041eeca7734ded988b83da42d49ef08d405241a2923ec0ab79e6ed3b91a00`.

## 2. Literal references (§§2.1.1, 14.8)

The portable editions explicitly require lookup in the merged literal
map. The Python compatibility reader now also resolves unquoted references
instead of printing their spelling. Example 05 produces `override value`;
a quoted `"$prompt"` remains literal. A false boolean gate omits its message.
This fixes the reader, not the archived specification or the default Rust edition.

## 3. Budget (§§2.1.1, 11)

Core reports 120 units for example 10 and retains the complete text.
Hypervisor preserves the critical user section and the higher-priority
assistant section, leaving 33 bytes for the system prefix. Both outcomes
are required. Enforcing Phase 4 in Core would violate its profile.

## 4. Multiline collections (§5.3)

RFC 0016 clarifies comma and newline separators, nesting and comments.
Example 09 must parse before Core rejects multimodal content with F801.
The portable suite also checks that Hypervisor emits image and audio items.
See [the conformance scope](../../docs/conformance/README.md).
