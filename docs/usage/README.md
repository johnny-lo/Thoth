# Using thoth

One file per command under `commands/`, one per cross-command topic under `topics/`.
`thoth help COMMAND` prints a command's help; `submit`, `decision`, `transcript` and
`records` work too but are not in `thoth help`'s list. The `--json` contract is
[docs/adapter-usage.md](../adapter-usage.md); MCP: [docs/mcp.md](../mcp.md).

The loop, in order ([in detail](README-loop.md)):

```
thoth init
thoth task create -f spec.json --title "uploader retry"
thoth dispatch TASK --profile claude-a --model sonnet --effort high
thoth wait TASK
thoth evidence list TASK
thoth review start TASK --profile codex-a --model MODEL --effort high --json
thoth wait --run REVIEW_RUN
thoth review show TASK
```

Errors that belong to no single command:

| message | what to do |
|---|---|
| `... is not inside a git repository` | go to the repository; `thoth status` without a task works anywhere |
| `repo ID is not initialised; run thoth init in PATH` | run `thoth init` there |
| `id prefix must be at least 6 characters` | an id is the full id or a unique prefix of 6 or more characters |
| `ambiguous id prefix, matches: ...` | type more characters |
| `no id matches 'ID'` | the id is not in this repository |
| `found the old state directory ...`, `AGENTCTL_HOME is set but THOTH_HOME is not` | [coming from agentctl](topics/coming-from-agentctl.md) |

Exit codes: 0 done; 1 refused or failed, with `error: ...` on stderr (`{"ok": false, "error": "..."}`
with `--json`); 2 wrong usage, always plain text; 3 a wait that timed out.

## Setup

- [init](commands/init.md): register a repository
- [setup](commands/setup.md): guided setup in a terminal
- [doctor](commands/doctor.md): read-only health check
- [config](commands/config.md): read and change settings, store the API keys
- [config list](commands/config-list.md): every setting
- [demo](commands/demo.md): one scripted round, no account needed

## Tasks and runs

- [The loop in detail](README-loop.md): spec, waiting, where things are stored
- [task create](commands/task-create.md): the spec file, where a task starts
- [task](commands/task.md): show, update-spec, close, accept, result
- [task batch-review](commands/task-batch-review.md): leave a small task to a batch review
- [dispatch](commands/dispatch.md): start an implementer run; refusals, timeouts
- [dispatch: model and effort](commands/dispatch-effort.md): what to give, how effort is sent
- [dispatch: rework, gates and handoff](commands/dispatch-rework.md): after a REJECT, spec review gate
- [status](commands/status.md): open tasks, one task's runs, the plain line
- [status: reading the outcome](commands/status-outcome.md): each status, next steps
- [events](commands/events.md): the event log and its cursor
- [events: event kinds](commands/events-kinds.md): every kind Thoth writes
- [events: evidence, review and pipeline events](commands/events-review.md): their details
- [wait](commands/wait.md): block until a task or run ends
- [cancel](commands/cancel.md): stop a run
- [resume](commands/resume.md): continue a run
- [submit](commands/submit.md): file a result.json by hand
- [notices](commands/notices.md): what waits on the commander or the human
- [worktrees prune](commands/worktrees.md): remove finished worktrees, merged branches

## Evidence and review

