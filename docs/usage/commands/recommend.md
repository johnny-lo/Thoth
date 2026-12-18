# thoth recommend

```
thoth recommend --role implementer|reviewer [--task TASK] [--model MODEL]
                [--tables] [--compact] [--json]
```

Lists, for every registered account, the facts the commander chooses by: whether it can be launched on
now and why, its quota windows, the models it can run with their external scores, and Thoth's own usage
of them. It chooses no profile, model or effort, dispatches nothing and changes no profile's status.
The models, scores and usage are in [recommend: models](recommend-models.md).

| flag | what it does |
|---|---|
| `--role ROLE` | `implementer` or `reviewer`, required. `reviewer` with `--task` puts accounts of another provider than the task's implementer first, and it counts reviewer and spec reviewer runs as usage |
| `--task TASK` | adds the task's history; a full id or a unique prefix of 6 or more characters, found in any registered repository, also a task without a run |
| `--model MODEL` | the model about to be launched: it selects which agy quota group decides |
| `--tables` | also send the three full filtered score tables in `--json`; the text output is the same |
| `--compact` | with `--json`, keep only `model`, `names` and `no_effort` of each model and empty `usage_other_models`. Not with `--tables`; without `--json` it changes nothing |
| `--json` | print one JSON object |

It works from any directory.

## What it refreshes first

Nothing is refreshed while the switch is off or inside a run (`THOTH_RUN_ID` set), and no refresh ever
changes the exit code. In this order:

1. with `live-quota` on, the quota of agy and codex accounts whose newest reading is missing or more
   than 10 minutes old ([quota: live readings](../topics/quota-live.md));
2. with `live-quota` on, the stored model list of agy accounts when it is missing or 24 hours old or
   more ([models](models.md));
3. with `scores-auto-refresh` on, score caches that are missing or 24 hours old or more
   ([models: scores](models-scores.md)).

A failure keeps the old data. Without `--json` it is one `warning:` line on stderr; with `--json` it is
only in `live_quota_refresh`, `model_list_refresh` and `score_refresh`.

## When an account is eligible

`quota_state` is judged on the deciding windows: for agy the windows of one quota group, for every other
account all its windows (codex's `extra_buckets` never count).

- `exhausted`: a deciding window is at least 95% used and has not reset, however old the reading; or
  codex said ordinary usage is not allowed;
- `unknown`: no reading, or the newest is more than 24 hours old;
- `ok`: otherwise.

The agy group is the one whose description names the `--model`'s family. Without `--model`, or when the
model matches no group or several, it is the group with the lowest use that is not exhausted (the first
when all are), which is only a guess at what a launch will use.

An account is eligible when all of these hold:

- it is `active`; or `rate_limited` and recovered: a window's reset time lies after the newest quota
  stop and has passed (for an account parked for a known agy group, only that group's windows count);
  or `rate_limited` for another agy group than the one `--model` selects;
- `quota_state` is not `exhausted`;
- the quota reserve does not hold it back: with `quota-reserve-percent` N above 0, no deciding window
  is at least 100 minus N percent used without having reset, whatever the reading's age. No reading is
  no block.

A `logged_out` account is never eligible. Each account is judged on its own: a used-up one does not
hold back others of the same provider. `reasons` says every fact, for example:

```
status rate_limited; run `thoth profile check PROFILE`
status logged_out; run `thoth profile login PROFILE`
parked for quota group G; the selected group H is unaffected
parked for quota group G; name a model of another group with --model to use this profile
held back by quota-reserve-percent N: WINDOW is P% used (observed at T), at least Q% and not reset
five_hour: was 52% used at T, reset at R (counts as 0%)
no quota reading yet; run `thoth profile usage --refresh`
```

**Order.** Eligible accounts first: for `--role reviewer --task`, another provider than the newest
implementer run's; then no queued or running run; `ok` before `unknown`; the lower peak use; the profile
id. Ineligible accounts follow by id.

## --json

| key | meaning |
|---|---|
| `role`, `task_id`, `model` | as asked; `task_id` is the full id; null when not given |
| `candidates` | every registered account in the order above |
| `live_quota_refresh`, `model_list_refresh` | `{enabled, skipped, results}`: `skipped` null, `off` or `worker`; `results` one `{profile_id, status, error}` per account that was due, `status` `refreshed`, `failed` or (codex with a live run) `skipped_live_run` |
| `score_refresh` | the shape of `thoth models --json`'s `auto_refresh` |
| `tables` | null without `--tables` |
| `unmatched` | models a present score table did not match |
| `task_history` | null without `--task`, see below |
| `quota_reserve_percent` | the setting, 0 when off |
| `headline`, `next_commands` | one sentence; `thoth profile usage --refresh --json` and `thoth profile check PROFILE --json` when a reason names them |

Each candidate:

| key | meaning |
|---|---|
| `profile_id`, `provider`, `harness`, `plan`, `plan_label` | the account, as in [profile usage](profile-usage.md) |
| `eligible`, `reasons` | above |
| `quota_state`, `peak_percent`, `newest_observed_at`, `quota_group`, `parked_group` | as in profile usage, but judged for `--model`; `peak_percent` only for `ok` |
| `recovered` | a parked account treated as recovered |
| `reserve_blocked` | held back by the quota reserve |
| `windows`, `shared` | its windows as in profile usage; its `profile set-shared` mark |
| `models_source`, `models_seen_at`, `models_note` | as `thoth models --json`'s `models_source`, `models_seen_at` and `note` |
| `models`, `models_excluded`, `usage_other_models` | see [recommend: models](recommend-models.md) |

`task_history`: `attempts` (the highest attempt of any run of the task, a spec review's included; 0
without one), `rejects` (its REJECT reviews, hand-recorded ones included), and `last_implementer` and
`last_reviewer`, null or `{run_id, attempt, profile, provider, model, effort_requested, effort, status,
verdict}`. Nothing says whether to change the model or effort.

## Exit codes

- 0: printed, also when a refresh failed.
- 1: a `--role` other than the two, `--compact` with `--tables`, a TASK that matches no task or several,
  or no `global.db` yet (no profile or repository was ever registered).
- 2: wrong usage, such as a missing `--role`.

The command is the same on every platform, apart from how agy is stopped when its model list is read.
