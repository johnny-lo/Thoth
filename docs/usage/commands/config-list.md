# thoth config list, and every setting

```
thoth config list [--json]
```

Prints every setting as `KEY: VALUE (SOURCE)`, then how many profiles and checks there are, then one
warning line for each problem: `config.json` or `secrets.json` that is broken or has unknown keys, a
`secrets.json` other users can read (with the `chmod 600` command that fixes it), and a
`review-standard-file` that cannot be used. Inside a run it notes that `secrets.json` is not read.

`--json`:

- `settings`: one entry per setting, in a fixed order: `key`, `value` (a string), `source` (`env`,
  `file` or `default`), `env` (the variable's name, or null), `settable`, `kind` (`switch`,
  `language`, `text`, `integer`, `path` or `secret`), `default`, `description`.
- `config_file`: `path`, `exists`, `ok`, `error` (null when ok), `unknown_keys`.
- `secrets_file`: the same keys, and `private` (Linux: only you can read it; null on Windows or
  without the file) and `read` (false inside a run; then `ok`, `error` and `unknown_keys` are null).
- `review_standard_file`: null while `review-standard-file` is unset; else `path`, `usable`,
  `reason` (`unreadable`, `too_large`, `not_utf8` or `empty`; null when usable), `error` (a sentence
  or null), `bytes` (or null) and `sha256` (null when not usable).
- `elsewhere`: what other commands keep. `profiles` is `{count, command}`, with `count` null without
  a readable `global.db`. `checks` is `{total, approved, protected_patterns, command}`, or null
  outside an initialized repository.
- `headline`, and `next_commands`: `["thoth init"]` outside an initialized repository, else `[]`.

Exit codes: 0, also when a file is broken; 2 for wrong usage. The lists `thoth pipeline defaults` keeps
are not settings and are not shown.

## Switches

All are off by default and have no variable.

| key | when on |
|---|---|
| `live-quota` | Thoth asks the official CLIs for live quota, see below |
| `scores-auto-refresh` | Thoth refreshes its copies of the model scores by itself, see below |
| `require-reason` | every `dispatch`, `review start`, `review confirm`, `spec review start` and `spec review confirm` is refused without `--reason`. An agent must not turn it off |

**`live-quota`** allows queries at two times only: `thoth profile usage --refresh` asks agy, codex and
Claude Code; `thoth recommend` first asks agy and codex when their newest reading is missing or more
than 10 minutes old. A codex or Claude Code account with a run in progress is skipped. Each CLI uses
its own login; Thoth reads no credentials and does not poll in the background. A failed query keeps
the previous reading.

**`scores-auto-refresh`** lets `thoth models`, `thoth report` and `thoth recommend` refresh a score
source whose copy is missing or at least 24 hours old. AI Stupid Level and Artificial Analysis are
contacted only when their API key is set; Agent Arena needs no key and is fetched from huggingface.co.
A failed refresh keeps the old copy, prints a warning, and is not tried again by itself for an hour.
A worker's commands never refresh.

## Programs and language

| key | variable | default | meaning |
|---|---|---|---|
| `language` | `THOTH_LANG` | `en` | `en` or `zh-TW` (any letter case, `zh_tw` too): the human output of `doctor`, `setup`, `profile login` and `recommend`. `--json` stays English |
| `claude-bin` | `THOTH_CLAUDE_BIN` | `claude` | the Claude Code program |
| `codex-bin` | `THOTH_CODEX_BIN` | `codex` | the codex program |
| `agy-bin` | `THOTH_AGY_BIN` | `agy` | the agy program |

## Quota and limits

Whole numbers. Only `live-quota-timeout-ms` has a variable, `THOTH_LIVE_QUOTA_TIMEOUT_MS`.

| key | values | default | meaning |
|---|---|---|---|
| `live-quota-timeout-ms` | at least 1 | 30000 | how long one live quota query waits for the CLI; `recommend` waits at most 10 seconds |
| `quota-reserve-percent` | 0 to 99 | 0 | keeps the last N percent of every quota window for you; 0 is off |
| `verify-slots` | 1 to 8 | 1 | how many pipeline verify runs may run at once on this computer, across repositories |
| `spec-warn-bytes` | at least 1 | 15000 | `thoth spec lint` warns about a spec larger than this |
| `first-turn-warn-tokens` | at least 1 | 60000 | `thoth doctor` warns when a profile's newest first model call carried more tokens of context than this |

**`quota-reserve-percent`**: every launch (`dispatch`, `resume`, `review start`, `review confirm`,
`spec review start`, `spec review confirm`) is refused on an account whose deciding quota window has
used at least 100 minus N percent and has not reset, and `thoth recommend` marks that account. An
account without a current reading is not held back; the launch warns instead. A value outside 0 to 99
in `config.json` counts as 0. To keep 5%:

```
thoth config set quota-reserve-percent 5
```

**`verify-slots`**: a further pipeline waits at its step `verify_wait` until a slot is free. Lowering
the number does not stop a verify that is running. A `thoth verify` you start by hand takes no slot,
so do not run a whole test suite by hand while a pipeline verifies. The slots are the files
`verify-slots/slot-K.json` in the state directory; one whose owner process is gone is taken over.

## Score sources

| key | variable | default |
|---|---|---|
| `scores-url` | `THOTH_SCORES_URL` | `https://aistupidlevel.info/api/v1/models?period=latest&sortBy=combined` |
| `aa-url` | `THOTH_AA_URL` | `https://artificialanalysis.ai/api/v2/language/models/free?page=` |
| `arena-url` | `THOTH_ARENA_URL` | `https://huggingface.co`, the hub that serves the Agent Arena dataset |
| `aistupidlevel-api-key` | `AISTUPIDLEVEL_API_KEY` | unset |
| `artificialanalysis-api-key` | `ARTIFICIALANALYSIS_API_KEY` | unset |

The two keys are shown only as `set` or `unset`, and are stored with
[config set-secret](config.md).

## Shared records

| key | variable | default | meaning |
|---|---|---|---|
| `records-dir` | `THOTH_RECORDS_DIR` | unset | absolute path of a folder shared between your computers. Each writes its runs to `NAME.jsonl` there and reads the others' files. Unset: runs stay in this computer's databases |
| `machine-name` | `THOTH_MACHINE_NAME` | the computer's name | this computer's `NAME`: 1 to 64 of `A-Z a-z 0-9 . _ -`, not starting with `.` or `-` |

The default name comes from `COMPUTERNAME` on Windows, and from `HOSTNAME`, else `/etc/hostname`, on
Linux. Other characters become `-`.

## Review standard

`review-standard-file` (no variable, default unset) is the absolute path of a UTF-8 text file of at
most 16384 bytes that says what a reviewer may block on and what is only a note. Every code review and
fix confirm reads it when it starts, so an edit counts from the next review. A source check of a
research task and a spec review do not read it.

`config set` refuses a relative path, and a file that cannot be read, is too large, is not UTF-8 or is
empty. When the file becomes unusable later, no code review or fix confirm starts until you repair it
or run `thoth config unset review-standard-file`, which goes back to the standard built into Thoth.

## State directory

`home` is read-only: it shows the state directory, set by the variable `THOTH_HOME` (default
`~/.thoth`).
