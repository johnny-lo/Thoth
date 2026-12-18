# thoth spec review confirm

```
thoth spec review confirm TASK --profile PROFILE --model MODEL [--effort LEVEL] [--timeout D]
                          [--reason TEXT] [--json]
```

Part of [spec review](spec-review.md). Launches the author's check of the edits the newest edit-mode
spec review proposed (see [reviewer edits](spec-review-edit.md)): `ok` or `revise` per edit. An
APPROVE replaces the task's spec with the proposed one and records an APPROVE of it, so the first
dispatch may go; a REVISE leaves the spec alone. Use the profile and model that wrote the spec.

| flag | what it does |
|---|---|
| `--profile` | the author's account |
| `--model` | required every time |
| `--effort` | as for `spec review start` |
| `--timeout D` | as for `spec review start` |
| `--reason TEXT` | recorded in `launch_choice` (source `spec_review_confirm`); required when `require-reason` is on |
| `--json` | print the result as JSON |

## Refusals

Each exits 1 and writes no run and no event: a running pipeline owns the task; then everything `spec
review start` refuses, in its order, except that the task's status must be one `task update-spec`
allows (`task TASK is 'STATUS'; spec review confirm needs draft, queued, reject or unverified, because
its APPROVE replaces the spec`); and, after the live-run check, when nothing is pending:

- `task TASK has no spec review; run thoth spec review start TASK --edit ... first, then confirm its
  edits`;
- `task TASK's newest spec review ID is not an edit review with edits (mode M, VERDICT, N edits); ...`
  (a REVISE of another mode, an APPROVE, or no applied edit);
- `task TASK's spec changed after spec review ID (sha256 OLD -> NEW); the edits were proposed for the
  old spec, run thoth spec review start TASK --edit ... again`.

The lint runs on the proposed spec, not the stored one. In the write transaction it checks again that
the newest spec review is still that edit review.

## What the author does

It runs as a `spec_reviewer` run (so `wait --run`, `cancel` and `status` treat it like `start`'s), in
the same `worktrees/TASK-spec-review` checkout. Before the launch the runner checks the spec's sha256
and the newest review again, then writes into `.agent/spec-review-input/`: `spec.json` (the current
spec), `proposed.json` (the proposed spec) and `edits.json` (the applied edits only, under their
original indices, so with gaps where an edit was refused), all masked when they hold a secret. The
prompt asks it to judge only the edits (against the code they name, the rest of the spec and the
original intent), not to review the whole spec again and not to add findings; it changes no file but
its report. It answers in `.agent/spec-review.json`:

```json
{"verdict":"APPROVE","edits":[{"index":0,"verdict":"ok","note":""}]}
```

Refused as `spec_review_invalid` (`source` `author_check`): a wrong shape (exactly `verdict` and
`edits`, each answer exactly `index`, `verdict` and `note`), a `revise` without a note, APPROVE with a
`revise` or REVISE without one (`schema`); an index missing, unknown or repeated, or the index of a
refused edit (`coverage`); then, in one transaction, a spec changed since the start (`spec_changed`), a
newer spec review (`superseded`), and for an APPROVE a proposed spec that fails the lint again
(`lint`) or a task whose status no longer allows `update-spec` (`status`).

## The result

- **APPROVE**: in one transaction the task's spec becomes the proposed spec, with one `spec_updated`
  event (`source` `author_check`, the run's id, the keys of `task update-spec`), and one `spec_review`
  APPROVE of the new spec (`mode` `confirm`, every criterion `ok`, `applied` true, the streak reset).
  It counts as a spec change after a REJECT, so a rejected `important` or `high` task whose spec was
  replaced this way can be dispatched again.
- **REVISE**: one `spec_review` REVISE of the old spec (`applied` false, the streak + 1); the criterion
  each revised edit serves is `revise`, with one finding per revised edit. The spec stays: edit it by
  hand (`spec review show --proposed-out`, `task update-spec`, `spec review record`) or run `start
  --edit` again.

The task's status is never written. `thoth wait --run RUN --json` reports `verdict`, and the brief
reads `VERDICT: N of M edits revise`.

## Output

`--json`: the keys of `spec review start --json` with `mode` `confirm`, plus `confirms_spec_review_id`
(the edit review) and `proposed_sha256`. MCP: `thoth_spec_review_confirm` (`task`, `profile`, `model`;
`timeout`, `effort`, `reason` optional).

Exit codes: 0 started, 1 refused, 2 wrong usage.
