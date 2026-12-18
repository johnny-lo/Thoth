# thoth models: the score sources

Part of [models](models.md). Three external tables say how good models are. Each has one cache file in
`THOTH_HOME`; commands read the caches and reach the network only as below. The caches never enter the
records folder, an event or evidence.

| source | cache file | key | terms |
|---|---|---|---|
| [AI Stupid Level](https://aistupidlevel.info) | `model-scores.json` | `aistupidlevel-api-key` (`AISTUPIDLEVEL_API_KEY`), a free [data key](https://aistupidlevel.info/account/data-keys) | cite the source |
| [Artificial Analysis](https://artificialanalysis.ai) | `model-scores-aa.json` | `artificialanalysis-api-key` (`ARTIFICIALANALYSIS_API_KEY`) | cite the source; the data stays on this computer and must not be forwarded |
| [Agent Arena](https://huggingface.co/datasets/lmarena-ai/leaderboard-dataset) | `model-scores-arena.json` | none | CC BY 4.0 |

A key comes from the environment variable, or is stored in your own terminal with
`thoth config set-secret` (see [config](config.md)). The addresses are the settings `scores-url`,
`aa-url` and `arena-url` (see [settings](config-list.md)).

## --refresh

`thoth models --refresh` asks every source it can, through `curl`:

- AI Stupid Level, one request; a cache less than 60 minutes old is reused. The answer must have
  `success` true and a `data` list.
- Artificial Analysis, page by page, at most 30 pages; a cache less than 360 minutes old is reused,
  since the free tier allows 100 requests a day. The cache is replaced only when every page succeeded.
- Agent Arena, always: the index first, then every board of the `agent` and `agent_*` folders, unless
  the index names the cached version, which only moves `fetched_at`. The cache is replaced only when
  every board was read.

To force a request, delete the cache file. Each request may take 20 seconds.

Without either key it refreshes Agent Arena only and prints a `note:` on stderr that the other two were
skipped and how to set a key; inside a run the note says that `secrets.json` is not read there, and a
`secrets.json` that cannot be used is named. An Agent Arena failure prints a warning and keeps the exit
code; a failure of a source with a key exits 1 (the key is never printed). The old cache stays.

Agent Arena's curl follows the redirects the hub answers with; the two sources with a key never do, so a
key cannot reach another host.

## Automatic refresh

With `thoth config set scores-auto-refresh on`, `thoth models` (without `--refresh`), `thoth report` and
`thoth recommend` first refresh each source whose cache is missing, of another format or at least 24
hours old: the two sources with a key only when the key is set, Agent Arena always. `dispatch`,
`review start` and `spec review start` read no scores and fetch nothing. Nothing is fetched inside a run
or when a status change rewrites the report.

- Each request with a key gives up after 8 seconds; Agent Arena's whole fetch shares 20 seconds.
- `.model-scores.refresh.lock` keeps two commands from fetching at once: a command that finds a live
  lock skips the refresh (`busy`). A lock whose process is gone is taken over, any other after 120
  seconds. The lock is best effort.
- A failed refresh keeps the old cache and prints one `warning: automatic score refresh failed: ...` on
  stderr (never with `recommend --json`, which has it in `score_refresh`); the exit code does not change.
- A source that failed is not tried again by itself for one hour, and prints no new warning in that
  time (`backed_off`). `thoth models --refresh` still tries it, and a success ends the pause. The other
  sources are not affected. The times are in `model-scores-retry.json`.

Over MCP the refresh is the same when the server's environment has the key, but stderr is not
forwarded: read `auto_refresh` and `stale`.

`auto_refresh` in `--json`: `enabled`, `skipped` (null, `off`, `worker`, `busy`, or `manual` with
`--refresh`), `attempted`, `refreshed` (source names; a source whose version did not change is
attempted, not refreshed), `failed` (`{source, error}`) and `backed_off` (`{source, failed_at,
retry_after}`). `thoth report --json` carries none of it.

## Reading the scores

- `stale` is true with no cache or at 48 hours or more; `age_hours` is whole hours, null without a cache.
- A cache of another format counts as missing; the text output says once that it is not a usable cache
  and to run `--refresh`.
- Codex models are looked up by their slug. A Claude alias is looked up by the model its newest run on
  that account reported, without a trailing `-YYYYMMDD`; an alias that has not run there has
  `score_name`, `score` and `aa` null and is listed in `unmatched_profile_models`. agy models have no
  `score_name`; `thoth recommend` matches them by their own names.
- `score` (AI Stupid Level): `current`, `trend`, `status`, `confidence_lower`, `confidence_upper`,
  `observed_at`. `may_have_degraded` is true when `status` is not `good` or `trend` is `down`.
- `aa.rows` (Artificial Analysis), by effort: `name`, `effort` (the word in the name's last
  parenthesis, or null), `intelligence_index`, `coding_index`, `agentic_index`, `price_input_per_1m`,
  `price_output_per_1m`. Names match when their lowercase forms with other characters as `-` are equal.
- `external.agent_arena` has `source` with `license` and `license_url`, `cache` with `sha`, and
  `boards`, but no rows: `thoth recommend` sends them filtered, see
  [recommend: models](recommend-models.md).

`thoth recommend` lists the scores per account and model; the status page of `thoth report` shows only
when each source was fetched and whether it is stale.
