# Worktrees and branches

Where a run's worktree and branch live, and when Thoth removes them. The command that removes them by
hand is [worktrees prune](../commands/worktrees.md); what Thoth does with folders git no longer lists
is in [leftover folders](worktrees-leftovers.md).

## Where they live

A task's worker works in its own git worktree under the state folder,
`THOTH_HOME/repos/REPO_ID/worktrees/TASK-aN`, on the branch `thoth/TASK/aN` (N is the attempt).
`thoth status TASK --json` gives the path as `runs[].worktree`.

- Attempt 1 starts from the task's `base_commit`; a rework attempt starts from the previous attempt's
  candidate. Another run of the same attempt reuses the worktree and its commits.
- A reviewer reads a detached worktree `TASK-aN-review`; a spec reviewer `TASK-spec-review`, reused
  by each `spec review start` until the task is finished. A reviewer's fix goes on
  `thoth/TASK/aN-fix`.
- `.agent/` and `.agents/` (the result, evidence index, handoff and agy hook files) are listed in the
  repository's `.git/info/exclude`, so they never reach `git status`, the diff or the commit.

Thoth never merges. Merge the finished branch into the task's `base_branch` (`thoth task show TASK
--json`) yourself; when that is null, you decide where it goes.

## When worktrees go

Only a task that is `pass`, `cancelled`, `accepted`, `merged_outside`, `batch_rejected` or
`review_deferred` and has no `queued` or `running` run qualifies.
The worktrees of every other status stay, because a rework or a resume continues in them. Its
worktrees are removed by:

| sweep | what it covers |
|---|---|
| the runner, right after a run ends with its task `pass`, `cancelled` or `merged_outside` | that task's worker and spec review worktrees; the review worktree stays for whoever reads the review |
| `review record`, after a PASS | that task's worker and spec review worktrees; one `removed worktree PATH` or `kept worktree PATH: REASON` line each |
| `task close`, `task accept`, `task create` | every finished task of the repository, review worktrees too |
| a `thoth verify` that ends, when the task is now finished and no other verify runs there | its task's worktrees |
| `thoth worktrees prune` | every finished task, plus branches and leftover checkouts |

No sweep runs when `THOTH_RUN_ID` is set (a worker must not remove other tasks' worktrees) or when
the command's current directory is inside the worktrees directory.

A worktree is removed only when all of these hold; otherwise it is kept, with a reason:

| check | kept as |
|---|---|
| it lies under this repository's worktrees directory | `outside_worktrees_dir` |
| no running `thoth verify RUN` is using it | `verify_running` |
| `git status --porcelain` shows nothing outside `.agent/` and `.agents/` | `uncommitted_changes` (the detail lists up to 20 lines) |
| some local branch contains its HEAD | `unreachable_head` |
| every directory link inside (a `node_modules` junction, say) can be removed as a link, never its target | `link_unremovable` |
| git commands on it work, and git lists it as a worktree | `git_error` |
| `git worktree remove --force` succeeds | `remove_failed` (git's message) |

Removing a directory never deletes its branch, and Thoth never deletes a commit or runs `git gc`. A
directory already gone is skipped; every sweep runs `git worktree prune`, so git forgets it.

**Uncommitted changes.** Commit them on the task's branch, delete them, or drop them with the directory
by `git worktree remove --force PATH`. Thoth never forces a dirty directory away.

**A verify in progress.** A plain `thoth verify RUN` holds its worktree with an operating-system file
lock, so a sweep keeps it as `verify_running`; a killed verify holds nothing. Each worktree also has a
lock file in the state folder's `verify-holds/` that a sweep takes before removing it, waiting at most
5 seconds (`a thoth verify is taking its hold on this worktree`).

## Branches

`thoth worktrees prune` and `task create` look at every local branch named exactly `thoth/TASK/aN`
or `thoth/TASK/aN-fix` of each finished task, with or without a worktree, and delete one only when
its work is in the task's base branch:

- its tip is an ancestor of the base branch: `git branch -d`, checked against the base, not against
  what the main tree has checked out (`merged_by` `ancestor`);
- or `BASE..BRANCH` holds no merge commit and `git cherry BASE BRANCH` marks every commit `-`, already
  applied by a cherry-pick or rebase: `git branch -D` (`merged_by` `cherry`).

A `review_deferred` task keeps its branches, also when its work is in the base branch
(`waits_for_batch_review`): the [batch reviewer](../commands/task-batch-review.md) reads the candidate from
them. Otherwise the branch is kept: `branch_checked_out` (a worktree still has it), `no_base_branch` (the
task started on a detached HEAD, or the base branch is gone), `branch_unmerged` (work the base lacks,
a merge commit on the branch, or an inconclusive check, with a detail), `branch_is_a_base` (another
task was created from it), `branch_delete_failed` (git's message). Remote branches and base branches
are never deleted; a kept branch is yours to merge or delete. `task close`, `task accept`,
`review record` and the runner leave branches alone.

## One sweep at a time

Every sweep first takes the repository's sweep lock, `sweep.lock` in its state folder, an
operating-system lock released when the process ends however it ends. A sweep that finds it held
tries for at most 5 seconds, then skips, looking at and recording nothing. CAUSE is `another worktree
sweep of this repository is running` or `could not take the sweep lock: ERROR`:

- `worktrees prune` refuses with exit 1;
- `task close` and `task accept` report `worktrees` `{"removed":[],"kept":[],"error":"skipped: CAUSE"}`;
- `task create` adds the warning `worktree cleanup skipped: CAUSE`;
- `review record` prints `warning: worktree cleanup skipped: CAUSE`, `thoth verify`
  `thoth: warning: worktree cleanup skipped: CAUSE`;
- the runner writes `worktree sweep skipped: CAUSE` to the run's `runner-error.log`.

Their own work, exit codes and other keys do not change; a later sweep handles what was skipped.

## Events

Each removal writes `worktree_removed`, each kept directory `worktree_kept`, but only once per path and
reason: a directory kept again for the same reason writes nothing new. Branches work the same way.
`thoth events --task TASK` and `thoth worktrees prune --json` show what waits for you.

## After removal

`thoth verify RUN` on a removed worktree exits 1 with `the worktree for run ... is gone`: run it with
`--at-base`, or run the checks in the main working tree after merging. `thoth checks approve --run RUN`
fails too (on Linux with `No such file or directory`); run it in the merged main working tree instead.
`thoth task result TASK --run RUN` still prints the delivery.
