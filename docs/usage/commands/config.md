# thoth config

```
thoth config list [--json]
thoth config get KEY [--json]
thoth config set KEY VALUE [--json]
thoth config unset KEY [--json]
thoth config set-secret KEY [--json]
thoth config unset-secret KEY [--json]
```

Reads and changes the settings of this computer. They belong to the state directory, so every
repository that uses it shares them. What each setting does, with its values and default, is in
[config list](config-list.md).

`list` and `get` are read-only. The other four are for a person in a terminal: they are refused inside
a run (`THOTH_RUN_ID` set), and an agent must not run them. An agent asks the person to.

## Where a value comes from

A command's own flag wins, then the setting's environment variable, then the stored value in
`config.json` in the state directory, then the default. A blank variable counts as not set, and so
does a stored value of the wrong kind and a number out of range, stored or in a variable.

When `config.json` cannot be used, every setting stored in it is ignored and other commands print one
`warning: ... cannot be used` line on stderr. `config list` and `doctor` report it in their output
instead.

## config get

Prints one setting. `--json`: `key`, `value`, `headline`, `next_commands` (`[]`). An API key is only
ever `set` or `unset`.

## config set

Stores a value in `config.json`, creating the file when needed. Turning a switch on also prints what
it makes Thoth do and how to turn it off again. When the setting's environment variable is set, a note
says that the variable still wins.

`--json`:

| key | meaning |
|---|---|
| `ok`, `key`, `value` | true, the setting, the value stored |
| `previous` | `on` or `off` for a switch; for the others the value stored before, or null |
| `notice` | the text printed for a switch turned on, else null |
| `shadowed_by` | the environment variable that overrides the stored value here, or null |

## config unset

Removes the stored value, so the variable or the default applies again. It never creates
`config.json`. `--json`: `ok`, `key`, `previous` (the value stored before, or null), and `value` and
`source` as they are afterwards.

## config set-secret and unset-secret

Store or remove one of the two API keys Thoth uses to fetch model scores. `KEY` is
`aistupidlevel-api-key` or `artificialanalysis-api-key`. An agent must never ask you to paste a key into
the conversation.

The key is never given on the command line, where the shell's history and process lists would keep it.

- In a terminal, type it at the hidden prompt and press Enter.
- Otherwise exactly one line is read from stdin. Put the key alone in a file, run this, then delete
  the file:

```
thoth config set-secret aistupidlevel-api-key < FILE
```

It must be one word without spaces or control characters, at most 1024 bytes. A line ending after it
is dropped.

It is kept in `secrets.json` in the state directory, in clear text. That is the same exposure as
keeping the key in your user environment variables:

- On Linux only you can read the file (mode 0600, set again at every write). On Windows it inherits
  the state directory's permissions.
- A worker starts without the two variables, and `secrets.json` is not used inside a run. But a worker
  runs as your user and could open the file, or read your user-level environment settings, itself.
  Thoth cannot stop that.

The environment variables `AISTUPIDLEVEL_API_KEY` and `ARTIFICIALANALYSIS_API_KEY` win over the stored
key; a blank one counts as not set. No command prints a key, only `set` or `unset`. Thoth also masks
the stored values wherever they would appear in its output, so storing a key here is how to have it
masked in a worker's output as well.

`unset-secret` keeps the file, as `{}` after the last key, and never creates it.

`set-secret --json`:

| key | meaning |
|---|---|
| `ok`, `key` | true, the key's name |
| `value`, `source` | always `set` and `file` |
| `previous` | `set` or `unset`: whether the file held this key before |
| `shadowed_by` | the environment variable when it is set here and so wins, else null |
| `path` | the full path of `secrets.json` |

`unset-secret --json`: `ok`, `key`, `previous`, and `value` and `source` as they are afterwards (`set`
with `env` when the variable is set).

## Exit codes and refusals

0 done, 1 refused, 2 wrong usage. A refusal stores nothing:

- inside a run, for everything but `list` and `get`;
- an unknown key; the message lists the legal ones;
- the key `same-provider-rotation`, which has no effect, for `get`, `set` and `unset`. Left in
  `config.json`, it is ignored and not reported as unknown;
- `home`: set the variable `THOTH_HOME` instead;
- an API key given to `set` or `unset`, or another setting given to `set-secret` or `unset-secret`;
- a value the setting does not accept; the message says what it does;
- for `set-secret`, anything typed after `KEY`, an empty key, one with spaces, over 1024 bytes or on
  more than one line. No message repeats what was typed;
- a `config.json` or `secrets.json` that is not a JSON object: repair or delete it first;
- for `set-secret`, a terminal whose echo cannot be switched off: use `< FILE`.

`config list` and `config get` exit 0 even when a file is broken.

## Platforms

- The hidden prompt works in a Windows console (PowerShell, cmd) and in a Linux terminal. Git Bash's
  mintty window is not a Windows console, so the prompt is refused there: use PowerShell or cmd, or
  `< FILE`. After Ctrl+C at the prompt the terminal may stay silent as you type; run `stty echo` or
  open a new window.
- When other users can read `secrets.json` on Linux, `thoth config list` and `thoth doctor` print the
  `chmod 600` command that fixes it, quoted so that it can be pasted.
- The default of `machine-name` differs ([settings](config-list.md)).
