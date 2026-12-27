//! Runtime configuration snapshot (design §7.15.1 / §7.15.2).
//!
//! The reload class of every field is declared next to the field itself, and
//! [`RuntimeConfig::apply_patch`] is the only function that turns a
//! [`ConfigPatch`] into a new snapshot. Validation happens on the *candidate*
//! value, so a rejected patch cannot leave the live snapshot half updated.

use ark_contract::{
    ApprovalAction, ApprovalSettings, ConfigPatch, FieldPath, HookSettings, ImSettings,
    ScheduleSettings, SkillsSettings, SubagentSettings, TuningSettings, UnattendedApproval,
    SKILLS_EXTRA_DIRS_MAX, SKILLS_EXTRA_DIR_MAX_CHARS, SUBAGENT_CONCURRENCY_MAX,
    SUBAGENT_CONCURRENCY_MIN,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Log levels accepted by `RUST_LOG`-style filters.
pub const LOG_LEVELS: [&str; 6] = ["trace", "debug", "info", "warn", "error", "off"];

/// Loop and boundary tuning. Every field here is `Hot` (design §7.15.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TuningConfig {
    /// Maximum model round-trips in one turn. `0` means unlimited.
    pub max_rounds: u32,
    /// Maximum cumulative tokens in one turn. `0` means unlimited.
    pub max_tokens: u64,
    /// Maximum tool calls in one turn. `0` means unlimited.
    pub max_tool_calls: u32,
    /// Identical-call threshold of the storm breaker. `0` disables the breaker.
    pub max_identical_calls: u32,
    /// Messages kept verbatim when compacting.
    pub keep_recent_messages: usize,
    /// Model-delta channel capacity per round.
    pub chunk_buffer: usize,
    /// SSE keep-alive comment interval, in seconds.
    pub sse_heartbeat_secs: u64,
    /// SSE idle timeout before `sse_idle_timeout`, in seconds (0 disables).
    pub sse_idle_timeout_secs: u64,
    /// Maximum model-phase silence, in seconds: waiting for response headers
    /// and waiting for one complete SSE frame each get this bound. `0` keeps
    /// `ark-llm`'s built-in default.
    pub model_phase_timeout_secs: u64,
    /// Storm-breaker window in model rounds; 0 counts the whole turn.
    pub tool_storm_window_size: u32,
    /// Cap on concurrent calls inside one read-only batch; 0 means no cap.
    pub max_parallel_tool_calls: u32,
}

impl Default for TuningConfig {
    fn default() -> Self {
        Self {
            max_rounds: 1_000,
            max_tokens: 0,
            max_tool_calls: 1_000,
            max_identical_calls: 3,
            keep_recent_messages: 12,
            chunk_buffer: 64,
            sse_heartbeat_secs: 15,
            sse_idle_timeout_secs: 300,
            model_phase_timeout_secs: 0,
            tool_storm_window_size: 0,
            max_parallel_tool_calls: 0,
        }
    }
}

impl TuningConfig {
    /// Clamp every field into a range that keeps the runtime usable.
    ///
    /// `max_rounds`, `max_tokens`, `max_tool_calls` and `max_identical_calls`
    /// take `0` as the settings UI's "unlimited" value, so their lower bound is
    /// `0`. The config→runtime boundary (`arkd::wiring::limits_for_turn`)
    /// translates `0` into the largest finite budget; validation must
    /// therefore leave `0` untouched instead of clamping it back to a positive
    /// floor.
    pub fn sanitized(mut self) -> Self {
        self.max_rounds = self.max_rounds.clamp(0, 1_000);
        self.max_tokens = self.max_tokens.clamp(0, 100_000_000);
        self.max_tool_calls = self.max_tool_calls.clamp(0, 5_000);
        self.max_identical_calls = self.max_identical_calls.clamp(0, 100);
        self.keep_recent_messages = self.keep_recent_messages.clamp(1, 10_000);
        self.chunk_buffer = self.chunk_buffer.clamp(1, 4_096);
        self.sse_heartbeat_secs = self.sse_heartbeat_secs.clamp(0, 3_600);
        self.sse_idle_timeout_secs = self.sse_idle_timeout_secs.clamp(0, 86_400);
        self.model_phase_timeout_secs = self.model_phase_timeout_secs.clamp(0, 86_400);
        self.tool_storm_window_size = self.tool_storm_window_size.clamp(0, 128);
        self.max_parallel_tool_calls = self.max_parallel_tool_calls.clamp(0, 32);
        self
    }
}

