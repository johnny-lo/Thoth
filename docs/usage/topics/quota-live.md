# Quota: live readings

Part of [quota](quota.md). With the switch `live-quota` on, Thoth asks the official CLIs how much quota is
left. Turning it on is the human's choice (`thoth config set live-quota on`, in a terminal). Thoth opens no
credentials: each CLI uses its own login. No query opens a conversation or uses model quota.

Only two things ask:

- `thoth profile usage --refresh`: every account (or the one named), agy, codex and Claude Code. It is
  refused inside a run (`THOTH_RUN_ID` set) and while the switch is off.
- `thoth recommend`, by itself, before it ranks: agy and codex accounts that are not `logged_out` and whose
  newest reading is missing or more than 10 minutes old. Claude Code is never asked by itself: asking too
  often is answered with an error, each question starts a whole claude, and its runs record readings
  anyway. Launches and the status page never ask, and a pipeline only through the `recommend` it runs.

Accounts are asked one after another in id order. A query waits for the CLI at most
`live-quota-timeout-ms` (default 30000, `THOTH_LIVE_QUOTA_TIMEOUT_MS`), from `recommend` at most 10 seconds;
then the CLI and what it started are ended. A codex or Claude Code account with a queued or running run is
skipped (`skipped_live_run`): the question could disturb the worker's own session files.

A failed, slow or skipped query keeps the last reading and the exit code 0. `profile usage --refresh`
prints `refresh PROFILE: STATUS: ERROR`; `recommend` prints `warning: live quota refresh for PROFILE
failed: ERROR; ranking with the previous reading`, only without `--json`. A successful reading is stored
and used from then on.

| account | what Thoth runs |
|---|---|
| agy | `agy -p /usage --output-format json`; needs agy 1.1.11 or newer |
| codex | `codex app-server --listen stdio://` with the account's `CODEX_HOME`, asking for its rate limits; codex marks this command as experimental |
| Claude Code | `claude -p /usage --output-format stream-json --verbose --no-session-persistence --model haiku --strict-mcp-config` with the account's `CLAUDE_CONFIG_DIR`, and without `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`, which would replace its login |

The programs are the settings `agy-bin`, `codex-bin` and `claude-bin`.

**By hand in Git Bash**, `claude -p /usage` and `agy -p /usage` must be started with `MSYS_NO_PATHCONV=1`:
otherwise Git Bash turns `/usage` into a path and it becomes a real prompt. Thoth's own calls are not
affected.

## What is kept

- **agy**: one window per quota bucket that names itself and gives the fraction left, with its group.
- **codex**: the five-hour and weekly windows of the general limit, and whether codex allows ordinary
  usage. When the newest live answer says it does not, is at most 24 hours old and newer than the newest
  session file, the account counts as exhausted and the readouts say `ordinary usage not allowed`. Its tier
  is kept too.
- **Claude Code**: only the windows. The session limit is `five_hour` and the weekly one `seven_day`; any
  other is `KIND:NAME`, for example `weekly_scoped:Sonnet`, so the same model limit can appear twice, once
  under the name a run reported. The answer's other fields are not kept. Claude Code's format for this is
  not documented and has been seen with version 2.1.296.

## When a query fails

`error` says why:

| account | `error` | meaning |
|---|---|---|
| all | `could not run ... from THOTH_..._BIN: ...` | the program was not found or did not start |
| all | `timed out` | no answer in time |
| all | `no quota windows`, or for agy `no quota buckets` | an answer without a usable number |
| agy | `not signed in` | agy asked to sign in |
| agy | `not JSON`, `reported status S`, `did not answer /usage; agy 1.1.11 or newer is required` | an old or changed agy |
| agy, Claude Code | `exited with code N: ...` | with the start of its stderr |
| codex | `app-server answered with error CODE: MESSAGE` | for example when signed out |
| codex | `codex app-server exited with code N before answering` | or closed its output |
| Claude Code | `claude reported an error: ...` | for example `Not logged in` |
| Claude Code | `claude did not answer /usage locally; a model turn may have run` | an old Claude Code took it as a prompt |
| Claude Code | `claude's /usage answer has no usage_report; a newer Claude Code is needed ...` | update Claude Code |
| Claude Code | `claude could not read the plan's usage ...` | signed out, no subscription, or a login without the right scope |
| Claude Code | `claude printed no result line`, `claude reported no usage rows` | an unexpected answer |

`live-quota` also lets `thoth models` and `thoth recommend` read old agy model lists again
([models](../commands/models.md)). Hooks and plugins in a Claude account's own settings may still run
while it answers.
