# Evidence rules

A worker's statements are claims; the bytes Thoth captured are evidence (see
[evidence](../commands/evidence.md)). A claim that cites no evidence is only an assertion. When a run
ends, Thoth reads the worker's `.agent/result.json` and takes it in only when it passes the rules
below; what the worker is told about them is in [what the worker is told](evidence-rules-prompt.md).

## Why a task goes to unverified

The rules are checked before anything is written, so a refused delivery leaves the earlier claims as
they were. A refused delivery moves the task to `unverified` and writes one `result_invalid` event:

| | condition | event detail |
|---|---|---|
| rule 1 | `result.json` fails schema validation | `rule: 1` |
| rule 2 | a `test_result` or `doc_reference` claim cites nothing | `rule: 2`, the claim's index, kind and text |
| rule 3 | a cited code is not evidence of this task | `rule: 3`, the claim's index and the code |
| rule 4 | a cited evidence's stored bytes are missing, or no longer hash to their recorded sha256 | `rule: 4`, the claim's index, the code, the path and the sha256 |
| rule 5 | the task is `risk: high` and a claim cites no `control_plane` evidence | `rule: 5`, the claim's index, kind, cited codes and the risk |
| rule 7 | a research task's `completed` delivery has no claim of kind `research` | `rule: 7` |
| rule 0 | not the worker's fault: the document was fine and the database write failed | `rule: 0`, with the claim's kind or code when a row failed |

The detail names a claim by `claim_index` (from 0); there is no claim id yet. After `rule: 0`, submit
the same file again once the database is free, rather than rewriting it.

- `completion` and `behavior` claims (a summary, a note, a decision the worker took, a finding for the
  commander) are exempt from rule 2.
- Rule 5 applies to every claim of a high-risk task except a `research` claim, including one that
  cites nothing. A task whose risk cannot be read counts as high, and `runner-error.log` says so.
- The claim kinds are `test_result`, `doc_reference`, `completion`, `behavior`, `protected_change`
  and `research`. Any other kind fails rule 1: `result.json claim kind must be one of
  test_result/doc_reference/completion/behavior/protected_change/research, got 'KIND'. For a note, a
  decision or a finding use the kind behavior or completion; research is only for a research task and
  needs sources.`
- A `research` claim is one fact of a research task's report with the pages it comes from:

  ```json
  {"kind": "research", "text": "Uploads retry three times", "evidence": [],
   "sources": [{"url": "https://example.org/uploader", "quote": "The uploader retries three times."}]}
  ```

  Rule 1 refuses empty or missing `sources` (`result.json claim N is kind research but its 'sources'
  is empty. On a task that is not a research task, use the kind behavior or completion instead.`), a
  `url` that does not start with `http://`, `https://` or `file://` (any case) or holds whitespace, a
  blank `quote`, and `sources` on any other kind. Rules 2 and 5 do not apply to it: a research claim is
  checked by opening its sources again ([reviewers](../commands/review-start-reviewers.md)).
- A `protected_change` claim is optional and kept as written, even when it names only some files:
  `{"kind": "protected_change", "text": "tests/x.rs: the old assertion contradicted AC2"}`. Thoth works
  the list out from the diff itself (see [diff rows](../commands/evidence-diff.md)) and never refuses a
  delivery for leaving a file out. It is exempt from rule 2; rule 5 applies. Recording a change does not
  judge it: the commander approves each `test`, `check_word` and `inline_test` change with `thoth checks
  approve --run` before a review can start or a PASS be recorded.

A task in `unverified` can be dispatched again (the same attempt, the same worktree), and `thoth
submit` still works: fix the document and file it again.

## Properties worth keeping

These are guarantees, not incidental behaviour:

- **A live worker cannot approve itself.** While the task is `running` (its implementer run is live),
  `dispatch`, `review start` and `review record` refuse; `task update-spec` refuses too, as it takes
  only a `draft`, `queued`, `reject` or `unverified` task; and `submit` refuses the live run, as it
  takes a live run only while its task is `unverified` or `in_review`. `review record`, `spec review
  record`, `review confirm`, `review reopen`, `task accept` and `checks add`, `approve`, `remove`,
  `protect`, `unprotect` also refuse whenever `THOTH_RUN_ID` is set, which only a process the runner
  launched has. This guards against accidental use, not against a determined worker: a process can
  unset the variable.
- **One live run per task.** While any run of a task is `queued` or `running`, `dispatch`, `review
  start` and `review record` refuse, `resume` refuses every other run, and `submit` refuses while a
  reviewer or spec reviewer run is live. Each refusal names the run in the way, and each is checked
  inside the write it protects, so two racing commands cannot both win. `submit` of a finished run
  while a newer implementer run is live, and `task update-spec` while a spec reviewer run is live, are
  not refused.
- **A verdict is only applied to the state it judged**: a task that moved on while its review ran
  keeps its status (see [the reviewer's report](../commands/review-start-report.md)).
- **The reviewer writes only under `.agent/`** (Claude Code), or nothing (codex, agy).
- **`thoth hook` never fails a run.** It always exits 0 and opens no database. It prints nothing,
  except `thoth hook --agy-pre`, which prints the one allow or deny line agy reads.

## Known limitations

**Without a sandbox, `collected_by = control_plane` protects against mistakes, not against a malicious
worker.** A Claude Code worker's environment carries `THOTH_INBOX_DIR`, its tools include a shell, and
the inbox is an ordinary file, so a worker that wanted to could append a hand-written line claiming a suite
passed, and Thoth would record it as `control_plane` evidence the worker can cite. `collected_by` is
`control_plane` on every row, hook-captured ones included: it says the control plane, not the
claimant, wrote the row from what it observed. That catches a worker that is confused, over-optimistic
or sloppy, which is what evidence is for; it is no defence against a hostile one. `thoth verify` is
the one thing a worker cannot influence: Thoth runs those checks itself. To tell its rows apart, see
[evidence](../commands/evidence.md).

A Claude Code or agy worker runs without a sandbox: on Windows and Linux alike it can reach the whole
filesystem, including the `.git/hooks` its worktree shares with the repository. A codex worker runs in
codex's `workspace-write` sandbox, which lets it write in its worktree but not in the git metadata
that worktree shares with the repository (see [codex](harnesses-codex.md)). Only dispatch work you
would run yourself.

- A rework's `diff` is incremental: it starts at the previous attempt's candidate, not the task's base.
- A test file that is on the main line but not at the task's base, and that the task edits, counts as
  added and is not in `protected_changes`.
- Keep criterion prefixes unique: `"Build: compiles"` and `"Build: no warnings"` both become `Build`,
  and two criteria with one id cannot be answered apart. Write `"AC1: ..."`, `"AC2: ..."`.
- `thoth decision add` run inside a worktree writes the main repository's `decisions.md`, not the
  worktree's.
- `--allow-attempt` does nothing on a dispatch that is not a rework.
- `verify` does not kill a process a check leaves behind holding its output: the check is recorded as
  failed (`output may be incomplete`) and the process keeps running. On a timeout, Linux also kills the
  check's process group.
- Evidence rows and their stored bytes are append-only, with no garbage collection, so a long-lived
  repository accumulates them.
- There is no daemon and no automatic merge, and `thoth verify` and reviews start by themselves only
  inside `thoth pipeline`.
