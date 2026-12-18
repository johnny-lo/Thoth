# Leftover folders

Part of [worktrees](worktrees.md): what a sweep does with a worktree folder git no longer lists, with
folders it moved aside, and with the temporary checkouts of `verify --at-base` and `suite run`.

## Folders git does not list

Each sweep reads git's list of worktrees (`git worktree list --porcelain -z` in the main tree; a git
older than 2.36 is read without `-z`, where a path holding a newline is not matched). A worktree git
lists is only ever removed by git. A folder git does not list is never handed to git:

- **No `.git` entry inside** (no file, folder or link of that name): it is no repository and no
  worktree, and the task's commits are on its branch in the main repository. The sweep deletes it,
  reported as a removal with `head` and `branch` null (`(task T, head unknown)`), unless a removal of
  it failed on record (below).
- **A `.git` entry**: kept as `git_error`, untouched. The only command run in it is a read-only
  `git status --porcelain` to word the detail: git's message, or `git does not list it as a worktree
  of this repository` (a clone or another repository's worktree put there).
- **Git dropped it part way.** When `git worktree remove --force` fails and git no longer lists the
  folder afterwards, git has already deleted its administration and cannot remove the rest; the same
  sweep deletes the folder itself and reports a normal removal. When that delete fails too (a file
  still held open), it is kept as `remove_failed` with both errors, and the record (`git_dropped` true,
  with the exact text of its `.git` file as `git_file`) lets later sweeps delete it once they can, as
  long as its `.git` file is still exactly that text and the folder it names is gone.
- A `remove_failed` record with `git_dropped` false (git still listed the folder after the failure, as
  for a locked worktree) never lets a sweep delete the folder.
- When git's list cannot be read, Thoth deletes nothing itself.

## Moving a folder aside

Thoth deletes such a folder only after moving it, whole, out of its worktree path into `removing/` in
the repository's worktrees directory, named `KEY.ID` (KEY the SHA-256 of the worktree path, ID a new
ULID). It checks the moved folder (a real directory, the `.git` rule above, git's list still without
the path), removes the directory links inside as links, and deletes it. When the check, the link walk
or the delete fails, the folder is moved back, never over anything already at the worktree path.
Nothing at the worktree path itself is deleted or changed in place.

- A check that fails: `git_error` at the worktree path, nothing in it changed.
- A delete that fails: `remove_failed` (`git does not list it as a worktree and it holds no .git;
  deleting the directory failed: ...`); later sweeps retry the same way.
- The move aside fails (on Windows a file inside held open or a process working in the folder): the
  folder stays whole at its path, kept as `remove_failed` with `moving it aside ... failed: ` and the
  system's error.
- The move back fails (something is at the worktree path by then): the folder stays under its aside
  name, kept with `path` the aside folder and a detail naming the worktree path it came from.

Before a sweep looks at a worktree path it finishes every aside folder of that path, oldest first.
A sweep killed at any moment leaves the folder whole at its path or under one aside name, and the
next sweep goes on from there.

For a folder kept under an aside path: inspect it, the worktree path it came from and the `detail`
before you act. When the worktree path is taken or the reason is unclear, keep the contents of both;
do not delete either by hand. Once the worktree path is free, the next `thoth worktrees prune` moves
the folder back, or deletes it when it now passes its check. An empty `removing` folder may stay.

## Windows file locks

A file held open (an editor, a dying process) or a process working in the folder makes
`git worktree remove --force` fail, and stops Windows from renaming or deleting the folder. Git either
refused before touching anything (kept as `remove_failed` with git's message; the next sweep tries
again) or stopped part way (handled as above). A check a killed `thoth verify` started can still be
running in the worktree; the first sweep after it ends deletes the folder. Release the handle or wait
out a passing blocker such as a virus scan, then run `thoth worktrees prune` from the main working
tree.

**What is left for you** is a folder kept as `git_error` that git does not list: it has a `.git` entry
the rule does not accept (no removal failed on record, the record says git still listed it, its `.git`
is not the file the record saw, the folder that file names exists, or it is a repository of its own),
or its record does not allow deleting it, or its check after the move failed for the cause its detail
names. Look at the folder, its `.git` entry and the detail first: it may be someone's clone or a
worktree whose registration was removed. Delete it only once you know nothing in it is needed; when
unsure, move it somewhere else instead.

## Leftover baseline checkouts

`thoth verify RUN --at-base` and `thoth suite run` check out a commit in
`THOTH_HOME/repos/REPO_ID/baseline-worktrees/NAME` and remove it when they return. Each checkout has
an owner record `baseline-holds/NAME.hold`, locked by its command while it runs and released however
it ends. The start of those two commands and every `worktrees prune` look at each entry:

- the record's lock is free: the command is gone, so the checkout and its git registration are
  removed (`made_by` `suite_run` or `verify_at_base`);
- `in_use`: its command still runs, or the record cannot be opened; never touched;
- `remove_failed`: still there after the attempt, or it could not be looked at (`reading PATH failed:
  ERROR`); the record stays and the next sweep tries again;
- `no_owner_record`: a Thoth-shaped checkout git lists with no record, from an older thoth that may
  still run in it; never touched. Once none runs, remove it with `git worktree remove --force PATH`;
- `not_thoth_checkout`: anything else in the folder; never touched.

None of this writes an event or changes `ok` or the exit code of `worktrees prune`.
