# thoth records export, and the shared records folder

```
thoth records export [--json]
```

Several computers can pool what their runs cost and how they ended, so `thoth models`, `thoth recommend`
and the status page count all of them. Each computer writes its own file in one shared folder and reads
the others'. `records export` writes this computer's file now, for example right after the folder was set
up; otherwise Thoth does it by itself.

`--json` prints `ok`, `path`, `machine`, `lines` (runs), `repos`, `headline` and `next_commands`; without
it, `wrote N run(s) from M repositor(y/ies) to PATH`.

Exit codes: 0 written; 1 refused, with nothing written, when `records-dir` is not set (`records-dir is not
set`) or is not a directory, and inside a run (`THOTH_RUN_ID` set), since it is for the human and the
commander; 2 wrong usage.

## Setting it up

1. Share a folder between the computers, usually a git repository each one clones.
2. `thoth config set records-dir PATH` on each, with the absolute path. Thoth does not create the folder.
3. Optionally `thoth config set machine-name NAME`; the default is the host name. Two computers need
   different names. Both settings are in [settings](config-list.md).
4. Pull before you work, commit and push your file when you finish. Thoth only reads and writes files;
   it syncs nothing.

## The file

`records-dir/NAME.jsonl` has one JSON object per run, of any role and status, from every repository
registered on this computer. It is rewritten whole from the databases: after every run ends, by
`thoth review record`, by `thoth task close --merged`, and by `records export`. So it always covers the
whole history, with one line per run and the latest verdict, and the same databases give the same bytes.
Thoth writes no other file in the folder; a file written under an old machine name stays.

A failed write never changes a run or a review: the runner notes it in the run's `runner-error.log`, and
`review record` and
`task close --merged` print a `warning:` line. Every line is masked ([secrets](../topics/secrets.md)).

Each line always has these keys, null when unknown:

| keys | meaning |
|---|---|
| `v` | the format version, 2 |
| `machine`, `repo_id`, `repo` | this computer's name, the repository's id, and the last part of its path |
| `run_id`, `task_id`, `task_title`, `attempt`, `role` | `role` is `implementer`, `reviewer` or `spec_reviewer` |
| `profile`, `provider`, `harness` | the account; `harness` null when the profile is gone |
| `model`, `effort_requested`, `effort` | the model, the effort asked for, and the effort sent |
| `task_type`, `difficulty`, `risk` | as chosen at the launch, else from the task |
| `status`, `interrupted_reason`, `exit_code`, `started_at`, `ended_at` | how the run ended |
| `verdict` | the newest review's verdict of the run, as implementer or reviewer; null for a spec reviewer |
| `tokens` | `input`, `cache_read`, `cache_write`, `output`, `reasoning`, `total` ([token kinds](../topics/quota.md)) |
| `quota` | null, or `five_hour_points`, `seven_day_points`, `reliable`, `unreliable_reasons`, `source` from the run's quota reading |
| `reason` | the `--reason` given for this profile, model and effort |
| `task_disposition` | `merged_outside` for every run of a task settled with `thoth task close --merged`; null for every other run, a cancelled task's included |

`task_disposition` says how the task ended, not the run: `status` and `verdict` stay the run's own, so a
REJECT that was merged over still counts as a REJECT in every pass rate. A file written by an older Thoth
has no such key, and its lines are read all the same.

Never written: the spec, prompt, error text, code, conversation, session ids, login data, commits, review
findings, allowed tools, and any path beyond the repository's last part.

## Reading the others

`thoth models`, `thoth recommend` and the status page read every other `*.jsonl` file of the folder in
name order; its computer is the file name without `.jsonl`. They skip a line whose run is in this
computer's own databases, or whose account is not registered here. A line that does not parse, or whose
version is neither 1 nor 2, is counted in `skipped_lines`. A folder that cannot be read leaves
`records.error` set, and only this computer's runs are counted.

`thoth models --json`'s `records` says what was read. `thoth doctor` shows both settings and warns when
`records-dir` is set but is not a directory.
