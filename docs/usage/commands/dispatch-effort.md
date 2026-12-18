# thoth dispatch: model and effort

Part of [dispatch](dispatch.md). The same rules hold for `review start`, `review confirm`,
`spec review start` and `spec review confirm`, except what each keeps from an earlier run (below), and
for `resume` where noted.

## What you must give

- `auto` is refused: `--profile auto`, `--model auto` or `--effort auto` (the last two in any letter
  case, with spaces around) exits 1 before the task's status, the profile or the model is checked;
  the message names
  `thoth recommend --role ROLE --task TASK`.
- The first dispatch of an attempt needs `--model` and `--effort`. A rework after a REJECT is a new
  attempt, so it needs both too.
- `--effort` may be left out only for a model without an effort setting (haiku; nothing is sent), an
  agy model whose name ends in its level, or an agy model agy refused `--effort` for on this profile.
- A reroute in the same attempt (the attempt already has an implementer run) keeps the newest
  implementer run's model and requested effort for whatever you leave out, and `warnings` says what
  was kept from which run. A kept model is refused, naming `--model`, when the new profile's harness
  differs from that run's.
- `review start` keeps, the same way, the values of the newest reviewer run of the attempt under
  review; the first review of an attempt needs both flags.
- `spec review start`, `spec review confirm` and `review confirm` keep nothing: they need `--model`
  and `--effort` every time (`--effort` with the exceptions above).
- A missing `--model` or `--effort` exits 1 before anything is written, naming the missing flag(s);
  `review confirm` without `--model` is wrong usage instead and exits 2.

## Effort

Thoth sends the level as the harness's own setting, lowered to what the model supports: the highest
supported level below the request, else the lowest supported one. The run's spec stores it under
`launch` as `effort_requested`, `effort` (sent, null when none) and `effort_note`; a `launch` key in
the task's own spec is ignored. `thoth resume` reuses the stored values and takes no `--effort`.

| harness | how it is sent | supported levels |
|---|---|---|
| claude-code | `--effort LEVEL` after `--model` | `sonnet`, `opus`, `fable` and their current full names: `low` to `max`; `claude-opus-4-6` and `claude-sonnet-4-6` without `xhigh`; haiku none; `ultra` is lowered to `max` |
| codex | `-c model_reasoning_effort="LEVEL"` after `-m` | the account's `models_cache.json` |
| antigravity | agy's `--effort LEVEL` after `--model` | `low` to `max`; `ultra` is lowered to `max` |

`effort_note` (also in `warnings`) is null only when the level is confirmed and sent as given. It says
so when the level was lowered, when the model or harness has no effort setting (nothing sent), or when
Thoth cannot tell what the model supports (a Claude model not in Thoth's table, a codex account
without `models_cache.json`): the level is then sent as given. The level recorded is the one sent; if
the harness lowers or ignores it again, Thoth cannot see that.

### agy models

- A name that ends in `-low`, `-medium`, `-high`, `-xhigh` or `-max` (trimmed, any letter case, for
  example `gemini-3.8-flash-high`) is that level: no `--effort` flag is ever sent for it, `effort` is
  recorded as that level, and a different `--effort` is lowered to it with a note.
- Any other name sends `--effort`. When agy answers `--effort is not supported for model "M"`, the
  runner relaunches at once without it, in the same run (not counted as a retry), writes an
  `effort_refused` event and stores `effort` null with the note `agy refused --effort LEVEL for MODEL;
  sent without an effort`.
- From then on that model takes no effort on that profile only: every launch sends none, `--effort`
  may be left out, and a given one is recorded as requested and not sent. `thoth models` shows it as
  `no_effort`; `thoth profile forget-model PROFILE MODEL` clears it.

## Model rules

**claude-code.** The aliases `haiku`, `sonnet`, `opus` and `fable` and full `claude-*` names. When a
run's result says `api_error` `model_requires_usage_credits`, the run ends `failed` (not a quota stop,
`error_text` starting `model unavailable on this account: `), the profile stays `active`, and a
`model_unavailable` event is written. From then on launches of that model on that profile are refused
(`profile ID cannot run model 'MODEL': ...`) until the account's tier changes, which the login check of
the next launch notices, or until `thoth profile forget-model PROFILE MODEL`.

**codex.** A codex model such as `gpt-5.6-luna` (Thoth knows `gpt-6-astra`, `gpt-5.6-sol`,
`gpt-5.6-terra`, `gpt-5.6-luna` and `gpt-5.5`). A Claude name exits 1 with the codex models listed.
`--allowed-tools` does not apply to codex. The same rule applies to `resume`.

**antigravity.** The account's own model list is the rule. The four Claude aliases, an empty name and
every codex model are refused at once, the error listing the profile's stored list (or `no model list
stored; run thoth profile check ID`). Then, right after the login check has read and stored the list
(`agy models`), a model outside it exits 1:
`profile ID runs antigravity, and 'MODEL' is not in its model list (read at TIME): ...`. Both sides are
trimmed and compared without regard to letter case; the name sent is the one given. With no list at all
the launch goes ahead and `warnings` gains `no model list for ID; model MODEL was not checked`.
`resume` has no login check and uses the stored list only.

## Where the choice is recorded

`dispatch --json` and each `runs[]` entry of `status TASK --json` show `model`, `effort_requested`,
`effort` and `effort_note`; the `launch_choice` and `run_started` events carry the first three.
`launch_choice`'s `inherited` says whether the model and the effort were kept from the previous run of
the attempt.
