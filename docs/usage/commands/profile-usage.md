# thoth profile usage

```
thoth profile usage [ID] [--refresh] [--json]
```

Shows the last known quota windows of every profile, or of one. Without `--refresh` it only reads what
is already on disk and starts no program. It opens no credentials.

| argument | meaning |
|---|---|
| `ID` | only this profile; left out, every profile, sorted by id |
| `--refresh` | first ask the official CLIs for live numbers |
| `--json` | print one JSON object |

## Where the numbers come from

- **claude-code**: the rate-limit warnings of runs in all registered repositories, and the last live
  reading; for each window the newer one counts.
- **codex**: the newest session file with a reading below the profile's `sessions/` folder, or the last live reading
  when that is newer. Only the account's general bucket counts; per-model buckets are listed apart.
- **antigravity**: the last live reading only.

## --refresh

It needs the setting `live-quota`, which a person turns on ([settings](config-list.md)), and it is
refused inside a run. One profile after another, it starts `claude -p /usage`, `codex app-server` or
`agy -p /usage` with the profile's own login, and stores what they answer. Each gets
`live-quota-timeout-ms` milliseconds (default 30000).

A codex or claude-code profile with a queued or running run is skipped. A query that fails keeps the
previous reading. Either way the exit code is 0, and the result of each profile is printed as
`refresh ID: STATUS`.

`thoth recommend` also asks codex and agy by itself while `live-quota` is on and their reading is more
than 10 minutes old. Claude Code is asked only by `--refresh`.

## --json

`profiles`, then `headline` and `next_commands` (`[]`), and with `--refresh` also `refresh`:
`[{profile_id, status, error}]`, with `status` `refreshed`, `skipped_live_run`, `failed` (`error` says
why) or `unsupported`.

Each entry of `profiles`:

| key | meaning |
|---|---|
| `profile_id`, `provider`, `harness` | as registered |
| `status` | `active`, `rate_limited` or `logged_out` |
| `live_runs` | queued and running runs of this account in all registered repositories; a `running` run whose runner process is gone does not count |
| `windows` | the quota windows below; `[]` when there is no reading |
| `extra_buckets` | a codex profile's other buckets, `[{limit_id, limit_name, windows}]`; `[]` for the others. Information only |
| `quota_state` | `exhausted`: a window is at least 95% used and has not reset, or codex says ordinary usage is not allowed. `unknown`: no reading, or the newest is more than 24 hours old. Else `ok` |
| `peak_percent` | the highest use among the windows that have not reset; null unless `ok` |
| `newest_observed_at` | the time of the newest reading, or null |
| `quota_group` | for agy, the model group `quota_state` is about (the one with the most left); else null |
| `parked_group` | for a `rate_limited` profile, the agy group it was parked for, when recorded; else null |
| `usage_not_allowed_at` | for codex, the time of the live reading that says ordinary usage is not allowed: at most 24 hours old and newer than the newest session file; else null |
| `plan`, `plan_label` | the subscription tier, and the text shown in brackets after the id, or null |

Each window:

| key | meaning |
|---|---|
| `name` | such as `five_hour` or `seven_day` |
| `used_percent` | 0 to 100 |
| `resets_at` | when it resets, or null |
| `observed_at` | when it was read |
| `source` | `thoth_events`, `codex_rollout`, `codex_app_server`, `agy_usage` or `claude_usage` |
| `group` | the agy model group, or null |
| `reset_since_observed` | true when `resets_at` has passed, so the percentage is out of date |

Times are RFC 3339 in UTC. The text output shows the windows in one block per profile, and a line
`ordinary usage not allowed (codex app-server, read at TIME)` when that applies.

## Exit codes and refusals

- 0: printed, also when a refresh failed or was skipped for some profiles.
- 1: an unknown `ID`; no `global.db` yet (no profile was ever registered); `--refresh` while
  `live-quota` is off or inside a run (`THOTH_RUN_ID` set).
- 2: wrong usage.

The command is the same on Windows and Linux.
