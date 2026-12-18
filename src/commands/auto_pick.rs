use crate::adapter::effort::{self, SupportedLevels};
use crate::db::global::{self, Profile};
use crate::db::state::Run;
use crate::ids;
use anyhow::{bail, Result};
use rusqlite::Connection;
use std::path::Path;

pub(crate) const AUTO: &str = "auto";

pub(crate) fn is_auto(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case(AUTO)
}

pub(crate) fn refuse_auto(
    role: &str,
    task: &str,
    profile: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<()> {
    let mut flags = Vec::new();
    if profile == AUTO {
        flags.push("--profile");
    }
    if model.is_some_and(is_auto) {
        flags.push("--model");
    }
    if effort.is_some_and(is_auto) {
        flags.push("--effort");
    }
    if flags.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = flags.iter().map(|f| format!("{f} auto")).collect();
    bail!(
        "{} was removed: Thoth no longer picks the profile, model or effort for you. Give {} a \
         value yourself; thoth recommend --role {role} --task {task} shows each profile's quota",
        named.join(", "),
        flags.join(", ")
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    KeepsPrevious,
    EveryTime,
    Confirm,
}

pub(crate) struct Request<'a> {
    pub(crate) task_id: &'a str,
    pub(crate) role: &'a str,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<String>,
    pub(crate) previous: Option<&'a Run>,
    pub(crate) retry: Retry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) model: String,
    pub(crate) effort: Option<String>,
    pub(crate) inherited_model: bool,
    pub(crate) inherited_effort: bool,
    pub(crate) previous_run: Option<String>,
}

impl Choice {
    pub(crate) fn warning(&self) -> Option<String> {
        let run = self.previous_run.as_deref()?;
        let kept = match (self.inherited_model, self.inherited_effort) {
            (true, true) => format!(
                "model {} and effort {}",
                self.model,
                self.effort.as_deref().unwrap_or("none")
            ),
            (true, false) => format!("model {}", self.model),
            (false, true) => format!("effort {}", self.effort.as_deref().unwrap_or("none")),
            (false, false) => return None,
        };
        Some(format!("{kept} kept from run {run} (same attempt)"))
    }
}

pub(crate) fn effort_optional(gconn: &Connection, profile: &Profile, model: &str) -> bool {
    effort::carried_level(&profile.harness, model).is_some()
        || crate::model_list::no_effort(gconn, profile, model).is_some()
        || matches!(
            effort::supported_levels(&profile.harness, model, Path::new(&profile.config_dir)),
            SupportedLevels::NoEffort | SupportedLevels::NotApplicable
        )
}

pub(crate) fn choose(
    gconn: &Connection,
    req: &Request<'_>,
    profile: &Profile,
    check_model: impl Fn(&str) -> Result<()>,
) -> Result<Choice> {
    let previous = req.previous.filter(|_| req.retry == Retry::KeepsPrevious);
    let (model, inherited_model) = match (req.model, previous) {
        (Some(m), _) => (Some(m.to_string()), false),
        (None, Some(prev)) => {
            let prev_harness = global::get_profile(gconn, &prev.account)?.map(|p| p.harness);
            if prev_harness.as_deref() != Some(profile.harness.as_str()) {
                bail!(
                    "task {}: --model was left out, but the previous run {}'s model {} is for \
                     another harness (it ran on profile {}, {}; profile {} is {}); pass --model \
                     for this profile",
                    req.task_id,
                    prev.run_id,
                    prev.model,
                    prev.account,
                    prev_harness.as_deref().unwrap_or("no longer registered"),
                    profile.profile_id,
                    profile.harness
                );
            }
            (Some(prev.model.clone()), true)
        }
        (None, None) => (None, false),
    };
    if let Some(m) = &model {
        check_model(m)?;
    }
    let kept_effort = previous
        .and_then(|prev| effort::parse_launch(&prev.spec))
        .and_then(|l| l.effort_requested);
    let (effort, inherited_effort) = match (&req.effort, kept_effort) {
        (Some(level), _) => (Some(level.clone()), false),
        (None, Some(level)) => (Some(level), true),
        (None, None) => (None, false),
    };
    let mut missing = Vec::new();
    if model.is_none() {
        missing.push("--model");
    }
    let needs_effort = model.as_deref().is_none_or(|m| !effort_optional(gconn, profile, m));
    if effort.is_none() && needs_effort {
        missing.push("--effort");
    }
    if !missing.is_empty() {
        let when = match req.retry {
            Retry::KeepsPrevious => {
                "Give them on the first launch; a reroute in the same attempt keeps the previous \
                 run's"
            }
            Retry::EveryTime => "spec review start needs them every time",
            Retry::Confirm => "review confirm needs them every time",
        };
        bail!(
            "task {}: {} {} missing: Thoth no longer picks the model or effort for you. {when}; \
             --effort can be left out only for a model without an effort setting (haiku), an agy \
             model whose name ends in its level (gemini-3.8-flash-high), or an agy model agy \
             refused --effort for on this profile (thoth models shows it as no effort). thoth \
             recommend --role {} --task {} shows each profile's quota",
            req.task_id,
            missing.join(" and "),
            if missing.len() == 1 { "is" } else { "are" },
            req.role,
            req.task_id
        );
    }
    let Some(model) = model else {
        unreachable!("a left-out model is refused above")
    };
    let previous_run = (inherited_model || inherited_effort)
        .then(|| previous.map(|p| p.run_id.clone()))
        .flatten();
    Ok(Choice { model, effort, inherited_model, inherited_effort, previous_run })
}

