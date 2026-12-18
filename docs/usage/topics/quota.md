# Quota

Each account has quota windows, such as five hours and a week, that its runs use up. Thoth reads how much
is used, says which accounts can take work, and parks an account whose run stopped on quota. It never
picks an account and never waits for a reset: you dispatch again on another one.

## Where the numbers come from

Commands read what is already on disk, so every number is as of the last reading:
[profile usage](../commands/profile-usage.md) shows the windows and
[recommend](../commands/recommend.md) judges them. How to ask the CLIs for live numbers is in
[live readings](quota-live.md).

- **Claude Code**: for each window, the newer of the last live reading and the newest rate-limit warning
  any run of that account recorded, in every registered repository.
- **codex**: the newest reading of the general limit in the account's `sessions/` files, or the last live
  one when that is newer. Limits of single models (`extra_buckets`) are shown apart and never decide.
- **agy**: only live readings. Its quota comes in groups, such as `Gemini Models`, each with its own
  windows; the model decides which group counts.

A window whose reset time has passed counts as 0%. At 95% or more, not yet reset, an account is
`exhausted`; with no reading, or none in the last 24 hours, it is `unknown`.

**The reserve.** `thoth config set quota-reserve-percent N` (a person, in a terminal) keeps the last N
percent of every deciding window for you. Every launch on an account past it (`dispatch`, `resume`,
`review start`, `review confirm`, `spec review start`, `spec review confirm`) exits 1 before anything is
written, naming the window, when it was read and when it resets, and the ways out. A launch never
refreshes quota: an account without a current reading, or whose quota cannot be read, goes ahead with a
warning.

## When a run stops on quota

The run and its task become `interrupted` with reason `quota`, and the account is parked: its status
becomes `rate_limited`. The worktree, the commits and the session are kept. For agy, Thoth records which
group the model belongs to, when a live reading tells (`parked_group`); models of another group can still
be launched.

Do not wait for the account and do not resume on it. `thoth status TASK` names the accounts that still
have quota; dispatch again on one:

```
thoth dispatch TASK --profile PROFILE --model MODEL --effort LEVEL --reason TEXT
```

That is a new run in the same attempt and worktree, with a handoff for the new worker; on an account of
the same harness you may leave out the model and effort to keep them. [pipeline start](../commands/pipeline-start.md)
moves to the next entry by itself. Only when no account has quota, wait, and then
`thoth resume RUN` goes on in the same session; the command that was cut off has no output, so the worker
is told to look at the files and run it again. `dispatch` and `resume` set the task `running` before they
return, so `thoth wait` right after either of them waits.

**Parking blocks nothing.** A launch on a parked account goes ahead and only warns that the run may be
interrupted at once. The account becomes `active` again when:

- a `dispatch`, `review start` or `spec review start` finds that its window has reset since it was parked;
- `thoth profile check PROFILE` succeeds. It does not check the window: use it when you know it reset.

A model the account cannot use (a Claude run told that the model needs usage credits) is not a quota stop:
the run ends `failed`, the account is not parked, and the launch commands refuse that model there
([models](../commands/models.md)).

## When a run ends for another reason

**Logged out.** After a plain failure, a crash or a temporary problem, Thoth runs the account's login
check once; it uses no quota. Only when the CLI itself says it is not logged in, the run becomes
`interrupted` with reason `auth` and the account `logged_out`. `recommend` then lists it as not eligible, and
launches refuse it while its check fails. `thoth profile login PROFILE`, `thoth profile check PROFILE`, or a launch
whose check passes clears it; then `thoth resume RUN` goes on in the same session.

**A temporary problem**, such as an overloaded service or a lost connection, is tried again by the runner
in the same run: after 30 seconds and after 2 minutes, at most twice, only while the wait ends before the
run's `--timeout`. It continues the session when there is one; a reviewer, or a run whose CLI failed
before naming a session, starts over. Meanwhile the run stays `running` and `thoth cancel` works. Only when
the last try fails the same way is it `interrupted` with reason `transient`; resume it. The account stays
as it was. The run's last `status_change` event says how it went: `retries`, and `retry_stop`
(`exhausted`, `timeout`, `cancelled`, `launch_error` or null) with `retry_error`. An error that also
speaks of a quota is a quota stop.

What each stop asks of you is in [reading the outcome](../commands/status-outcome.md).

## What a run costs

After each Claude Code or codex run, Thoth records the percentage points its five-hour and weekly windows
moved (`run_quota`; never for agy). They are an estimate: codex reports whole percents, and other
work on the account moves the windows too. A reading is `reliable` false when another run of the account
overlapped (or that could not be checked) or the account is marked shared. Mark an account you also use
yourself with `thoth profile set-shared PROFILE on`; a person does this, never an agent. Its runs then never count in
the averages of `thoth models`, and in `thoth recommend` only when no reliable run exists, marked
`estimate_reliable` false.

Tokens are kept per kind; a kind the harness did not report is null:

| harness | input includes the cached part | total |
|---|---|---|
| Claude Code | no | input + cache read + cache write + output |
| codex | yes | input + output; cache writes are kept but not added |
| agy | as agy reports it; cache write never reported | input + output |

Reasoning tokens are part of the output everywhere, so a total counts no token twice. A resumed Claude run
adds each result to the sum; codex and agy report totals of the whole conversation, so the newest replaces
the earlier one.

## Tier and login name

Thoth keeps each account's subscription tier (Claude from its login check, codex from a live reading, agy
none) and the part of its login email before the `@`, never the whole email. The tier shows in brackets
after the id, as `claude-a (Max)`; commands and `--json` ids use the bare id. A check that reports neither keeps
the old value. Until a tier is known the profile's `--label` stands in, else only the id shows. The login
name shows in `thoth doctor`, `thoth setup`, the status page and the panel only.