impl From<&TuningConfig> for TuningSettings {
    fn from(value: &TuningConfig) -> Self {
        Self {
            max_rounds: value.max_rounds,
            max_tokens: value.max_tokens,
            max_tool_calls: value.max_tool_calls,
            max_identical_calls: value.max_identical_calls,
            keep_recent_messages: value.keep_recent_messages,
            chunk_buffer: value.chunk_buffer,
            sse_heartbeat_secs: value.sse_heartbeat_secs,
            sse_idle_timeout_secs: value.sse_idle_timeout_secs,
            model_phase_timeout_secs: value.model_phase_timeout_secs,
            tool_storm_window_size: value.tool_storm_window_size,
            max_parallel_tool_calls: value.max_parallel_tool_calls,
        }
    }
}

impl From<TuningSettings> for TuningConfig {
    fn from(value: TuningSettings) -> Self {
        Self {
            max_rounds: value.max_rounds,
            max_tokens: value.max_tokens,
            max_tool_calls: value.max_tool_calls,
            max_identical_calls: value.max_identical_calls,
            keep_recent_messages: value.keep_recent_messages,
            chunk_buffer: value.chunk_buffer,
            sse_heartbeat_secs: value.sse_heartbeat_secs,
            sse_idle_timeout_secs: value.sse_idle_timeout_secs,
            model_phase_timeout_secs: value.model_phase_timeout_secs,
            tool_storm_window_size: value.tool_storm_window_size,
            max_parallel_tool_calls: value.max_parallel_tool_calls,
        }
    }
}

/// The complete runtime configuration.
///
/// `port` and `data_dir` are `Restart` fields: they are part of the snapshot so
/// [`crate::restart_fields`] can name them, but a patch touching them is
/// rejected as a whole batch and never applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub port: u16,
    pub data_dir: PathBuf,
    pub log_level: String,
    /// Opaque provider table: `ark-llm` owns its shape, config only stores it.
    pub model_providers: serde_json::Value,
    /// Default workspace for tools. `None` means "no default chosen", which is
    /// different from an empty path: the GUI shows an explicit empty state.
    pub default_workspace: Option<PathBuf>,
    /// Default autonomy for a thread that does not override the global mode.
    pub default_autonomy: String,
    /// Sub-agent switch and concurrency cap (design §7.8).
    pub subagents: SubagentSettings,
    /// Skills discovery switch and extra scan roots (docs/modules/ark-skills.md).
    /// Classed `Restart`: the skill runtime snapshots this at process start.
    pub skills: SkillsSettings,
    /// Agent lifecycle hooks (requirements/hooks.md). Classed `Hot`: every tool
    /// call reads the live snapshot, so a patch applies to the very next call.
    pub hooks: HookSettings,
    /// Approval rule table and unattended disposition
    /// (requirements/approval-rules.md). Classed `Hot`: each turn snapshot
    /// builds its sandbox policy from the live value.
    pub approvals: ApprovalSettings,
    /// Scheduled-task master switch (requirements/scheduled-tasks.md). Classed
    /// `Hot`: the tick loop re-reads it every 30s, so disabling schedules takes
    /// effect without a restart and without touching `schedules.json`.
    pub schedules: ScheduleSettings,
    /// IM-channel master switch (requirements/im-channels.md). Classed `Hot`:
    /// the IM service reconciles its connections against the live snapshot, so
    /// disabling IM tears the channels down without a restart and without
    /// touching `im.json`.
    pub im: ImSettings,
    pub tuning: TuningConfig,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            port: super::DEFAULT_PORT,
            data_dir: PathBuf::new(),
            log_level: "info".to_string(),
            model_providers: serde_json::Value::Null,
            default_workspace: None,
            default_autonomy: "workspace_write".to_string(),
            subagents: SubagentSettings::default(),
            skills: SkillsSettings::default(),
            hooks: HookSettings::default(),
            approvals: ApprovalSettings::default(),
            schedules: ScheduleSettings::default(),
            im: ImSettings::default(),
            tuning: TuningConfig::default(),
        }
    }
}

