# thoth guide

```
thoth guide [--json]
```

Prints the commander guide: the workflow an agent follows to dispatch work with Thoth. It is the text
of the plugin's `thoth-dispatch` skill, built into this executable, so it always matches the version
you run. It needs no repository and no state directory, and changes nothing.

Use it with an agent that has neither the Claude Code plugin nor the MCP server: tell the agent to
run `thoth guide` and follow it ([integrations](../../integrations.md)).

| flag | meaning |
|---|---|
| `--json` | print one JSON object |

## --json

- `ok`: true.
- `version`: the version of this thoth.
- `guide`: the whole guide as one string, the same text as without `--json`.

## Exit codes

0 when printed; 2 for wrong usage. It refuses nothing and is the same on every platform.
