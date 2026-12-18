pub mod agent;

use super::{AuthStatus, CommandPlan, Harness, HarnessAdapter, LaunchRequest, StreamEvent};
use crate::config::Paths;
use anyhow::{bail, Result};
use std::path::Path;

pub const HARNESS_NAME: &str = "demo";

pub const MODEL: &str = "scripted";

pub const DEMO_FILE: &str = "demo.json";

pub const MADE_BY: &str = "thoth demo";

pub const AGENT_SUBCOMMAND: &str = "demo-agent";

pub const HARNESS: Harness = Harness {
    name: HARNESS_NAME,
    adapter: || Box::new(DemoAdapter::from_env()),
    bin: demo_bin,
};

pub fn demo_bin() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "thoth".to_string())
}

pub fn demo_file_content() -> String {
    serde_json::json!({ "made_by": MADE_BY, "version": env!("CARGO_PKG_VERSION") }).to_string()
}

pub fn is_demo_home(home: &Path) -> bool {
    std::fs::read_to_string(home.join(DEMO_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v["made_by"] == MADE_BY)
}

pub fn outside_refusal(profile_id: &str) -> String {
    format!("profile {profile_id} uses harness demo, which runs only in a folder made by thoth demo")
}

pub fn require_launchable(home: &Path, profile_id: &str, harness: &str) -> Result<()> {
    if harness == HARNESS_NAME {
        if is_demo_home(home) {
            return Ok(());
        }
        bail!("{}", outside_refusal(profile_id));
    }
    crate::commands::profile::require_supported_harness(&format!("profile {profile_id}"), harness)
}

pub fn refuse_outside_demo_home(paths: &Paths, profile_id: &str) -> Result<()> {
    if !paths.global_db().is_file() {
        return Ok(());
    }
    let gconn = crate::db::open_global(paths)?;
    match crate::db::global::get_profile(&gconn, profile_id)? {
        Some(p) if p.harness == HARNESS_NAME => require_launchable(&paths.home, profile_id, &p.harness),
        _ => Ok(()),
    }
}

pub struct DemoAdapter {
    pub bin: String,
}

impl DemoAdapter {
    pub fn from_env() -> Self {
        DemoAdapter { bin: demo_bin() }
    }
}

impl HarnessAdapter for DemoAdapter {
    fn build_command(&self, req: &LaunchRequest<'_>) -> CommandPlan {
        let mut args = vec![AGENT_SUBCOMMAND.to_string()];
        match req.resume_session_id {
            Some(sid) => args.extend(["--resume".to_string(), sid.to_string()]),
            None => args.extend(["--session-id".to_string(), req.session_id.to_string()]),
        }
        if let Some(settings) = &req.settings_path {
            args.push("--settings".to_string());
            args.push(settings.display().to_string());
        }
        CommandPlan {
            program: self.bin.clone(),
            args,
            env: req.extra_env.clone(),
            cwd: req.cwd.clone(),
            stdin: Some(req.prompt.clone()),
        }
    }

    fn auth_command(&self, _config_dir: &str, cwd: &Path) -> CommandPlan {
        CommandPlan { program: self.bin.clone(), args: vec!["--version".to_string()], env: Vec::new(), cwd: cwd.to_path_buf(), stdin: None }
    }

    fn login_command(&self, config_dir: &str, cwd: &Path) -> CommandPlan {
        self.auth_command(config_dir, cwd)
    }

    fn parse_auth_status(&self, _stdout: &str) -> Result<AuthStatus> {
        Ok(logged_in())
    }

    fn auth_without_program(&self) -> Option<AuthStatus> {
        Some(logged_in())
    }

    fn parse_stream_line(&self, line: &str) -> StreamEvent {
        super::claude_code::ClaudeCodeAdapter { bin: self.bin.clone() }.parse_stream_line(line)
    }

    fn check_model(&self, profile_id: &str, model: &str, _known_models: &str) -> Result<()> {
        if model.trim() != MODEL {
            bail!("profile {profile_id} runs the demo harness, whose only model is {MODEL}; pass --model {MODEL}");
        }
        Ok(())
    }

    fn implementer_allowed_tools(&self, given: &str, _research: bool) -> String {
        given.to_string()
    }

    fn hooks_through_inbox(&self) -> bool {
        true
    }
}

fn logged_in() -> AuthStatus {
    AuthStatus { logged_in: true, ..AuthStatus::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_home_needs_a_demo_file_made_by_thoth_demo() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_demo_home(dir.path()));
        std::fs::write(dir.path().join(DEMO_FILE), r#"{"made_by":"someone else"}"#).unwrap();
        assert!(!is_demo_home(dir.path()));
        std::fs::write(dir.path().join(DEMO_FILE), "not json").unwrap();
        assert!(!is_demo_home(dir.path()));
        std::fs::write(dir.path().join(DEMO_FILE), demo_file_content()).unwrap();
        assert!(is_demo_home(dir.path()));
        let v: serde_json::Value = serde_json::from_str(&demo_file_content()).unwrap();
        assert_eq!(v, serde_json::json!({"made_by": "thoth demo", "version": env!("CARGO_PKG_VERSION")}));
    }

    #[test]
    fn demo_profiles_launch_only_in_a_demo_home_and_others_keep_their_rule() {
        let dir = tempfile::tempdir().unwrap();
        let err = require_launchable(dir.path(), "demo-worker", HARNESS_NAME).unwrap_err();
        assert_eq!(err.to_string(), "profile demo-worker uses harness demo, which runs only in a folder made by thoth demo");
        assert!(require_launchable(dir.path(), "claude-a", "claude-code").is_ok());
        let err = require_launchable(dir.path(), "x", "nope").unwrap_err();
        assert_eq!(err.to_string(), "profile x uses harness 'nope', but only claude-code, codex, antigravity are supported");
        std::fs::write(dir.path().join(DEMO_FILE), demo_file_content()).unwrap();
        assert!(require_launchable(dir.path(), "demo-worker", HARNESS_NAME).is_ok());
    }

    #[test]
    fn demo_command_is_the_agent_subcommand_with_claudes_session_and_settings() {
        let a = DemoAdapter { bin: "/x/thoth".into() };
        let settings = std::path::PathBuf::from("/r/hooks-settings.json");
        let req = LaunchRequest {
            prompt: "P".into(),
            model: MODEL,
            session_id: "S1",
            resume_session_id: None,
            allowed_tools: "Bash",
            config_dir: "/c",
            cwd: "/w".into(),
            settings_path: Some(settings),
            extra_env: vec![("THOTH_RUN_ID".into(), "R".into())],
            review_output: None,
            timeout_seconds: 60,
            effort: None,
            research: false,
            reviewer: false,
        };
        let plan = a.build_command(&req);
        assert_eq!(plan.program, "/x/thoth");
        assert_eq!(plan.args, ["demo-agent", "--session-id", "S1", "--settings", "/r/hooks-settings.json"]);
        assert_eq!(plan.stdin.as_deref(), Some("P"));
        assert_eq!(plan.env, [("THOTH_RUN_ID".to_string(), "R".to_string())]);
        let resumed = a.build_command(&LaunchRequest { resume_session_id: Some("S0"), settings_path: None, ..req });
        assert_eq!(resumed.args, ["demo-agent", "--resume", "S0"]);
        assert!(a.check_model("demo-worker", "scripted", "").is_ok());
        assert!(a.check_model("demo-worker", "opus", "").is_err());
        assert!(a.auth_without_program().is_some_and(|s| s.logged_in));
    }
}
