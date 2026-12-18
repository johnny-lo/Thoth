# thoth review reopen

```
thoth review reopen TASK --reason TEXT [--json]
```

Puts a `reject` task back to `in_review` so that its newest candidate is reviewed again without a new
implementer run. It is only for a REJECT whose findings a new attempt would not answer (see the
triage in [after a REJECT](review-show-triage.md)): route `process_only` (process, format or evidence
findings only), or route `spec_error` with no behaviour finding once the spec's content was rewritten.
Then run [review start](review-start.md).

| flag | what it does |
|---|---|
| `--reason TEXT` | why the same candidate is reviewed again; required, recorded (masked) in the `review_reopened` event |
| `--json` | print the result as JSON |

## Refusals

Each exits 1 and writes nothing, the error starting `refusing to reopen task TASK` (except step 4's):

1. `THOTH_RUN_ID` is set (checked first): a re-review is the commander's decision, not a run's.
2. The repository is not initialised, or the task is unknown.
3. `--reason` is missing or blank.
4. A running pipeline owns the task: `refusing review reopen: task TASK is being run by pipeline
   PIPELINE (step STEP); nothing was changed`, naming `thoth pipeline stop TASK` and `thoth pipeline
   show TASK`.
5. The task is not `reject` (`it is 'STATUS', not reject`).
6. Another run of the task is `queued` or `running`.
7. The task has no review, or its newest review is not a REJECT.
8. That REJECT judged a run that is not the newest completed implementer run with a candidate commit.
9. The REJECT has no triage (a research source check, which no route covers).
10. The route is `rework` or `reviewer_fix`; the route is `spec_error` and the spec was not rewritten
    or a behaviour finding remains; or the REJECT repeats the one before it on the same candidate
    (`repeat`) and the spec was not rewritten. The error says why (`REJECT REVIEW cannot be reviewed
    again on the same candidate: ...`).

From step 5 on everything is decided inside the write transaction that sets `in_review`, so a spec
update or a review committed just before the reopen is seen. With `--json` a refusal is one
`{"ok": false, "error": ...}` line on stderr.

## Output

On success the task is `in_review` and one `review_reopened` event records `review_id`,
`target_run_id`, `route` and the reason. `--json` prints exactly `ok` (true), `task_id`, `task_status`
(`in_review`), `review_id`, `target_run_id` and `route`; without it one line names the task, the
review, the route and `thoth review start TASK`.

`review start` then reviews the same candidate under its usual rules: a required check that did not
run on it still refuses the start until `thoth verify RUN` records it.

Exit codes: 0 reopened, 1 refused, 2 wrong usage. There is no MCP tool for it.
