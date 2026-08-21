# What a second implementation found

The Core-profile implementation in this directory was written from the
specification text, not from the Rust source. Everywhere the two implementations
disagreed, the question asked was not "which one is wrong" but **"did the
specification say enough to decide?"** Four times it did not.

This is what a second implementation is *for*. Nothing below was visible from
inside the reference implementation, because an implementation cannot notice the
questions it silently answered.

---

## 1. The Resolved Source Form is not pinned — and it is the document's identity

**Status: fixed in §7.2.** This was the serious one.

`metadata.document_hash` is `sha256` of the Resolved Source Form (§18.3), and it
is what an execution artifact, a policy hash chain and any attestation are
ultimately anchored to. §7.2 said only that imported content is "expanded
in-place".

That leaves the byte-level result undefined. Splicing the imported file verbatim
and splicing it with a newline separator are both readings of "expanded
in-place", and they produce **different document hashes for the same documents**:

```
reference:  sha256:3bd041eeca7734ded988b83da42d49ef08d405241a2923ec0ab79e6ed3b91a00
second:     sha256:4eb3df04d754e46cb373654b50278c99aa4ead5a56f3aee10865e32798ce02c1
```

Two conforming implementations disagreeing on the identity of a contract defeats
the purpose of having one.

§7.2 now states the rule: the `@import` line is replaced by the imported
document's Resolved Source Form with exactly one trailing `\n`, and no other
separator is introduced. The trailing-newline clause matters — without it, an
imported file that does not end in a newline glues its last line onto whatever
follows.

## 2. What does Core do with a `$` reference in a message?

**Status: open.**

Core has no R-DAG (§2.1.1), but §5.4 and §12.3 let a message be
`content: $prompt`. So a Core implementation meets a reference it has no
machinery to resolve, and the specification does not say which of these is
correct:

- refuse the document (`F801`, "this needs a phase Core does not have")
- render the reference as literal text
- resolve it when the variable is a literal, since Core does support `@vars`
  with literal values

This implementation renders literal text, which is why `05_imports_merge.facet`
still diverges. Any of the three could be made normative; what cannot stand is
silence, because all three are defensible and they produce different canonical
output.

## 3. Core renders without a budget it still reports

**Status: open.**

Core has no Token Box Model (§2.1.1) but must render `metadata.budget_units`
(§18.1). So Core emits a payload that may exceed the budget it declares, while
Hypervisor truncates to fit — visible in `10_layout_budget.facet`, where the
reference truncates a section to 33 characters and Core emits all 98.

Both are conforming. The specification should say whether Core must refuse a
document whose content exceeds `budget`, or whether `budget_units` is
informational outside Hypervisor.

## 4. Multi-line inline literals are accepted but not derivable

**Status: open (Appendix B is informative).**

`examples/spec/09_multimodal_content.facet` writes an inline list across several
lines. The ABNF in Appendix B has `LINE = (KV / LISTITEM) NL` and inline literals
built from `VALUE` separated by `*SP`, where `SP` is `%x20` — a space, not a
newline. A literal spanning lines is therefore not derivable from the grammar,
yet the reference accepts it and the spec's own examples depend on it.

Appendix B is marked informative, so this is not a conformance violation. It is
still a trap: an implementer working from the grammar writes a parser that
rejects the specification's own examples. This one did.

---

## What agreed

Everything else. Normalization, the concrete syntax, facet cardinality and merge
order, `@meta` restrictions, canonical message ordering, `policy_hash` over the
effective policy object, and — once #1 was pinned — `document_hash` byte for
byte, including across imports.

That is the useful result: the parts of the specification that are written
tightly enough produced identical bytes from two implementations that share no
code.
