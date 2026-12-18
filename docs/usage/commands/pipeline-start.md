# thoth pipeline start

```
thoth pipeline start TASK [--implementer PROFILE:MODEL[:EFFORT]]... [--reviewer PROFILE:MODEL[:EFFORT]]...
    [--spec-reviewer PROFILE:MODEL[:EFFORT]]... [--spec-author PROFILE:MODEL[:EFFORT]]...
    [--quota-threshold N] [--fold-on-reject] [--max-attempts N] [--timeout D] [--review-timeout D]
    [--verify-timeout D] [--verify-wait D] --reason TEXT [--json]
```

Runs an existing code task in the background to a short conclusion: dispatch, wait, the protected-change
gate, verify, review, and rework after a REJECT, until it is mergeable or someone must decide. It returns
at once. It runs ordinary `thoth` commands, so every run, event and piece of evidence is where it would
be by hand; it only saves the waiting.

You make every choice: each list is ordered `PROFILE:MODEL[:EFFORT]` entries, walked forward in the order
given, never ranked, reordered or wrapped. What happens step by step is in
[the steps](pipeline-start-steps.md) and, after a REJECT, [REJECTs and spec review](pipeline-start-reject.md);
what comes back is in [pipeline show](pipeline.md). For a new task use
[pipeline new](pipeline-new.md); wait for the end with [watch](watch.md).

| flag | what it does |
|---|---|
| `--implementer E` | repeat for each entry, order and duplicates kept: a rework or hand-over takes the next entry; a repeated entry allows using it again |
| `--reviewer E` | repeat; used in order from the first usable entry; one with the implementer run's model and effort is skipped |
| `--spec-reviewer E` | repeat; an `important` or `high` risk task without an approved spec is first reviewed by the first usable entry, with `thoth spec review start --edit` |
| `--spec-author E` | repeat; confirms the edits a spec reviewer proposed |
| `--quota-threshold N` | also skip an entry whose deciding quota window is at least N percent used, 1 to 100 |
| `--fold-on-reject` | at `important` or `high` risk, add a REJECT's findings to the spec's constraints and rework, instead of stopping for your rewrite |
| `--max-attempts N` | the highest attempt the task may reach, counted over its whole life; default the task's `attempt_cap` |
| `--timeout D`, `--review-timeout D` | passed to `dispatch` and `review start`; left out, they keep their defaults by effort |
| `--verify-timeout D` | the limit per check, default `120m` |
| `--verify-wait D` | how long to wait for a free verify slot, default `2h` |
| `--reason TEXT` | why these choices. Always required, also with `require-reason` off; sent with every launch as `pipeline ID step N: ...: TEXT` |
| `--json` | print the result as JSON |

An entry has a profile and a model of its harness, and an effort (`low`, `medium`, `high`, `xhigh`, `max`
or `ultra`), which may be left out only where `dispatch` allows it. `auto` is refused. A duration is a
number of seconds, or a number with `s`, `m` or `h`, from 1 second to 7 days.

A good order: another provider at a middle model and effort first, and same-provider stand-ins after it.

## Default lists

`--implementer` and `--reviewer` may be left out on a `low` or `normal` risk task: each list left out is
the one stored with [pipeline defaults](pipeline-defaults.md), used as stored. A flag given wins, and the
stored list is then not read. An `important` or `high` risk task needs both flags.

## Refusals

Each exits 1 before any pipeline, event, run or worktree exists. The first that applies, in this order:

1. inside a run (`THOTH_RUN_ID` set);
2. `--reason` missing or blank; an invalid duration, `--max-attempts` or `--quota-threshold`;
3. a list left out with none stored (`the implementer list is empty: ...`), or a stored file that cannot
   be read;
4. the repository not initialised, or an unknown task;
5. a docs, research or review task: take it with `thoth task accept`;
6. another live pipeline of the task, named with its step;
7. a task status other than `queued`, `in_review`, `reject`, `unverified`, `interrupted` or `failed`;
8. at `important` or `high` risk, a left-out list;
9. an entry that does not pass: `invalid --reviewer entry 2 of 2 ('...'): WHY`, or `invalid stored
   default --reviewer entry ...`. One bad entry refuses the start; nothing is skipped.

A background process that cannot be started also exits 1; the pipeline is then recorded as stopped
(`spawn_failed`).

## Output

`--json`: `ok`, `pipeline_id`, `task_id`, `status` (`running`), `step` (`starting`), `settings`,
`pipeline_pid`, `warnings`, `watch_since`, `headline` and `next_commands` (the `thoth watch` command).

- `settings`: `implementers`, `reviewers`, `spec_reviewers` and `spec_authors` (lists of `{profile, model,
  effort}`), `max_attempts`, `quota_threshold`, `fold_on_reject`, `timeout_seconds` and
  `review_timeout_seconds` (null when left out), `verify_timeout_seconds`, `verify_wait_seconds`,
  `reason` (masked), `implementers_source` and `reviewers_source` (`flag` or `default`), and
  `implementers_default` and `reviewers_default` (null, or the stored list's `{reason, set_at}`).
- `watch_since`: the seq of this pipeline's `pipeline_started` event. Hand it to
  `thoth watch --task TASK --since WATCH_SINCE --json`: a stop before the watch begins is still returned.
- `warnings`: one entry for each approved check of the spec whose program Thoth did not find on the PATH
  the workers inherit, or whose lookup was not possible because that PATH could not be determined. It is
  worked out once per start, however many entries the lists have, and never stops it; each later
  `dispatch` looks again and reports in its own output (see [programs the worker will not
  find](../topics/verify-and-checks.md#programs-the-worker-will-not-find)).
  Without `--json` each is a `warning:` line on stderr.

Exit codes: 0 started, 1 refused, 2 wrong usage.

## Starting again

After a stop, start the pipeline again once its reason is dealt with. A new pipeline begins at the first
entry of each list. A pipeline whose process died is recorded as stopped (`stale`) first. The new one
attaches to the task's live run, or continues the candidate from `in_review` without dispatching again.

## Who may change the task meanwhile

While a live pipeline runs a task, `dispatch`, `resume`, `submit`, `review start`, `review confirm`,
`review record`, `review reopen`, `task update-spec`, `task close` and `spec review confirm` of that task
are refused with the pipeline's id and `thoth pipeline stop TASK`, changing nothing. Only the pipeline's
own commands pass, never a worker's. `cancel`, `checks approve`, `verify` and everything that only reads
stay available. A stopped or stale pipeline owns nothing.
