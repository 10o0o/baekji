use crate::providers::{ProviderSpec, validate_providers};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransportMode {
    #[default]
    Auto,
    Sse,
    Websocket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ThinkingLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Ok(Self::Off),
            "minimal" => Ok(Self::Minimal),
            "low" => Ok(Self::Low),
            "medium" | "med" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "xhigh" => Ok(Self::Xhigh),
            "max" => Ok(Self::Max),
            other => bail!("invalid thinking level '{other}'"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: String,
    pub model_id: String,
    pub thinking: Option<ThinkingLevel>,
}

impl ModelRef {
    /// Parses `<provider>/<model_id>[#<thinking>]`, preserving nested slashes in `model_id`
    /// (e.g. `vercel/deepseek/deepseek-v4.1-flash-1214#high`).
    pub fn parse(spec: &str) -> Result<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            bail!("model spec cannot be empty");
        }
        let (path_part, thinking) = match trimmed.rsplit_once('#') {
            Some((lhs, rhs)) => (lhs, Some(ThinkingLevel::parse(rhs)?)),
            None => (trimmed, None),
        };
        let (provider, model_id) = path_part
            .split_once('/')
            .with_context(|| format!("model spec '{spec}' must contain '<provider>/<model_id>'"))?;
        if provider.trim().is_empty() || model_id.trim().is_empty() {
            bail!("model spec '{spec}' has empty provider or model_id");
        }
        let normalized_provider = match provider.trim() {
            "vercel-ai-gateway" => "vercel".to_string(),
            other => other.to_string(),
        };
        Ok(Self {
            provider: normalized_provider,
            model_id: model_id.trim().to_string(),
            thinking,
        })
    }

    pub fn canonical_key(&self) -> String {
        format!("{}/{}", self.provider, self.model_id)
    }

    pub fn display_with_thinking(&self) -> String {
        match self.thinking {
            Some(t) => format!("{}/{}#{}", self.provider, self.model_id, t.as_str()),
            None => self.canonical_key(),
        }
    }

    pub fn is_codex_grammar_model(&self) -> bool {
        let p = self.provider.to_ascii_lowercase();
        let m = self.model_id.to_ascii_lowercase();
        p == "openai-codex" || (p == "openai" && (m.contains("gpt-6") || m.contains("codex")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsyncBashConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_detach_floor_ms")]
    pub detach_floor_ms: u64,
}

impl Default for AsyncBashConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            detach_floor_ms: default_detach_floor_ms(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSlicerConfig {
    #[serde(default = "default_max_lines")]
    pub max_lines: usize,
    #[serde(default = "default_max_bytes")]
    pub max_bytes: usize,
    #[serde(default = "default_head_ratio")]
    pub head_ratio: f64,
    #[serde(default = "default_pass_quiet_tail_lines")]
    pub pass_quiet_tail_lines: usize,
}

impl Default for OutputSlicerConfig {
    fn default() -> Self {
        Self {
            max_lines: default_max_lines(),
            max_bytes: default_max_bytes(),
            head_ratio: default_head_ratio(),
            pass_quiet_tail_lines: default_pass_quiet_tail_lines(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalMode {
    /// Ask before both file edits (`apply_patch`) and shell commands (`bash`).
    Suggest,
    /// Auto-approve file edits (`apply_patch`), ask before shell commands (`bash`).
    AutoEdit,
    /// Auto-approve all non-destructive tools (required for headless/benchmarks).
    #[default]
    FullAuto,
}

impl ApprovalMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Suggest => "suggest",
            Self::AutoEdit => "auto-edit",
            Self::FullAuto => "full-auto",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "suggest" | "ask" => Ok(Self::Suggest),
            "auto-edit" | "auto_edit" | "autoedit" => Ok(Self::AutoEdit),
            "full-auto" | "full_auto" | "fullauto" | "yolo" => Ok(Self::FullAuto),
            other => bail!("invalid approval mode '{other}' (use suggest|auto-edit|full-auto)"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextConfig {
    #[serde(default = "default_true")]
    pub inject_cold_repo_map: bool,
    #[serde(default = "default_true")]
    pub inject_user_instructions: bool,
    #[serde(default = "default_true")]
    pub inject_project_instructions: bool,
    #[serde(default = "default_true")]
    pub inject_skill_index: bool,
    #[serde(default = "default_repo_map_max_entries")]
    pub repo_map_max_entries: usize,
    #[serde(default = "default_true")]
    pub enable_duplicate_read_guard: bool,
    #[serde(default)]
    pub enable_hashline_read: bool,
    #[serde(default = "default_true")]
    pub enable_fatal_syntax_check: bool,
    #[serde(default = "default_reserve_tokens")]
    pub reserve_tokens: usize,
    #[serde(default = "default_auto_compact_cap_tokens")]
    pub auto_compact_cap_tokens: usize,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            inject_cold_repo_map: true,
            inject_user_instructions: true,
            inject_project_instructions: true,
            inject_skill_index: true,
            repo_map_max_entries: default_repo_map_max_entries(),
            enable_duplicate_read_guard: true,
            enable_hashline_read: false,
            enable_fatal_syntax_check: true,
            reserve_tokens: default_reserve_tokens(),
            auto_compact_cap_tokens: default_auto_compact_cap_tokens(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthConfig {
    #[serde(default = "default_openai_client_id")]
    pub openai_client_id: String,
    #[serde(default = "default_openai_auth_base_url")]
    pub openai_auth_base_url: String,
    #[serde(default = "default_openai_callback_host")]
    pub openai_callback_host: String,
    #[serde(default = "default_openai_callback_port")]
    pub openai_callback_port: u16,
}

impl Default for OAuthConfig {
    fn default() -> Self {
        Self {
            openai_client_id: default_openai_client_id(),
            openai_auth_base_url: default_openai_auth_base_url(),
            openai_callback_host: default_openai_callback_host(),
            openai_callback_port: default_openai_callback_port(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxConfig {
    #[serde(default)]
    pub enable_landlock: bool,
    #[serde(default)]
    pub approval_mode: ApprovalMode,
    #[serde(default = "default_allow_env_templates")]
    pub allow_env_templates: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enable_landlock: false,
            approval_mode: ApprovalMode::FullAuto,
            allow_env_templates: default_allow_env_templates(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogConfig {
    #[serde(default = "default_auto_refresh_hours")]
    pub auto_refresh_hours: u64,
    #[serde(default)]
    pub exclude_patterns: Vec<String>,
    #[serde(default)]
    pub thinking_overrides: BTreeMap<String, Vec<ThinkingLevel>>,
}

impl Default for CatalogConfig {
    fn default() -> Self {
        let mut thinking_overrides = BTreeMap::new();
        thinking_overrides.insert(
            "openai-codex/*".to_string(),
            vec![
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Xhigh,
                ThinkingLevel::Max,
            ],
        );
        thinking_overrides.insert(
            "*deepseek*".to_string(),
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max,
            ],
        );
        thinking_overrides.insert(
            "anthropic/*".to_string(),
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max,
            ],
        );
        Self {
            auto_refresh_hours: default_auto_refresh_hours(),
            exclude_patterns: Vec::new(),
            thinking_overrides,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookRule {
    /// Optional tool filter (`bash`, `apply_patch`, or `*`; omit for all tools).
    #[serde(default)]
    pub tool: Option<String>,
    /// Optional path glob filter for `post_edit` hooks (e.g. `*.rs`, `src/*.ts`).
    #[serde(default)]
    pub path_glob: Option<String>,
    /// Shell command executed via `bash -c` (`stdin` closed).
    pub command: String,
    /// Timeout in seconds (default 15s, clamped to 1..=120).
    #[serde(default = "default_hook_timeout_sec")]
    pub timeout_sec: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HooksConfig {
    /// Executed before `bash` / `apply_patch`; non-zero exit blocks execution.
    #[serde(default)]
    pub pre_tool: Vec<HookRule>,
    /// Executed after successful `apply_patch`; non-zero exit appends a warning to tool output.
    #[serde(default)]
    pub post_edit: Vec<HookRule>,
}

impl HooksConfig {
    pub fn is_empty(&self) -> bool {
        self.pre_tool.is_empty() && self.post_edit.is_empty()
    }

    pub fn total_rules(&self) -> usize {
        self.pre_tool.len() + self.post_edit.len()
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read hooks config {}", path.display()))?;
        let cfg: Self = serde_yaml::from_str(&raw)
            .with_context(|| format!("invalid hooks config schema in {}", path.display()))?;
        Ok(cfg)
    }

    pub fn merge(&mut self, other: HooksConfig) {
        self.pre_tool.extend(other.pre_tool);
        self.post_edit.extend(other.post_edit);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConfig {
    pub schema_version: u32,
    #[serde(default = "default_profile_name")]
    pub default_profile: String,
    #[serde(default)]
    pub transport: TransportMode,
    #[serde(default = "default_bash_timeout_sec")]
    pub bash_timeout_sec: u64,
    #[serde(default)]
    pub async_bash: AsyncBashConfig,
    /// Legacy optional field kept ignored for backwards compatibility with existing YAML configs.
    #[serde(default, skip_serializing)]
    pub shadow_verify: Option<serde_yaml::Value>,
    #[serde(default)]
    pub output_slicer: OutputSlicerConfig,
    #[serde(default)]
    pub context: ContextConfig,
    /// Legacy optional field kept ignored for backwards compatibility with existing YAML configs.
    #[serde(default, skip_serializing)]
    pub peak_routing: Option<serde_yaml::Value>,
    #[serde(default)]
    pub oauth: OAuthConfig,
    #[serde(default)]
    pub sandbox: SandboxConfig,
    #[serde(default)]
    pub catalog: CatalogConfig,
    #[serde(default)]
    pub hooks: HooksConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderSpec>,
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            default_profile: default_profile_name(),
            transport: TransportMode::Auto,
            bash_timeout_sec: default_bash_timeout_sec(),
            async_bash: AsyncBashConfig::default(),
            shadow_verify: None,
            output_slicer: OutputSlicerConfig::default(),
            context: ContextConfig::default(),
            peak_routing: None,
            oauth: OAuthConfig::default(),
            sandbox: SandboxConfig::default(),
            catalog: CatalogConfig::default(),
            hooks: HooksConfig::default(),
            providers: BTreeMap::new(),
        }
    }
}

impl HarnessConfig {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read harness config {}", path.display()))?;
        let cfg: Self = serde_yaml::from_str(&raw)
            .with_context(|| format!("invalid harness config schema in {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!(
                "unsupported harness config schema_version {}",
                self.schema_version
            );
        }
        if self.bash_timeout_sec == 0 || self.bash_timeout_sec > 3600 {
            bail!("bash_timeout_sec must be between 1 and 3600");
        }
        if self.async_bash.detach_floor_ms < 1000 {
            bail!("async_bash.detach_floor_ms must be >= 1000ms to prevent yield over-splitting");
        }
        if !(0.05..=0.9).contains(&self.output_slicer.head_ratio) {
            bail!("output_slicer.head_ratio must be in 0.05..=0.9");
        }
        validate_providers(&self.providers)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileEntry {
    pub description: String,
    pub worker_default: String,
    /// Legacy optional field kept ignored for backwards compatibility with existing profiles.yaml files.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub peak_worker: String,
    #[serde(default)]
    pub frontier_default: String,
    /// Legacy optional field kept for backwards compatibility with existing profiles.yaml files.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evaluator_cmd: String,
    /// Legacy optional field kept for backwards compatibility with existing profiles.yaml files.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evaluator_model: String,
    #[serde(default)]
    pub fallback_chain: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilesConfig {
    pub schema_version: u32,
    pub profiles: BTreeMap<String, ProfileEntry>,
}

impl Default for ProfilesConfig {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert(
            "default".to_string(),
            ProfileEntry {
                description: "Default neutral multi-provider profile".to_string(),
                worker_default: "openai-codex/gpt-6.2-sol#medium".to_string(),
                peak_worker: String::new(),
                frontier_default: "openai-codex/gpt-6.3-astra#medium".to_string(),
                evaluator_cmd: String::new(),
                evaluator_model: String::new(),
                fallback_chain: vec![
                    "openai-codex/gpt-6.2-sol#medium".to_string(),
                    "openai/gpt-6.2-sol#medium".to_string(),
                    "anthropic/claude-sonnet-4-6#high".to_string(),
                    "openrouter/deepseek/deepseek-v3.2#high".to_string(),
                    "opencode-go/deepseek-v4.1-flash#high".to_string(),
                    "vercel/deepseek/deepseek-v4.1-flash-1214#high".to_string(),
                ],
            },
        );
        Self {
            schema_version: 1,
            profiles,
        }
    }
}

/// Non-secret user UI preferences persisted in `~/.config/baekji/preferences.json`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_thinking: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_mode: Option<ApprovalMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

impl UserPreferences {
    pub fn default_path() -> std::path::PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("baekji")
            .join("preferences.json")
    }

    fn legacy_default_path() -> std::path::PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("agent-harness")
            .join("preferences.json")
    }

    pub fn load(path: impl AsRef<Path>) -> Self {
        let p = path.as_ref();
        let raw = fs::read_to_string(p).ok().or_else(|| {
            if p == Self::default_path() {
                fs::read_to_string(Self::legacy_default_path()).ok()
            } else {
                None
            }
        });
        raw.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)? + "\n";
        fs::write(path, body)?;
        Ok(())
    }
}

impl ProfilesConfig {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read profiles config {}", path.display()))?;
        let cfg: Self = serde_yaml::from_str(&raw)
            .with_context(|| format!("invalid profiles config schema in {}", path.display()))?;
        if cfg.schema_version != 1 {
            bail!("unsupported profiles schema_version {}", cfg.schema_version);
        }
        for (name, p) in &cfg.profiles {
            ModelRef::parse(&p.worker_default)
                .with_context(|| format!("profile '{name}' invalid worker_default"))?;
            if !p.peak_worker.trim().is_empty() {
                ModelRef::parse(&p.peak_worker)
                    .with_context(|| format!("profile '{name}' invalid peak_worker"))?;
            }
            if !p.frontier_default.trim().is_empty() {
                ModelRef::parse(&p.frontier_default)
                    .with_context(|| format!("profile '{name}' invalid frontier_default"))?;
            }
            for fb in &p.fallback_chain {
                ModelRef::parse(fb)
                    .with_context(|| format!("profile '{name}' invalid fallback '{fb}'"))?;
            }
        }
        Ok(cfg)
    }

    pub fn get(&self, name: &str) -> Result<&ProfileEntry> {
        self.profiles
            .get(name)
            .with_context(|| format!("unknown profile '{name}'"))
    }
}

fn default_true() -> bool {
    true
}
fn default_profile_name() -> String {
    "default".to_string()
}
fn default_bash_timeout_sec() -> u64 {
    120
}
fn default_detach_floor_ms() -> u64 {
    15_000
}
fn default_max_lines() -> usize {
    200
}
fn default_max_bytes() -> usize {
    24_576
}
fn default_head_ratio() -> f64 {
    0.3334
}
fn default_pass_quiet_tail_lines() -> usize {
    20
}
fn default_repo_map_max_entries() -> usize {
    40
}
fn default_reserve_tokens() -> usize {
    24_576
}
fn default_auto_compact_cap_tokens() -> usize {
    240_000
}
fn default_openai_client_id() -> String {
    "app_EMoamEEZ73f0CkXaXp7hrann".to_string()
}
fn default_openai_auth_base_url() -> String {
    "https://auth.openai.com".to_string()
}
fn default_openai_callback_host() -> String {
    "127.0.0.1".to_string()
}
fn default_openai_callback_port() -> u16 {
    1455
}
fn default_allow_env_templates() -> Vec<String> {
    vec![
        ".env.example".to_string(),
        ".env.sample".to_string(),
        ".env.template".to_string(),
    ]
}

fn default_auto_refresh_hours() -> u64 {
    24
}
fn default_hook_timeout_sec() -> u64 {
    15
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_fields_strictly() {
        let bad = "schema_version: 1\nunexpected_knob: true\n";
        let parsed: std::result::Result<HarnessConfig, _> = serde_yaml::from_str(bad);
        assert!(parsed.is_err(), "unknown YAML fields must be rejected");
    }

    #[test]
    fn parses_nested_vercel_and_codex_model_refs() {
        let v = ModelRef::parse("vercel/deepseek/deepseek-v4.1-flash-1214#high").unwrap();
        assert_eq!(v.provider, "vercel");
        assert_eq!(v.model_id, "deepseek/deepseek-v4.1-flash-1214");
        assert_eq!(v.thinking, Some(ThinkingLevel::High));
        assert!(!v.is_codex_grammar_model());

        let c = ModelRef::parse("openai-codex/gpt-6.2-sol#medium").unwrap();
        assert_eq!(c.provider, "openai-codex");
        assert_eq!(c.model_id, "gpt-6.2-sol");
        assert_eq!(c.thinking, Some(ThinkingLevel::Medium));
        assert!(c.is_codex_grammar_model());
    }

    #[test]
    fn loads_example_yaml_configs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let h = HarnessConfig::load(root.join("examples/harness.yaml")).unwrap();
        assert_eq!(h.schema_version, 1);
        assert_eq!(h.async_bash.detach_floor_ms, 15_000);
        assert_eq!(h.context.auto_compact_cap_tokens, 240_000);
        assert!(h.context.inject_skill_index);
        // Backwards compatibility: older YAML omitting `auto_compact_cap_tokens` defaults to 240_000;
        // explicit `0` disables the cap, and `inject_skill_index` defaults to true.
        let legacy: HarnessConfig =
            serde_yaml::from_str("schema_version: 1\ncontext:\n  reserve_tokens: 16384\n").unwrap();
        assert_eq!(legacy.context.auto_compact_cap_tokens, 240_000);
        assert!(legacy.context.inject_skill_index);
        let disabled_skills: HarnessConfig =
            serde_yaml::from_str("schema_version: 1\ncontext:\n  inject_skill_index: false\n")
                .unwrap();
        assert!(!disabled_skills.context.inject_skill_index);
        let unlimited: HarnessConfig =
            serde_yaml::from_str("schema_version: 1\ncontext:\n  auto_compact_cap_tokens: 0\n")
                .unwrap();
        assert_eq!(unlimited.context.auto_compact_cap_tokens, 0);
        let p = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        assert!(p.profiles.contains_key("default"));
        assert!(p.profiles.contains_key("multi"));
        assert!(p.profiles.contains_key("local"));
        assert!(p.profiles["local"].frontier_default.is_empty());
    }

    #[test]
    fn default_configs_boot_without_yaml_and_preferences_roundtrip() {
        let h = HarnessConfig::default();
        assert_eq!(h.default_profile, "default");
        assert!(h.peak_routing.is_none());
        let p = ProfilesConfig::default();
        assert!(p.get(&h.default_profile).is_ok());

        let pref_path = std::env::temp_dir().join(format!(
            "ah-prefs-test-{}.json",
            uuid::Uuid::now_v7().simple()
        ));
        let prefs = UserPreferences {
            last_model: Some("openrouter/deepseek/deepseek-v3.2".into()),
            last_thinking: Some(ThinkingLevel::High),
            approval_mode: Some(ApprovalMode::AutoEdit),
            theme: Some("light".into()),
        };
        prefs.save(&pref_path).unwrap();
        assert_eq!(UserPreferences::load(&pref_path), prefs);
        let _ = fs::remove_file(&pref_path);
    }
}