impl RuntimeConfig {
    /// Reject values that would break the process if they were applied.
    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("port 0 is not a listenable port".to_string());
        }
        if !LOG_LEVELS.contains(&self.log_level.as_str()) {
            return Err(format!(
                "unknown log level `{}` (expected one of {})",
                self.log_level,
                LOG_LEVELS.join(", ")
            ));
        }
        if !self.model_providers.is_null()
            && !self.model_providers.is_object()
            && !self.model_providers.is_array()
        {
            return Err("model_providers must be an object or an array".to_string());
        }
        if let Some(workspace) = &self.default_workspace {
            if workspace.as_os_str().is_empty() {
                return Err("default_workspace must not be an empty path".to_string());
            }
        }
        // The shared vocabulary owns the wire strings and the error text.
        if ark_common::Autonomy::parse(self.default_autonomy.as_str()).is_err() {
            return Err(
                "default_autonomy must be strict, workspace_write, or unattended".to_string(),
            );
        }
        if self.subagents.max_concurrency < SUBAGENT_CONCURRENCY_MIN
            || self.subagents.max_concurrency > SUBAGENT_CONCURRENCY_MAX
        {
            return Err(format!(
                "subagents.max_concurrency must be between {SUBAGENT_CONCURRENCY_MIN} and {SUBAGENT_CONCURRENCY_MAX}"
            ));
        }
        validate_skills(&self.skills)?;
        let tuning = self.tuning.clone().sanitized();
        if tuning != self.tuning {
            return Err("tuning contains an out-of-range value".to_string());
        }
        validate_hooks(&self.hooks)?;
        validate_approvals(&self.approvals)?;
        Ok(())
    }

    /// Build the candidate snapshot for `patch`, or explain why it is invalid.
    ///
    /// No mutation happens here: the caller swaps the snapshot only after the
    /// candidate validates, which is what makes the update transactional.
    pub fn candidate(&self, patch: &ConfigPatch) -> Result<(Self, Vec<FieldPath>), String> {
        let mut next = self.clone();
        let mut changed = Vec::new();

        if let Some(level) = &patch.log_level {
            if next.log_level != *level {
                next.log_level = level.clone();
                changed.push(FieldPath::new("log_level"));
            }
        }
        if let Some(value) = &patch.tuning {
            let tuning = TuningConfig::from(value.clone());
            if next.tuning != tuning {
                next.tuning = tuning;
                changed.push(FieldPath::new("tuning"));
            }
        }
        if let Some(value) = &patch.model_providers {
            if next.model_providers != *value {
                next.model_providers = value.clone();
                changed.push(FieldPath::new("model_providers"));
            }
        }
        if let Some(value) = &patch.default_workspace {
            // An empty string is the explicit "clear the default" instruction,
            // which is why it is normalized to `None` instead of an empty path.
            let candidate = if value.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(value.trim()))
            };
            if next.default_workspace != candidate {
                next.default_workspace = candidate;
                changed.push(FieldPath::new("default_workspace"));
            }
        }
        if let Some(value) = &patch.default_autonomy {
            if next.default_autonomy != *value {
                next.default_autonomy = value.clone();
                changed.push(FieldPath::new("default_autonomy"));
            }
        }
        if let Some(value) = &patch.subagents {
            if next.subagents != *value {
                next.subagents = *value;
                changed.push(FieldPath::new("subagents"));
            }
        }
        if let Some(value) = &patch.skills {
            let normalized = normalized_skills(&next.skills, value);
            if next.skills != normalized {
                next.skills = normalized;
                changed.push(FieldPath::new("skills"));
            }
        }
        if let Some(value) = &patch.hooks {
            if next.hooks != *value {
                next.hooks = value.clone();
                changed.push(FieldPath::new("hooks"));
            }
        }
        if let Some(value) = &patch.approvals {
            if next.approvals != *value {
                next.approvals = value.clone();
                changed.push(FieldPath::new("approvals"));
            }
        }
        if let Some(value) = &patch.schedules {
            if next.schedules != *value {
                next.schedules = *value;
                changed.push(FieldPath::new("schedules"));
            }
        }
        if let Some(value) = &patch.im {
            if next.im != *value {
                next.im = *value;
                changed.push(FieldPath::new("im"));
            }
        }
        next.validate()?;
        Ok((next, changed))
    }
}