pub(crate) fn require_reason_gate(
    task_id: &str,
    command: &str,
    reason: Option<&str>,
    require_reason: bool,
) -> Result<()> {
    if require_reason && reason.is_none() {
        bail!(
            "task {task_id}: require-reason is on, so every {command} needs --reason TEXT saying \
             why this profile, model and effort were chosen (MCP: the reason parameter); a human \
             can run thoth config set require-reason off"
        );
    }
    Ok(())
}

pub(crate) fn launch_settings(gconn: &Connection, choice: &Choice, profile: &Profile) -> effort::LaunchSettings {
    if let Some(no_effort) = crate::model_list::no_effort(gconn, profile, &choice.model) {
        return effort::LaunchSettings {
            effort_requested: choice.effort.clone(),
            effort: None,
            effort_note: Some(no_effort.launch_note(&choice.model, &profile.profile_id)),
        };
    }
    let r = effort::resolve(
        &profile.harness,
        &choice.model,
        Path::new(&profile.config_dir),
        choice.effort.as_deref(),
    );
    effort::LaunchSettings { effort_requested: r.requested, effort: r.sent, effort_note: r.note }
}

pub(crate) const SOURCE_DISPATCH: &str = "dispatch";
pub(crate) const SOURCE_REVIEW_START: &str = "review_start";
pub(crate) const SOURCE_SPEC_REVIEW_START: &str = "spec_review_start";
pub(crate) const SOURCE_SPEC_REVIEW_CONFIRM: &str = "spec_review_confirm";
pub(crate) const SOURCE_REVIEW_CONFIRM: &str = "review_confirm";

pub(crate) struct LaunchChoice<'a> {
    pub(crate) role: &'static str,
    pub(crate) source: &'static str,
    pub(crate) task_spec: &'a str,
    pub(crate) risk: &'a str,
    pub(crate) profile: &'a str,
    pub(crate) choice: &'a Choice,
    pub(crate) launch: &'a effort::LaunchSettings,
    pub(crate) previous: Option<&'a Run>,
    pub(crate) reason: Option<&'a str>,
    pub(crate) require_reason: bool,
    pub(crate) read_first_count: usize,
}

impl LaunchChoice<'_> {
    pub(crate) fn detail(&self) -> serde_json::Value {
        let (task_type, difficulty) = crate::spec::labels(self.task_spec);
        serde_json::json!({
            "role": self.role,
            "source": self.source,
            "task_type": task_type,
            "difficulty": difficulty,
            "risk": self.risk,
            "actual": {
                "profile": self.profile,
                "model": self.choice.model,
                "effort_requested": self.launch.effort_requested,
                "effort": self.launch.effort,
            },
            "inherited": {
                "model": self.choice.inherited_model,
                "effort": self.choice.inherited_effort,
            },
            "previous_run": self.previous.map(|p| p.run_id.clone()),
            "reason": self.reason,
            "require_reason": self.require_reason,
            "read_first_count": self.read_first_count,
        })
    }
}

pub(crate) fn clean_reason(reason: Option<&str>) -> Result<Option<String>> {
    match reason.map(str::trim) {
        None => Ok(None),
        Some("") => bail!("--reason must not be empty"),
        Some(text) => Ok(Some(text.to_string())),
    }
}

pub(crate) fn mark_recovered(
    gconn: &Connection,
    profile_id: &str,
    task_id: &str,
    run_id: &str,
) -> Result<bool> {
    let tx = crate::db::write_tx(gconn)?;
    let parked = global::get_profile(&tx, profile_id)?.is_some_and(|p| p.status == "rate_limited");
    if parked {
        global::set_profile_status(&tx, profile_id, "active")?;
        global::insert_quota_event(
            &tx,
            &ids::now_rfc3339(),
            profile_id,
            "window_reset",
            &serde_json::json!({
                "source": "auto",
                "task_id": task_id,
                "run_id": run_id,
            }),
        )?;
    }
    tx.commit()?;
    Ok(parked)
}

