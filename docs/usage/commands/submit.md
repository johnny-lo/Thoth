# thoth submit

```
thoth submit --file RESULT.json --run RUN [--json]
```

Files a result.json for a run by hand, with the same checks the runner applies to
`.agent/result.json`. Use it when a delivery was refused only because the file was malformed: fix the
file and submit it, without a new run. It works after a `completed`, `interrupted` or `failed` run, for
example after you finished the work in the worktree yourself, and it can be run again to replace an
earlier submission (the claims are replaced, not doubled). It does not appear in `thoth help`'s list
but works the same way.

| flag | what it does |
|---|---|
| `--file`, `-f` | the result.json to file |
| `--run` | the run it belongs to: a full id or a unique prefix of 6 or more characters |
| `--json` | print the result as JSON |

## What happens

- Accepted: the claims are stored, a `result_ingested` event is written and the task becomes
  `in_review`.
- Refused: a `result_invalid` event with the rule and reason, and the task becomes `unverified`.

The output's `note` is `ingested N claim(s): ` followed by the delivery's brief: result.json may carry
an optional string `brief`, the worker's short conclusion; when it is missing, blank or not a string,
the summary stands in. Either is trimmed, masked and cut to 1,000 characters. A missing or long
`brief` never refuses the document; the `result_ingested` event keeps the whole summary and
result.json. A refusal's note is `result.json rejected: REASON`.

## Refusals

Each exits 1 and changes nothing:

- the task is `merged_outside` or `batch_rejected`, which are final, or `review_deferred`, which only a
  [batch review](task-batch-review.md) ends; the file is not read;
- the run's spec has `batch_reviews`: batch verdicts come only from the batch reviewer's own delivery;
- the run is still `queued` or `running` while its task is not already `unverified` or `in_review`;
- a reviewer or spec reviewer run of the task is live (the checks, the result and the status are one
  transaction, so nothing is half stored);
- a running pipeline owns the task.

## Output

`--json`: `ok` (false when the document was refused), `run_id`, `task_id`, `task_status`
(`in_review` or `unverified`) and `note`. Without `--json`: `RUN: NOTE -> task STATUS`.

Exit codes: 0 accepted; 1 refused (the document, or one of the refusals above); 2 wrong usage.
