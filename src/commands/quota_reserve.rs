use crate::commands::usage::{self, RankedCandidate, Window};
use anyhow::{bail, Result};

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub(crate) percent: u64,
    pub(crate) label: String,
    pub(crate) used: f64,
    pub(crate) observed_at: String,
    pub(crate) resets_at: Option<String>,
}

impl Block {
    pub(crate) fn threshold(&self) -> u64 {
        100 - self.percent
    }

    pub(crate) fn reason(&self) -> String {
        format!(
            "held back by quota-reserve-percent {}: {} is {}% used (observed at {}), at least {}% and not reset",
            self.percent,
            self.label,
            self.used,
            self.observed_at,
            self.threshold()
        )
    }

    fn refusal(&self, profile_id: &str, role: &str, task_id: &str) -> String {
        let resets = self.resets_at.as_deref().unwrap_or("unknown");
        format!(
            "refusing to launch on profile {profile_id}: quota-reserve-percent {} holds it back, because its {} window is {}% used (observed at {}, resets at {resets}), at or above the threshold of {}%; nothing was written. Use another account (see `thoth recommend --role {role} --task {task_id}`), wait for the window to reset (at {resets}), run `thoth profile usage --refresh` when the reading may be old, or ask the human to run `thoth config set quota-reserve-percent` with a lower number (0 turns it off)",
            self.percent,
            self.label,
            self.used,
            self.observed_at,
            self.threshold()
        )
    }
}

pub(crate) fn blocking_window(decision: &[Window], percent: u64) -> Option<Block> {
    if percent == 0 {
        return None;
    }
    let threshold = 100u64.saturating_sub(percent) as f64;
    let w = decision
        .iter()
        .filter(|w| w.used >= threshold && !w.is_reset())
        .fold(None::<&Window>, |best, w| match best {
            Some(b) if b.used >= w.used => Some(b),
            _ => Some(w),
        })?;
    Some(Block {
        percent,
        label: w.group.as_ref().map(|g| format!("{} ({g})", w.name)).unwrap_or_else(|| w.name.clone()),
        used: w.used.clamp(0.0, 100.0),
        observed_at: usage::normalize_rfc(&w.observed_at),
        resets_at: w.resets_at.and_then(usage::rfc_from_epoch),
    })
}

pub(crate) fn launch_gate(
    percent: u64,
    profile_id: &str,
    role: &str,
    task_id: &str,
    ranked: Result<&[RankedCandidate], &anyhow::Error>,
) -> Result<Option<String>> {
    if percent == 0 {
        return Ok(None);
    }
    let candidates = match ranked {
        Ok(c) => c,
        Err(e) => {
            return Ok(Some(not_held_back(
                percent,
                profile_id,
                &format!("its quota facts could not be read ({e:#})"),
            )))
        }
    };
    let Some(own) = candidates.iter().find(|c| c.profile.profile_id == profile_id) else {
        return Ok(Some(not_held_back(percent, profile_id, "it has no quota reading")));
    };
    if let Some(block) = blocking_window(&own.decision, percent) {
        bail!("{}", block.refusal(profile_id, role, task_id));
    }
    if own.decision.iter().all(Window::is_reset) {
        return Ok(Some(not_held_back(
            percent,
            profile_id,
            "it has no current quota reading (none yet, or every window has reset since it was read)",
        )));
    }
    Ok(None)
}

fn not_held_back(percent: u64, profile_id: &str, why: &str) -> String {
    format!(
        "quota-reserve-percent {percent}: profile {profile_id} was not held back because {why}; run `thoth profile usage --refresh` to read its quota"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Paths;

    #[test]
    fn unreadable_quota_facts_let_the_launch_go_ahead_with_the_note() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(dir.path().join("missing-home"));
        let ranked = crate::commands::usage::ranked_candidates(&paths, "implementer", Some("T1"), Some("m"));
        assert!(ranked.is_err());
        let note = launch_gate(5, "codex-q", "implementer", "T1", ranked.as_deref())
            .expect("not refused")
            .expect("a note");
        for part in ["quota-reserve-percent 5", "codex-q", "not held back", "thoth profile usage --refresh"] {
            assert!(note.contains(part), "{part}: {note}");
        }
        assert!(launch_gate(0, "codex-q", "implementer", "T1", ranked.as_deref()).unwrap().is_none());
    }
}
