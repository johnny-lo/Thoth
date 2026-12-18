# thoth checks protect, checks unprotect

```
thoth checks protect PATTERN [--json]
thoth checks unprotect PATTERN [--json]
```

Part of [checks](checks.md). Treats more files as protected: a changed file matching a pattern is
listed as kind `test` in a diff's `protected_changes` (see [diff rows](evidence-diff.md)), so the
reviewer sees it and a review needs the commander's approval of it. `unprotect` drops a pattern added
with `protect`. The patterns live in Thoth's state database, not in the repository, so a worker cannot
edit them.

```
thoth checks protect "fixtures/"
thoth checks protect "*.snap"
thoth checks unprotect "*.snap"
```

| pattern | matches |
|---|---|
| ends with `/`: `fixtures/` | any path with a segment `fixtures` |
| no `/`, at most one `*` at the start or the end: `*.snap`, `golden_*`, `Makefile` | the file name: `a/b.snap`, `golden_x.txt`, `a/Makefile` |
| anything else: `data/expected.json` | exactly that path |

Patterns are stored lower-cased with `/` separators (paths are compared the same way), unique and
sorted. `thoth checks list` prints them on its `protected patterns:` line (`protected_patterns` in
`--json`).

Refused, exit 1, nothing written: any other shape (`a*b`, `**/x`); `unprotect` of a pattern that is
not in the list (`no protected pattern 'P'`); `THOTH_RUN_ID` is set.

`--json`: `protect` prints `ok`, `pattern` (as stored), `added` (false when it was already there) and
`protected_patterns`; `unprotect` prints `ok`, `pattern` and `protected_patterns`.

Exit codes: 0 done, 1 refused, 2 wrong usage.
