# thoth resume

```
thoth resume RUN [--json]
```

Continues an `interrupted` implementer run in its own harness session, on the same profile, with the
same model and launch settings. It starts a new runner and returns at once; the task becomes `running`
again. Use it after `auth` (once the profile is logged in again), `transient` and, once, `crash`;
for a quota stop, dispatch again on another account instead (see
[reading the outcome](status-outcome.md)).

`--json` prints the result as JSON. RUN is a full id or a unique prefix of 6 or more characters.

## What it reuses

- The session: Claude Code `--resume SESSION`, codex `exec resume THREAD`, agy `--conversation ID`,
  the id the harness reported when it started (see [harnesses](../topics/harnesses.md)).
- The run's stored `launch` settings: the same `--effort` again, or none for a model whose effort is
  carried by its name or that agy refused `--effort` for on this profile. Nothing is chosen anew, and
  `resume` takes no `--effort`.
- The stored `--allowed-tools` and `--timeout`.

The runner retries a transient failure up to twice inside the run before the run is `interrupted`
with reason `transient`; a resumed run again retries up to twice.

## Refusals

Each exits 1 and changes nothing:

- a reviewer or spec reviewer run: reviews cannot be resumed; start a fresh one with
  `thoth review start` or `thoth spec review start`;
- a run that is not `interrupted` (`failed` included: dispatch the task again, which writes a handoff
  file);
- a run with no session id, or that never started (for example an agy run whose unknown model failed
  before agy named its conversation);
- its profile is gone, or now points at another configuration folder than the run used (the
  conversation is not there): dispatch again instead;
- the model rule of the harness, with the stored agy model list only (no login check runs; with no
  stored list `warnings` gains `no model list for ID; model MODEL was not checked`), and a model the
  Claude account refused;
- the quota reserve of [dispatch](dispatch.md) for the run's profile, task and model; with no current
  reading it goes ahead and `warnings` gains a note;
- the task is `pass`, `cancelled`, `accepted` or `merged_outside`
  (`resume needs a task that is not pass, cancelled or accepted, nor merged_outside`);
- another run of the task is `queued` or `running`;
- a later implementer run of the same attempt has started (a re-dispatch or handoff): the message
  names the later run and says its work was `continued`; dispatch the task again instead;
- a running pipeline owns the task.

## Output

`--json`: `ok`, `run_id`, `task_id`, `harness_session_id`, `runner_pid`, `warnings`, `headline` and
`next_commands` (the `thoth wait --run` command for the run). Without `--json`: `resuming RUN with session ID (runner pid
P)`, and each warning on stderr as `warning: ...`.

`warnings` also names each approved check of the task's current spec whose program Thoth did not find on
the PATH the resumed worker inherits from this command, or says that PATH could not be determined; the
run is resumed all the same (see [programs the worker will not
find](../topics/verify-and-checks.md#programs-the-worker-will-not-find)).

Exit codes: 0 resumed, 1 refused, 2 wrong usage. The command is the same on every platform.
