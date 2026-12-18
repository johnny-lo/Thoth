# Secrets: what is masked where

Thoth hides secrets when content leaves it, not when it is stored. Databases, stored evidence and logs
keep the exact bytes, because evidence is checked by its hash; what a command prints or hands over has each
secret replaced by `[redacted:KIND]`. KIND names the sort of secret and says nothing about its value or
length. With nothing to hide, output is unchanged, byte for byte.

Masking is a safety net, not a vault: it finds only what is described here. Keep secrets out of specs,
prompts and output in the first place.

## What counts as a secret

**Seven key formats**, by prefix and length:

| kind | starts with |
|---|---|
| `anthropic-key` | `sk-ant-` |
| `openai-key` | `sk-` |
| `google-api-key` | `AIza` |
| `github-token` | `ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_` |
| `gitlab-token` | `glpat-` |
| `aws-access-key-id` | `AKIA`, `ASIA` |
| `private-key` | a PEM private key block, from its BEGIN line through its END line, or to the end of the text when that is missing |

A key on a deleted or added line of a diff is found too.

**Exact values**, also in their JSON-escaped form:

- the value of every environment variable of the `thoth` process whose name contains `KEY`, `TOKEN`,
  `SECRET` or `PASSWORD` in any case (kind `env:NAME`);
- the keys stored with `thoth config set-secret` (kind `thoth:aistupidlevel-api-key`,
  `thoth:artificialanalysis-api-key`, or `thoth:secrets.json` for any other). They are masked inside a run
  too, although the keys are not used there.

A value shorter than 8 characters, or made only of digits, is not matched: hiding it would hide ordinary
text.

**git's configuration group**, `GIT_CONFIG_COUNT` with `GIT_CONFIG_KEY_0`, `GIT_CONFIG_VALUE_0` and so on,
is one unit: its key names are setting names, not secrets. The count is read as git reads it, so ` 2`, `+2`
and `02` are 2; `0`, an empty or negative count, or one git refuses is no group. Windows reads the names
in any case, Linux only in upper case. A `GIT_CONFIG_KEY_n` outside a group counts as a secret by its
name.

## Where it is masked

- everything a command prints, as text or JSON, with its errors, warnings and notes;
- MCP results, and the large ones saved under `mcp/out`;
- the status page of `thoth report`;
- every line written to the shared [records](../commands/records.md) folder;
- everything given to a worker or reviewer: its prompt, `.agent/evidence-index.json`, a handoff file, and
  the files a reviewer, spec reviewer or fix confirmer reads instead of running `thoth`;
- `thoth evidence show`, whose output is masked whole before `--bytes` cuts it, and
  `thoth review packet`;
- [pipeline](../commands/pipeline.md) logs and step files.

Text that is cut for display is masked before it is cut, so no cut leaves part of a secret. In JSON, keys
are masked as well as strings, at any depth: two keys that mask to the same text become `...`, `...#2` and so
on, and the document stays valid.

## Where it is not

- files you read directly: a run's `stream.jsonl`, `stderr.log` and `runner-error.log`, the stored blob
  files, a worktree;
- a secret that was already cut when it was stored, or is stored encoded, such as base64 or URL encoding;
- a variable set after the shell started: only what this process sees counts;
- inside a run, a value only your own terminal knows. Store it with `thoth config set-secret`, which is
  masked everywhere;
- values too short or made only of digits, as above.

A private key without its END line in the status page hides the rest of the page: too much, never too
little.

## Workers do not get the secrets

A worker, reviewer or spec reviewer starts without every environment variable that:

- has `KEY`, `TOKEN`, `SECRET` or `PASSWORD` in its name, in any case, whatever its value, also a short or
  empty one;
- holds a value in one of the seven formats;
- has exactly the value of a known secret, under any name.

A variable that only contains a secret, such as a long PATH, still reaches it, and so does a plain-named
copy of a short value. git's group reaches the worker whole, or not at all when one of its values is a
secret: a count without its keys would break every git command. All other variables reach the worker.

## A spec is refused instead

`thoth task create` and `thoth task update-spec` refuse a spec in which a line, a value or a key, at any
depth, looks like a secret, and `task create` such a `--title`: exit 1, nothing stored, no event. A spec
goes to the worker and the reviewer as written. The message starts with `refusing: the spec contains what
looks like a secret` and names the kinds, the fields (`acceptance_criteria[1]`) and the lines, never the
value. Refer to an environment variable by its name instead.

## The event

Commands that hand content over once (`evidence show`, `review packet`, a prompt, a reviewer's input files,
a handoff) record a `secret_redacted` event when they hid something: `exit` (which of them), `kinds` (each
kind and how often) and `evidence` (the codes concerned), never the content. Commands you may run every few
seconds, such as `status` and `events`, the status page, the records and the evidence index only show the
markers. When the event cannot be written, the output still comes masked and the exit code stays 0, with a
warning or a line in the run's `runner-error.log`.