/// Hook configuration bounds (requirements/hooks.md §1): enough for a real
/// policy setup, small enough that a runaway config cannot stall every tool
/// call behind dozens of shell spawns.
fn validate_hooks(hooks: &HookSettings) -> Result<(), String> {
    for (phase, rules) in [
        ("pre_tool_use", &hooks.pre_tool_use),
        ("post_tool_use", &hooks.post_tool_use),
    ] {
        if rules.len() > 32 {
            return Err(format!("hooks.{phase} has more than 32 commands"));
        }
        for rule in rules {
            if rule.command.trim().is_empty() {
                return Err(format!("hooks.{phase} contains an empty command"));
            }
            if rule.command.len() > 8 * 1024 {
                return Err(format!("hooks.{phase} command exceeds 8 KiB"));
            }
            if rule.timeout_ms > 60_000 {
                return Err(format!("hooks.{phase} timeout_ms must not exceed 60_000"));
            }
        }
    }
    Ok(())
}

/// Approval rule bounds (requirements/approval-rules.md): a real policy table
/// fits comfortably, and the wire strings are closed enums validated here so
/// the policy layer never sees an unknown action.
fn validate_approvals(settings: &ApprovalSettings) -> Result<(), String> {
    if settings.rules.len() > 128 {
        return Err("approvals.rules has more than 128 rules".to_string());
    }
    for rule in &settings.rules {
        if rule.pattern.len() > 4 * 1024 {
            return Err("approvals rule pattern exceeds 4 KiB".to_string());
        }
        for tool in &rule.tools {
            if tool.trim().is_empty() {
                return Err("approvals rule contains an empty tool name".to_string());
            }
            if tool.len() > 64 {
                return Err("approvals rule tool name exceeds 64 characters".to_string());
            }
        }
        if !ApprovalAction::VALUES.contains(&match rule.action {
            ApprovalAction::Allow => "allow",
            ApprovalAction::Deny => "deny",
        }) {
            return Err("approvals rule action is not one of allow, deny".to_string());
        }
    }
    // `UnattendedApproval` is a closed serde enum, so an unknown string fails
    // deserialization before this point; nothing left to check here beyond
    // keeping the type in scope for the match below.
    let _ = settings.on_unattended == UnattendedApproval::Allow
        || settings.on_unattended == UnattendedApproval::Deny;
    Ok(())
}

/// Skills scan-root bounds (docs/modules/ark-skills.md).
///
/// Entries must be absolute or `~`-prefixed: a workspace-relative root would
/// silently change meaning when the workspace switches, which is exactly what
/// this config surface exists to avoid. Validation runs on the *normalized*
/// candidate, so stored values and checked values cannot diverge.
// Validate and scan the same spelling. A padded absolute path must never
// become a workspace-relative scan, even after restoring an older config.
fn normalized_skills(current: &SkillsSettings, patch: &SkillsSettings) -> SkillsSettings {
    let trimmed = |dirs: &[String]| dirs.iter().map(|dir| dir.trim().to_owned()).collect();
    SkillsSettings {
        enabled: patch.enabled,
        extra_dirs: trimmed(&patch.extra_dirs),
        excluded_dirs: patch
            .excluded_dirs
            .as_deref()
            .map(trimmed)
            .or_else(|| current.excluded_dirs.clone()),
    }
}

