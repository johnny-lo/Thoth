# thoth recommend: models, scores and usage

Part of [recommend](recommend.md). What `--json` says about each account's models, and how the text
output shows it. Nothing here ranks or picks; a cell without a fact is null, never a guess.

## The models of an account

`models` is what `thoth models` lists for the account, in its order, without the models a run proved
the account cannot use. Those are in `models_excluded`, `{model, seen_at, reason, run_id}`. Each row:

| key | meaning |
|---|---|
| `model` | the model to pass to `--model` |
| `names` | its names for matching: for claude-code the model its newest run on this account reported, without a trailing `-YYYYMMDD` (`[]` before the alias has run); for codex and agy the slug and the display name |
| `no_effort` | null, or `{seen_at, run_id, effort, reason}` when agy refused `--effort` for it on this account; the model stays usable |
| `agent_arena`, `artificial_analysis`, `ai_stupid_level` | the matching rows of that table, or null |
| `usage` | Thoth's usage rows of this account and model, `[]` without a run |

**Matching.** A name is split into a base and an effort: a name ending in `)` loses its last
parenthesis, and the effort is the word `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or `ultra`
in it. Bases are compared lowercase with every run of other characters as one `-`, and must be
identical; no prefix or similarity counts. When the account's own name has an effort, the row's must be
the same. Codex slugs carry no effort, so every effort variant of the model is listed; a table row's own
name is in the cell.

`unmatched` lists `{profile_id, model, names, missing}` for every model that a present table did not
match; `missing` names those tables.

## The score tables

A cell holds rows of the filtered tables, which `--tables` sends whole in `tables`. Thoth keeps only the
rows of organizations with an account registered here: each profile's provider, and for an agy account
the owners of its `claude-`, `gpt-` and `gemini-` models. Nothing is ranked.

| table | row | source |
|---|---|---|
| `agent_arena` | `model_name`, `organization` (only in `tables`), `effort`, `score`, `score_ci_lower`, `score_ci_upper`, `rank`, `observation_count`, `signals` | Agent Arena's main board in its rank order, CC BY 4.0. `signals` has `{score, rank}` per `agent_*` subset board listing the same name; subset scores compare neither with each other nor with the main board |
| `artificial_analysis` | `name`, `effort`, `intelligence_index`, `coding_index`, `agentic_index` | Artificial Analysis: cite the source; the data stays on this computer and must not be forwarded |
| `ai_stupid_level` | `name`, `degraded` (status not `good`, or trend `down`), `observed_at` | AI Stupid Level: cite the source |

Each table also has `source` (`name`, `url`), `license` (`text`, `url`), `filtered` (a sentence saying
what was kept), `present`, `fetched_at`, `age_hours`, `stale` (no cache, or 48 hours old or more) and
`rows` (`[]` without a cache); Agent Arena also `sha` and `publish_date`.

## Usage rows

Thoth's own usage, one row per role, effort and task type, over this computer's runs and the
[shared records](records.md) of the others, each run once. `--role implementer` counts implementer runs,
`--role reviewer` reviewer and spec reviewer runs, in rows of their own `role`. No verdicts are sent: the
external tables say how good a model is, and a model without history must not lose by it.

| key | meaning |
|---|---|
| `role`, `effort`, `task_type` | the run's role, the effort sent, and the spec's task type |
| `machines`, `runs`, `completed` | where the runs were, how many, and how many completed |
| `tokens_avg` | average tokens per run, null when all are 0 |
| `quota_points_avg`, `quota_points_weekly_avg` | average share of the five-hour and weekly window one run used, from this computer's runs only (another computer's account of the same name may be another subscription) |
| `quota_runs`, `quota_runs_unreliable` | the runs behind `quota_points_avg`, and the unreliable ones |
| `estimate_reliable` | false when only unreliable readings exist or the account is marked shared: the number is then not a run's own |
| `runs_left`, `runs_left_window` | the share left until 95% in the current `five_hour` and `seven_day` windows divided by the average, rounded down; the smaller of the two, and its window. 0 for an exhausted account; null when neither can be computed, and always for agy |

Reliable readings win: unreliable ones are averaged only when a row has no reliable one at all.

`usage_other_models` holds `{model, usage}` for usage of models not in `models` any more. With
`--compact` each model keeps `model`, `names` and `no_effort`, and `usage_other_models` is `[]`.

## The text output

With `--task`, one line first: `task TASK: attempt N, rejected K time(s); last implementer run RUN:
PROFILE MODEL effort E (VERDICT)`, or `task TASK: no runs yet`; `--role reviewer` adds `last reviewer
run ...`. Then one block per account, a blank line between them:

```
codex-a (Plus)  openai / codex  ineligible exhausted  five_hour 96% used, resets TIME
  reasons: five_hour: 96% used, resets TIME; five_hour is at least 95% and has not reset; 0 live run(s)
  model    AA I/C/A         Arena #rank score   ASL      tokens avg  quota/run 5h/7d  runs left
  MODEL-A  71/61/- (xhigh)  #3 1500.5 (max) +1  no data  52000       3.00%/0.40%      0 five_hour
  no match: MODEL-A (MODEL-A, Model A): ai_stupid_level
  other: MODEL-B 3 run(s) (not in the list now)
  models read at TIME
```

- The first line: the id with its tier or label, and `shared` when marked; provider and harness;
  eligibility; quota state; each window, `NAME reset, counts as 0%` once it has reset, or `no quota
  reading`. `reasons:` shows only for an ineligible account.
- The model table: `AA I/C/A` the first matching row's three indexes, `Arena` its rank and score, `ASL`
  `ok` or `degraded`; an effort in brackets, `+N` for N more rows. The last three columns come from the
  usage row with the most runs, `unreliable` when its points are not its own, `(+K rows)` when there are
  more. An empty cell reads `no data` (`無資料` with `THOTH_LANG=zh-TW`); every other word is English.
  `no models listed` replaces the table when there is none.
- Below it: `unavailable: MODEL since TIME: REASON`, `no effort: MODEL since TIME`, `no match: MODEL
  (NAMES): TABLES` (`no name yet; run the alias once` for a Claude alias that has not run), `other:`,
  `models read at` and `note:`.

After the accounts, one line per table (`NAME: N row(s) (filtered), fetched TIME`, or `NAME: not
cached`), and last `full filtered tables: add --tables --json; nothing above picks for you`.
