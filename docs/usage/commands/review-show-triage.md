# thoth review show: after a REJECT

Part of [review show](review-show.md). The dispatch side (the rework's worktree, the folded findings,
the attempt cap, the risk rule) is in [dispatch: rework](dispatch-rework.md).

```
thoth dispatch TASK --profile PROFILE --model MODEL --effort LEVEL [--allow-attempt N]
thoth task update-spec TASK -f new-spec.json [--json]
thoth review reopen TASK --reason TEXT [--json]
```

## The triage

Not every REJECT is reworked. `review show TASK --json`'s `triage` sorts the newest REJECT's findings
by their `category` alone (severity and size never move one):

- `spec_errors`: a `spec_error` finding, a contradiction in the spec;
- `process`: a `check_not_run` finding or an advisory one (`test_incomplete`, `test_interface`, `docs`,
  `evidence`, `other`);
- `behaviour`: anything else, a finding with no category included.

Each unmet criterion (by id) and extra finding (`extra_findings[N]`) is in exactly one list, criteria
first. A confirm's REJECT takes the categories of the edit review it confirms; what the confirm added
about the dropped fix is `process`. `triage` is null without a review, for a research source check and
when the newest verdict is not REJECT; otherwise `{route, behaviour, spec_errors, process,
spec_rewritten, repeat}`.

The `route`, the same in `dispatch`, `review confirm`, `review reopen` and the pipeline, with no
override:

| route | when | what goes on |
|---|---|---|
| `reviewer_fix` | a fix is pending, there is no `spec_error` finding, and every behaviour finding is the criterion of an edit of the fix | verify it and `thoth review confirm` it |
| `spec_error` | a `spec_error` finding | nothing until the spec's content changes; then, with no behaviour finding, `review reopen`, with one, a rework |
| `rework` | a behaviour finding | a new implementer attempt with `dispatch` |
| `process_only` | process findings only, or none | never a new attempt: `dispatch` refuses and names `thoth review reopen TASK --reason TEXT` |

`repeat` is null or `{review_id, refs}`, only for `process_only`: the record before the newest (for a
confirm's REJECT, the one before the edit review it confirms) is a REJECT of the same candidate with no
behaviour or spec_error finding. Then reopen is refused too until the spec's content changes: rewrite
the spec or close the task.

`spec_rewritten` says whether the spec's content changed after the newest REJECT: `task update-spec`
and an author's APPROVE record the canonical fingerprint of the old and new spec (keys sorted, every
string trimmed, whitespace runs made one space). Sending the same spec again, pretty-printed, with its
keys in another order or extra spaces inside a sentence is no rewrite; changing a word is.

## A rework

`dispatch` out of `reject` is the one dispatch that increments `attempt`: a new worktree on
`thoth/TASK/aN`, branched from the previous candidate, so the work is kept and the conversation is not.
The run's copy of the spec gains a `rework` object naming the rejected attempt's findings, and the
prompt a `## Previous attempt was rejected` section asking, for each finding that changes behaviour,
for a test that fails first, run on its own, then the fix. Only blocking findings are required;
advisory ones are listed apart as not required. It needs `--model` and `--effort` like a first
dispatch: choose them, for example a higher effort or a stronger model than the rejected run's. A
dispatch out of `unverified` is not a rework: it keeps the attempt, its worktree and the previous model
and effort for what you leave out.

- The attempt may not pass the task's `attempt_cap` (default 2); `--allow-attempt N` allows attempt N
  for one dispatch and does nothing on a dispatch that is not a rework.
- At `important` or `high` risk the findings are not folded by themselves: `dispatch` refuses until
  `thoth task update-spec` rewrites the spec after that REJECT. Then the rework goes ahead
  (`folded_by` `spec_rewrite`), and the REJECT's findings are reference only: the rewritten spec wins.
  A later REJECT needs the next rewrite.
- A mechanical rework that folds no finding still dispatches, with a warning.

## Stuck

Automatic rework stops when the same reason comes back in three REJECT reviews in a row since the last
spec update: a criterion judged unmet and blocking in each, or an extra finding blocking in each whose
notes match once trimmed, lowercased, with whitespace collapsed, evidence codes such as `E004` removed
and a trailing `.`, `。` or `;` dropped (no fuzzy matching). Three deliveries refused by the same
non-zero result.json rule count too; rule 0 (a database failure) never does. An advisory finding that
keeps coming back does not stop the rework. Order is by event sequence, not time.

`dispatch` then refuses the `reject` or `unverified` task before making a run or worktree, and
`--allow-attempt` cannot pass it: rewrite the spec with `thoth task update-spec` (the newer
`spec_updated` resets the count) or `thoth task close` it. From `reject` the routing refusal comes
first: a `process_only` REJECT, or a `spec_error` one without a rewrite or without a behaviour finding,
is refused naming `thoth review reopen`, `thoth task update-spec` and `thoth task close` before the
stuck rule and the attempt cap are looked at.
