use clap::{Parser, Subcommand};

pub const DEFAULT_ALLOWED_TOOLS: &str = "Bash,Read,Write,Edit,Glob,Grep";

const HIDDEN_COMMANDS_NOTE: &str = "Not listed above, but they still work: submit, decision, transcript, records.\n\
Run `thoth help COMMAND` for each one's help; they are documented in docs/adapter-usage.md.";

#[derive(Parser)]
#[command(
    name = "thoth",
    version,
    about = "Control plane for native coding-agent harnesses",
    after_help = HIDDEN_COMMANDS_NOTE
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Read or change user settings.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Write this computer's run records into the shared records folder (records-dir).
    #[command(hide = true)]
    Records {
        #[command(subcommand)]
        action: RecordsAction,
    },
    /// Register this git repository and create its state database.
    Init {
        #[arg(long)]
        json: bool,
    },
    /// Serve the commander workflow as MCP tools over stdio.
    Mcp {
        #[arg(long)]
        default_repo: Option<std::path::PathBuf>,
        #[arg(long, value_parser = parse_mcp_wait, default_value = "30s")]
        max_wait: u64,
        #[arg(long, value_parser = parse_result_bytes, default_value_t = 60_000)]
        max_result_bytes: usize,
        #[arg(long)]
        plugin_root: Option<std::path::PathBuf>,
    },
    /// Print the commander guide (the thoth-dispatch workflow) for this version.
    Guide {
        #[arg(long)]
        json: bool,
    },
    /// Check this machine's setup without changing anything.
    Doctor {
        /// Write fix commands for this shell instead of the detected one.
        #[arg(long, value_parser = ["powershell", "cmd", "bash", "sh"])]
        shell: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Set up this machine and this repository step by step, asking before each change (needs a terminal).
    Setup {
        /// Write commands for this shell instead of the detected one.
        #[arg(long, value_parser = ["powershell", "cmd", "bash", "sh"])]
        shell: Option<String>,
    },
    /// Watch one whole round with a scripted worker and reviewer; no AI account or network needed.
    ///
    /// Makes a new folder thoth-demo-XXXXXX in the system temporary folder (a
    /// throwaway git repository, its own state directory and two scripted
    /// accounts), runs one task there through dispatch, evidence, the
    /// delivery check, a REJECT, the rework and a PASS, and writes the report
    /// page. Your own state directory, settings and repositories are not read
    /// or changed.
    Demo {
        /// Do not open the report page in the browser.
        #[arg(long = "no-open")]
        no_open: bool,
        /// Delete the folder once the round passed (the page is never opened).
        #[arg(long)]
        remove: bool,
        /// Write the follow-up commands for this shell instead of the detected one.
        #[arg(long, value_parser = ["powershell", "cmd", "bash", "sh"])]
        shell: Option<String>,
        /// Print one JSON document at the end instead of the step lines.
        #[arg(long)]
        json: bool,
    },
    /// Internal: the scripted worker and reviewer of `thoth demo`'s runs. Not
    /// part of the public surface.
    #[command(hide = true, name = "demo-agent")]
    DemoAgent {
        /// The session a fresh run names, as Claude Code's `--session-id`.
        #[arg(long = "session-id")]
        session_id: Option<String>,
        /// The session a resumed run continues, as Claude Code's `--resume`.
        #[arg(long)]
        resume: Option<String>,
        /// The run's hook settings (hooks-settings.json), as Claude Code's `--settings`.
        #[arg(long)]
        settings: Option<std::path::PathBuf>,
    },
    /// Manage harness account profiles (stored in global.db).
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// For every account, its quota facts and windows (eligible or not, and
    /// why), the models it can run now with each model's matching scores in
    /// the three external tables (Artificial Analysis indexes, Agent Arena
    /// ranks, AI Stupid Level's recent degradation), Thoth's own usage of that
    /// account and model (average tokens and quota points, how many runs are
    /// left), and the model names no table matched; with --tables the three
    /// full filtered tables too; with --task the task's reject history. It
    /// does not choose a profile, model or effort for you.
    Recommend {
        #[arg(long)]
        role: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Also send the three full filtered tables in --json.
        #[arg(long)]
        tables: bool,
        /// With --json, a smaller document: each model keeps only model,
        /// names and no_effort, usage_other_models is empty (not with --tables).
        #[arg(long)]
        compact: bool,
        #[arg(long)]
        json: bool,
    },
    /// List models available to every registered profile.
    Models {
        /// Refresh the external score cache using curl.
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
    /// Write a read-only HTML status page (Traditional Chinese) for the human.
    Report {
        /// Write the page to FILE instead of $THOTH_HOME/report.html.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Open the page in the default browser afterwards.
        #[arg(long)]
        open: bool,
        /// With --open: open the page at this section (`decision-table` or `task-cost`).
        #[arg(long, requires = "open")]
        section: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Count the review findings of the last N days by category, across every
    /// registered repo on this machine, and say which keep repeating.
    Retro {
        /// How many days back to look (1 to 3650).
        #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(u32).range(1..=3650))]
        days: u32,
        #[arg(long)]
        json: bool,
    },
    /// Create and inspect tasks.
    Task {
        #[command(subcommand)]
        action: TaskAction,
    },
    /// Internal: the detached runner for one run. Not part of the public surface.
    #[command(hide = true, name = "run-worker")]
    RunWorker {
        run: String,
        #[arg(long, hide = true)]
        supervised: bool,
    },
    /// Internal: the Claude Code hook receiver. Reads one event payload on
    /// stdin. Not part of the public surface.
    #[command(hide = true)]
    Hook {
        /// Internal: agy's PreToolUse hook; prints one allow/deny line.
        #[arg(long = "agy-pre")]
        agy_pre: bool,
    },
    /// Start a run for a task on a given profile.
    Dispatch {
        task: String,
        /// A profile id.
        #[arg(long)]
        profile: String,
        /// The model. Required on the first dispatch; a reroute in the same
        /// attempt keeps the previous run's.
        #[arg(long)]
        model: Option<String>,
        /// Wall-clock limit (45, 5s, 30m, 2h); the default follows the effort sent:
        /// none, low or medium 1h; high 3h; xhigh, max or ultra 4h.
        #[arg(long, value_parser = parse_duration_secs)]
        timeout: Option<u64>,
        #[arg(long = "allowed-tools", default_value = DEFAULT_ALLOWED_TOOLS)]
        allowed_tools: String,
        /// Permit an attempt up to N for this dispatch only, past the task's
        /// attempt_cap. Writes nothing: the next dispatch is gated again.
        #[arg(long = "allow-attempt")]
        allow_attempt: Option<i64>,
        /// Reasoning effort: low, medium, high, xhigh, max or ultra. Lowered
        /// to what the harness and model support; checked in the command, not
        /// by clap. Required on the first dispatch (unless the model has no
        /// effort setting); a reroute in the same attempt keeps the previous
        /// run's.
        #[arg(long)]
        effort: Option<String>,
        /// Why this profile, model and effort were chosen; recorded in the
        /// launch_choice event; required when require-reason is on.
        #[arg(long)]
        reason: Option<String>,
        /// Dispatch an important/high task without an APPROVE spec review; the reason is recorded in a spec_review_skipped event.
        #[arg(long = "skip-spec-review")]
        skip_spec_review: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show open tasks, or the runs of one task.
    Status {
        task: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print events with seq greater than `--since`.
    Events {
        #[arg(long, default_value_t = 0)]
        since: i64,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Block until a task reaches in_review / unverified / failed / cancelled /
    /// interrupted, or — with --run — until one run reaches a terminal status.
    Wait {
        /// Task id or unique prefix. Mutually exclusive with --run.
        #[arg(required_unless_present = "run", conflicts_with = "run")]
        task: Option<String>,
        /// Run id or unique prefix: block on that run's own terminal status
        /// (completed / failed / cancelled / interrupted) instead of the
        /// task's, and report its verdict if it was a review.
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_parser = parse_duration_secs, default_value = "30m")]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    /// Wait in the background until a watched pipeline stops or a notice opens; run it as a background command and act when it exits.
    ///
    /// Read-only. It looks at the events once a second and returns, exit 0, at
    /// the first look that finds a `pipeline_stopped` or `notice_opened` event
    /// after `--since` for the watched tasks (every task of the repository
    /// without `--task`), or a running pipeline that stopped answering. With
    /// nothing running and nothing found it returns at once with `idle` true.
    /// At `--timeout` it exits 3 with `timed_out` true. Start it with the
    /// `watch_since` of `pipeline start --json`, so a pipeline that stops
    /// before the watch begins is still returned; the next watch starts from
    /// this one's `last_seq`.
    #[command(hide = true)]
    Watch {
        /// Task id or unique prefix; repeat for several. Without it, every task of the repository.
        #[arg(long = "task", value_name = "TASK")]
        tasks: Vec<String>,
        /// Return events after this seq (a whole number, 0 or more); without it, the newest event when the watch starts.
        #[arg(long, value_name = "SEQ", value_parser = clap::value_parser!(i64).range(0..))]
        since: Option<i64>,
        /// Give up after D (default 110m) and exit 3.
        #[arg(long, value_name = "D", allow_hyphen_values = true)]
        timeout: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Ask a run to stop, escalating to a kill if its runner is dead.
    Cancel {
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Restart an interrupted run on the same profile using --resume.
    Resume {
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Manually ingest a result.json for a run.
    #[command(hide = true)]
    Submit {
        #[arg(short = 'f', long = "file")]
        file: std::path::PathBuf,
        #[arg(long)]
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Inspect the evidence the control plane captured for a task.
    Evidence {
        #[command(subcommand)]
        action: EvidenceAction,
    },
    /// List what a run's worker did, read from its stream.jsonl; --offset continues from a previous call's next_offset.
    #[command(hide = true)]
    Transcript {
        run: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long)]
        json: bool,
    },
    /// Start or inspect an independent review of a task's candidate.
    Review {
        #[command(subcommand)]
        action: ReviewAction,
    },
    /// Lint a spec file, or review a task's spec before it is dispatched.
    Spec {
        #[command(subcommand)]
        action: SpecAction,
    },
    /// Run the repo's approved checks in a run's worktree, as control_plane evidence.
    Verify {
        run: String,
        /// List what would run without running anything.
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// Per-check deadline; a check still running at this point is
        /// killed (fix round 1 / I2) and recorded as a failure.
        #[arg(long, value_parser = parse_duration_secs, default_value = "600s")]
        timeout: u64,
        /// Run in a temporary detached worktree at the task's base_commit
        /// instead of the run's worktree, to get a baseline.
        #[arg(long = "at-base")]
        at_base: bool,
        #[arg(long)]
        json: bool,
    },
    /// Record a long-lived decision in the repository.
    #[command(hide = true)]
    Decision {
        #[command(subcommand)]
        action: DecisionAction,
    },
    /// Manage the repo's catalogue of approved checks.
    Checks {
        #[command(subcommand)]
        action: ChecksAction,
    },
    /// Run the whole suite of approved checks on a main-line commit, and show whether HEAD has a green one.
    Suite {
        #[command(subcommand)]
        action: SuiteAction,
    },
    /// Remove the worktrees of finished tasks (pass, cancelled or accepted) that are clean; keep and list the rest.
    Worktrees {
        #[command(subcommand)]
        action: WorktreesAction,
    },
    /// Run a task to a short conclusion in the background with the implementers and reviewers you supply: dispatch, wait, protected-change gate, verify, review.
    Pipeline {
        #[command(subcommand)]
        action: PipelineAction,
    },
    /// List the open notices of every registered repository: each pipeline stop that waits on the commander or the human, with what to decide and the commands to run.
    ///
    /// A notice opens when a pipeline stops waiting on someone and closes when a
    /// new pipeline starts for its task, when the task is closed, or with
    /// `thoth notices close NOTICE --reason TEXT`. Each open notice is also a
    /// file THOTH_HOME/notices/NOTICE.json for other tools; the databases are
    /// the record, and the folder is repaired at the next notice change of the
    /// repository.
    #[command(args_conflicts_with_subcommands = true)]
    Notices {
        #[command(subcommand)]
        action: Option<NoticesAction>,
        #[arg(long)]
        json: bool,
    },
    /// Internal: the background process of one pipeline. Not part of the public surface.
    #[command(hide = true, name = "pipeline-run")]
    PipelineRun {
        pipeline: String,
        #[arg(long, hide = true)]
        supervised: bool,
    },
}

#[derive(Subcommand)]
pub enum NoticesAction {
    /// Close one open notice (its id is the pipeline id), with the reason recorded in its notice_closed event.
    Close {
        notice: String,
        /// Why nobody needs to act on it any more; required.
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum PipelineAction {
    /// Start the background pipeline for a code task that is queued, in_review, reject, unverified, interrupted or failed. Every choice is yours: Thoth walks your --implementer and --reviewer lists forward in order (never ranking, reordering or wrapping), reworks a REJECT on the next implementer entry and moves on from an entry that is ineligible, out of quota or interrupted. A list flag left out uses your stored default list (`thoth pipeline defaults set`) on a low or normal risk task.
    Start {
        task: String,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order and duplicates kept. Used in order: rework and hand-over take the next entry; a repeated entry authorises reuse. Left out: the stored default implementer list (low or normal risk only).
        #[arg(long = "implementer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        implementers: Vec<String>,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order and duplicates kept. Used in order from the first usable entry; one with the implementer run's model and effort is skipped. Left out: the stored default reviewer list (low or normal risk only).
        #[arg(long = "reviewer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        reviewers: Vec<String>,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order kept. When an important or high risk task has no implementer run and its current spec no APPROVE, the pipeline first runs `spec review start TASK --edit` on the first usable entry and waits; a quota or auth stop moves to the next entry. Left out: no spec review step.
        #[arg(long = "spec-reviewer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        spec_reviewers: Vec<String>,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order kept. When the spec review is a REVISE with edits, the pipeline runs `spec review confirm TASK` on the first usable entry; an APPROVE replaces the spec and the pipeline dispatches.
        #[arg(long = "spec-author", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        spec_authors: Vec<String>,
        /// Skip an entry whose deciding quota window is at least N percent used (1 to 100; read from `thoth profile usage`, no refresh). Left out: only recommend's eligibility decides.
        #[arg(long = "quota-threshold", value_name = "N", allow_hyphen_values = true)]
        quota_threshold: Option<String>,
        /// At important/high risk, append a REJECT's findings unchanged to the spec's constraints and rework, instead of stopping for your rewrite.
        #[arg(long = "fold-on-reject")]
        fold_on_reject: bool,
        /// The highest attempt number the task may reach (default: the task's attempt_cap).
        #[arg(long = "max-attempts", value_name = "N", allow_hyphen_values = true)]
        max_attempts: Option<String>,
        /// Wall-clock limit passed to dispatch (45, 5s, 30m, 2h); left out, dispatch keeps its effort-based default.
        #[arg(long, value_name = "D", allow_hyphen_values = true)]
        timeout: Option<String>,
        /// Wall-clock limit passed to review start; left out, review start keeps its effort-based default.
        #[arg(long = "review-timeout", value_name = "D", allow_hyphen_values = true)]
        review_timeout: Option<String>,
        /// Per-check deadline passed to verify (default 120m).
        #[arg(long = "verify-timeout", value_name = "D", allow_hyphen_values = true)]
        verify_timeout: Option<String>,
        /// How long to wait for a free verify slot (default 2h).
        #[arg(long = "verify-wait", value_name = "D", allow_hyphen_values = true)]
        verify_wait: Option<String>,
        /// Why these choices; required even when require-reason is off, and sent with every launch.
        #[arg(long, allow_hyphen_values = true)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Create a code task from a spec file and start its pipeline in one command (the light path). Every input `task create` or `pipeline start` would refuse is refused before anything is created; an important or high risk spec needs --spec-reviewer with --implementer and --reviewer as flags (the pipeline then runs the spec review first), and without --spec-reviewer it is refused with the heavy-path commands (task create, spec review, pipeline start). Returns at once unless --wait is given.
    New {
        /// The spec file, as for `task create -f`.
        #[arg(short = 'f', long = "file")]
        file: std::path::PathBuf,
        /// The task's title; left out, the first line of the goal.
        #[arg(long)]
        title: Option<String>,
        /// Where the task starts, as for `task create --base`.
        #[arg(long, value_name = "REF")]
        base: Option<String>,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order and duplicates kept, as for `pipeline start`. Left out: the stored default implementer list (low or normal risk only).
        #[arg(long = "implementer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        implementers: Vec<String>,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order and duplicates kept, as for `pipeline start`. Left out: the stored default reviewer list (low or normal risk only).
        #[arg(long = "reviewer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        reviewers: Vec<String>,
        /// As for `pipeline start`. With it, an important or high risk spec is accepted when --implementer and --reviewer are given as flags; the pipeline runs the spec review before its first dispatch.
        #[arg(long = "spec-reviewer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        spec_reviewers: Vec<String>,
        /// As for `pipeline start`.
        #[arg(long = "spec-author", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        spec_authors: Vec<String>,
        /// As for `pipeline start`.
        #[arg(long = "quota-threshold", value_name = "N", allow_hyphen_values = true)]
        quota_threshold: Option<String>,
        /// As for `pipeline start`.
        #[arg(long = "fold-on-reject")]
        fold_on_reject: bool,
        /// As for `pipeline start` (default: the task's attempt_cap).
        #[arg(long = "max-attempts", value_name = "N", allow_hyphen_values = true)]
        max_attempts: Option<String>,
        /// As for `pipeline start`.
        #[arg(long, value_name = "D", allow_hyphen_values = true)]
        timeout: Option<String>,
        /// As for `pipeline start`.
        #[arg(long = "review-timeout", value_name = "D", allow_hyphen_values = true)]
        review_timeout: Option<String>,
        /// As for `pipeline start` (default 120m).
        #[arg(long = "verify-timeout", value_name = "D", allow_hyphen_values = true)]
        verify_timeout: Option<String>,
        /// As for `pipeline start` (default 2h).
        #[arg(long = "verify-wait", value_name = "D", allow_hyphen_values = true)]
        verify_wait: Option<String>,
        /// Why these choices; required even when require-reason is off, and sent with every launch.
        #[arg(long, allow_hyphen_values = true)]
        reason: Option<String>,
        /// After starting, wait up to D for the pipeline to stop, as `pipeline show --wait`; exit 3 if it is still running then.
        #[arg(long, value_name = "D", allow_hyphen_values = true)]
        wait: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show the task's newest pipeline: a short conclusion first, then its settings and steps.
    Show {
        task: String,
        /// Wait up to D for the pipeline to stop; exit 3 if it is still running then.
        #[arg(long, value_name = "D", allow_hyphen_values = true)]
        wait: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Ask the task's running pipeline to stop. No worker is cancelled; use `thoth cancel RUN` for that.
    Stop {
        task: String,
        #[arg(long)]
        json: bool,
    },
    /// Your default implementer and reviewer lists on this machine (THOTH_HOME/pipeline-defaults.json), used by `pipeline start` for a list flag left out on a low or normal risk task. Not a config setting.
    Defaults {
        #[command(subcommand)]
        action: PipelineDefaultsAction,
    },
}

#[derive(Subcommand)]
pub enum PipelineDefaultsAction {
    /// Store a default list: a list whose flag is given replaces that stored list whole (order and duplicates kept); one left out stays as stored.
    Set {
        /// PROFILE:MODEL[:EFFORT]; repeatable, order and duplicates kept.
        #[arg(long = "implementer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        implementers: Vec<String>,
        /// PROFILE:MODEL[:EFFORT]; repeatable, order and duplicates kept.
        #[arg(long = "reviewer", value_name = "PROFILE:MODEL[:EFFORT]", allow_hyphen_values = true)]
        reviewers: Vec<String>,
        /// Why these are your defaults; stored with each list this call replaces.
        #[arg(long, allow_hyphen_values = true)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Read-only: the stored lists, with every entry that no longer passes the entry check on this machine.
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Remove the stored implementer list, reviewer list, or (without --only) both.
    Clear {
        #[arg(long, value_parser = ["implementer", "reviewer"])]
        only: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum WorktreesAction {
    /// Remove every clean worktree of a pass, cancelled or accepted task and list what was kept.
    Prune {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// List all settings.
    List { #[arg(long)] json: bool },
    /// Read one setting.
    Get { key: String, #[arg(long)] json: bool },
    /// Change one setting.
    Set { key: String, value: String, #[arg(long)] json: bool },
    /// Remove one stored setting so its environment variable or default applies.
    Unset { key: String, #[arg(long)] json: bool },
    /// Store an API key read from stdin or a hidden prompt (never from the command line).
    SetSecret {
        key: String,
        #[arg(hide = true, num_args = 0.., allow_hyphen_values = true)]
        value: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Remove a stored API key so its environment variable, if any, applies.
    UnsetSecret { key: String, #[arg(long)] json: bool },
}

#[derive(Subcommand, Debug)]
pub enum RecordsAction {
    /// Regenerate NAME.jsonl in records-dir from every registered repository of this computer.
    Export { #[arg(long)] json: bool },
}

#[derive(Subcommand, Debug)]
pub enum SuiteAction {
    /// Run the approved checks in a temporary checkout of a commit and record a suite_ran event.
    Run {
        /// The commit to run on; left out, the main worktree's HEAD.
        #[arg(long)]
        commit: Option<String>,
        /// Run only this check (repeatable, in the order given); left out, every check without a scope.
        #[arg(long = "check")]
        check: Vec<String>,
        /// With exactly one --check that has a scope: append --test NAME for each (repeatable).
        #[arg(long = "test")]
        test: Vec<String>,
        /// Per-check deadline; a check still running then is killed and recorded as a failure.
        #[arg(long, value_parser = parse_duration_secs, default_value = "120m")]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    /// Whether the main worktree's HEAD has a green whole-suite run, and the merges since the last one.
    Show {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ChecksAction {
    /// Propose a check (or replace one, clearing its approval).
    Add {
        id: String,
        /// The command line to run.
        #[arg(long)]
        cmd: String,
        /// argv, cmd, powershell, sh or bash.
        #[arg(long, default_value = "argv")]
        shell: String,
        /// Working directory, relative to the repo root.
        #[arg(long, default_value = ".")]
        cwd: String,
        /// hash: pin the program's resolved path and its bytes (default); path: pin its resolved path only, for a program outside the repository that updates itself
        #[arg(long = "exe-pin", default_value = "hash")]
        exe_pin: String,
        /// cargo-test-targets: a cargo test check that verify narrows to the task's test targets (--test NAME per target, or --tests); part of the approval
        #[arg(long)]
        scope: Option<String>,
        /// An input file the check depends on (repeatable); more are inferred.
        #[arg(long = "input")]
        input: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Approve every pending or changed check in one go; without a terminal (the commander) --reason is required.
    Approve {
        /// Read the files from this run's worktree instead of the main tree.
        #[arg(long)]
        run: Option<String>,
        /// Why this approval is right; recorded with it for the reviewer.
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show every check with its status: approved, stale or pending.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Delete a check from the catalogue.
    Remove {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Treat more files as protected: `name/`, `*.ext`, `prefix*`, a file name, or a whole path.
    Protect {
        pattern: String,
        #[arg(long)]
        json: bool,
    },
    /// Drop a pattern added with `protect`.
    Unprotect {
        pattern: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DecisionAction {
    /// Append one dated line to decisions.md (or `--file`). Does not commit.
    Add {
        text: String,
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SpecAction {
    /// Start, record or show a spec review.
    Review {
        #[command(subcommand)]
        action: SpecReviewAction,
    },
    /// Check a spec file with the fixed rules task create, task update-spec and spec review start apply first; exits 1 when an error would make them refuse.
    Lint {
        file: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SpecReviewAction {
    /// Launch a read-only spec reviewer against the task's current spec, checked out at the HEAD of the worktree the command runs in when that contains the task's base, otherwise at the task's base; the verdict is recorded as a spec_review event. Use a profile of the provider that did not write the spec.
    Start {
        task: String,
        /// A profile id.
        #[arg(long)]
        profile: String,
        /// The model. Required every time: a spec review keeps nothing from
        /// an earlier one.
        #[arg(long)]
        model: Option<String>,
        /// Wall-clock limit (45, 5s, 30m, 2h); the default follows the effort sent:
        /// none, low or medium 1h; high 3h; xhigh, max or ultra 4h.
        #[arg(long, value_parser = parse_duration_secs)]
        timeout: Option<u64>,
        /// Reasoning effort: low, medium, high, xhigh, max or ultra (see
        /// dispatch). Required every time; it can be left out only when the
        /// model has no effort setting.
        #[arg(long)]
        effort: Option<String>,
        /// Why this profile, model and effort were chosen; recorded in the
        /// launch_choice event; required when require-reason is on.
        #[arg(long)]
        reason: Option<String>,
        /// Edit mode: the reviewer may also propose edits to the spec, which
        /// thoth applies and keeps as a proposed spec for the author to
        /// confirm with `spec review confirm`.
        #[arg(long)]
        edit: bool,
        #[arg(long, conflicts_with = "edit", help = "Consistency mode: a cheap check that looks only for acceptance criteria that contradict each other and non-goals that conflict with a criterion; it does not count as the spec review the first dispatch may require")]
        consistency: bool,
        #[arg(long)]
        json: bool,
    },
    /// Launch the author's check of the edits the newest edit-mode spec review proposed: ok or revise per edit; an APPROVE replaces the task's spec with the proposed one.
    Confirm {
        task: String,
        /// A profile id.
        #[arg(long)]
        profile: String,
        /// The model. Required every time.
        #[arg(long)]
        model: Option<String>,
        /// Wall-clock limit (45, 5s, 30m, 2h); the default follows the effort sent:
        /// none, low or medium 1h; high 3h; xhigh, max or ultra 4h.
        #[arg(long, value_parser = parse_duration_secs)]
        timeout: Option<u64>,
        /// Reasoning effort, as for spec review start.
        #[arg(long)]
        effort: Option<String>,
        /// Why this profile, model and effort were chosen; recorded in the
        /// launch_choice event; required when require-reason is on.
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Record a spec review made outside thoth (APPROVE or REVISE of the task's current spec, each finding bound to an acceptance criterion).
    Record {
        task: String,
        #[arg(short = 'f', long = "file")]
        file: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Show the newest spec review and whether the current spec is approved for its first dispatch.
    Show {
        task: String,
        /// Write the newest spec review's proposed spec (its edits applied) to
        /// this file, byte for byte; exits 1 when there is none for the
        /// current spec.
        #[arg(long, value_name = "FILE")]
        proposed_out: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ReviewAction {
    /// Launch a reviewer run against the task's newest completed candidate.
    Start {
        task: String,
        /// A profile id.
        #[arg(long)]
        profile: String,
        /// The model. Required on the first review of an attempt; starting
        /// the review of the same attempt again keeps the previous run's.
        #[arg(long)]
        model: Option<String>,
        /// Wall-clock limit (45, 5s, 30m, 2h); the default follows the effort sent:
        /// none, low or medium 1h; high 3h; xhigh, max or ultra 4h.
        #[arg(long, value_parser = parse_duration_secs)]
        timeout: Option<u64>,
        /// Reasoning effort: low, medium, high, xhigh, max or ultra (see
        /// dispatch). Required on the first review of an attempt (unless the
        /// model has no effort setting); starting it again keeps the previous
        /// run's.
        #[arg(long)]
        effort: Option<String>,
        /// Why this profile, model and effort were chosen; recorded in the
        /// launch_choice event; required when require-reason is on.
        #[arg(long)]
        reason: Option<String>,
        /// Edit mode: the reviewer may attach a small fix to its REJECT,
        /// which thoth applies in the fix worktree, checks against fixed
        /// bounds and commits on thoth/TASK/aN-fix for `verify` and
        /// `review confirm`. Code tasks get edit mode by default; docs and
        /// review tasks only with --edit; a research task cannot attach a
        /// fix (its review is a source check).
        #[arg(long, conflicts_with = "no_edit")]
        edit: bool,
        /// A plain review: no fix is attached, even on a code task (where
        /// edit mode is the default). Docs, review and research tasks are
        /// reviewed this way unless --edit is given (refused for research).
        #[arg(long)]
        no_edit: bool,
        #[arg(long)]
        json: bool,
    },
    /// Launch the confirmer of the pending fix (an edit review's applied fix, after `thoth verify RUN` on it): it judges only the fix's edits, ok or revise each. APPROVE passes the task on the fix branch when the fix's verify is green or red only with failures the task's base commit has too (fix_verify.no_new_failures) and no required check is missing; anything else rejects it, to be redone from the original candidate.
    Confirm {
        task: String,
        /// A profile id.
        #[arg(long)]
        profile: String,
        /// The model. Required every time; it may not be the edit review's
        /// model at the edit review's effort.
        #[arg(long)]
        model: String,
        /// Wall-clock limit (45, 5s, 30m, 2h); the default follows the effort sent:
        /// none, low or medium 1h; high 3h; xhigh, max or ultra 4h.
        #[arg(long, value_parser = parse_duration_secs)]
        timeout: Option<u64>,
        /// Reasoning effort, as for review start; required unless the model
        /// has no effort setting.
        #[arg(long)]
        effort: Option<String>,
        /// Why this profile, model and effort were chosen; recorded in the
        /// launch_choice event; required when require-reason is on.
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Put a rejected task back to in_review so its newest candidate is
    /// reviewed again without a new implementer run: only for a REJECT of
    /// route process_only (process, format or evidence findings only), or of
    /// route spec_error with no behaviour finding once the spec's content was
    /// rewritten (see `review show --json`'s triage). Then run `review start`.
    Reopen {
        task: String,
        /// Why the same candidate is reviewed again; required, recorded in
        /// the review_reopened event.
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show the newest review's verdict, findings and opened evidence.
    Show {
        task: String,
        /// Also show the worker claims the review judged (`claims` is null
        /// without it; `thoth task result` has them too).
        #[arg(long)]
        full: bool,
        #[arg(long)]
        json: bool,
    },
    /// Record an external review (produced outside thoth, e.g. by a
    /// commander session) for a task, settling it the same way a Thoth
    /// reviewer run's verdict would.
    Record {
        task: String,
        #[arg(short = 'f', long = "file")]
        file: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Print everything a reviewer needs to judge a task (spec, evidence
    /// index, full diffs, the worker's claims, earlier reviews) in one
    /// read-only document. The worker's own summary is left out on purpose.
    Packet {
        task: String,
        /// Write the document to FILE instead of stdout.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ProfileAction {
    /// Register a profile. `--config-dir` must already exist.
    Add {
        /// Profile id, e.g. claude-a / claude-b.
        id: String,
        #[arg(long)]
        provider: String,
        #[arg(long)]
        harness: String,
        #[arg(long = "config-dir")]
        config_dir: std::path::PathBuf,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List every registered profile.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Run `claude auth status --json` for this profile and report the identity.
    Check {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Log in to a CLI account in this terminal and register it as a profile.
    Login {
        /// Profile id; left out, one is chosen (claude-a, codex-a, agy-a, ...).
        id: Option<String>,
        #[arg(long, value_parser = ["claude-code", "codex", "antigravity"])]
        harness: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Point an existing profile at a different config directory (which must
    /// already exist), e.g. after moving the state directory.
    SetConfigDir {
        id: String,
        dir: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Forget that a model was recorded as unavailable on this account (a
    /// `model_unavailable` quota event), so the launch commands accept it
    /// again. The model is matched in any letter case.
    ForgetModel {
        id: String,
        model: String,
        #[arg(long)]
        json: bool,
    },
    /// Mark a profile as also used by a human (`on`) or not (`off`): runs on
    /// a shared profile record their quota points as unreliable. Refused
    /// while THOTH_RUN_ID is set.
    SetShared {
        id: String,
        #[arg(value_parser = ["on", "off"])]
        value: String,
        #[arg(long)]
        json: bool,
    },
    /// Show the last known quota windows for registered profiles.
    Usage {
        id: Option<String>,
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum TaskAction {
    /// Create a task from a v6 section 6.3 spec file.
    Create {
        #[arg(short = 'f', long = "file")]
        file: std::path::PathBuf,
        #[arg(long)]
        title: Option<String>,
        /// Where the task starts: any name that resolves to a commit, such as a branch or a sha. Without it, the HEAD of the worktree the command runs in.
        #[arg(long, value_name = "REF")]
        base: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show one task. Accepts a full ULID or a unique prefix of 6+ chars.
    Show {
        task: String,
        #[arg(long)]
        json: bool,
    },
    /// Replace a task's spec. Allowed while the task is draft, queued, reject or unverified.
    #[command(name = "update-spec")]
    UpdateSpec {
        task: String,
        #[arg(short = 'f', long = "file")]
        file: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Mark a queued code task of low or normal risk that gets no review of its own: after an accepted verify it waits for a later batch review. Work that writes data keeps its own review.
    #[command(name = "batch-review")]
    BatchReview {
        task: String,
        /// Why the task can wait for a batch review; recorded in the batch_review_marked event.
        #[arg(long)]
        reason: String,
        #[arg(long)]
        json: bool,
    },
    /// Abandon a task: queued, failed, interrupted, unverified or reject -> cancelled;
    /// in_review too for a docs, research or review task.
    /// Removes the clean worktrees of finished tasks; one with uncommitted changes is kept and reported.
    Close {
        task: String,
        /// Why the task is abandoned; recorded in the task_closed event.
        #[arg(long)]
        reason: String,
        /// The task's work was merged outside Thoth, in this commit of its recorded base branch: the task becomes merged_outside, not cancelled; --reason goes into the task_merged_outside event. No verdict is written or changed.
        #[arg(long, value_name = "COMMIT")]
        merged: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Take a docs, research or review task's delivery: in_review -> accepted.
    /// Records no review and no verdict. Removes the clean worktrees of finished tasks.
    Accept {
        task: String,
        /// Why the delivery is taken; recorded in the task_accepted event.
        #[arg(long)]
        reason: String,
        #[arg(long)]
        json: bool,
    },
    /// Print the newest result.json a task's worker delivered: summary and claims. Read-only.
    Result {
        task: String,
        /// Read this run's newest result instead; it must belong to the task.
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum EvidenceAction {
    /// List a task's evidence index.
    List {
        task: String,
        #[arg(long)]
        json: bool,
    },
    /// Print one evidence record and the head of its stored bytes. Records an
    /// `evidence_opened` event.
    Show {
        /// An evidence code, e.g. E001.
        code: String,
        /// Which task the code belongs to. Optional when THOTH_RUN_ID is set
        /// (a worker or reviewer) or when the code is unique across tasks.
        #[arg(long)]
        task: Option<String>,
        /// How many bytes of the stored blob to print.
        #[arg(long)]
        bytes: Option<u64>,
        #[arg(long)]
        json: bool,
    },
}

pub(crate) const MAX_DURATION_SECS: u64 = 7 * 24 * 3600;

pub fn parse_duration_secs(s: &str) -> Result<u64, String> {
    if s.is_empty() {
        return Err("duration is empty".to_string());
    }
    let (digits, mult) = match s.chars().last().unwrap() {
        's' => (&s[..s.len() - 1], 1u64),
        'm' => (&s[..s.len() - 1], 60u64),
        'h' => (&s[..s.len() - 1], 3600u64),
        c if c.is_ascii_digit() => (s, 1u64),
        c => return Err(format!("unknown duration suffix '{c}'; use s, m or h")),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("'{s}' is not a duration like 45, 5s, 30m or 2h"));
    }
    let n: u64 = digits
        .parse()
        .map_err(|_| format!("'{digits}' does not fit in a u64"))?;
    let secs = n
        .checked_mul(mult)
        .ok_or_else(|| format!("duration '{s}' overflows"))?;
    if secs > MAX_DURATION_SECS {
        return Err(format!(
            "duration '{s}' is {secs}s, which is more than the {MAX_DURATION_SECS}s (7 day) maximum"
        ));
    }
    Ok(secs)
}

fn parse_mcp_wait(s: &str) -> Result<u64, String> {
    let seconds = parse_duration_secs(s)?;
    if (1..=3600).contains(&seconds) {
        Ok(seconds)
    } else {
        Err("must be between 1 second and 3600 seconds".to_string())
    }
}

fn parse_result_bytes(s: &str) -> Result<usize, String> {
    let value = s
        .parse::<usize>()
        .map_err(|_| "must be an integer".to_string())?;
    if value >= 200 {
        Ok(value)
    } else {
        Err("must be at least 200".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_duration_secs;

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration_secs("45"), Ok(45));
        assert_eq!(parse_duration_secs("5s"), Ok(5));
        assert_eq!(parse_duration_secs("30m"), Ok(1800));
        assert_eq!(parse_duration_secs("2h"), Ok(7200));
    }

    #[test]
    fn durations_reject_garbage() {
        assert!(parse_duration_secs("").is_err());
        assert!(parse_duration_secs("m").is_err());
        assert!(parse_duration_secs("30x").is_err());
        assert!(parse_duration_secs("-5s").is_err());
    }

    #[test]
    fn durations_reject_more_than_seven_days_but_accept_exactly_seven() {
        assert_eq!(parse_duration_secs("168h"), Ok(604_800));
        assert!(parse_duration_secs("169h").is_err());
        assert!(parse_duration_secs("604801s").is_err());
        assert!(parse_duration_secs("604800s").is_ok());
    }
}
