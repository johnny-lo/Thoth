use crate::config::Paths;
use crate::db::global::{Profile, StoredModels};
use serde_json::Value;
use std::time::Duration;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

const MAX_AGE_SECS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reread {
    pub(crate) profile_id: String,
    pub(crate) status: &'static str,
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refresh {
    pub(crate) enabled: bool,
    pub(crate) skipped: Option<&'static str>,
    pub(crate) results: Vec<Reread>,
}

impl Refresh {
    pub(crate) fn json(&self) -> Value {
        serde_json::json!({"enabled": self.enabled, "skipped": self.skipped, "results": self.results.iter()
            .map(|r| serde_json::json!({"profile_id": r.profile_id, "status": r.status, "error": r.error}))
            .collect::<Vec<_>>()})
    }

    pub(crate) fn warn_unless_json(&self, json_output: bool) {
        if json_output {
            return;
        }
        for r in self.results.iter().filter(|r| r.status == "failed") {
            masked_eprintln!(
                "warning: model list re-read for {} failed: {}; keeping the stored list",
                r.profile_id,
                r.error.as_deref().unwrap_or("")
            );
        }
    }
}

fn max_age() -> time::Duration {
    #[cfg(debug_assertions)]
    if let Some(secs) = std::env::var("THOTH_TEST_MODEL_LIST_MAX_AGE_SECS").ok().and_then(|v| v.parse().ok()) {
        return time::Duration::seconds(secs);
    }
    time::Duration::seconds(MAX_AGE_SECS)
}

fn is_due(stored: Option<&StoredModels>, now: OffsetDateTime, max_age: time::Duration) -> bool {
    let Some(s) = stored.filter(|s| !s.models.is_empty()) else { return true };
    let Some(seen) = s.seen_at.as_deref().and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok()) else {
        return true;
    };
    now - seen >= max_age
}

fn stored_of(row: &(Option<String>, Option<String>)) -> Option<StoredModels> {
    let models = serde_json::from_str(row.0.as_deref()?).ok()?;
    Some(StoredModels { models, seen_at: row.1.clone() })
}

pub(crate) fn refresh_stale(paths: &Paths) -> Refresh {
    if !crate::commands::settings::read_flags(&paths.home) {
        return Refresh { enabled: false, skipped: Some("off"), results: Vec::new() };
    }
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        return Refresh { enabled: true, skipped: Some("worker"), results: Vec::new() };
    }
    let mut out = Refresh { enabled: true, skipped: None, results: Vec::new() };
    let Ok(global) = crate::commands::usage::global_read_only(paths) else { return out };
    let Ok(profiles) = crate::db::global::list_profiles(&global) else { return out };
    let mut agy: Vec<Profile> = profiles
        .into_iter()
        .filter(|p| p.harness == crate::adapter::antigravity::HARNESS_NAME && p.status != "logged_out")
        .collect();
    agy.sort_by(|a, b| a.profile_id.cmp(&b.profile_id));
    let max_age = max_age();
    let limit = Duration::from_millis(crate::commands::live_quota::auto_limit_ms(
        crate::commands::live_quota::timeout_ms(),
    ));
    let mut stuck: Option<String> = None;
    for profile in &agy {
        let Ok(Some(observed)) = crate::db::global::profile_models_row(&global, &profile.profile_id) else {
            continue;
        };
        if !is_due(stored_of(&observed).as_ref(), OffsetDateTime::now_utc(), max_age) {
            continue;
        }
        if let Some(earlier) = &stuck {
            out.results.push(Reread {
                profile_id: profile.profile_id.clone(),
                status: "failed",
                error: Some(format!("not read: the agy models of {earlier} could not be stopped")),
            });
            continue;
        }
        let (result, left_running) = refresh_one(paths, profile, &observed, limit);
        if left_running {
            stuck = Some(profile.profile_id.clone());
        }
        out.results.push(result);
    }
    out
}

fn refresh_one(
    paths: &Paths,
    profile: &Profile,
    observed: &(Option<String>, Option<String>),
    limit: Duration,
) -> (Reread, bool) {
    let failed = |error: String| Reread { profile_id: profile.profile_id.clone(), status: "failed", error: Some(error) };
    let status = match crate::commands::profile::probe_auth_profile_within(profile, Some(limit)) {
        Ok(status) => status,
        Err(e) => {
            let left_running = e.downcast_ref::<crate::commands::bounded_output::TreeNotStopped>().is_some();
            return (failed(format!("{e:#}")), left_running);
        }
    };
    (stored(paths, profile, observed, &status, failed), false)
}

fn stored(
    paths: &Paths,
    profile: &Profile,
    observed: &(Option<String>, Option<String>),
    status: &crate::adapter::AuthStatus,
    failed: impl Fn(String) -> Reread,
) -> Reread {
    if status.signed_out {
        return failed("not signed in".into());
    }
    if !status.logged_in {
        return failed("`agy models` failed".into());
    }
    let conn = match crate::db::open_global(paths) {
        Ok(conn) => conn,
        Err(e) => return failed(format!("could not open global.db: {e:#}")),
    };
    match crate::model_list::remember_unless_changed(&conn, &profile.profile_id, status, observed) {
        Ok(Some(_)) => Reread { profile_id: profile.profile_id.clone(), status: "refreshed", error: None },
        Ok(None) => failed("`agy models` listed no model".into()),
        Err(e) => failed(format!("could not store the model list: {e:#}")),
    }
}