- [evidence](commands/evidence.md): list and show the captured evidence, who opened what
- [evidence: diff rows](commands/evidence-diff.md): where a diff starts, protected changes, inline tests
- [verify](commands/verify.md): run the approved checks on a run; refusals, output
- [verify: baseline](commands/verify-base.md): `--at-base`, failures the base has too, scoped checks
- [verify: shells and fingerprints](commands/verify-shells.md): how a check runs, which file runs
- [checks](commands/checks.md): add, approve, list, remove; a spec's checks
- [checks protect](commands/checks-protect.md): protect and unprotect file patterns
- [suite](commands/suite.md): the whole suite on the main line before pushing
- [review start](commands/review-start.md): launch a reviewer; modes, refusals, output
- [review start: the report](commands/review-start-report.md): review.json, verdicts, required checks
- [review start: the prompt](commands/review-start-prompt.md): what a reviewer is told, the review standard
- [review start: reviewers](commands/review-start-reviewers.md): Claude, codex and agy, research source checks
- [review confirm](commands/review-confirm.md): confirm a reviewer's fix
- [review confirm: the fix](commands/review-confirm-fix.md): edit mode, the fix's bounds, verifying it
- [review show](commands/review-show.md): the verdict, opened evidence, what to merge
- [review show: after a REJECT](commands/review-show-triage.md): triage routes, rework, stuck
- [review reopen](commands/review-reopen.md): review the same candidate again
- [review record](commands/review-record.md): record a review made outside Thoth
- [review packet](commands/review-packet.md): all a reviewer needs in one document
- [spec lint](commands/spec-lint.md): fixed checks of a spec file, the errors
- [spec lint: warnings](commands/spec-lint-warnings.md): the warnings
- [spec review](commands/spec-review.md): the document, the gate, record and show
- [spec review start](commands/spec-review-start.md): launch a spec reviewer, the consistency check
- [spec review start --edit](commands/spec-review-edit.md): a reviewer's edits to the spec
- [spec review confirm](commands/spec-review-confirm.md): the author's check of those edits

## Accounts, models and pipelines

- [profile](commands/profile.md): list, check, set-config-dir, forget-model, set-shared
- [profile add](commands/profile-add.md): register a folder by hand
- [profile login](commands/profile-login.md): log in and register
- [profile usage](commands/profile-usage.md): last known quota
- [recommend](commands/recommend.md): account facts
- [recommend: models](commands/recommend-models.md): scores
- [models](commands/models.md): model lists
- [models: scores](commands/models-scores.md): sources
- [report](commands/report.md): status page
- [retro](commands/retro.md): repeated findings
- [pipeline start](commands/pipeline-start.md): flags
- [its steps](commands/pipeline-start-steps.md): retries
- [its REJECTs](commands/pipeline-start-reject.md): spec review
- [pipeline new](commands/pipeline-new.md): new task
- [pipeline](commands/pipeline.md): show, stop
- [pipeline defaults](commands/pipeline-defaults.md): lists
- [watch](commands/watch.md): wait for a stop
- [records](commands/records.md): shared folder
- [decision](commands/decision.md): add
- [transcript](commands/transcript.md): a run's steps
- [hook](commands/hook.md): internal

## MCP and panel

- [mcp](commands/mcp.md): flags, limits, refusals
- [mcp tools](commands/mcp-tools.md): commands, parameters
- [guide](commands/guide.md): print the commander guide

## Topics

- [Setup](topics/setup.md): a new machine
- [Coming from agentctl](topics/coming-from-agentctl.md): an old state directory
- [Platforms](topics/platforms.md): Windows, Linux, macOS
- [Troubleshooting](topics/platforms-troubleshooting.md): odd runs
- [Worktrees](topics/worktrees.md): where a run's worktree and branch live, when they go
- [Leftover folders](topics/worktrees-leftovers.md): folders git no longer lists, baseline checkouts
- [Harnesses](topics/harnesses.md): how each CLI is run, the tool lock, Claude Code
- [Codex](topics/harnesses-codex.md): codex workers and reviewers
- [Antigravity](topics/harnesses-antigravity.md): agy workers, reviewers and its tool lock
- [Evidence rules](topics/evidence-rules.md): why a delivery is refused, what evidence proves, limits
- [What the worker is told](topics/evidence-rules-prompt.md): the delivery rules in the worker's prompt
- [Verify and checks](topics/verify-and-checks.md): approving, choosing and running checks; protected files
- [This repository's checks](topics/verify-and-checks-repo.md): the two test groups, tests-no-db
- [Quota](topics/quota.md): stops, reserve
- [Live readings](topics/quota-live.md): quota queries
- [Secrets](topics/secrets.md): masking
- [Panel](topics/panel.md): `/thoth`
