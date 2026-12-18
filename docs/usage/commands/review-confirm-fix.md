# thoth review confirm: the reviewer's fix

Part of [review confirm](review-confirm.md). A REJECT whose findings are small does not have to cost a
whole new attempt: in edit mode the reviewer may attach the fix, Thoth applies it apart from the
candidate, the checks run on it, and another model confirms only that fix.

```
thoth review start TASK --profile P --model M --effort E --reason "why this reviewer"
thoth wait --run EDIT_RUN                            # REJECT, pending_fix true
thoth verify EDIT_RUN                                # the approved checks, in the fix worktree
thoth checks approve --run EDIT_RUN --reason "why"   # only if the fix changed a protected file
thoth review confirm TASK --profile P2 --model M2 --effort E2 --reason "why this confirmer"
thoth wait --run CONFIRM_RUN                         # PASS or REJECT
```

## Which reviews

A code task (no `task_type`, or one that is not `docs`, `research` or `review`) is reviewed in edit
mode unless `review start --no-edit` is given; a `docs` or `review` task only with `--edit`; a
`research` task never. While a docs or review task's fix is pending, `thoth task accept` refuses it.

## The reviewer's edits

The reviewer still changes no project file. Its report adds `edits`, always an array (`[]` with no
fix): each `{"path","old","new","criterion","reason"}`, `old` being text that occurs exactly once in
the file as the earlier edits left it (`""` creates a file, with a non-empty `new`), `criterion` an
unmet criterion id or `extra_findings[i]`, `reason` not blank. `edits` missing, null or not an array,
or non-empty with PASS or UNVERIFIED, is `review_invalid` at stage `schema` (task `unverified`).

A REJECT with edits gets them applied in `worktrees/TASK-aN-fix`, a detached checkout of the
candidate, and measured with git against the candidate. The first stage that fails refuses the fix:

1. `worktree`: the reviewer itself changed a project file (staged, unstaged, untracked or ignored) or
   moved HEAD.
2. `edits`: the shape; a `path` must be relative with `/` only, no empty, `.` or `..` part, no
   backslash, colon or NUL, nothing under `.agent`, `.agents` or `.git` in any case, no Windows device
   name and no part ending in a dot or space, no symlink or junction on the way.
3. `apply`: in order, each edit seeing the earlier ones, CRLF compared as LF and kept: `old` not found
   or found twice, a create over an existing file, a replace in a missing file, a file that is not
   UTF-8 text, or no difference at all. One failure rolls every edit back.
4. `size`: every edit's finding is `S` or `M`; every unmet criterion that blocks, and every extra
   finding whose `severity` is not `minor` and whose category blocks or is missing, has an edit. An
   advisory finding, or a minor one, may go without. The refusal names the finding: `unmet criterion
   ID (category CAT) has no edit; ...`. An `L` blocking finding means the task is redone.
5. `behaviour_coverage`: every extra finding whose category blocks or is missing (other than
   `check_not_run`), a minor one included, has an edit, and the review has no `spec_error` finding: a
   fix never answers a spec contradiction.
6. `bounds`: at most 40 changed lines (added plus deleted) in at most 3 files, untracked and ignored
   new files included, no binary file.
7. `spec_file`: no touched file parses as a Thoth spec, before or after.
8. `tests`: an existing test file loses no line; no file loses a line holding `assert`, `#[test]` or
   `#[cfg(test)]`; no `#[ignore]` is added.
9. `protected`: no input of any check and no check-word file.

A fix that fits is committed on `thoth/TASK/aN-fix` (the implementer's branch and candidate are not
touched) and recorded in a `review_fix_applied` event; the REJECT is recorded without a `verdict` and
the task stays `in_review` with `review show`'s `pending_fix` true. A fix that does not fit is
refused (`review_fix_refused` names the stage), the worktree and branch go back, and the REJECT settles
the task as a plain one; when that REJECT also breaks the required-check rule it is `review_invalid`,
reason ending `(its fix was refused at stage STAGE)`, and the task `unverified`.

## Verifying the fix

`thoth verify EDIT_RUN` runs in the fix worktree and records the commit it ran on (`head_commit`,
`head_commit_after`) and whether the tree stayed clean. It does not look at the task type: a spec
whose `checks` is not empty runs only those, otherwise the whole catalogue, and an unapproved check is a
refused row, so the verify is not green. To have a docs task's fix checked by its document checks only,
list those in its spec's `checks`.

A fix that adds lines to an existing test file or changes an inline test region lists them on its
diff evidence (`review fix: git diff ...`, on EDIT_RUN). They need `thoth checks approve --run EDIT_RUN
--reason "WHY"` before `review confirm` starts; an approval of the implementer run does not cover the
fix, nor the other way round.

## Choosing the confirmer

The commander picks it by quota: another provider when one has quota, otherwise another model or
another effort, started at once, with `--reason` saying why. Thoth refuses only the edit review's own
model at the same effort, records whether the confirmer shares the implementer's provider, and picks
nobody. Not adopting the fix at all is a plain `review start TASK --no-edit` of the original
candidate, whose verdict replaces the fix; when that verdict is a REJECT, `dispatch` starts the
rework. A `dispatch` while the fix is pending is no rework: the task is `in_review`, so it keeps the
same attempt.