pub(crate) fn mark_logged_in_again(
    gconn: &Connection,
    profile_id: &str,
    task_id: &str,
    run_id: &str,
    source: &str,
) -> Result<bool> {
    let tx = crate::db::write_tx(gconn)?;
    let logged_out = global::get_profile(&tx, profile_id)?.is_some_and(|p| p.status == "logged_out");
    if logged_out {
        global::set_profile_status(&tx, profile_id, "active")?;
        global::insert_quota_event(
            &tx,
            &ids::now_rfc3339(),
            profile_id,
            "login_restored",
            &serde_json::json!({"source": source, "task_id": task_id, "run_id": run_id}),
        )?;
    }
    tx.commit()?;
    Ok(logged_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_is_matched_trimmed_and_in_any_case() {
        assert!(is_auto("auto"));
        assert!(is_auto(" AUTO "));
        assert!(!is_auto("automatic"));
        assert!(!is_auto("high"));
    }

    #[test]
    fn refuse_auto_names_every_auto_flag_and_points_to_recommend() {
        assert!(refuse_auto("implementer", "T1", "claude-a", Some("sonnet"), Some("high")).is_ok());
        assert!(refuse_auto("implementer", "T1", "AUTO", None, None).is_ok());
        let e = refuse_auto("reviewer", "T1", "auto", Some(" Auto "), Some("AUTO"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("--profile auto, --model auto, --effort auto was removed"), "{e}");
        assert!(e.contains("thoth recommend --role reviewer --task T1"), "{e}");
    }

    #[test]
    fn the_kept_values_are_named_in_one_warning() {
        let choice = |m: bool, e: bool| Choice {
            model: "sonnet".into(),
            effort: Some("high".into()),
            inherited_model: m,
            inherited_effort: e,
            previous_run: (m || e).then(|| "R1".to_string()),
        };
        assert_eq!(
            choice(true, true).warning().as_deref(),
            Some("model sonnet and effort high kept from run R1 (same attempt)")
        );
        assert_eq!(choice(true, false).warning().as_deref(), Some("model sonnet kept from run R1 (same attempt)"));
        assert_eq!(choice(false, true).warning().as_deref(), Some("effort high kept from run R1 (same attempt)"));
        assert_eq!(choice(false, false).warning(), None);
    }

    #[test]
    fn require_reason_refuses_only_when_on_and_missing() {
        assert!(require_reason_gate("T1", "dispatch", None, false).is_ok());
        assert!(require_reason_gate("T1", "dispatch", Some("why"), true).is_ok());
        let e = require_reason_gate("T1", "review start", None, true).unwrap_err().to_string();
        assert!(e.contains("--reason") && e.contains("require-reason off"), "{e}");
    }

    #[test]
    fn a_blank_reason_is_refused_and_a_given_one_is_trimmed() {
        assert_eq!(clean_reason(None).unwrap(), None);
        assert_eq!(clean_reason(Some("  why  ")).unwrap().as_deref(), Some("why"));
        assert!(clean_reason(Some(" 	 ")).unwrap_err().to_string().contains("--reason must not be empty"));
    }

    #[test]
    fn mark_recovered_writes_one_window_reset_without_profile_auto() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_global(&conn).unwrap();
        let profile = |id: &str, status: &str| Profile {
            profile_id: id.into(),
            provider: "anthropic".into(),
            harness: "claude-code".into(),
            account_label: None,
            config_dir: "C:/cfg".into(),
            default_models: None,
            status: status.into(),
        };
        global::insert_profile(&conn, &profile("claude-a", "active")).unwrap();
        global::insert_profile(&conn, &profile("claude-b", "rate_limited")).unwrap();

        assert!(mark_recovered(&conn, "claude-b", "T1", "R1").unwrap());
        assert_eq!(global::get_profile(&conn, "claude-b").unwrap().unwrap().status, "active");
        let events = global::list_quota_events(&conn, "claude-b").unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].kind, "window_reset");
        let detail: serde_json::Value = serde_json::from_str(&events[0].detail).unwrap();
        assert_eq!(
            detail,
            serde_json::json!({"source": "auto", "task_id": "T1", "run_id": "R1"})
        );

        assert!(!mark_recovered(&conn, "claude-b", "T1", "R2").unwrap());
        assert!(!mark_recovered(&conn, "claude-a", "T1", "R2").unwrap());
        assert_eq!(global::list_quota_events(&conn, "claude-b").unwrap().len(), 1);
        assert!(global::list_quota_events(&conn, "claude-a").unwrap().is_empty());
    }
}
