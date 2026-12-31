use anyhow::Result;
use baekji_protocol::{AuthHeader, AuthScheme, CatalogConfig, ThinkingLevel};
use baekji_providers::{AuthStore, ProviderKind, ProviderRegistry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct CatalogProvider {
    pub id: String,
    pub label: String,
    pub auth_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogModel {
    pub provider: String,
    pub model_id: String,
    #[serde(default = "default_ctx_window")]
    pub context_window: u64,
    #[serde(default)]
    pub input_cost_per_1m: Option<f64>,
    #[serde(default)]
    pub output_cost_per_1m: Option<f64>,
    #[serde(default)]
    pub thinking_levels: Vec<ThinkingLevel>,
    #[serde(default)]
    pub default_thinking: Option<ThinkingLevel>,
    #[serde(default)]
    pub supports_vision: Option<bool>,
}

impl CatalogModel {
    pub fn canonical_key(&self) -> String {
        format!("{}/{}", self.provider, self.model_id)
    }

    pub fn format_note(&self) -> String {
        let mut parts = Vec::new();
        if let (Some(i), Some(o)) = (self.input_cost_per_1m, self.output_cost_per_1m) {
            if i == 0.0 && o == 0.0 {
                parts.push("free".to_string());
            } else {
                parts.push(format!("${i:.2}/${o:.2}"));
            }
        }
        if self.context_window >= 1_000_000 {
            let m = self.context_window as f64 / 1_000_000.0;
            if (m - m.round()).abs() < 0.06 {
                parts.push(format!("{}M ctx", m.round() as u64));
            } else {
                parts.push(format!("{m:.1}M ctx"));
            }
        } else if self.context_window >= 1000 {
            parts.push(format!("{}k ctx", self.context_window / 1000));
        }
        if self.thinking_levels.is_empty() {
            parts.push("no thinking".to_string());
        } else if self.thinking_levels.len() == 1 {
            parts.push(self.thinking_levels[0].as_str().to_string());
        } else {
            let first = self.thinking_levels.first().unwrap().as_str();
            let last = self.thinking_levels.last().unwrap().as_str();
            parts.push(format!("{first}–{last}"));
        }
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DiskCatalogCache {
    fetched_at_unix: u64,
    models: Vec<CatalogModel>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelCatalog {
    pub providers: Vec<CatalogProvider>,
    pub models: Vec<CatalogModel>,
    pub fetched_at_unix: u64,
    thinking_overrides: BTreeMap<String, Vec<ThinkingLevel>>,
    registry: ProviderRegistry,
}

impl ModelCatalog {
    /// Instant 0ms local load from `baekji`'s own cache (`~/.cache/baekji/models_cache.json`)
    /// merged with built-in defaults, `harness.yaml` custom providers, and optional local Codex cache.
    pub fn load_local(
        cfg: &CatalogConfig,
        registry: &ProviderRegistry,
        include_local: bool,
    ) -> Self {
        let disk = load_disk_cache().unwrap_or_default();
        Self::assemble(
            disk.models,
            disk.fetched_at_unix,
            cfg.exclude_patterns.clone(),
            cfg.thinking_overrides.clone(),
            registry.clone(),
            include_local,
        )
    }

    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }

    pub fn is_provider_connected(&self, auth: &AuthStore, provider: &str) -> bool {
        self.registry.is_connected(auth, provider)
    }

    pub fn connectable_providers(&self) -> Vec<CatalogProvider> {
        self.registry
            .connectable()
            .into_iter()
            .map(|p| CatalogProvider {
                id: p.id.clone(),
                label: p.label.clone(),
                auth_hint: p.auth_hint.clone(),
            })
            .collect()
    }

    pub fn is_stale(&self, max_age_hours: u64) -> bool {
        if max_age_hours == 0 {
            return false;
        }
        if self.fetched_at_unix == 0 {
            return true;
        }
        let now = now_unix();
        now.saturating_sub(self.fetched_at_unix) >= max_age_hours.saturating_mul(3600)
    }

    pub fn cache_path() -> PathBuf {
        dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("baekji")
            .join("models_cache.json")
    }

    fn legacy_cache_path() -> PathBuf {
        dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("agent-harness")
            .join("models_cache.json")
    }

    pub fn find_model(&self, provider: &str, model_id: &str) -> Option<&CatalogModel> {
        self.models
            .iter()
            .find(|m| m.provider == provider && m.model_id == model_id)
    }

    /// Returns only the thinking levels actually supported by `(provider, model_id)`.
    pub fn supported_thinking_levels(&self, provider: &str, model_id: &str) -> Vec<ThinkingLevel> {
        if let Some(m) = self.find_model(provider, model_id) {
            return m.thinking_levels.clone();
        }
        let key = format!("{provider}/{model_id}");
        let base = infer_thinking_levels(provider, model_id, None);
        apply_thinking_override(&key, base, &self.thinking_overrides)
    }

    pub fn default_thinking_for(&self, provider: &str, model_id: &str) -> Option<ThinkingLevel> {
        if let Some(m) = self.find_model(provider, model_id) {
            return m.default_thinking;
        }
        let levels = infer_thinking_levels(provider, model_id, None);
        if levels.contains(&ThinkingLevel::Medium) {
            Some(ThinkingLevel::Medium)
        } else {
            levels.first().copied()
        }
    }

    pub fn context_window_for(&self, provider: &str, model_id: &str) -> Option<u64> {
        self.find_model(provider, model_id)
            .map(|m| m.context_window)
    }

    pub fn supports_vision_for(&self, provider: &str, model_id: &str) -> Option<bool> {
        self.find_model(provider, model_id)
            .and_then(|m| m.supports_vision)
    }

    /// Orders providers with connected ones first so `/model` highlights usable providers immediately.
    pub fn ordered_providers(&self, auth: &AuthStore) -> Vec<(&CatalogProvider, bool, usize)> {
        let mut items: Vec<(&CatalogProvider, bool, usize)> = self
            .providers
            .iter()
            .map(|p| {
                let connected = self.registry.is_connected(auth, &p.id);
                let count = self.models.iter().filter(|m| m.provider == p.id).count();
                (p, connected, count)
            })
            .collect();
        items.sort_by_key(|(_, connected, _)| !*connected);
        items
    }

    /// Fetches fresh public model catalogs (`models.dev/api.json` + authenticated `/models` probes)
    /// without depending on any third-party CLI, persists `~/.cache/baekji/models_cache.json`,
    /// and returns the updated `ModelCatalog`.
    pub async fn refresh_remote(
        cfg: &CatalogConfig,
        registry: &ProviderRegistry,
        auth: &AuthStore,
        include_local: bool,
    ) -> Result<(Self, usize)> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("baekji/", env!("CARGO_PKG_VERSION")))
            .build()?;

        let mut remote_models = Vec::new();
        if let Ok(from_models_dev) = fetch_models_dev(&client, registry).await {
            remote_models.extend(from_models_dev);
        }

        for entry in registry.all() {
            if !include_local && entry.is_local_default() {
                continue;
            }
            let Some(url) = entry.models_discovery_url() else {
                continue;
            };
            let key = registry.resolve_api_key(auth, &entry.id);
            let allow_unauthenticated =
                (entry.is_builtin && !entry.is_overridden && entry.id == "vercel")
                    || matches!(
                        &entry.kind,
                        ProviderKind::Standard(spec) if spec.auth == AuthScheme::None
                    );
            if key.is_none() && !allow_unauthenticated {
                continue;
            }
            let auth_header = match &entry.kind {
                ProviderKind::Standard(spec) => spec.auth_header,
                _ => AuthHeader::Auto,
            };
            let extra_headers = entry.extra_headers_vec();
            if let Ok(discovered) = fetch_openai_compat_models(
                &client,
                &entry.id,
                &url,
                key.as_deref(),
                auth_header,
                &extra_headers,
            )
            .await
            {
                remote_models.extend(discovered);
            }
        }

        let fetched_count = remote_models.len();
        let now = now_unix();
        if fetched_count > 0 {
            let _ = save_disk_cache(&DiskCatalogCache {
                fetched_at_unix: now,
                models: remote_models.clone(),
            });
        }
        let catalog = Self::assemble(
            remote_models,
            now,
            cfg.exclude_patterns.clone(),
            cfg.thinking_overrides.clone(),
            registry.clone(),
            include_local,
        );
        Ok((catalog, fetched_count))
    }

    fn assemble(
        cached_remote: Vec<CatalogModel>,
        fetched_at_unix: u64,
        exclude_patterns: Vec<String>,
        thinking_overrides: BTreeMap<String, Vec<ThinkingLevel>>,
        registry: ProviderRegistry,
        include_local: bool,
    ) -> Self {
        let providers: Vec<CatalogProvider> = registry
            .all()
            .iter()
            .filter(|p| include_local || !p.is_local_default())
            .map(|p| CatalogProvider {
                id: p.id.clone(),
                label: p.label.clone(),
                auth_hint: p.auth_hint.clone(),
            })
            .collect();
        let allowed_providers: std::collections::HashSet<&str> =
            providers.iter().map(|p| p.id.as_str()).collect();

        let mut models: Vec<CatalogModel> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();

        // 0. Collect static models declared in `harness.yaml` (`providers.<id>.models`) — highest priority
        let mut static_models: Vec<CatalogModel> = Vec::new();
        let mut static_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
        for entry in registry.all() {
            for spec in &entry.static_models {
                let thinking_levels = spec
                    .thinking_levels
                    .clone()
                    .unwrap_or_else(|| infer_thinking_levels(&entry.id, &spec.id, None));
                let default_thinking = pick_default_thinking(&entry.id, &thinking_levels);
                let cm = CatalogModel {
                    provider: entry.id.clone(),
                    model_id: spec.id.clone(),
                    context_window: spec.context_window,
                    input_cost_per_1m: spec.input_cost_per_1m,
                    output_cost_per_1m: spec.output_cost_per_1m,
                    thinking_levels,
                    default_thinking,
                    supports_vision: spec.supports_vision,
                };
                static_keys.insert(cm.canonical_key());
                static_models.push(cm);
            }
        }

        let mut upsert_if_allowed = |mut m: CatalogModel, overwrite_metadata: bool| {
            if !allowed_providers.contains(m.provider.as_str()) {
                return;
            }
            let key = m.canonical_key();
            if is_excluded(&key, &exclude_patterns) {
                return;
            }
            let resolved_levels =
                apply_thinking_override(&key, m.thinking_levels, &thinking_overrides);
            m.default_thinking =
                reconcile_default_thinking(&m.provider, m.default_thinking, &resolved_levels);
            m.thinking_levels = resolved_levels;
            if let Some(&idx) = seen.get(&key) {
                if overwrite_metadata && !static_keys.contains(&key) {
                    // Preserve curated display order while preferring fresh remote/disk metadata
                    // (actual context_window and pricing) over stale built-in fallbacks.
                    if m.context_window >= 8_000 {
                        models[idx].context_window = m.context_window;
                    }
                    if m.input_cost_per_1m.is_some() {
                        models[idx].input_cost_per_1m = m.input_cost_per_1m;
                    }
                    if m.output_cost_per_1m.is_some() {
                        models[idx].output_cost_per_1m = m.output_cost_per_1m;
                    }
                }
            } else {
                let idx = models.len();
                seen.insert(key, idx);
                models.push(m);
            }
        };

        for cm in static_models {
            upsert_if_allowed(cm, false);
        }

        // 1. Optional Codex local cache (for freshest ChatGPT Codex slugs & exact effort levels)
        let codex_local = load_optional_codex_cache();
        let mut codex_local_keys = std::collections::HashSet::new();
        for m in codex_local {
            codex_local_keys.insert(m.canonical_key());
            upsert_if_allowed(m, false);
        }

        // 2. Built-in curated models (ensures 0-config works offline & puts daily drivers at top)
        for m in builtin_models(include_local) {
            upsert_if_allowed(m, false);
        }

        // 3. Self-managed disk/remote catalog (`~/.cache/baekji/models_cache.json`) —
        //    always refreshes context_window & pricing on already-listed built-in models.
        //    For hosts without local `~/.codex/models_cache.json`, also propagate matching
        //    `openai/<slug>` specs onto `openai-codex/<slug>`.
        let mut openai_remote_specs: HashMap<String, (u64, Option<f64>, Option<f64>)> =
            HashMap::new();
        for m in cached_remote {
            if m.provider == "openai" && m.context_window >= 8_000 {
                openai_remote_specs.insert(
                    m.model_id.clone(),
                    (m.context_window, m.input_cost_per_1m, m.output_cost_per_1m),
                );
            }
            upsert_if_allowed(m, true);
        }
        for m in &mut models {
            if m.provider == "openai-codex"
                && !codex_local_keys.contains(&m.canonical_key())
                && let Some(&(ctx, in_c, out_c)) = openai_remote_specs.get(&m.model_id)
            {
                m.context_window = ctx;
                if in_c.is_some() {
                    m.input_cost_per_1m = in_c;
                }
                if out_c.is_some() {
                    m.output_cost_per_1m = out_c;
                }
            }
        }

        Self {
            providers,
            models,
            fetched_at_unix,
            thinking_overrides,
            registry,
        }
    }
}

fn default_ctx_window() -> u64 {
    180_000
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_disk_cache() -> Option<DiskCatalogCache> {
    let raw = fs::read_to_string(ModelCatalog::cache_path())
        .or_else(|_| fs::read_to_string(ModelCatalog::legacy_cache_path()))
        .ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_disk_cache(cache: &DiskCatalogCache) -> Result<()> {
    let path = ModelCatalog::cache_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string(cache)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Optional bonus read from `~/.codex/models_cache.json` if installed on host (never required).
fn load_optional_codex_cache() -> Vec<CatalogModel> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let path = home.join(".codex").join("models_cache.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(arr) = json.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if item.get("visibility").and_then(Value::as_str) != Some("list") {
            continue;
        }
        let Some(slug) = item.get("slug").and_then(Value::as_str) else {
            continue;
        };
        let levels: Vec<ThinkingLevel> = item
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
            .map(|lvls| {
                lvls.iter()
                    .filter_map(|x| x.get("effort").and_then(Value::as_str))
                    .filter_map(|s| ThinkingLevel::parse(s).ok())
                    .collect()
            })
            .unwrap_or_else(|| infer_thinking_levels("openai-codex", slug, Some(true)));
        let default_thinking = if levels.contains(&ThinkingLevel::Medium) {
            Some(ThinkingLevel::Medium)
        } else {
            levels.first().copied()
        };
        let ctx = item
            .get("context_window")
            .and_then(Value::as_u64)
            .unwrap_or(200_000);
        out.push(CatalogModel {
            provider: "openai-codex".into(),
            model_id: slug.to_string(),
            context_window: ctx,
            input_cost_per_1m: None,
            output_cost_per_1m: None,
            thinking_levels: levels,
            default_thinking,
            supports_vision: None,
        });
    }
    out
}

async fn fetch_models_dev(
    client: &reqwest::Client,
    registry: &ProviderRegistry,
) -> Result<Vec<CatalogModel>> {
    let json: Value = client
        .get("https://models.dev/api.json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let mut out = Vec::new();
    for entry in registry.all() {
        let Some(src_key) = entry.models_dev_id.as_deref() else {
            continue;
        };
        let dst_prov = entry.id.as_str();
        let Some(mods) = json
            .get(src_key)
            .and_then(|p| p.get("models"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let mut entries: Vec<CatalogModel> = Vec::new();
        for (mid, info) in mods {
            if is_non_coding_media_model(mid) {
                continue;
            }
            let reasoning_flag = info.get("reasoning").and_then(Value::as_bool);
            let ctx = info
                .get("limit")
                .and_then(|l| l.get("context"))
                .and_then(Value::as_u64)
                .filter(|&c| c >= 8_000)
                .unwrap_or(180_000);
            let cost = info.get("cost").and_then(Value::as_object);
            let input_c = cost.and_then(|c| c.get("input")).and_then(Value::as_f64);
            let output_c = cost.and_then(|c| c.get("output")).and_then(Value::as_f64);

            let supports_vision = info
                .get("modalities")
                .and_then(|m| m.get("input"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().any(|v| v.as_str() == Some("image")))
                .or_else(|| info.get("attachment").and_then(Value::as_bool));

            let thinking_levels = infer_thinking_levels(dst_prov, mid, reasoning_flag);
            let default_thinking = pick_default_thinking(dst_prov, &thinking_levels);
            entries.push(CatalogModel {
                provider: dst_prov.to_string(),
                model_id: mid.clone(),
                context_window: ctx,
                input_cost_per_1m: input_c,
                output_cost_per_1m: output_c,
                thinking_levels,
                default_thinking,
                supports_vision,
            });
        }
        entries.sort_by(|a, b| a.model_id.cmp(&b.model_id));
        out.extend(entries);
    }
    Ok(out)
}

async fn fetch_openai_compat_models(
    client: &reqwest::Client,
    provider: &str,
    url: &str,
    api_key: Option<&str>,
    auth_header: AuthHeader,
    extra_headers: &[(String, String)],
) -> Result<Vec<CatalogModel>> {
    let mut req = client.get(url);
    if let Some(k) = api_key
        && !k.is_empty()
    {
        req = match auth_header {
            AuthHeader::Auto | AuthHeader::Bearer => req.bearer_auth(k),
            AuthHeader::XApiKey => req.header("x-api-key", k),
        };
    }
    for (k, v) in extra_headers {
        req = req.header(k, v);
    }
    let json: Value = req.send().await?.error_for_status()?.json().await?;
    let Some(data) = json.get("data").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in data {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if is_non_coding_media_model(id) {
            continue;
        }
        let ctx = item
            .get("context_length")
            .or_else(|| item.get("context_window"))
            .and_then(Value::as_u64)
            .filter(|&c| c >= 8_000)
            .unwrap_or(180_000);
        let thinking_levels = infer_thinking_levels(provider, id, None);
        let default_thinking = pick_default_thinking(provider, &thinking_levels);
        out.push(CatalogModel {
            provider: provider.to_string(),
            model_id: id.to_string(),
            context_window: ctx,
            input_cost_per_1m: None,
            output_cost_per_1m: None,
            thinking_levels,
            default_thinking,
            supports_vision: None,
        });
    }
    out.sort_by(|a, b| a.model_id.cmp(&b.model_id));
    Ok(out)
}

fn infer_thinking_levels(
    provider: &str,
    model_id: &str,
    reasoning_flag: Option<bool>,
) -> Vec<ThinkingLevel> {
    if reasoning_flag == Some(false) {
        return Vec::new();
    }
    let m = model_id.to_ascii_lowercase();
    if provider == "openai-codex" {
        return vec![
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Xhigh,
            ThinkingLevel::Max,
        ];
    }
    if provider == "openai" {
        if m.starts_with("gpt-6")
            || m.starts_with("gpt-5")
            || m.starts_with("o3")
            || m.starts_with("o4")
        {
            return vec![
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Xhigh,
            ];
        }
        return Vec::new();
    }
    if provider == "anthropic" || m.contains("claude") {
        return vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::High,
            ThinkingLevel::Max,
        ];
    }
    if reasoning_flag == Some(true)
        || m.contains("deepseek")
        || m.contains("glm-5")
        || m.contains("qwen")
        || m.contains("kimi")
        || m.contains("mimo")
        || m.contains("minimax")
        || m.contains("r1")
        || m.contains("thinking")
        || m.contains("reasoner")
    {
        return vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::High,
            ThinkingLevel::Max,
        ];
    }
    Vec::new()
}

/// Layer 1 (exact YAML override) -> preserve explicit non-reasoning (`[]`) ->
/// Layer 1 (most-specific wildcard YAML override) -> Layer 2 (wire fallback `base_levels`).
fn apply_thinking_override(
    canonical_key: &str,
    base_levels: Vec<ThinkingLevel>,
    overrides: &BTreeMap<String, Vec<ThinkingLevel>>,
) -> Vec<ThinkingLevel> {
    if overrides.is_empty() {
        return base_levels;
    }
    let key_lower = canonical_key.to_ascii_lowercase();

    for (pat, levels) in overrides {
        if !pat.contains('*') && !pat.contains('?') && pat.to_ascii_lowercase() == key_lower {
            return levels.clone();
        }
    }

    if base_levels.is_empty() {
        return base_levels;
    }

    let mut best: Option<(usize, &Vec<ThinkingLevel>)> = None;
    for (pat, levels) in overrides {
        if (pat.contains('*') || pat.contains('?'))
            && glob_match(&pat.to_ascii_lowercase(), &key_lower)
        {
            let specificity = pat.chars().filter(|&c| c != '*' && c != '?').count();
            if best.is_none_or(|(b_spec, _)| specificity > b_spec) {
                best = Some((specificity, levels));
            }
        }
    }
    if let Some((_, levels)) = best {
        return levels.clone();
    }
    base_levels
}

fn reconcile_default_thinking(
    provider: &str,
    current_default: Option<ThinkingLevel>,
    levels: &[ThinkingLevel],
) -> Option<ThinkingLevel> {
    if levels.is_empty() {
        return None;
    }
    if let Some(d) = current_default
        && d != ThinkingLevel::Off
        && levels.contains(&d)
    {
        return Some(d);
    }
    pick_default_thinking(provider, levels)
}

fn pick_default_thinking(provider: &str, levels: &[ThinkingLevel]) -> Option<ThinkingLevel> {
    if levels.is_empty() {
        return None;
    }
    if matches!(provider, "opencode-go" | "vercel") && levels.contains(&ThinkingLevel::High) {
        return Some(ThinkingLevel::High);
    }
    if levels.contains(&ThinkingLevel::Medium) {
        return Some(ThinkingLevel::Medium);
    }
    if levels.contains(&ThinkingLevel::High) {
        return Some(ThinkingLevel::High);
    }
    levels
        .iter()
        .copied()
        .find(|&l| l != ThinkingLevel::Off)
        .or_else(|| levels.first().copied())
}

fn is_non_coding_media_model(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    l.contains("-t2v")
        || l.contains("-i2v")
        || l.contains("embed")
        || l.contains("imagen")
        || l.contains("kling")
        || l.contains("whisper")
        || l.contains("tts")
        || l.contains("dall-e")
        || l.contains("moderation")
        || l.contains("audio")
        || l.contains("realtime")
}

/// Simple glob matching (`*` wildcard) for `configs/harness.yaml` `catalog.exclude_patterns`.
pub fn is_excluded(canonical_key: &str, patterns: &[String]) -> bool {
    let key = canonical_key.to_ascii_lowercase();
    patterns
        .iter()
        .any(|p| glob_match(&p.to_ascii_lowercase(), &key))
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn builtin_models(include_local: bool) -> Vec<CatalogModel> {
    let codex_levels = vec![
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Xhigh,
        ThinkingLevel::Max,
    ];
    let flash_levels = vec![
        ThinkingLevel::Off,
        ThinkingLevel::Low,
        ThinkingLevel::High,
        ThinkingLevel::Max,
    ];
    let mut out = vec![
        // openai-codex
        mk(
            "openai-codex",
            "gpt-6.3-astra",
            272_000,
            Some(8.0),
            Some(40.0),
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6.2-astra",
            272_000,
            Some(3.0),
            Some(15.0),
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6.2-sol",
            500_000,
            Some(2.0),
            Some(10.0),
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6.1-terra",
            500_000,
            None,
            None,
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6.1-sol",
            500_000,
            None,
            None,
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6-astra",
            272_000,
            None,
            None,
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6-sol",
            272_000,
            None,
            None,
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-6-luna",
            272_000,
            Some(0.10),
            Some(0.50),
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai-codex",
            "gpt-5.6-luna",
            272_000,
            None,
            None,
            &codex_levels,
            Some(ThinkingLevel::Medium),
        ),
        // opencode-go
        mk(
            "opencode-go",
            "deepseek-v4.1-flash",
            1_000_000,
            Some(0.15),
            Some(0.60),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "opencode-go",
            "glm-5.3-flash",
            180_000,
            Some(0.15),
            Some(0.50),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "opencode-go",
            "qwen3.8-flash",
            180_000,
            Some(0.15),
            Some(0.47),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "opencode-go",
            "mimo-v2.6-flash",
            180_000,
            Some(0.14),
            Some(0.28),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "opencode-go",
            "minimax-m3.1-flash",
            180_000,
            Some(0.15),
            Some(0.60),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "opencode-go",
            "kimi-k3.1-pro",
            180_000,
            Some(2.00),
            Some(10.0),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        // vercel
        mk(
            "vercel",
            "deepseek/deepseek-v4.1-flash-1214",
            1_048_576,
            Some(0.25),
            Some(1.00),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "vercel",
            "deepseek/deepseek-v4.1-flash",
            1_048_576,
            Some(0.30),
            Some(1.20),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "vercel",
            "zai/glm-5.3-flash",
            180_000,
            Some(0.15),
            Some(0.50),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "vercel",
            "alibaba/qwen3.8-flash",
            180_000,
            Some(0.15),
            Some(0.47),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "vercel",
            "xiaomi/mimo-v2.6-flash",
            180_000,
            Some(0.14),
            Some(0.28),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        // openai API
        mk(
            "openai",
            "gpt-6.2-sol",
            200_000,
            Some(2.0),
            Some(10.0),
            &codex_levels[..4],
            Some(ThinkingLevel::Medium),
        ),
        mk(
            "openai",
            "gpt-6.3-astra",
            200_000,
            Some(8.0),
            Some(40.0),
            &codex_levels[..4],
            Some(ThinkingLevel::Medium),
        ),
        // openrouter
        mk(
            "openrouter",
            "deepseek/deepseek-r1",
            160_000,
            Some(0.55),
            Some(2.19),
            &flash_levels,
            Some(ThinkingLevel::High),
        ),
        mk(
            "openrouter",
            "openai/gpt-4o-mini",
            128_000,
            Some(0.15),
            Some(0.60),
            &[],
            None,
        ),
        // anthropic
        mk(
            "anthropic",
            "claude-sonnet-4-6",
            200_000,
            Some(3.0),
            Some(15.0),
            &flash_levels,
            Some(ThinkingLevel::Medium),
        ),
    ];
    if include_local {
        out.push(mk(
            "local",
            "qwen-coder",
            128_000,
            Some(0.0),
            Some(0.0),
            &flash_levels,
            Some(ThinkingLevel::Medium),
        ));
    }
    out
}

fn mk(
    provider: &str,
    model_id: &str,
    context_window: u64,
    in_c: Option<f64>,
    out_c: Option<f64>,
    levels: &[ThinkingLevel],
    def: Option<ThinkingLevel>,
) -> CatalogModel {
    CatalogModel {
        provider: provider.to_string(),
        model_id: model_id.to_string(),
        context_window,
        input_cost_per_1m: in_c,
        output_cost_per_1m: out_c,
        thinking_levels: levels.to_vec(),
        default_thinking: def,
        supports_vision: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_exclude_and_two_layer_thinking_overrides_work() {
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "*deepseek*".to_string(),
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max,
            ],
        );
        overrides.insert(
            "opencode-go/kimi-k3.1-pro".to_string(),
            vec![ThinkingLevel::Low, ThinkingLevel::High],
        );
        let cfg = CatalogConfig {
            auto_refresh_hours: 24,
            exclude_patterns: vec!["vercel/anthropic/*".into(), "opencode-go/*claude*".into()],
            thinking_overrides: overrides,
        };
        assert!(is_excluded(
            "vercel/anthropic/claude-opus-5.6",
            &cfg.exclude_patterns
        ));
        assert!(!is_excluded(
            "vercel/deepseek/deepseek-v4.1-flash-1214",
            &cfg.exclude_patterns
        ));

        let cat = ModelCatalog::load_local(&cfg, &ProviderRegistry::default(), false);
        let codex_lvls = cat.supported_thinking_levels("openai-codex", "gpt-6.2-sol");
        assert!(codex_lvls.contains(&ThinkingLevel::Xhigh));
        assert!(!codex_lvls.contains(&ThinkingLevel::Off));

        let ds_lvls = cat.supported_thinking_levels("opencode-go", "deepseek-v4.1-flash");
        assert_eq!(
            ds_lvls,
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max
            ]
        );

        let kimi_lvls = cat.supported_thinking_levels("opencode-go", "kimi-k3.1-pro");
        assert_eq!(kimi_lvls, vec![ThinkingLevel::Low, ThinkingLevel::High]);

        let non_r = cat.supported_thinking_levels("openrouter", "openai/gpt-4o-mini");
        assert!(non_r.is_empty());
    }

    #[test]
    fn remote_cache_overrides_builtin_context_window_and_pricing() {
        let remote = vec![CatalogModel {
            provider: "opencode-go".into(),
            model_id: "deepseek-v4.1-flash".into(),
            context_window: 1_048_576,
            input_cost_per_1m: Some(0.12),
            output_cost_per_1m: Some(0.48),
            thinking_levels: vec![ThinkingLevel::Low, ThinkingLevel::High],
            default_thinking: Some(ThinkingLevel::High),
            supports_vision: Some(true),
        }];
        let cat = ModelCatalog::assemble(
            remote,
            123,
            Vec::new(),
            BTreeMap::new(),
            ProviderRegistry::default(),
            false,
        );
        let m = cat
            .find_model("opencode-go", "deepseek-v4.1-flash")
            .expect("deepseek entry present");
        assert_eq!(m.context_window, 1_048_576);
        assert_eq!(m.input_cost_per_1m, Some(0.12));
        assert!(m.format_note().contains("1M ctx"));

        // Built-in openai-codex fallback matches official 272k / 500k specs
        let astra = cat.find_model("openai-codex", "gpt-6.3-astra").unwrap();
        assert_eq!(astra.context_window, 272_000);
        let sol = cat.find_model("openai-codex", "gpt-6.2-sol").unwrap();
        assert_eq!(sol.context_window, 500_000);
    }

    #[test]
    fn custom_provider_static_models_take_precedence_over_remote() {
        use baekji_protocol::{
            HarnessConfig, ProviderModelSpec, ProviderSpec, ReasoningStyle, WireProtocol,
        };

        let mut h = HarnessConfig::default();
        h.providers.insert(
            "minimax-coding".into(),
            ProviderSpec {
                wire: WireProtocol::AnthropicMessages,
                base_url: "https://api.minimax.io/anthropic".into(),
                label: Some("MiniMax Coding Plan".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("MINIMAX_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: Some("minimax".into()),
                models: vec![ProviderModelSpec {
                    id: "MiniMax-M2.5".into(),
                    context_window: 204_800,
                    input_cost_per_1m: Some(0.0),
                    output_cost_per_1m: Some(0.0),
                    thinking_levels: Some(vec![ThinkingLevel::Off, ThinkingLevel::High]),
                    supports_vision: Some(false),
                }],
                reasoning_style: ReasoningStyle::Auto,
            },
        );
        let reg = ProviderRegistry::from_config(&h);
        let remote = vec![
            CatalogModel {
                provider: "minimax-coding".into(),
                model_id: "MiniMax-M2.5".into(),
                context_window: 999_999,
                input_cost_per_1m: Some(9.9),
                output_cost_per_1m: Some(9.9),
                thinking_levels: vec![ThinkingLevel::Low],
                default_thinking: Some(ThinkingLevel::Low),
                supports_vision: Some(true),
            },
            CatalogModel {
                provider: "minimax-coding".into(),
                model_id: "MiniMax-M3".into(),
                context_window: 262_144,
                input_cost_per_1m: Some(0.3),
                output_cost_per_1m: Some(1.2),
                thinking_levels: vec![ThinkingLevel::Low, ThinkingLevel::High],
                default_thinking: Some(ThinkingLevel::High),
                supports_vision: Some(false),
            },
        ];

        let cat = ModelCatalog::assemble(remote, 456, Vec::new(), BTreeMap::new(), reg, false);
        assert!(
            cat.connectable_providers()
                .iter()
                .any(|p| p.id == "minimax-coding" && p.label == "MiniMax Coding Plan")
        );
        // Static spec is preserved over remote override
        let m25 = cat.find_model("minimax-coding", "MiniMax-M2.5").unwrap();
        assert_eq!(m25.context_window, 204_800);
        assert_eq!(m25.input_cost_per_1m, Some(0.0));
        // Additional remote model from models.dev is also merged in
        let m3 = cat.find_model("minimax-coding", "MiniMax-M3").unwrap();
        assert_eq!(m3.context_window, 262_144);
    }

    #[test]
    fn custom_provider_reasoning_models_default_to_enabled_thinking_and_heal_cached_off() {
        use baekji_protocol::{HarnessConfig, ProviderSpec, ReasoningStyle, WireProtocol};

        let mut h = HarnessConfig::default();
        h.providers.insert(
            "coralbricks".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://inference.coralbricks.ai/v1".into(),
                label: Some("CoralBricks".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("CORAL_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Standard,
            },
        );
        let reg = ProviderRegistry::from_config(&h);

        // Fresh pick_default_thinking prefers High over Off for `[off, low, high, max]`
        let levels = vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::High,
            ThinkingLevel::Max,
        ];
        assert_eq!(
            pick_default_thinking("coralbricks", &levels),
            Some(ThinkingLevel::High)
        );
        assert_eq!(
            pick_default_thinking("coralbricks", &[ThinkingLevel::Off, ThinkingLevel::Low]),
            Some(ThinkingLevel::Low)
        );
        assert_eq!(
            pick_default_thinking("coralbricks", &[ThinkingLevel::Off]),
            Some(ThinkingLevel::Off)
        );

        // Legacy cached disk entry with `default_thinking: Some(Off)` is healed to `High` on load
        let remote = vec![CatalogModel {
            provider: "coralbricks".into(),
            model_id: "deepseek-v4.1-flash-fast".into(),
            context_window: 1_048_576,
            input_cost_per_1m: None,
            output_cost_per_1m: None,
            thinking_levels: levels,
            default_thinking: Some(ThinkingLevel::Off),
            supports_vision: None,
        }];
        let cat = ModelCatalog::assemble(remote, 789, Vec::new(), BTreeMap::new(), reg, false);
        assert_eq!(
            cat.default_thinking_for("coralbricks", "deepseek-v4.1-flash-fast"),
            Some(ThinkingLevel::High)
        );
    }
}
