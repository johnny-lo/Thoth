# thoth worktrees prune

```
thoth worktrees prune [--json]
```

Removes the clean worktrees of every `pass`, `cancelled`, `accepted`, `merged_outside`, `batch_rejected`
or `review_deferred` task of the repository, worker, review and spec review alike, deletes those tasks' local branches that are already merged into their
base branch, and lists what it removed and kept. Run it from the main working tree whenever you like,
and after every merge. Commits and evidence are never touched. When and how worktrees go, and what
each kept reason means, is in [worktrees](../topics/worktrees.md).

`--json` prints the result as JSON.

## What it does

1. Takes the repository's sweep lock (waiting at most 5 seconds).
2. Removes the leftover temporary checkouts of `thoth verify --at-base` and `thoth suite run` whose
   command is gone (`baseline_sweep`), also when no task is finished.
3. For each finished task with no `queued` or `running` run: removes each of its worktrees that lies
   under the repository's worktrees directory, has no uncommitted change outside `.agent/` and
   `.agents/`, has its HEAD on some local branch and is not in use by a running `thoth verify`.
   Directory links inside are removed as links first, never their targets; then
   `git worktree remove --force`.
4. Runs `git worktree prune`, and deletes each finished task's `thoth/TASK/aN` and
   `thoth/TASK/aN-fix` branches whose work is already in the task's base branch. A `review_deferred`
   task keeps them all until its [batch review](task-batch-review.md) settles it.

Each removal and each newly kept worktree is a `worktree_removed` or `worktree_kept` event; each
deleted or newly kept branch a `branch_deleted` or `branch_kept` event (see
[event kinds](events-kinds.md)).

## Output

`--json`:

| key | meaning |
|---|---|
| `ok` | false when a worktree was kept for `remove_failed` or `git_error` |
| `removed` | each `task_id`, `path`, `kind` (`worker`, `review`, `spec_review`), `head`, `branch` (null when detached or unknown), `task_status` |
| `kept` | each `task_id`, `path`, `kind`, `reason`, `detail`, `task_status` |
| `tasks_checked` | finished tasks with no live run |
| `removed_branches` | each `task_id`, `branch`, `tip`, `merged_by` (`ancestor` or `cherry`) |
| `kept_branches` | each `task_id`, `branch`, `reason`, and `detail` only for a failure |
| `baseline_sweep` | `removed` (`path`, `made_by` `suite_run` or `verify_at_base`, `run_id`), `kept` (`path`, `reason`, `detail`), `error` |
| `headline`, `next_commands` | for each worktree kept with uncommitted changes, `git -C PATH status --short` |

Without `--json`: one summary line, then `removed KIND PATH (task T, on branch B)` (or `detached at
SHA`, `head unknown`), `kept KIND PATH (task T): REASON - DETAIL` (for uncommitted changes: commit or
discard them, or run `git worktree remove --force PATH`), `deleted branch ...`, `kept branch ...`,
and the baseline lines `removed baseline PATH (left by suite run)` or `kept baseline PATH: REASON`.

Kept worktree reasons: `outside_worktrees_dir`, `uncommitted_changes`, `unreachable_head`,
`git_error`, `remove_failed`, `link_unremovable`, `verify_running`. Kept branch reasons:
`branch_checked_out`, `no_base_branch`, `branch_unmerged`, `branch_is_a_base`,
`branch_delete_failed`, `waits_for_batch_review`. Kept baseline reasons: `in_use`, `remove_failed`, `no_owner_record`,
`not_thoth_checkout`.

## Exit codes

- 0: done, whatever else was kept (`link_unremovable`, `verify_running`, any kept branch or baseline
  checkout included).
- 1: a worktree was kept as `remove_failed` or `git_error` (the output is still printed); or a
  refusal, which changes nothing and prints nothing on stdout:
  - `THOTH_RUN_ID` is set (a run must not remove other tasks' worktrees);
  - run from inside the worktrees directory: `run worktrees prune from the main working tree, ...`;
  - another sweep of the repository holds the sweep lock for more than 5 seconds: `another worktree
    sweep of this repository is running; run thoth worktrees prune again once it has ended`, or
    `could not take the sweep lock: ERROR`.
- 2: wrong usage.

## Platforms

On Windows a file held open in a worktree (an editor, a process still running there, a virus scan)
makes the removal fail: the worktree is kept as `remove_failed` and the next prune tries again. Close
the handle or let the process end, then run `thoth worktrees prune` again. See
[worktrees](../topics/worktrees.md).
