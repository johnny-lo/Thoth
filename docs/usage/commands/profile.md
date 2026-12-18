# thoth profile

```
thoth profile add ID --provider P --harness H --config-dir DIR [--label L] [--json]
thoth profile list [--json]
thoth profile check ID [--json]
thoth profile set-config-dir ID DIR [--json]
thoth profile forget-model ID MODEL [--json]
thoth profile set-shared ID on|off [--json]
```

A profile is one account of one CLI (its harness), with its own configuration folder. Profiles are
stored in `global.db`, for all repositories. Three subcommands have their own page:
[profile login](profile-login.md), the usual way to add an account, and
[profile usage](profile-usage.md), its quota. Registering a folder you logged in to yourself is
[profile add](profile-add.md).

Every subcommand takes `--json`. Exit codes: 0 done, 1 refused or failed (for `check`, also not
logged in), 2 wrong usage. A refusal changes nothing.

## profile list

Prints one line per profile: id with its label, provider, harness, status, folder, and `shared` when
marked so. `--json` prints `profiles`, `[]` when there are none, each with:

| key | meaning |
|---|---|
| `profile_id`, `provider`, `harness`, `config_dir` | as registered |
| `account_label` | the `--label` text, or null |
| `status` | `active`, `rate_limited` or `logged_out` |
| `shared` | set by `profile set-shared` |
| `plan`, `plan_seen_at` | the subscription tier last seen (lower case) and when, or null |
| `plan_label` | the text shown in brackets after the id: the tier, else the label, else null |
| `login_name`, `login_name_seen_at` | the part of the login email before `@`, and when it was seen, or null |

The tier and login name come from the login checks of `profile check`, `profile login`, `dispatch`,
`review start` and `spec review start`; codex's tier comes from a live quota query. The whole email is
never stored. A check that does not report one keeps the stored value.

## profile check

Asks the profile's CLI whether it is logged in: `claude auth status --json`, `codex login status` or
`agy models`. It uses no model quota.

- Logged in: it stores the tier, the login name and, for agy, the account's model list, and it sets a
  `rate_limited` or `logged_out` profile back to `active`. It does not look at whether a quota window
  has really reset; the next `dispatch` or `review start` notices a reset by itself.
- Not logged in: exit 1. Run `thoth profile login ID` in a terminal.

`--json`, printed also when not logged in:

| key | meaning |
|---|---|
| `ok`, `logged_in` | whether it is logged in |
| `profile_id` | the profile |
| `email`, `subscription_type`, `config_directory` | what claude reports; null for codex and agy |
| `status` | the profile's status after the check |
| `models_count`, `models_seen_at` | how many models this check stored and when; null when none |
| `headline`, `next_commands` | one sentence, and `[]` |

An unknown profile, or a CLI that cannot be started, is an error: exit 1, nothing on stdout.

## profile set-config-dir

Points a profile at another folder, for example after you moved the state directory. `DIR` must exist.
Refused for a missing folder or an unknown profile. `--json`: `ok`, `profile_id`, `config_dir`.

`thoth resume` refuses a run that started with the old folder, since its conversation is not in the
new one; dispatch the task again instead.

## profile forget-model

When Claude Code refuses a model on an account, Thoth records the model as unavailable there and
refuses to launch it, until the account's tier changes. This command clears that record by hand. It also clears
the record that agy refuses `--effort` for a model on this profile, so effort is needed and sent
again. `MODEL` is matched in any letter case.

Refused for an unknown profile or an empty `MODEL`. `--json`: `ok`, `profile_id`, `model`,
`headline`, `next_commands`.

## profile set-shared

Marks an account that a person also uses by hand (`on`), or not (`off`). The quota points Thoth
records for runs on a shared account are marked unreliable, with the reason `shared`, because the
person's own work moves the same quota.

This one is for a person at a terminal: it is refused inside a run (`THOTH_RUN_ID` set), and an agent
must not run it. Also refused for an unknown profile. `--json`: `ok`, `profile_id`, `shared` (the new
value), `previous`, `headline`, `next_commands`.

## Platforms

The commands are the same on Windows and Linux. How Thoth finds npm-installed CLIs on Windows is in
[profile add](profile-add.md).
