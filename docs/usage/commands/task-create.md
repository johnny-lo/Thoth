# thoth task create

```
thoth task create --file SPEC.json [--title TITLE] [--base REF] [--json]
```

Creates a task from a spec file and prints its id. The task starts `queued`, at a fixed commit: the
one `--base` names, or the HEAD of the worktree the command runs in. Nothing runs until you
`thoth dispatch` it. The other `task` subcommands are in [task](task.md); a small task that needs no
review of its own is marked with [task batch-review](task-batch-review.md) before its first dispatch.

| flag | what it does |
|---|---|
| `--file`, `-f` | the spec, a JSON object (below) |
| `--title` | the title; without it, the first line of `goal` |
| `--base REF` | where the task starts: any name that resolves to a commit (a branch, a tag, a full or short sha, `HEAD~1`), resolved in the current directory |
| `--json` | print the result as JSON |

## The spec

| key | required | meaning |
|---|---|---|
| `goal` | yes | one non-blank sentence |
| `acceptance_criteria` | yes | non-empty array of strings, each written `"AC1: ..."`; the prefix before the colon is the id a review must use, and without one the ids are `AC1`, `AC2`, ... by position |
| `constraints`, `non_goals`, `excluded_alternatives` | no | arrays of strings |
| `risk` | no | `low`, `normal` (default), `important` or `high` |
| `checks` | no | ids of approved checks (`thoth checks`), each `[a-z0-9_-]{1,32}`, no duplicates, none blank |
| `task_type` | no | `code`, `research`, `review`, `docs` or `mechanical`; null is the same as leaving it out |
| `difficulty` | no | `low`, `normal` or `high`; null is the same as leaving it out |
| `batch_reviews` | no | only with `task_type` `review`: full ids of the waiting tasks this [batch review](task-batch-review.md) judges |
| `read_first` | no | files relative to the repository root, `/` between folders, in the order the implementer should read them; `[]` is the same as leaving it out |

`task_type` and `difficulty` are labels: Thoth picks nothing by them and records them as written in
each `launch_choice` event. `task_type` `research` gives the worker web tools (see
[harnesses](../topics/harnesses.md)); `docs`, `research` and `review` make a document task, which can be
taken with `thoth task accept` instead of a review. When `read_first` is not empty, every implementer
prompt lists the paths in a `## Read first` section; reviewer prompts and the resume prompt do not.

An `important` or `high` task needs a spec review APPROVE of its current spec before its first
dispatch (`thoth spec review record` or `thoth spec review start`), or `dispatch --skip-spec-review`.

## Where it starts

- Without `--base`: the HEAD of the worktree the command runs in (a linked worktree's own HEAD). To
  work on a long-lived branch, run the command in a worktree that has it checked out, or pass
  `--base feature` from anywhere.
- The task stores the full sha as `base_commit`; a branch that moves later does not move the task.
- `base_branch` is REF when it is exactly a local branch name, else null (a sha, a tag, `origin/x`,
  `main~1`); without `--base`, the branch checked out in the current worktree, null on a detached
  HEAD. `task show --json` gives it back. Thoth never merges: the finished `thoth/TASK/aN` branch goes
  back into `base_branch` by hand.
- Every worktree of the repository shares one task list; the state is always the main worktree's.

## Checks before anything is written

Each of these exits 1 and writes nothing (no task, no event, no worktree cleanup):

1. The file cannot be read, or the spec breaks a rule of the table above (a bad `checks` list, a
   `task_type` or `difficulty` outside its values, the error listing the allowed values).
2. Any line, string value or object key of the spec, or the title, looks like a secret: the error
   starts `refusing: the spec contains what looks like a secret` (or `the title contains`) and names
   the kinds, field paths and line numbers, never the value.
3. `thoth spec lint` finds an error, judged at the commit the task starts from: the error starts
   `spec lint: N blocking problem(s): ` and lists each as `RULE (LOCATION): MESSAGE`. A `checks` id
   missing from a catalogue that has checks is the error `unknown_check`; a malformed `read_first` is
   `read_first_invalid`, a bad `batch_reviews` `batch_reviews_invalid`.
4. `--base` names no commit (an unknown name, a tree or blob, blank, or a value starting with `-`):
   the error starts `--base ` and contains REF as given.

## Output

`--json` prints `ok`, `task_id`, `status` (`queued`), `base_commit`, `base_branch`, `title`,
`warnings`, `headline` and `next_commands`. Without `--json` it prints `TASK  queued  TITLE`, and each
warning goes to stderr as `warning: ...`.

`warnings`, in this order, `[]` when there is nothing to say:

- `check X is not approved yet; approve it with: thoth checks approve --reason "WHY"`, for a listed
  check that is in the catalogue but not approved, or any listed check while the catalogue is empty;
- for `important` or `high` risk, `risk RISK: a spec review APPROVE of this spec is required before
  the first dispatch; ...`;
- `worktree cleanup failed: ...` or `worktree cleanup skipped: CAUSE` (below);
- one `spec lint: RULE (LOCATION): MESSAGE` per lint warning, for example `read_first_missing` for a
  `read_first` file that is not in the start commit.

The `task_created` event records `title`, `risk`, `base_commit`, `base_branch`, `base_ref` (REF as
given, null without `--base`), the criterion count, `task_type`, `difficulty` and `spec_sha256`.

## Cleanup after creating

After the task is created, the command removes the clean worktrees of every finished task and deletes
their merged local branches (never those of a `review_deferred` task), as `thoth worktrees prune` does
(see [worktrees](../topics/worktrees.md)). It is skipped when `THOTH_RUN_ID` is set or the current directory
is inside the worktrees directory. Only a failed or skipped sweep shows, as a warning; the exit code
does not change.

Exit codes: 0 created, 1 refused, 2 wrong usage.
