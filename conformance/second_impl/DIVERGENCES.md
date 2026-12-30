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

## 2. Core message references

RFC 0016 resolves this in 2.2.0-alpha.10. Core looks up literal values
after merge; it does not run a dependency graph. The older 2.1.3 fixture
`05_imports_merge.facet` compares Hypervisor's override with the historical
Python Core spelling `$prompt`. The new same-profile test requires the
override in both requests, not a placeholder.

## 3. Core budget

RFC 0016 makes the Core budget informational. The old cross-profile
comparison pins the exact first system message in `10_layout_budget.facet`.
The new check runs both Core implementations with the same edition and
budget, then checks the Hypervisor limit separately.

## 4. Multiline inline literals

Section 5.3 and informative Appendix B now cover comma and newline
separators, nesting and comment lines. In `09_multimodal_content.facet`
Core must get past parsing and report F801, while Hypervisor renders both
asset kinds. A syntax error is not a substitute for a profile rejection.

Run `python3 conformance/second_impl/check_portable_core.py ./target/release/facet-fct`
from the compiler root. This is a finite portability suite, not a general
claim of Core or RFC 8785 conformance.
