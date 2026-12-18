# thoth mcp

```
thoth mcp [--default-repo PATH] [--max-wait D] [--max-result-bytes N] [--plugin-root PATH]
```

Serves the commander workflow to an MCP client as tools, over line-delimited JSON-RPC on standard input and
output. Each tool runs this same executable as a `thoth` command and returns its JSON document, so MCP and
the command line share one contract. It runs until its input ends. Each tool is in
[mcp tools](mcp-tools.md); verify jobs and the Claude Code plugin are in [docs/mcp.md](../../mcp.md).

| flag | what it does |
|---|---|
| `--default-repo PATH` | the repository of a call without `repo`. A path containing `${`, or not a directory, is ignored with a warning; without one, the server's working directory |
| `--max-wait D` | the longest one call waits: default `30s`, from 1 second to 1 hour; seconds, or with `s`, `m` or `h` |
| `--max-result-bytes N` | the largest document returned in the result, default 60000, at least 200 |
| `--plugin-root PATH` | the Claude Code plugin folder compared with this executable. Without it, `CLAUDE_PLUGIN_ROOT`, which Claude Code sets; with neither, nothing is compared. A value containing `${` counts as not expanded and is ignored, with a warning for the flag |

## Waiting

`thoth_wait` (`timeout_seconds`, default `--max-wait`), `thoth_job_status` and `thoth_pipeline_show`
(`wait_seconds`, default no wait) wait at most `--max-wait`. A larger integer, however large, even past the
64-bit range or too long for any JSON number type, is not an error: the call waits the maximum,
`structuredContent` is the same document, and `content` starts with one extra text item naming the seconds
asked for, digit for digit, and the maximum used. It comes before the warnings of
[docs/mcp.md](../../mcp.md). A `timeout_seconds` below 1, a negative `wait_seconds`, or a fraction or
exponent is a tool error; `wait_seconds` 0 does not wait.

Many agent hosts end one tool call after 60 to 300 seconds, so dispatch and review start return at once and
callers wait in bounded steps.

## Protocol

The `initialize` handshake supports 2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05; another requested
version gets 2025-11-25. The per-request generation supports 2026-07-28: each request carries
`io.modelcontextprotocol/protocolVersion` and `io.modelcontextprotocol/clientCapabilities` (an object) in
`_meta`, and another version is error -32022 listing the supported ones. In that generation `tools/list` and
`server/discover` results carry `ttlMs: 0` and `cacheScope: "private"`, which Claude Code requires: the tool
list belongs to the installed version and the state to each user. Both generations announce
`{"tools":{"listChanged":true}}`; `notifications/tools/list_changed` comes when calls start going to a
replaced executable with another tool list, or come back after it ended. That executable first gets the
client's last `initialize`, if any, which it must answer with the same protocol version.

A line that is not JSON is error -32700; one that is not an object or has no `method`, -32600; an unknown
method, -32601; an unknown tool, or `server/discover` without the metadata, -32602.

## Results and limits

A successful result holds the command's JSON document as text, the same object as `structuredContent`, and
`isError: false`. A failure has `isError: true` and an object with `ok`, `exit_code`, `error` (the CLI's
error), `error_document` and `stdout_document`: the stable error and the process diagnostics. Exit 3 of
`thoth_wait` and `thoth_pipeline_show` (still running), and exit 1 of `thoth_doctor` and `thoth_spec_lint`
(a report with `ok` false), are successes.

A document larger than `--max-result-bytes` is written under `$THOTH_HOME/mcp/out/`; the result gives
`too_large` true, its absolute `path` and `bytes`. Read that file, or narrow `thoth_events` with `since` and
`thoth_evidence_show` with `bytes`. Results and those files are masked as in [secrets](../topics/secrets.md).

## Refusals

It does not start inside a worker or reviewer (`THOTH_RUN_ID` is set). A tool call is a tool error, and runs
nothing, when:

- a parameter is unknown, a required one is missing, one has the wrong type, or `role` is not
  `implementer` or `reviewer`;
- `repo` is not an absolute path to an existing directory;
- a `task`, `code`, `id`, or `run` given as an argument (`thoth_resume`, `thoth_cancel`,
  `thoth_verify_start`, `thoth_wait`) starts with `-`; only `thoth_checks_remove`'s `id` may, as it comes
  after `--`;
- the state directory cannot be used, for example only the old one exists
  ([coming from agentctl](../topics/coming-from-agentctl.md));
- the tool changes state and the installed plugin does not match this executable.

## Safety and maintenance

The server never runs `checks protect`, `checks unprotect`, `config set`, `config unset`,
`config set-secret`, `config unset-secret`, `hook`, `run-worker` or `pipeline-run`, and cannot register or
log in an account: a person runs `thoth profile login` or `thoth setup` in a terminal. Checks are approved
through `thoth_checks_approve`, always with a reason, or `thoth checks approve` in a terminal; the review
packet shows every approval, who made it and why. Runs use the quota of the subscription accounts you
registered; you stay responsible for those accounts and their logins.

The server does not open the database. Each tool starts this executable in the call's repository; after
calls are handed to a replaced executable, that one starts them. `thoth_job_status` starts nothing: it reads
the job's files. To add a tool or parameter, add a row to the table in `src/mcp/tools.rs`.

## Exit codes

0 when its input ends; 1 inside a worker or reviewer; 2 for wrong usage, such as a `--max-wait` or
`--max-result-bytes` out of range.
