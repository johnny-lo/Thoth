# thoth models

```
thoth models [--refresh] [--json]
```

Lists every registered account's models, whether a run proved the account cannot use one, each model's
external scores, and how Thoth's runs with it went. The score sources are in
[models: scores](models-scores.md).

| flag | what it does |
|---|---|
| `--refresh` | fetch the external score tables now, with `curl`; without it the caches are read |
| `--json` | print one JSON object |

It works from any directory and reads Thoth's databases without writing to them, except that a model
list just read from agy is stored.

## Where the models come from

| harness | `models_source` | the list |
|---|---|---|
| claude-code | `fixed_list` | the aliases `haiku`, `sonnet`, `opus` and `fable`, not confirmed per account; `models_seen_at` null |
| codex | `codex_models_cache` | the account's `models_cache.json`: the models codex shows in its picker, in codex's order; `models_seen_at` its `fetched_at`, else the file's time. A `note` when the file is missing or unreadable |
| antigravity | `agy_models` | the list its last login check read from `agy models`; `models_seen_at` when. A `note` says to run `thoth profile check PROFILE` when no list is stored yet or it is 24 hours old or more |

**agy lists are read again** by `thoth models` (with or without `--refresh`) and `thoth recommend`,
with `live-quota` on and outside a run, for every agy account that is not `logged_out` and whose list is
missing, empty or 24 hours old or more. It is the `agy models` login check of `thoth profile check`,
one account after another by id, each within the smaller of `live-quota-timeout-ms` and 10 seconds,
stopping agy included. `agy` runs in a container of its own for its whole process tree (a Job Object on
Windows, a process group on Linux): once agy has exited, or when the last fifth of the limit (at most
its last second) begins, whatever still runs in it is killed, and Thoth waits until it is gone. A process
that leaves the process group on Linux (`setsid`) is not stopped. A list another command stored meanwhile
is kept.

A re-read that fails, times out, says `Please sign in` or lists no model keeps the stored list, and the
exit code stays 0. When agy cannot be stopped within the limit, the accounts after it are not read (`not
read: the agy models of PROFILE could not be stopped`). Codex and Claude lists are not re-read.
`dispatch`, `review start` and `spec review start` read agy's list at their own login check.

## A model the account cannot use

When Claude Code answers that a model needs usage credits (for example a small plan asked for Fable),
the run ends `failed` with `error_text` `model unavailable on this account: ...`. It is not a quota stop:
the account is not parked. Thoth records the model as unavailable there, and `dispatch`, `review start`,
`spec review start` and `resume` refuse it on that account, naming the models it can still use. The
record ends when the account's plan changes, or with `thoth profile forget-model PROFILE MODEL`.

An agy model that refused `--effort` on an account is marked `no effort`: it stays usable, and launches
send it no effort. `forget-model` clears that too.

## The text output

`score cache: PATH`, one `records:` line when `records-dir` is set, a `scores: NAME URL` line per source
with a cache, a `stale:` line per source whose cache is missing or 48 hours old or more with what to do,
and an `auto-refresh:` line naming the sources this call refreshed. Then per account its title line,
`models read at TIME`, its note, and one line per model: its score, `Thoth runs N reviewed N PASS N
REJECT N`, `may have degraded`, `unavailable since TIME: REASON`, `no effort since TIME`; below it its
Artificial Analysis rows and one line per effort, task type and difficulty. PASS and REJECT counts are
for the human and are in no `--json`: judge models by the external tables.

## --json

| key | meaning |
|---|---|
| `source`, `cache` | AI Stupid Level, and its cache: `path`, `present`, `fetched_at`, `refreshed`, `age_hours`, `stale` |
| `external` | `artificial_analysis` and `agent_arena`, each with `source` and `cache`; the first also `unmatched_profile_models`, the second `sha` in its cache and `boards` |
| `auto_refresh`, `model_list_refresh` | what this call refreshed, see [models: scores](models-scores.md) and [recommend](recommend.md) |
| `records` | `dir`, `machine`, `files` (`{name, machine, lines, skipped_lines}` per other computer's file) and `error`, see [records](records.md) |
| `profiles` | one entry per account, below |
| `decision_table` | the table of the status page, below |
| `headline`, `next_commands` | `thoth models --refresh --json` when a cache is stale, `thoth profile check PROFILE --json` when a note names it |

A profile: `profile_id`, `provider`, `harness`, `models_source`, `note`, `models_seen_at`, `models`. A
model: `model`, `display_name`, `score_name` (the name scores are looked up by), `score`,
`may_have_degraded`, `aa` (null or `{rows}`), `unavailable` (null or `{seen_at, reason, run_id}`),
`no_effort` (null or `{seen_at, run_id, effort, reason}`), `thoth` (`implementer_runs`, `reviewed`) and
`thoth_breakdown`.

`thoth_breakdown` has one entry per `effort`, `task_type` and `difficulty` of implementer runs, this
computer's and the shared records': `implementer_runs`, `completed`, `reviewed`, the summed
`input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens` and
`total_tokens` (an unreported kind counts 0), `quota_points` and `quota_points_weekly` with
`quota_runs` and `quota_runs_weekly` (reliable runs only), `quota_runs_unreliable` and `machines`.

`decision_table`:

- `rows`, one per model, account, task type and effort (difficulty merged): `implementer_runs`,
  `reviewed`, `tokens`, `tokens_avg`, the quota points with their averages, `quota_runs_unreliable` and
  `machines`. An account is never merged with another: quota points are a share of that account's window;
- `choices`, every run of every role, newest first: `run_id`, `machine`, `task_id`, `task_title`,
  `attempt`, `role`, `started_at`, `profile`, `model`, `effort_requested`, `effort`, `task_type`,
  `difficulty`, `risk`, `previous_run`, `reason` (the `--reason` given, or null) and `status`;
- `summary`: `runs`, `machines`, `rows`, `choices`, `choices_recent` and
  `choices_recent_without_reason` (the last `recent_days`, 7).

## Exit codes

0 printed; 1 no `global.db` yet, or `--refresh` failed for a source that needs a key; 2 wrong usage.
