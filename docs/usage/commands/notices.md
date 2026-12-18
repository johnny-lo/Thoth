# thoth notices

```
thoth notices [--json]
thoth notices close NOTICE --reason TEXT [--json]
```

Lists what waits on the commander or the human in every registered repository: each pipeline stop
that needs someone to decide, with what to decide and the commands to run. A notice opens when a
pipeline stops waiting on the commander or the human, and closes when a new pipeline starts for its
task, when the task is closed, or with `thoth notices close`. Nothing is sent outside Thoth: no
notification and no other program.

## Who a stop waits on

`thoth pipeline show --json` has `stop.waits_on` (`commander`, `human` or `nobody`) and `stop.what`,
one sentence naming the decision (null when nobody has to act); the `pipeline_stopped` event has
`waits_on` too. `attempts_exhausted`, `stuck` and `spec_review_stalled` wait on the human, `stopped`
and `task_cancelled` on nobody, every other stop reason on the commander. A stop that waits on nobody
opens no notice.

## The notice

| key | meaning |
|---|---|
| `notice_id` | the pipeline id |
| `task_id`, `pipeline_id`, `repo` (the repository's root), `repo_id` | where it is |
| `waits_on`, `what`, `stop_reason` | who decides, and what |
| `next` | the stop's next steps as the pipeline gave them |
| `opened_at` | RFC 3339 |
| `headline` | one sentence of at most 200 characters naming the task, who it waits on and what |
| `next_commands` | the commands among `next`: the whole restart command, other `thoth` and `git` items without their trailing note, a stopped run's recovery commands; an item such as `read PATH` stays only in `next` |

The `notice_opened` event's detail is this object.

## notices

Lists the open notices of every repository registered in `THOTH_HOME`, oldest `opened_at` first
(equal times by id), reading each repository's database read-only. It gives the same list from any
directory, inside or outside a repository, and creates or removes no file.

`--json`: `ok`, `notices` (the objects above), `headline` (how many wait on the commander and how many
on the human) and `next_commands` (the first command of each notice, in order; `[]` when nothing is
open). Without `--json` each notice is listed with one `next:` line per `thoth` or `git` item.

## notices close

Closes one open notice in its repository, from any directory, with a `notice_closed` event whose
`reason` is the trimmed, masked TEXT. `NOTICE` is its id or a prefix that matches one notice.

| flag | what it does |
|---|---|
| `--reason TEXT` | why nobody needs to act on it any more; required |
| `--json` | print the result as JSON |

`--json`: `ok`, `notice_id`, `closed` (true), `headline` and `next_commands` (`[]`).

Refused, exit 1, nothing written: `THOTH_RUN_ID` is set (a notice is closed by the commander, not by a
run); a missing or blank `--reason`; no notice matches (`no notice NOTICE`) or several do
(`ambiguous`); the notice is already closed.

## The notices folder

Each open notice is also a file `THOTH_HOME/notices/NOTICE_ID.json` holding the object, masked, in one
folder for every repository, so another tool can watch what waits without opening a database. The
databases are the record of which notices are open; the folder is a copy:

- a stop writes the file inside the transaction that records the notice, and removes it again when
  that transaction fails;
- a close removes the file only after its `notice_closed` is committed, so an interrupted close leaves
  the notice open with its file;
- every notice change of a repository, and every recorded `pipeline start`, first repairs that
  repository's files: a file whose notice is not open is removed, a missing one is written back.

So `thoth notices` is the exact list; the folder can lag for a moment. Opening or closing a notice
never changes the exit code or output of the command that did it. The status page of `thoth report`
starts with a "Waiting" section listing the open notices, rewritten after each pipeline stop and each
`thoth notices close`. No MCP tool lists or closes notices.

Exit codes: 0 done, 1 refused, 2 wrong usage.
