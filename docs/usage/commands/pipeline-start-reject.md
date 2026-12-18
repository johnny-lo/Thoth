# thoth pipeline start: REJECTs and spec review

Part of [pipeline start](pipeline-start.md). Stop reasons are in `code`.

## After a REJECT

The pipeline reads the `triage` of `thoth review show TASK --json`, the same one `dispatch` uses
([after a REJECT](review-show-triage.md)), and goes on by its route. A pending fix comes first: one that
covers every behaviour finding, with no spec contradiction beside it, stops `needs_fix_confirmation`, any
other `fix_incomplete`. No fix is ever confirmed, folded or reworked by the pipeline.

| route | what it does |
|---|---|
| `rework`, at `low` or `normal` risk | the next implementer entry reworks it as a new attempt; `dispatch` folds the findings as always |
| `rework`, at `important` or `high` risk | see below |
| `process_only` (process, format or evidence findings only) | never a new attempt: `thoth review reopen`, a verify only when a check the spec lists did not run on the candidate, then a review of the same candidate. A second such REJECT of the same candidate with the spec unchanged stops `process_reject_repeated` |
| `spec_error` (the spec contradicts itself), at any risk | stops `spec_rewrite_needed` until the spec's content changes, whatever `--fold-on-reject` says. Afterwards, without a behaviour finding, reopened and reviewed as above; with one, reworked |

A refused reopen stops `reopen_refused`.

**`important` and `high` risk.** When the spec was rewritten after the REJECT (`thoth task update-spec`,
or an author's APPROVE), the next entry reworks it. Otherwise:

- without `--fold-on-reject` it stops `spec_rewrite_needed`: rewrite the spec, then start the pipeline
  again;
- with `--fold-on-reject` it adds the findings, unchanged and in the lines a rework gives the worker, to
  the end of the spec's `constraints` after a line `REJECT REVIEW_ID (attempt A), folded as-is by
  pipeline ID:`, replaces the spec with `thoth task update-spec` (step `update_spec`) and reworks. The
  rest of the spec stays. When the update is refused (spec lint, a size limit, a secret), nothing is
  replaced and it stops `spec_rewrite_needed` with the error. A REJECT is never added twice.

With `--fold-on-reject`, when the last three reviews are REJECTs that share an unmet criterion, it stops
`repeated_reject` first, also when the spec changed in between.

**Attempts.** Before a rework, an attempt above `--max-attempts` stops `attempts_exhausted` with the unmet
criteria. An attempt above the task's own `attempt_cap` but within `--max-attempts` is dispatched with
`--allow-attempt`. The cap only stops new implementer attempts: never a reopen, or the gate, verify and
review of a candidate that exists.

A dispatch that calls the task stuck stops `stuck`.

## The spec review steps

An `important` or `high` task needs an APPROVE of its current spec before its first dispatch. With
`--spec-reviewer` the pipeline gets it; `thoth pipeline new` accepts such a spec only then. The steps run
only when the task is `queued` without an implementer run, its spec review is required and not approved,
and `--spec-reviewer` was given. Otherwise it goes straight to dispatch, and an unapproved spec stops
`dispatch_refused`.

1. Three REVISE in a row already stop `spec_review_stalled` before any launch.
2. The first usable spec reviewer entry runs `thoth spec review start TASK --edit`, chosen like a reviewer
   entry; a refused start uses the entry up.
3. When the run ends, the spec's state decides: an APPROVE goes on to dispatch, three REVISE in a row stop
   `spec_review_stalled`. Otherwise a quota stop or a logged-out account moves to the next spec reviewer
   entry, or stops `spec_reviewers_exhausted` when none is left.
4. A REVISE with edits: the first usable spec author entry runs `thoth spec review confirm TASK`. The
   author's APPROVE replaces the spec and the pipeline dispatches; a quota stop or a logged-out account
   moves to the next spec author.
5. Anything else stops `spec_revise`: a REVISE without edits, an author's REVISE, edits with no usable
   author, a run without a verdict, and a spec review run cancelled on its own (the task stays `queued`).
   Rewrite the spec and start again.

A spec reviewer already running is waited for first. The pipeline never records a spec review itself and
never uses `--skip-spec-review`. Whether a spec is approved and stalled is in
[spec review](spec-review.md); proposing and confirming edits in
[spec review start --edit](spec-review-edit.md) and [spec review confirm](spec-review-confirm.md).