fn validate_skills(skills: &SkillsSettings) -> Result<(), String> {
    if skills.extra_dirs.len() > SKILLS_EXTRA_DIRS_MAX {
        return Err(format!(
            "skills.extra_dirs has more than {SKILLS_EXTRA_DIRS_MAX} entries"
        ));
    }
    validate_skill_paths("extra_dirs", &skills.extra_dirs)?;
    if let Some(paths) = &skills.excluded_dirs {
        validate_skill_paths("excluded_dirs", paths)?;
    }
    Ok(())
}

fn validate_skill_paths(field: &str, paths: &[String]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for dir in paths {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return Err(format!("skills.{field} contains an empty path"));
        }
        if trimmed.chars().count() > SKILLS_EXTRA_DIR_MAX_CHARS {
            return Err(format!(
                "skills.{field} entry exceeds {SKILLS_EXTRA_DIR_MAX_CHARS} characters"
            ));
        }
        let is_absolute = std::path::Path::new(trimmed).is_absolute();
        if !is_absolute && !trimmed.starts_with('~') {
            return Err(format!(
                "skills.{field} entry must be absolute or ~-prefixed: {trimmed}"
            ));
        }
        if !seen.insert(trimmed.to_string()) {
            return Err(format!("skills.{field} contains a duplicate: {trimmed}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_contract::{ApprovalAction, ApprovalRule, UnattendedApproval};

    #[test]
    fn runtime_tuning_defaults_match_the_settings_baseline() {
        let tuning = RuntimeConfig::default().tuning;
        assert_eq!(tuning.max_rounds, 1_000);
        assert_eq!(tuning.max_tokens, 0);
        assert_eq!(tuning.max_tool_calls, 1_000);
    }

    #[test]
    fn valid_log_levels_pass_and_unknown_ones_fail() {
        let mut config = RuntimeConfig::default();
        assert!(config.validate().is_ok());
        config.log_level = "chatty".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn out_of_range_tuning_is_rejected() {
        let mut config = RuntimeConfig::default();
        config.tuning.max_rounds = 1_001;
        assert!(config.validate().is_err());
        config.tuning.max_rounds = 24;
        config.tuning.max_tokens = 100_000_001;
        assert!(config.validate().is_err());
    }

    #[test]
    fn zero_turn_limits_mean_unlimited_and_upper_bounds_are_inclusive() {
        let mut config = RuntimeConfig::default();
        // `0` is a valid "unlimited" value and must survive sanitizing.
        config.tuning.max_rounds = 0;
        config.tuning.max_tokens = 0;
        config.tuning.max_tool_calls = 0;
        config.tuning.max_identical_calls = 0;
        assert!(config.validate().is_ok(), "0 is a valid unlimited value");
        let zeroed = config.tuning.clone().sanitized();
        assert_eq!(zeroed.max_rounds, 0);
        assert_eq!(zeroed.max_tokens, 0);
        assert_eq!(zeroed.max_tool_calls, 0);
        assert_eq!(zeroed.max_identical_calls, 0);

        // The new inclusive upper bounds must pass validation unchanged.
        config.tuning.max_rounds = 1_000;
        config.tuning.max_tokens = 100_000_000;
        config.tuning.max_tool_calls = 5_000;
        config.tuning.max_identical_calls = 100;
        assert!(config.validate().is_ok());
        assert_eq!(config.tuning.clone().sanitized(), config.tuning);
    }

    #[test]
    fn a_zero_tool_budget_survives_the_config_patch_transaction() {
        // The settings page submits the whole `tuning` block; a `0` must pass
        // the transactional candidate check instead of being rejected as an
        // out-of-range value.
        let config = RuntimeConfig::default();
        let patch = ConfigPatch {
            tuning: Some(TuningSettings {
                max_tool_calls: 0,
                max_identical_calls: 0,
                ..TuningSettings::default()
            }),
            ..ConfigPatch::default()
        };
        let (next, changed) = config.candidate(&patch).expect("0 is a valid value");
        assert_eq!(changed, vec![FieldPath::new("tuning")]);
        assert_eq!(next.tuning.max_tool_calls, 0);
        assert_eq!(next.tuning.max_identical_calls, 0);
    }

    #[test]
    fn skills_extra_dirs_reject_relative_and_accept_absolute_or_home() {
        let mut config = RuntimeConfig::default();
        config.skills.extra_dirs = vec!["relative/dir".to_string()];
        assert!(
            config.validate().is_err(),
            "a workspace-relative root must be rejected"
        );

        config.skills.extra_dirs = vec!["~/my-skills".to_string()];
        assert!(config.validate().is_ok());
        let absolute = std::env::temp_dir().join("my-skills");
        let absolute = absolute.to_string_lossy().into_owned();
        config.skills.extra_dirs = vec![absolute.clone()];
        assert!(config.validate().is_ok());
    }

    #[test]
    fn excluded_directories_are_validated_and_preserved_for_old_patches() {
        let patch = |paths: Option<Vec<String>>| ConfigPatch {
            skills: Some(SkillsSettings {
                excluded_dirs: paths,
                ..Default::default()
            }),
            ..Default::default()
        };
        let config = RuntimeConfig::default();
        assert!(config
            .candidate(&patch(Some(vec!["relative".into()])))
            .is_err());
        let (hidden, _) = config
            .candidate(&patch(Some(vec![" ~/.agents/skills ".into()])))
            .unwrap();
        let (same, _) = hidden.candidate(&patch(None)).unwrap();
        assert_eq!(
            same.skills.excluded_dirs,
            Some(vec!["~/.agents/skills".to_owned()])
        );
        let (restored, _) = hidden.candidate(&patch(Some(vec![]))).unwrap();
        assert_eq!(restored.skills.excluded_dirs, Some(vec![]));
    }

    #[test]
    fn skills_patch_is_trimmed_before_it_is_stored() {
        let config = RuntimeConfig::default();
        let absolute = std::env::temp_dir().join("skills");
        let absolute = absolute.to_string_lossy().into_owned();
        let patch = ConfigPatch {
            skills: Some(SkillsSettings {
                enabled: true,
                extra_dirs: vec![format!("  {absolute}  "), "~/sk".to_string()],
                excluded_dirs: None,
            }),
            ..ConfigPatch::default()
        };
        let (next, changed) = config.candidate(&patch).expect("valid patch");
        assert_eq!(changed, vec![FieldPath::new("skills")]);
        assert_eq!(next.skills.extra_dirs, vec![absolute, "~/sk".to_string()]);
        assert!(next.validate().is_ok());
    }

    #[test]
    fn padded_relative_skills_entry_is_rejected_even_though_trim_would_fix_it() {
        let config = RuntimeConfig::default();
        let patch = ConfigPatch {
            skills: Some(SkillsSettings {
                enabled: true,
                extra_dirs: vec!["  relative  ".to_string()],
                excluded_dirs: None,
            }),
            ..ConfigPatch::default()
        };
        assert!(config.candidate(&patch).is_err());
    }

    #[test]
    fn candidate_reports_only_fields_that_changed() {
        let config = RuntimeConfig::default();
        let patch = ConfigPatch {
            log_level: Some("debug".into()),
            ..ConfigPatch::default()
        };
        let (next, changed) = config.candidate(&patch).unwrap();
        assert_eq!(next.log_level, "debug");
        assert_eq!(changed, vec![FieldPath::new("log_level")]);
    }

    #[test]
    fn a_hooks_patch_applies_hot_and_validates_bounds() {
        let config = RuntimeConfig::default();
        let hooks = HookSettings {
            pre_tool_use: vec![ark_contract::HookRule {
                command: "cargo fmt".into(),
                tools: vec!["write".into()],
                timeout_ms: 5_000,
            }],
            post_tool_use: Vec::new(),
        };
        let patch = ConfigPatch {
            hooks: Some(hooks.clone()),
            ..ConfigPatch::default()
        };
        let (next, changed) = config.candidate(&patch).unwrap();
        assert_eq!(next.hooks, hooks);
        assert_eq!(changed, vec![FieldPath::new("hooks")]);

        // The bounds are enforced at validate time, so a rejected patch cannot
        // land in a snapshot.
        let mut oversized = hooks;
        oversized.pre_tool_use[0].timeout_ms = 61_000;
        let patch = ConfigPatch {
            hooks: Some(oversized),
            ..ConfigPatch::default()
        };
        assert!(config.candidate(&patch).is_err());
        let too_many = HookSettings {
            pre_tool_use: (0..33)
                .map(|index| ark_contract::HookRule {
                    command: format!("true {index}"),
                    tools: Vec::new(),
                    timeout_ms: 0,
                })
                .collect(),
            post_tool_use: Vec::new(),
        };
        assert!(RuntimeConfig {
            hooks: too_many,
            ..RuntimeConfig::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn an_approvals_patch_applies_hot_and_validates_bounds() {
        let config = RuntimeConfig::default();
        let approvals = ApprovalSettings {
            rules: vec![ApprovalRule {
                tools: vec!["bash".into()],
                pattern: "cargo *".into(),
                action: ApprovalAction::Allow,
            }],
            on_unattended: UnattendedApproval::Deny,
        };
        let patch = ConfigPatch {
            approvals: Some(approvals.clone()),
            ..ConfigPatch::default()
        };
        let (next, changed) = config.candidate(&patch).unwrap();
        assert_eq!(next.approvals, approvals);
        assert_eq!(changed, vec![FieldPath::new("approvals")]);

        // Bounds: more than 128 rules is rejected before it can land.
        let too_many = ApprovalSettings {
            rules: (0..129)
                .map(|index| ApprovalRule {
                    tools: Vec::new(),
                    pattern: format!("rule {index}"),
                    action: ApprovalAction::Allow,
                })
                .collect(),
            on_unattended: UnattendedApproval::Deny,
        };
        assert!(RuntimeConfig {
            approvals: too_many,
            ..RuntimeConfig::default()
        }
        .validate()
        .is_err());

        // Bounds: an oversized pattern is rejected.
        assert!(RuntimeConfig {
            approvals: ApprovalSettings {
                rules: vec![ApprovalRule {
                    tools: Vec::new(),
                    pattern: "x".repeat(4 * 1024 + 1),
                    action: ApprovalAction::Deny,
                }],
                on_unattended: UnattendedApproval::Deny,
            },
            ..RuntimeConfig::default()
        }
        .validate()
        .is_err());

        // Bounds: an empty tool name is rejected.
        assert!(RuntimeConfig {
            approvals: ApprovalSettings {
                rules: vec![ApprovalRule {
                    tools: vec!["  ".into()],
                    pattern: String::new(),
                    action: ApprovalAction::Allow,
                }],
                on_unattended: UnattendedApproval::Deny,
            },
            ..RuntimeConfig::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn empty_patch_changes_nothing() {
        let config = RuntimeConfig::default();
        let (next, changed) = config.candidate(&ConfigPatch::default()).unwrap();
        assert_eq!(next, config);
        assert!(changed.is_empty());
    }

    #[test]
    fn invalid_default_autonomy_is_rejected_without_mutating_the_snapshot() {
        let config = RuntimeConfig::default();
        let patch = ConfigPatch {
            default_autonomy: Some("unsafe".into()),
            ..ConfigPatch::default()
        };
        assert!(config.candidate(&patch).is_err());
        assert_eq!(config.default_autonomy, "workspace_write");
    }
}
