# thoth spec review start --edit: reviewer edits

Part of [spec review start](spec-review-start.md). A review that comes back REVISE over small, obvious
things (a wrong name, a missing step, a forgotten scope line) would cost a whole new round. With
`--edit` the reviewer may fix those itself, and the spec's author confirms the fixes with [spec review
confirm](spec-review-confirm.md) instead of a full review again. The refusals, the worktree and
`launch_choice` are those of a plain start; `mode` is `edit`.

## The edits

The reviewer still changes no project file and never the spec. Besides judging every criterion it may
list `edits` (always an array; missing or null is stage `schema`). Each edit has exactly these seven
properties, `""` or `0` when one does not apply; one missing or one more refuses the whole review
(stage `schema`, `edits array is malformed: ...`):

| property | meaning |
|---|---|
| `field` | `goal`, `acceptance_criteria`, `constraints`, `non_goals` or `excluded_alternatives` |
| `op` | `replace`, `insert` or `delete`; `goal` and `acceptance_criteria` only `replace`, and a replaced criterion keeps its id |
| `at` | the position from 0, counting the earlier applied edits; an `insert` may be at the list's end |
| `anchor` | for `replace` and `delete`: text that names the entry it changes, below |
| `text` | for `replace` and `insert`: the whole new entry, not blank |
| `criterion` | the id of the criterion the edit serves |
| `reason` | why, not blank |

A change the reviewer is sure of goes in `edits`; a question only the author can answer stays a
finding. With edits the verdict is REVISE, even when every criterion is `ok`; an APPROVE has no edits.

**Anchors.** The anchor and the entries are trimmed and compared literally: case matters, there is no
Unicode normalization and spaces are not folded; a blank anchor names nothing. Any non-empty start of
the entry at `at` names that entry, however short. Otherwise the anchor must occur at exactly one
place across the entries of that field (overlapping places count apart: `zz` is twice in `zzz`), and
names the entry it occurs in, even when `at` is stale; text found twice or nowhere names nothing.
Length is in Unicode characters. The whole entry is replaced or deleted, never only the matched text,
and the recorded `at` is where the anchor resolved.

## What Thoth does with them

The edits are applied in order to the stored spec (a list field it lacks is empty). An edit that
breaks a rule is refused on its own and changes nothing, and the later ones still apply: a field or op
that cannot be used, an anchor that names no entry, an insert past the end, a blank reason or text, a
criterion id that is not the task's or that changed, or a text carrying a mask marker the stored spec
does not have (copied from the masked spec the reviewer read). It is listed in `refused_edits`
(`index`, `field`, `reason`, in input order); the applied edits keep their original indices, so
`edits` may read 0, 2, 4.

The whole review is still refused, with no verdict, for a malformed document or an APPROVE with edits
(`schema`), criteria that do not cover the task's ids (`coverage`), a spec changed while the reviewer
ran (`spec_changed`), or a proposed spec that `thoth spec lint` refuses, for example over 40960 bytes
(`lint`; warnings do not block).

A valid document writes one `spec_review` REVISE whose detail carries `mode` `edit`, the applied
`edits`, `edit_count`, `refused_edits`, `proposed_spec`, `proposed_sha256`, `bytes_before` and
`bytes_after`. When every edit was refused, `edit_count` is 0, there is no proposed spec and nothing is
pending, but the findings stay readable. The task's spec is not touched.

The proposed spec is written from the stored spec read as JSON, unknown keys kept: two-space indent,
LF, one trailing newline, keys in the order `goal`, `acceptance_criteria`, `constraints`, `non_goals`,
`excluded_alternatives`, `task_type`, `difficulty`, `checks`, `risk`, then the others alphabetically.

## Then

`spec review show` says `pending_edits: true`, lists each edit and each refused edit, and
`--proposed-out FILE` writes the proposed spec so you can read it or edit it by hand. `dispatch` of a
gated task says the edits await the author check. Whether to send them to the author at all is the
commander's call, from `edit_count`, `bytes_before` and `bytes_after`: run `spec review confirm`, or
start a full review again when the edits amount to a rewrite.
