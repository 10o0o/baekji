mod tui;

use anyhow::{Context, Result};
use baekji_core::{
    AgentKernel, DEFAULT_SKILL_INDEX_MAX_BYTES, LOCAL_INSTRUCTIONS_MAX_BYTES,
    PROJECT_INSTRUCTIONS_MAX_BYTES, SkillIndex, USER_INSTRUCTIONS_MAX_BYTES, collect_instructions,
    default_user_instruction_candidates,
};
use baekji_protocol::{
    ApprovalMode, EvalStreamEvent, HarnessConfig, HooksConfig, JsonStreamEvent, ModelRef,
    ProfilesConfig, SessionTree, StreamDelta, TransportMode, UserPreferences,
};
use baekji_providers::{AuthStore, OpenAiPkceClient, ProviderRegistry, SubscriptionRouter};
use clap::{Parser, Subcommand, ValueEnum};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputMode {
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTransport {
    Auto,
    Sse,
    Websocket,
}

impl From<CliTransport> for TransportMode {
    fn from(v: CliTransport) -> Self {
        match v {
            CliTransport::Auto => TransportMode::Auto,
            CliTransport::Sse => TransportMode::Sse,
            CliTransport::Websocket => TransportMode::Websocket,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliApprovalMode {
    Suggest,
    AutoEdit,
    FullAuto,
}

impl From<CliApprovalMode> for ApprovalMode {
    fn from(v: CliApprovalMode) -> Self {
        match v {
            CliApprovalMode::Suggest => ApprovalMode::Suggest,
            CliApprovalMode::AutoEdit => ApprovalMode::AutoEdit,
            CliApprovalMode::FullAuto => ApprovalMode::FullAuto,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "baekji",
    version,
    about = "baekji — blank-sheet, multi-provider Rust coding agent"
)]
struct Cli {
    /// Non-interactive prompt text (runs headless and exits).
    #[arg(short = 'p', long = "prompt")]
    prompt: Option<String>,

    /// Output format for headless mode (`text` or Pi-compatible `json`).
    #[arg(long = "mode", value_enum, default_value_t = OutputMode::Text)]
    mode: OutputMode,

    /// Subscription routing profile from `configs/profiles.yaml`.
    #[arg(long = "profile")]
    profile: Option<String>,

    /// Explicit `<provider>/<model_id>[#<thinking>]` override (pins session model).
    #[arg(short = 'm', long = "model")]
    model: Option<String>,

    /// Use the profile's frontier model instead of worker_default.
    #[arg(long = "frontier")]
    frontier: bool,

    /// Override transport mode (`auto`, `sse`, `websocket`).
    #[arg(long = "transport", value_enum)]
    transport: Option<CliTransport>,

    /// Tool execution approval mode (`suggest`, `auto-edit`, `full-auto`).
    #[arg(long = "approval", value_enum)]
    approval: Option<CliApprovalMode>,

    /// Disable user and workspace shell hooks (`.baekji/hooks.yaml`, `~/.config/baekji/hooks.yaml`).
    #[arg(long = "no-hooks")]
    no_hooks: bool,

    /// Disable zero-poll async bash auto-detach (for OFAT A/B benchmarking).
    #[arg(long = "no-async-bash", hide = true)]
    no_async_bash: bool,

    /// Disable speculative Shadow Verification prefetch (for OFAT A/B benchmarking).
    #[arg(long = "no-shadow-verify", hide = true)]
    no_shadow_verify: bool,

    /// Run read-only diff review after completion (or standalone when `-p` is omitted).
    #[arg(long = "eval")]
    eval_spec: Option<Option<String>>,

    /// Path to `configs/harness.yaml`.
    #[arg(long = "config")]
    config_path: Option<PathBuf>,

    /// Path to `configs/profiles.yaml`.
    #[arg(long = "profiles")]
    profiles_path: Option<PathBuf>,

    /// Path to `.jsonl` session file (resumes if it exists).
    #[arg(long = "session")]
    session_path: Option<PathBuf>,

    /// Resume the latest non-empty session for the current workspace.
    #[arg(short = 'c', long = "continue")]
    continue_last: bool,

    /// Workspace directory (defaults to current working directory).
    #[arg(long = "cwd")]
    cwd: Option<PathBuf>,

    /// Optional maximum steps per prompt (omit or pass 0 for unlimited).
    #[arg(long = "max-steps")]
    max_steps: Option<usize>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Authenticate a subscription via official sanctioned OAuth flows.
    Login {
        /// Provider to authenticate (`openai`).
        provider: String,
        /// Use headless device-code login instead of localhost browser callback.
        #[arg(long = "device-code")]
        device_code: bool,
    },
    /// Inspect configured profiles.
    Profiles,
    /// Check config schema, auth presence (variable names only, zero secret output), and external CLIs.
    Doctor,
}

fn find_default_config_file(cwd: &Path, user_filename: &str, repo_rel: &str) -> Option<PathBuf> {
    if let Some(cfg_dir) = dirs::config_dir() {
        for ns in ["baekji", "agent-harness"] {
            let user_path = cfg_dir.join(ns).join(user_filename);
            if user_path.is_file() {
                return Some(user_path);
            }
        }
    }
    let local = cwd.join(repo_rel);
    if local.is_file() {
        return Some(local);
    }
    None
}

fn load_configs(cli: &Cli, cwd: &Path) -> Result<(HarnessConfig, ProfilesConfig)> {
    let h_path = cli
        .config_path
        .clone()
        .or_else(|| find_default_config_file(cwd, "harness.yaml", "configs/harness.yaml"));
    let p_path = cli
        .profiles_path
        .clone()
        .or_else(|| find_default_config_file(cwd, "profiles.yaml", "configs/profiles.yaml"));

    let mut h = match &h_path {
        Some(path) if path.is_file() || cli.config_path.is_some() => HarnessConfig::load(path)?,
        _ => HarnessConfig::default(),
    };
    if let Some(tr) = cli.transport {
        h.transport = tr.into();
    }
    if let Some(app) = cli.approval {
        h.sandbox.approval_mode = app.into();
    }
    if cli.no_async_bash {
        h.async_bash.enabled = false;
    }
    let _ = cli.no_shadow_verify;

    // Opt-in shell hooks from user global (`~/.config/baekji/hooks.yaml`, fallback `agent-harness`)
    // and workspace-local (`.baekji/hooks.yaml`, fallback `.ah/hooks.yaml`). Zero overhead when absent.
    if cli.no_hooks {
        h.hooks = HooksConfig::default();
    } else {
        if let Some(cfg_dir) = dirs::config_dir() {
            for ns in ["baekji", "agent-harness"] {
                let user_hooks = cfg_dir.join(ns).join("hooks.yaml");
                if user_hooks.is_file() {
                    h.hooks.merge(HooksConfig::load(&user_hooks)?);
                    break;
                }
            }
        }
        for dir_name in [".baekji", ".ah"] {
            let repo_hooks = cwd.join(dir_name).join("hooks.yaml");
            if repo_hooks.is_file() {
                h.hooks.merge(HooksConfig::load(&repo_hooks)?);
                break;
            }
        }
    }

    let p = match &p_path {
        Some(path) if path.is_file() || cli.profiles_path.is_some() => ProfilesConfig::load(path)
            .with_context(|| {
            format!(
                "failed to load profiles config from {} (pass --profiles <path>)",
                path.display()
            )
        })?,
        _ => ProfilesConfig::default(),
    };
    if !p.profiles.contains_key(&h.default_profile)
        && let Some(first) = p.profiles.keys().next()
    {
        h.default_profile = first.clone();
    }
    Ok((h, p))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cwd = cli
        .cwd
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let (mut harness_cfg, profiles_cfg) = load_configs(&cli, &cwd)?;
    let auth_store = AuthStore::new(AuthStore::default_path()).with_dotenv_search(&cwd);
    let prefs = UserPreferences::load(UserPreferences::default_path());

    // Safe default for interactive TUI (`auto-edit` unless overridden by CLI or saved preference);
    // headless `-p` keeps `full-auto` unless explicitly overridden so automation/benches stay non-blocking.
    if cli.prompt.is_none() && cli.approval.is_none() {
        harness_cfg.sandbox.approval_mode = prefs.approval_mode.unwrap_or(ApprovalMode::AutoEdit);
    }

    if let Some(cmd) = &cli.command {
        return match cmd {
            Commands::Login {
                provider,
                device_code,
            } => run_login(provider, *device_code, &harness_cfg, &auth_store).await,
            Commands::Profiles => run_profiles(&harness_cfg, &profiles_cfg),
            Commands::Doctor => run_doctor(&cwd, &harness_cfg, &profiles_cfg, &auth_store),
        };
    }

    let registry = ProviderRegistry::from_config(&harness_cfg);
    let persisted_model_override =
        if cli.prompt.is_none() && cli.model.is_none() && cli.profile.is_none() && !cli.frontier {
            prefs.last_model.as_deref().and_then(|spec| {
                let parsed = baekji_protocol::ModelRef::parse(spec).ok()?;
                if registry.is_connected(&auth_store, &parsed.provider) {
                    Some(match prefs.last_thinking {
                        Some(th) if !spec.contains('#') => format!("{spec}#{}", th.as_str()),
                        _ => spec.to_string(),
                    })
                } else {
                    None
                }
            })
        } else {
            None
        };

    let router = Arc::new(SubscriptionRouter::new(
        harness_cfg.clone(),
        profiles_cfg.clone(),
        auth_store.clone(),
    ));
    let session_path = if let Some(explicit) = cli.session_path.clone() {
        explicit
    } else if cli.continue_last {
        tui::find_latest_session_for_cwd(&tui::sessions_root_dir(), &cwd)
            .unwrap_or_else(|| tui::new_session_path(&cwd))
    } else {
        tui::new_session_path(&cwd)
    };
    // Priority for resuming an existing session (`-c` / `--session`):
    // explicit CLI `--model` > session's saved active model > `preferences.json` > profile default.
    let resumed_model_override = if cli.model.is_none() && session_path.is_file() {
        SessionTree::load(&session_path)
            .ok()
            .and_then(|tree| tree.active_model_spec())
            .filter(|spec| ModelRef::parse(spec).is_ok())
    } else {
        None
    };
    let route = router.resolve_initial_route(
        cli.profile.as_deref(),
        cli.model
            .as_deref()
            .or(resumed_model_override.as_deref())
            .or(persisted_model_override.as_deref()),
        cli.frontier,
        chrono::Utc::now(),
    )?;

    // Standalone `--eval` mode without a main prompt: runs read-only diff review via active native provider.
    if cli.prompt.is_none()
        && let Some(spec_opt) = &cli.eval_spec
    {
        let evaluator = router.build_evaluator(&route)?;
        let spec = spec_opt
            .as_deref()
            .unwrap_or("Review current working tree git diff against repository conventions.");
        let diff_out = std::process::Command::new("git")
            .args(["-C", &cwd.to_string_lossy(), "diff", "HEAD"])
            .output()?;
        let git_diff = String::from_utf8_lossy(&diff_out.stdout).to_string();
        let (etx, mut erx) = mpsc::unbounded_channel();
        let printer = tokio::spawn(async move {
            while let Some(ev) = erx.recv().await {
                if let EvalStreamEvent::Text(t) = ev {
                    println!("{t}");
                }
            }
        });
        let verdict = evaluator
            .evaluate_diff(
                &cwd,
                spec,
                &git_diff,
                "standalone --eval",
                etx,
                CancellationToken::new(),
            )
            .await?;
        let _ = printer.await;
        println!(
            "\n[review ({})] {}",
            verdict.model,
            if verdict.passed { "PASS" } else { "FAIL" }
        );
        if !verdict.passed {
            std::process::exit(1);
        }
        return Ok(());
    }

    let mut kernel = if cli.prompt.is_some() {
        AgentKernel::new(&cwd, harness_cfg, router, route, &session_path)?
    } else {
        AgentKernel::new_interactive(&cwd, harness_cfg, router, route, &session_path)?
    };
    kernel.set_max_steps(cli.max_steps);
    let include_local = kernel.route().profile_name.starts_with("local")
        || kernel.active_model().provider.starts_with("local");
    let local_catalog = tui::ModelCatalog::load_local(
        &kernel.config().catalog,
        kernel.provider_registry(),
        include_local,
    );
    if let Some(ctx) = local_catalog.context_window_for(
        &kernel.active_model().provider,
        &kernel.active_model().model_id,
    ) {
        kernel.set_context_budget(ctx);
    }
    if let Some(vis) = local_catalog.supports_vision_for(
        &kernel.active_model().provider,
        &kernel.active_model().model_id,
    ) {
        kernel.set_supports_vision(vis);
    }

    if let Some(prompt_text) = &cli.prompt {
        let cancel = CancellationToken::new();
        let cancel_sig = cancel.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancel_sig.cancel();
        });

        let (dtx, mut drx) = mpsc::unbounded_channel();
        let (jtx_opt, json_printer) = match cli.mode {
            OutputMode::Json => {
                let (jtx, mut jrx) = mpsc::unbounded_channel::<JsonStreamEvent>();
                let handle = tokio::spawn(async move {
                    while let Some(ev) = jrx.recv().await {
                        if let Ok(line) = serde_json::to_string(&ev) {
                            let stdout = io::stdout();
                            let mut lock = stdout.lock();
                            let _ = writeln!(lock, "{line}");
                            let _ = lock.flush();
                        }
                    }
                });
                let drain_d = tokio::spawn(async move { while drx.recv().await.is_some() {} });
                (Some(jtx), Some((handle, drain_d)))
            }
            OutputMode::Text => {
                let handle = tokio::spawn(async move {
                    while let Some(delta) = drx.recv().await {
                        match delta {
                            StreamDelta::TextDelta(t) => {
                                let stdout = io::stdout();
                                let mut lock = stdout.lock();
                                let _ = write!(lock, "{t}");
                                let _ = lock.flush();
                            }
                            StreamDelta::ToolCallStart { name, .. } => {
                                let _ = writeln!(io::stderr(), "\n[tool] {name}");
                            }
                            StreamDelta::BackgroundNotice(msg) => {
                                let _ = writeln!(io::stderr(), "\n[bg-push] {msg}");
                            }
                            StreamDelta::Status(s) => {
                                let _ = writeln!(io::stderr(), "[status] {s}");
                            }
                            _ => {}
                        }
                    }
                    println!();
                });
                (None, Some((handle, tokio::spawn(async {}))))
            }
        };

        let report = kernel
            .run_prompt(prompt_text, dtx, jtx_opt, cancel.clone())
            .await;
        if let Some((h1, h2)) = json_printer {
            let _ = h1.await;
            let _ = h2.await;
        }
        if let Ok(ref rep) = report
            && let Some(limit) = rep.step_limit_reached
        {
            eprintln!("[step-limit] Reached max steps ({limit})");
        }

        if let (Ok(_), Some(spec_opt)) = (&report, &cli.eval_spec) {
            let spec = spec_opt.as_deref().unwrap_or(prompt_text.as_str());
            let (etx, mut erx) = mpsc::unbounded_channel();
            let ep = tokio::spawn(async move {
                while let Some(EvalStreamEvent::Text(t)) = erx.recv().await {
                    eprintln!("[review] {t}");
                }
            });
            if let Ok(verdict) = kernel.review_diff(spec, etx, cancel).await {
                let _ = ep.await;
                eprintln!(
                    "[review verdict] {}",
                    if verdict.passed { "PASS" } else { "FAIL" }
                );
            }
        }

        kernel.shutdown().await;
        report?;
        return Ok(());
    }

    // Interactive ratatui Viewport::Inline TUI
    let res = tui::run_inline_tui(&mut kernel, &auth_store).await;
    kernel.shutdown().await;
    res
}

async fn run_login(
    provider: &str,
    device_code: bool,
    cfg: &HarnessConfig,
    store: &AuthStore,
) -> Result<()> {
    match provider.to_ascii_lowercase().as_str() {
        "openai" | "openai-codex" => {
            let pkce = OpenAiPkceClient::new(cfg.oauth.clone(), store.clone());
            let creds = if device_code {
                pkce.login_device_code().await?
            } else {
                pkce.login_browser().await?
            };
            println!(
                "OpenAI PKCE login succeeded (account_id={}..., saved with 0600 to {}).",
                &creds.account_id[..creds.account_id.len().min(8)],
                store.path().display()
            );
            Ok(())
        }
        other => anyhow::bail!(
            "unsupported login provider '{other}' (use `baekji login openai [--device-code]` or export OPENAI_API_KEY / ANTHROPIC_API_KEY / OPENCODE_API_KEY / AI_GATEWAY_API_KEY)"
        ),
    }
}

fn run_profiles(h: &HarnessConfig, p: &ProfilesConfig) -> Result<()> {
    println!("Default profile: {}", h.default_profile);
    for (name, entry) in &p.profiles {
        let frontier_label = if entry.frontier_default.trim().is_empty() {
            "(none)"
        } else {
            entry.frontier_default.as_str()
        };
        println!(
            "- {name:14} worker={} | frontier={}",
            entry.worker_default, frontier_label,
        );
    }
    Ok(())
}

fn run_doctor(cwd: &Path, h: &HarnessConfig, p: &ProfilesConfig, store: &AuthStore) -> Result<()> {
    println!(
        "[PASS] config                 schema_v={} approval={} async_bash={} hooks={}",
        h.schema_version,
        h.sandbox.approval_mode.as_str(),
        h.async_bash.enabled,
        h.hooks.total_rules()
    );
    let sandbox_backend = baekji_tools::detect_sandbox_backend();
    println!(
        "[{}] sandbox                backend={} (workspace-write, net={})",
        if sandbox_backend.is_available() {
            "PASS"
        } else {
            "INFO"
        },
        sandbox_backend.as_str(),
        if sandbox_backend.blocks_network_in_kernel() {
            "blocked"
        } else {
            "host"
        }
    );
    println!(
        "[PASS] profiles               {} profile(s) loaded (default={})",
        p.profiles.len(),
        h.default_profile
    );
    println!("[INFO] auth store             {}", store.path().display());

    let user_cands = default_user_instruction_candidates();
    let inst = collect_instructions(cwd, &h.context, &user_cands);
    match &inst.user {
        Some(u) => {
            let tag = if u.truncated { "WARN" } else { "INFO" };
            let trunc = if u.truncated { " [truncated]" } else { "" };
            println!(
                "[{tag}] instructions:user      {} ({} B / {} B){trunc}",
                u.display_path, u.included_bytes, USER_INSTRUCTIONS_MAX_BYTES
            );
        }
        None => {
            let status = if h.context.inject_user_instructions {
                "none (~/.config/baekji/AGENTS.md)"
            } else {
                "disabled"
            };
            println!("[INFO] instructions:user      {status}");
        }
    }
    if !inst.project.is_empty() {
        let tag = if inst.any_project_truncated() {
            "WARN"
        } else {
            "INFO"
        };
        let names = inst
            .project
            .iter()
            .map(|i| {
                if i.truncated {
                    format!("{} [truncated]", i.display_path)
                } else {
                    i.display_path.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "[{tag}] instructions:project   {} ({} B / {} B)",
            names,
            inst.project_total_bytes(),
            PROJECT_INSTRUCTIONS_MAX_BYTES
        );
    } else {
        let status = if h.context.inject_project_instructions {
            "none"
        } else {
            "disabled"
        };
        println!("[INFO] instructions:project   {status}");
    }
    match &inst.local {
        Some(l) => {
            let tag = if l.truncated { "WARN" } else { "INFO" };
            let trunc = if l.truncated { " [truncated]" } else { "" };
            println!(
                "[{tag}] instructions:local     {} ({} B / {} B){trunc}",
                l.display_path, l.included_bytes, LOCAL_INSTRUCTIONS_MAX_BYTES
            );
        }
        None => {
            println!("[INFO] instructions:local     none");
        }
    }
    let skills = SkillIndex::discover(cwd);
    let skill_idx_bytes = if h.context.inject_skill_index {
        skills
            .format_prompt_index(DEFAULT_SKILL_INDEX_MAX_BYTES)
            .len()
    } else {
        0
    };
    println!(
        "[INFO] skills                 {} discovered (index {} B / {} B)",
        skills.list().len(),
        skill_idx_bytes,
        DEFAULT_SKILL_INDEX_MAX_BYTES
    );

    let registry = ProviderRegistry::from_config(h);
    let mut connected_count = 0usize;
    for entry in registry.all() {
        if entry.is_local_default() {
            continue;
        }
        let ok = registry.is_connected(store, &entry.id);
        if ok {
            connected_count += 1;
        }
        let tag = if entry.is_overridden {
            " [overridden]"
        } else if !entry.is_builtin {
            " [custom]"
        } else {
            ""
        };
        println!(
            "[{}] provider:{:<13} connected={ok:<5} ({}){tag}",
            if ok { "PASS" } else { "INFO" },
            entry.id,
            entry.auth_hint,
        );
    }
    if connected_count == 0 {
        println!("[WARN] no providers connected yet — run `baekji` and type `/connect`");
    }

    for (bin, required) in [("git", true), ("rg", false), ("bwrap", false)] {
        let ok = std::process::Command::new("which")
            .arg(bin)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        let tag = if ok {
            "PASS"
        } else if required {
            "WARN"
        } else {
            "INFO"
        };
        println!("[{tag}] cli:{bin:<18} available={ok}");
    }
    Ok(())
}
