# The Thoth panel

The Claude Code plugin ([docs/mcp.md](../../mcp.md)) brings a panel to Claude Code. Type `/thoth` to open
it. Other MCP clients have no panel and keep using the tools and the skill.

## What it shows

The panel shows the repository the session is in, in five sections sorted by who has to act:

- **Needs you**: only what you must do yourself. With the decisions plugin installed and cards waiting,
  one row says how many; otherwise "none".
- **Commander is on it**: tasks in review, unverified, interrupted, failed or rejected with no run queued
  or running, for your commander (the Claude session that dispatches work). Each has **Ask the commander**,
  which sends your session a short message naming the task and its status, never a login name;
  **Open report**, which runs `thoth report --open`; and **Watch worker**. A failed, interrupted,
  unverified or rejected task also has **Close task** and **Dispatch again**. After the tasks, each check
  waiting for approval (never approved, or changed since) has a row without a button: the commander
  approves it with a reason the reviewer sees, or you run `thoth checks approve` in a terminal.
- **In progress**: tasks queued or running, and every task with a live run (`live_run` in
  `thoth status --json`), whatever its status. While a review runs the line reads
  `● TITLE under review · ACCOUNT · MODEL`, while a spec review runs `● TITLE spec under review · ACCOUNT · MODEL`.
  A worker that stopped sending heartbeats is marked "may be stuck". Each task has **Watch worker**, and a
  task with a live run **Cancel**.
- **Account quota**: every registered profile, with the share of each quota window left and when it
  resets; one that ran out is red. An account is written `claude-a (alice, Max)`: the part of its login
  email before `@` from `thoth profile list --json`, then its tier or `--label` from `plan_label` of
  `thoth profile usage --json`, each only when known. Traditional Chinese writes `claude-a（alice，Max）`.
  Accounts are written this way everywhere in the panel and its notifications.
- **Decision table**: one line, how many runs the table holds, from how many computers, how many launches
  there were in the last 7 days and how many of them had no reason, with **Open decision table**, which
  runs `thoth report --open --section decision-table`.

**Watch worker** opens a second pane with what the newest run of the task is doing: the files it read, the
commands it ran (and any exit code but 0), the files it wrote, what the worker said, errors and how it
ended. It updates with the panel and stops when you close it; for an Antigravity account it says it is not
available.

While anything is running, with the commander or needing you, a line above the prompt shows how many tasks
are running (a review counts), how many are with the commander (waiting checks too), how many things need
you and the account with the least quota left, with an **Open panel** button. It is hidden when there is
nothing to show; what other plugins draw there stays, under it.

Each Claude Code window on the repository notifies once when a task goes into review, passes, is rejected,
becomes unverified, fails or is interrupted, and when an account runs out of quota. Events already there
when the panel first loaded under this Claude Code config folder are not announced; a window opened later
announces what happened since a window last looked.

## Cancel, close and dispatch again

Each takes two presses. The first changes nothing: under the task's line it shows a sentence and two buttons,
first **Yes, …**, then **Back**. Pressing **Yes, …** runs the command at once; **Back** runs nothing.

- **Cancel**, on a task with a live run. For a worker the sentence is
  `Stop the run of TITLE? This is final: the task becomes cancelled and cannot be dispatched again; redoing it needs a new task.`;
  for a review, `Stop the review of TITLE (ACCOUNT, MODEL)? The task stays in review; the commander can start the review again.`;
  for a spec review, `Stop the spec review of TITLE? The task stays where it was; the spec review can be started again.`
  **Yes, cancel** runs `thoth cancel RUN --json` for the run live at the first press.
- **Close task**, on a failed, interrupted, unverified or rejected task waiting on the commander, not on a
  task in review:
  `Close TITLE? It becomes cancelled and drops out of the list; it cannot be dispatched again.`
  **Yes, close** runs `thoth task close TASK --reason "closed from the Thoth panel" --json`.
- **Dispatch again**, on the same tasks. The first press reads `thoth status TASK --json` and takes the
  newest implementer run's account, model and effort. Without one, a notification says to ask the
  commander. When that run stopped on used-up quota or a logged-out account, the panel shows its
  `next_step` and only **Back**. Otherwise:
  `Dispatch TITLE again on ACCOUNT with MODEL, effort EFFORT, the same as its last run? A new run starts and uses that account's quota.`
  (without the effort part when the run had none). **Yes, dispatch again** runs
  `thoth dispatch TASK --profile PROFILE --model MODEL --effort EFFORT --reason "dispatched again from the Thoth panel: same profile, model and effort as run RUN" --json`,
  without `--effort` when the run had none. The panel never picks another account, model or effort.

The command runs in the task's repository. When it exits 0 a notification says `Cancelled: TITLE`,
`Closed: TITLE` or `Dispatched again: TITLE`; otherwise it shows thoth's error, for example a dispatch
refused by the login check. After 60 seconds it says
`thoth did not answer in time; the panel will show what happened`. The panel refreshes right after. An
open sentence goes away, running nothing, when the task leaves its section, its live run changes or the
panel reloads; pressing **Yes, …** again while the command runs does not run it twice.

The panel never approves checks and never makes a first dispatch.

## Refreshing

The panel refreshes 10 seconds after a refresh that listed a task in progress, 60 seconds after any other,
and at once when you type `/thoth` or send a message. For 15 minutes after each message or tool call of the
session, it also runs `thoth status --json` alone every 3 seconds while the last refresh worked and listed
nothing in progress, and refreshes at once when that lists a task in progress. So a task started from this
window or another shows, in the line above the prompt too:

- within seconds while the 3-second checks run;
- at the next 10-second refresh when the last refresh listed a task in progress;
- at the next 60-second refresh when nothing was in progress and this session had no message or tool call
  for 15 minutes, or when the last refresh failed.

A refresh runs `thoth status --json`, `thoth profile usage --json`, `thoth events --since N --json`, and at
most once a minute, but always on `/thoth`, `thoth checks list --json`, `thoth models --json` and
`thoth profile list --json`; when that last fails, accounts are written without names, and when
`checks list` fails the panel keeps the checks it last read. With a run pane open it also runs
`thoth status TASK --json` and `thoth transcript RUN --offset N --json`. `/thoth` typed during a refresh
makes one more right after it; **Watch worker** pressed while another worker is being read waits for that.

Outside a git repository the panel still opens. A yellow line says the folder is not a repository, that
the tasks of every repository are shown, and that dispatching needs a session in a repository. Each task
line ends with its repository's name and its commands run there. `thoth checks list` and `thoth events`
are not run, so no check is listed and no event announced; the rest works as usual.

## Settings

Three settings are changed in `/config`: `language` (`en`, the default, or `zh-TW`), `thoth_home` (when
set, passed to `thoth` as `THOTH_HOME`) and `thoth_bin` (the `thoth` executable; empty means the one on
`PATH`). When `thoth` cannot be found, the repository is not initialised, or `thoth status` fails, the
panel shows a yellow line saying what to do.
