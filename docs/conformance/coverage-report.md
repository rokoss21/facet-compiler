# Specification coverage

FACET 2.2.0-alpha.11 ([pinned edition](edition.json)).

250 of 264 extracted statements map to named tests (94%); 0 waived.
Mapping is not a conformance verdict. See [scope and verification](README.md).

All 44 applicable guard, I/O and evidence MUST / MUST NOT statements in §13.13, §13.14, §16.6, §17 and Appendix F have distinct named positive and negative cases. F.5 covers external Ed25519 signatures and local key discovery, not signing or key distribution.

| Risk class | Total | Mapped | Waived | Unmapped |
|---|---:|---:|---:|---:|
| safety | 174 | 170 | 0 | 4 |
| interoperability | 80 | 77 | 0 | 3 |
| other | 10 | 3 | 0 | 7 |

| Chapter | Total | Mapped | Waived | Unmapped |
|---|---:|---:|---:|---:|
| §2 | 15 | 11 | 0 | 4 |
| §3 | 3 | 3 | 0 | 0 |
| §4 | 4 | 4 | 0 | 0 |
| §5 | 10 | 10 | 0 | 0 |
| §6 | 4 | 3 | 0 | 1 |
| §7 | 15 | 15 | 0 | 0 |
| §8 | 1 | 1 | 0 | 0 |
| §9 | 11 | 11 | 0 | 0 |
| §10 | 7 | 6 | 0 | 1 |
| §11 | 7 | 7 | 0 | 0 |
| §12 | 17 | 16 | 0 | 1 |
| §13 | 55 | 55 | 0 | 0 |
| §14 | 13 | 13 | 0 | 0 |
| §15 | 3 | 3 | 0 | 0 |
| §16 | 65 | 62 | 0 | 3 |
| §17 | 5 | 5 | 0 | 0 |
| §18 | 11 | 10 | 0 | 1 |
| §19 | 1 | 1 | 0 | 0 |
| §20 | 2 | 0 | 0 | 2 |
| Appendix A | 1 | 1 | 0 | 0 |
| Appendix C | 2 | 1 | 0 | 1 |
| Appendix D | 2 | 2 | 0 | 0 |
| Appendix F | 10 | 10 | 0 | 0 |
