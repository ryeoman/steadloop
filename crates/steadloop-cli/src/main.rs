use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use steadloop_api::{
    AddProjectRequest, ApiClient, ApiState, SetProjectChecksRequest, build_router,
};
use steadloop_core::{
    AGENT_TEMPLATES, AgentEventKind, AgentFiles, AgentRole, CheckOutcome, CriterionState,
    EffortLevel, IntegrationStrategy, ProjectRecord, ProviderId, RoutingPolicy, SteadloopConfig,
    TaskComplexity, TaskSpec, TestOutcome, UpdateCheckState, agent_template, agents_dir,
};
use steadloop_hosts::{
    AntigravityIntegration, ClaudeCodeIntegration, CodexIntegration, GenericMcpIntegration,
    HostIntegration, InstallScope, all_integrations,
};
use steadloop_providers::acp::AcpAdapter;
use steadloop_providers::{AgentProvider, AntigravityAdapter, ClaudeCodeAdapter, CodexAdapter};
use steadloop_runtime::{RuntimeEngine, scheduler::SchedulerLoop};
use steadloop_storage::Storage;

#[derive(Parser)]
#[command(
    name = "steadloop",
    version,
    about = "Steadloop — Agents change. Work continues."
)]
struct Cli {
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Manage the persistent Steadloop daemon
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Show daemon and queue status
    Status,
    /// Diagnose local CLI providers, hosts, and environment
    Doctor,
    /// Manage execution providers
    Providers {
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Add agents with a settings file, and check them
    Agents {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// Manage tasks
    Tasks {
        #[command(subcommand)]
        action: TaskAction,
    },
    /// List execution history
    Executions {
        #[arg(long)]
        task: Option<String>,
    },
    /// Manage registered projects
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Install, uninstall, or validate Steadloop MCP in AI hosts
    Integration {
        #[command(subcommand)]
        action: IntegrationAction,
    },
    /// Run the MCP STDIO server
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Launch the Steadloop desktop GUI
    Gui,
    /// Check for Steadloop updates
    Update {
        #[command(subcommand)]
        action: UpdateAction,
    },
}

#[derive(Subcommand)]
enum UpdateAction {
    /// Check if a newer Steadloop release is available
    Check {
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum DaemonAction {
    /// Run the daemon in the foreground
    Run,
    /// Start the daemon in the background
    Start,
    /// Stop the running background daemon
    Stop {
        /// Immediately preempt active tasks to HANDOFF without waiting for drain
        #[arg(long)]
        now: bool,
    },
    /// Check daemon health
    Status,
    /// Install launchd (macOS) or systemd user service (Linux)
    Install {
        #[arg(long)]
        dry_run: bool,
    },
    /// Uninstall launchd or systemd user service
    Uninstall {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ProviderAction {
    List,
    Health,
    Enable { id: String },
    Disable { id: String },
    ResetHealth { id: String },
}

#[derive(Subcommand)]
enum AgentAction {
    /// List the agents that Steadloop can use, and files with mistakes
    List,
    /// Write the settings file of a ready-made agent
    Add {
        /// Leave out to see which agents are ready-made
        id: Option<String>,
    },
    /// Start an added agent and see if it is signed in, without using quota
    Check { id: String },
}

#[derive(Subcommand)]
enum TaskAction {
    Submit {
        #[arg(long)]
        title: String,
        #[arg(long)]
        prompt: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value = "coder")]
        role: String,
        #[arg(long)]
        base_branch: Option<String>,
        #[arg(long)]
        wait: bool,
    },
    List,
    Inspect {
        id: String,
    },
    Watch {
        id: String,
        #[arg(long)]
        raw: bool,
    },
    Resume {
        id: String,
    },
    Pause {
        id: String,
    },
    Handoff {
        id: String,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    Cancel {
        id: String,
    },
    IntegrationCheck {
        id: String,
    },
    Integrate {
        id: String,
        #[arg(long, default_value = "merge-no-ff")]
        strategy: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        commit_message: Option<String>,
    },
    Cleanup {
        id: String,
        #[arg(long)]
        delete_branch: bool,
    },
}

#[derive(Subcommand)]
enum ProjectAction {
    Add {
        name: String,
        path: PathBuf,
        #[arg(long)]
        default_branch: Option<String>,
        #[command(flatten)]
        checks: ProjectChecksArgs,
    },
    List,
    /// Change the commands that Steadloop runs in the worktree of each task
    Set {
        id_or_name: String,
        #[command(flatten)]
        checks: ProjectChecksArgs,
    },
    Remove {
        id_or_name: String,
    },
}

#[derive(clap::Args)]
struct ProjectChecksArgs {
    /// Prepares a new worktree before an agent starts, such as "npm ci" ("" removes it)
    #[arg(long, value_name = "COMMAND")]
    setup: Option<String>,
    /// Must pass before work counts as finished, such as "npm test" ("" removes it)
    #[arg(long, value_name = "COMMAND")]
    check: Option<String>,
    /// A file that git ignores but tasks need, such as ".env". Repeat it for more files. This
    /// replaces the list ("" empties it). Agents can read the copies
    #[arg(long, value_name = "FILE")]
    copy: Option<Vec<String>>,
}

impl ProjectChecksArgs {
    fn into_request(self) -> Option<SetProjectChecksRequest> {
        let changes = self.setup.is_some() || self.check.is_some() || self.copy.is_some();
        changes.then_some(SetProjectChecksRequest {
            setup_command: self.setup,
            check_command: self.check,
            copy_files: self.copy,
        })
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum HostArg {
    ClaudeCode,
    Antigravity,
    Codex,
    GenericMcp,
    All,
}

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    User,
    Project,
}

impl From<ScopeArg> for InstallScope {
    fn from(s: ScopeArg) -> Self {
        match s {
            ScopeArg::User => InstallScope::User,
            ScopeArg::Project => InstallScope::Project,
        }
    }
}

#[derive(Subcommand)]
enum IntegrationAction {
    Detect,
    Install {
        #[arg(long, value_enum, default_value_t = HostArg::All)]
        host: HostArg,
        #[arg(long, value_enum, default_value_t = ScopeArg::User)]
        scope: ScopeArg,
        #[arg(long)]
        dry_run: bool,
    },
    Uninstall {
        #[arg(long, value_enum, default_value_t = HostArg::All)]
        host: HostArg,
        #[arg(long, value_enum, default_value_t = ScopeArg::User)]
        scope: ScopeArg,
        #[arg(long)]
        dry_run: bool,
    },
    Status,
    Validate,
}

#[derive(Subcommand)]
enum McpAction {
    Serve,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "steadloop=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    if matches!(
        cli.command,
        Commands::Daemon {
            action: DaemonAction::Run
        }
    ) && let Some(path) = steadloop_providers::shell_path::daemon_path()
    {
        // SAFETY: the async runtime hasn't started, so no other thread uses the environment.
        unsafe { std::env::set_var("PATH", path) };
    }

    tokio::runtime::Runtime::new()?.block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    let cfg = SteadloopConfig::load_or_default()?;

    match cli.command {
        Commands::Daemon { action } => handle_daemon(&cfg, action, cli.json).await?,
        Commands::Status => {
            let client = make_client(&cfg)?;
            let status = client.status().await?;
            let style = CliStyle::detect();
            print_out(&status, cli.json, || {
                println!(
                    "{} {} {} {}",
                    style.iris("Daemon"),
                    style.teal("ONLINE"),
                    style.muted(&format!("(pid {})", status.pid)),
                    style.muted(&format!(
                        "| tasks: {} total, {} active, {} blocked",
                        status.total_tasks, status.active_tasks, status.blocked_tasks
                    ))
                );
            });
        }
        Commands::Doctor => handle_doctor(&cfg, cli.json).await?,
        Commands::Providers { action } => handle_providers(&cfg, action, cli.json).await?,
        Commands::Agents { action } => handle_agents(&cfg, action, cli.json).await?,
        Commands::Tasks { action } => handle_tasks(&cfg, action, cli.json).await?,
        Commands::Executions { task } => {
            let client = make_client(&cfg)?;
            let execs = client.list_executions(task.as_deref()).await?;
            print_out(&execs, cli.json, || {
                for e in &execs {
                    println!(
                        "{} | {} ({}) | {:?} | {}ms",
                        e.task_id, e.provider, e.model, e.status, e.duration_ms
                    );
                }
            });
        }
        Commands::Project { action } => handle_project(&cfg, action, cli.json).await?,
        Commands::Integration { action } => handle_integration(action, cli.json)?,
        Commands::Mcp {
            action: McpAction::Serve,
        } => {
            let client = make_client(&cfg)?;
            steadloop_mcp::serve_stdio(client).await?;
        }
        Commands::Gui => {
            let launched = if cfg!(target_os = "macos") {
                std::process::Command::new("open")
                    .args(["-a", "Steadloop"])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            } else {
                false
            } || std::process::Command::new("steadloop-gui").spawn().is_ok();
            if !launched {
                println!(
                    "Steadloop GUI app was not found.\nRun in dev mode with: npm --prefix crates/steadloop-gui run tauri dev"
                );
            }
        }
        Commands::Update { action } => handle_update(&cfg, action, cli.json).await?,
    }

    Ok(())
}

fn make_client(cfg: &SteadloopConfig) -> Result<ApiClient> {
    let token = cfg.ensure_auth_token()?;
    Ok(ApiClient::new(&cfg.api_bind, token)
        .inside_agent(steadloop_core::started_by_steadloop_agent()))
}

/// The built-in agents, and those that the user added with a file.
fn all_providers(cfg: &SteadloopConfig) -> Vec<Arc<dyn AgentProvider>> {
    let mut providers: Vec<Arc<dyn AgentProvider>> = vec![
        Arc::new(ClaudeCodeAdapter::default()),
        Arc::new(AntigravityAdapter::default()),
        Arc::new(CodexAdapter::default()),
    ];
    let files = AgentFiles::load(&cfg.home_dir);
    for problem in &files.problems {
        tracing::warn!(
            "skipped the agent file {}: {}",
            problem.path.display(),
            problem.message
        );
    }
    for agent in files.agents {
        if agent.may_run(cfg.billing.allow_api_fallback) {
            providers.push(Arc::new(AcpAdapter::new(agent)));
        } else {
            tracing::warn!("{} is off: {PAID_AGENT_OFF}", agent.id);
        }
    }
    providers
}

const PAID_AGENT_OFF: &str = "it is billed per request, and billing.allow_api_fallback is off";

async fn handle_agents(cfg: &SteadloopConfig, action: AgentAction, json_out: bool) -> Result<()> {
    match action {
        AgentAction::List => {
            let files = AgentFiles::load(&cfg.home_dir);
            print_out(&files, json_out, || {
                for id in [
                    ProviderId::ClaudeCode,
                    ProviderId::Antigravity,
                    ProviderId::Codex,
                ] {
                    println!("{id} | built in");
                }
                for agent in &files.agents {
                    let state = if agent.may_run(cfg.billing.allow_api_fallback) {
                        String::new()
                    } else {
                        format!(" | off: {PAID_AGENT_OFF}")
                    };
                    println!("{} | {}{state}", agent.id, agent.path.display());
                }
                for problem in &files.problems {
                    println!("skipped {}: {}", problem.path.display(), problem.message);
                }
            });
        }
        AgentAction::Add { id } => {
            let ready: Vec<&str> = AGENT_TEMPLATES.iter().map(|(id, _)| *id).collect();
            let Some(id) = id else {
                print_out(&ready, json_out, || {
                    println!("Ready-made agents: {}", ready.join(", "))
                });
                return Ok(());
            };
            let template = agent_template(&id).ok_or_else(|| {
                anyhow::anyhow!(
                    "there is no ready-made file for \"{id}\" (there is for: {}). To add another \
                     agent, write {} yourself; docs/USAGE.md describes it",
                    ready.join(", "),
                    agents_dir(&cfg.home_dir).join("<id>.toml").display()
                )
            })?;
            let dir = agents_dir(&cfg.home_dir);
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{id}.toml"));
            // Never replaces a file that the user may have changed.
            let mut file = std::fs::File::create_new(&path)
                .map_err(|e| anyhow::anyhow!("can't create {}: {e}", path.display()))?;
            file.write_all(template.as_bytes())?;
            print_out(&serde_json::json!({ "path": path }), json_out, || {
                println!(
                    "Wrote {}\nNext: run `steadloop agents check {id}`, then restart the daemon.",
                    path.display()
                )
            });
        }
        AgentAction::Check { id } => {
            let files = AgentFiles::load(&cfg.home_dir);
            let pid = ProviderId::parse(&id);
            let Some(agent) = files.get(&pid) else {
                if let Some(problem) = files
                    .problems
                    .iter()
                    .find(|p| p.path.file_stem().is_some_and(|s| s == id.as_str()))
                {
                    anyhow::bail!("{}: {}", problem.path.display(), problem.message);
                }
                anyhow::bail!("no agent file for \"{id}\"; see `steadloop agents list`");
            };
            let untested = agent_template(&id).is_none();
            let found = AcpAdapter::new(agent.clone()).check().await;
            print_out(&found, json_out, || {
                println!(
                    "{} {} | installed={} | signed in={}",
                    agent.settings.name,
                    found.agent_version.as_deref().unwrap_or(""),
                    found.installed,
                    found.signed_in
                );
                if let Some(error) = &found.error {
                    println!("{error}");
                }
                if untested {
                    println!(
                        "Steadloop has not been tested with this agent. It may run commands and \
                         edit files anywhere without asking, and Steadloop can't prevent that."
                    );
                }
            });
            if !found.signed_in {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn handle_daemon(cfg: &SteadloopConfig, action: DaemonAction, json_out: bool) -> Result<()> {
    match action {
        DaemonAction::Run => {
            cfg.ensure_home_dir()?;
            let token = cfg.ensure_auth_token()?;
            std::fs::write(&cfg.pid_file_path, std::process::id().to_string())?;
            let storage = Storage::open(&cfg.db_path)?;
            let engine = Arc::new(RuntimeEngine::new(cfg.clone(), storage, all_providers(cfg)));
            engine.forget_removed_providers()?;
            let _ = engine.refresh_provider_health().await;
            let recovered = engine.reconcile_on_startup()?;
            if !recovered.is_empty() {
                tracing::info!(
                    count = recovered.len(),
                    "reconciled orphaned tasks on startup"
                );
            }
            engine.notify_scheduler();

            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let scheduler_handle = SchedulerLoop::spawn(Arc::clone(&engine), shutdown_rx);

            let app = build_router(ApiState {
                engine: Arc::clone(&engine),
                auth_token: token,
            });
            let listener = tokio::net::TcpListener::bind(&cfg.api_bind).await?;
            tracing::info!(bind = %cfg.api_bind, "steadloopd listening");

            let (api_shutdown_tx, api_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
            let serve_handle = tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = api_shutdown_rx.await;
                    })
                    .await
            });

            #[cfg(unix)]
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            #[cfg(unix)]
            let mut sigint =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;

            #[cfg(unix)]
            recv_unix_shutdown_signal(&mut sigterm, &mut sigint).await;
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;

            tracing::info!("shutdown signal received, draining active tasks");
            let _ = shutdown_tx.send(true);
            let _ = api_shutdown_tx.send(());

            let (force_now_tx, force_now_rx) = tokio::sync::oneshot::channel::<()>();
            let force_watcher = tokio::spawn(async move {
                #[cfg(unix)]
                recv_unix_shutdown_signal(&mut sigterm, &mut sigint).await;
                #[cfg(not(unix))]
                let _ = tokio::signal::ctrl_c().await;

                tracing::warn!("second shutdown signal received, forcing immediate handoff");
                let _ = force_now_tx.send(());
            });

            engine.graceful_shutdown(force_now_rx).await;
            force_watcher.abort();
            let _ = scheduler_handle.await;

            let serve_res =
                tokio::time::timeout(std::time::Duration::from_millis(500), serve_handle).await;
            if let Ok(Ok(Err(e))) = serve_res {
                let _ = std::fs::remove_file(&cfg.pid_file_path);
                return Err(e.into());
            }

            let _ = std::fs::remove_file(&cfg.pid_file_path);
        }
        DaemonAction::Start => {
            let client = make_client(cfg)?;
            if client.health().await {
                print_out(
                    &serde_json::json!({"status": "already_running"}),
                    json_out,
                    || {
                        println!("steadloopd is already running on {}", cfg.api_bind);
                    },
                );
                return Ok(());
            }
            let exe = std::env::current_exe()?;
            let log_file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(cfg.home_dir.join("steadloopd.log"))?;
            let err_file = log_file.try_clone()?;
            std::process::Command::new(exe)
                .args(["daemon", "run"])
                .stdin(std::process::Stdio::null())
                .stdout(log_file)
                .stderr(err_file)
                .spawn()?;
            // The daemon may first spend up to 5 seconds asking the user's shell for its PATH.
            for _ in 0..100 {
                if client.health().await {
                    print_out(&serde_json::json!({"status": "started"}), json_out, || {
                        println!("steadloopd started on {}", cfg.api_bind);
                    });
                    return Ok(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            anyhow::bail!("steadloopd failed to start within timeout");
        }
        DaemonAction::Stop { now } => {
            if cfg.pid_file_path.exists() {
                let pid_str = std::fs::read_to_string(&cfg.pid_file_path)?;
                let pid = pid_str.trim();
                if !pid.is_empty() {
                    let _ = std::process::Command::new("kill")
                        .args(["-TERM", pid])
                        .status();
                    if now {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        let _ = std::process::Command::new("kill")
                            .args(["-TERM", pid])
                            .status();
                    }
                    let timeout = std::time::Duration::from_secs(
                        cfg.shutdown_drain_secs + cfg.cancel_grace_secs + 5,
                    );
                    let deadline = tokio::time::Instant::now() + timeout;
                    while tokio::time::Instant::now() < deadline {
                        if !cfg.pid_file_path.exists() || !is_pid_alive(pid) {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
                if !is_pid_alive(pid) {
                    let _ = std::fs::remove_file(&cfg.pid_file_path);
                }
            }
            print_out(&serde_json::json!({"status": "stopped"}), json_out, || {
                println!("steadloopd stopped");
            });
        }
        DaemonAction::Status => {
            let client = make_client(cfg)?;
            let healthy = client.health().await;
            let style = CliStyle::detect();
            print_out(&serde_json::json!({"healthy": healthy}), json_out, || {
                let state = if healthy {
                    style.teal("ONLINE")
                } else {
                    style.amber("OFFLINE")
                };
                println!("{} {}", style.muted("steadloopd:"), state);
            });
        }
        DaemonAction::Install { dry_run } => {
            let bin = std::env::current_exe()?.to_string_lossy().to_string();
            let home_env = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            let home = PathBuf::from(&home_env);

            if cfg!(target_os = "macos") {
                let plist_path = home.join("Library/LaunchAgents/dev.steadloop.daemon.plist");
                let content = render_launchd_plist(&bin, &cfg.home_dir);
                if !dry_run {
                    if let Some(p) = plist_path.parent() {
                        std::fs::create_dir_all(p)?;
                    }
                    std::fs::write(&plist_path, &content)?;
                    let _ = std::process::Command::new("launchctl")
                        .args(["load", "-w"])
                        .arg(&plist_path)
                        .status();
                }
                print_out(
                    &serde_json::json!({"service_path": plist_path, "dry_run": dry_run, "content": content}),
                    json_out,
                    || println!("launchd plist ({}):\n{}", plist_path.display(), content),
                );
            } else {
                let unit_path = home.join(".config/systemd/user/steadloopd.service");
                let content = render_systemd_unit(&bin, &cfg.home_dir);
                if !dry_run {
                    if let Some(p) = unit_path.parent() {
                        std::fs::create_dir_all(p)?;
                    }
                    std::fs::write(&unit_path, &content)?;
                    let _ = std::process::Command::new("systemctl")
                        .args(["--user", "daemon-reload"])
                        .status();
                    let _ = std::process::Command::new("systemctl")
                        .args(["--user", "enable", "--now", "steadloopd.service"])
                        .status();
                }
                print_out(
                    &serde_json::json!({"service_path": unit_path, "dry_run": dry_run, "content": content}),
                    json_out,
                    || println!("systemd unit ({}):\n{}", unit_path.display(), content),
                );
            }
        }
        DaemonAction::Uninstall { dry_run } => {
            let home_env = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            let home = PathBuf::from(&home_env);
            let service_path = if cfg!(target_os = "macos") {
                home.join("Library/LaunchAgents/dev.steadloop.daemon.plist")
            } else {
                home.join(".config/systemd/user/steadloopd.service")
            };

            if !dry_run && service_path.exists() {
                if cfg!(target_os = "macos") {
                    let _ = std::process::Command::new("launchctl")
                        .args(["unload", "-w"])
                        .arg(&service_path)
                        .status();
                } else {
                    let _ = std::process::Command::new("systemctl")
                        .args(["--user", "disable", "--now", "steadloopd.service"])
                        .status();
                }
                let _ = std::fs::remove_file(&service_path);
            }
            print_out(
                &serde_json::json!({"removed": service_path, "dry_run": dry_run}),
                json_out,
                || println!("Uninstalled daemon service at {}", service_path.display()),
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
async fn recv_unix_shutdown_signal(
    sigterm: &mut tokio::signal::unix::Signal,
    sigint: &mut tokio::signal::unix::Signal,
) {
    tokio::select! {
        _ = sigterm.recv() => {}
        _ = sigint.recv() => {}
    }
}

fn is_pid_alive(pid: &str) -> bool {
    if pid.is_empty() {
        return false;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

async fn handle_doctor(cfg: &SteadloopConfig, json_out: bool) -> Result<()> {
    let mut provider_reports = Vec::new();
    for p in all_providers(cfg) {
        provider_reports.push(p.health().await);
    }
    let host_reports: Vec<_> = all_integrations().into_iter().map(|h| h.detect()).collect();
    let client = make_client(cfg)?;
    let daemon_online = client.health().await;
    let update_info = if daemon_online {
        match client.check_update(false).await {
            Ok(info) => info,
            Err(_) => steadloop_api::updates::check_for_updates(cfg, false).await,
        }
    } else {
        steadloop_api::updates::check_for_updates(cfg, false).await
    };

    let report = serde_json::json!({
        "daemon_online": daemon_online,
        "api_bind": cfg.api_bind,
        "billing_mode": cfg.billing,
        "providers": provider_reports,
        "hosts": host_reports,
        "update": update_info,
    });
    let style = CliStyle::detect();
    print_out(&report, json_out, || {
        println!("{}", style.iris("Steadloop Doctor"));
        println!(
            "  {} {}",
            style.muted("Daemon:"),
            if daemon_online {
                style.teal("ONLINE")
            } else {
                style.amber("OFFLINE")
            }
        );
        match update_info.state {
            UpdateCheckState::UpdateAvailable => println!(
                "  Update: v{} available (current v{}) -> {}",
                update_info.latest_version.as_deref().unwrap_or("?"),
                update_info.current_version,
                update_info
                    .release_url
                    .as_deref()
                    .unwrap_or("https://github.com/ryeoman/steadloop/releases")
            ),
            UpdateCheckState::UpToDate => {
                println!("  Update: v{} (up to date)", update_info.current_version)
            }
            UpdateCheckState::Disabled => println!("  Update: disabled"),
            UpdateCheckState::Failed => println!(
                "  Update: check failed ({})",
                update_info.error.as_deref().unwrap_or("unknown error")
            ),
        }
        println!(
            "  Billing guard: {:?} (api_fallback={})",
            cfg.billing.mode, cfg.billing.allow_api_fallback
        );
        for p in &provider_reports {
            println!(
                "  Provider {}: {:?} (installed={})",
                p.provider, p.state, p.installed
            );
        }
        for h in &host_reports {
            println!(
                "  Host {}: detected={} configured={}",
                h.host.as_str(),
                h.detected,
                h.integration_configured
            );
        }
    });
    Ok(())
}

async fn handle_update(cfg: &SteadloopConfig, action: UpdateAction, json_out: bool) -> Result<()> {
    match action {
        UpdateAction::Check { force } => {
            let info = match make_client(cfg) {
                Ok(client) => match client.check_update(force).await {
                    Ok(i) => i,
                    Err(_) => steadloop_api::updates::check_for_updates(cfg, force).await,
                },
                Err(_) => steadloop_api::updates::check_for_updates(cfg, force).await,
            };
            print_out(&info, json_out, || match info.state {
                UpdateCheckState::UpToDate => {
                    println!("Steadloop v{} is up to date.", info.current_version);
                }
                UpdateCheckState::UpdateAvailable => {
                    println!(
                        "Update available: v{} -> v{}",
                        info.current_version,
                        info.latest_version.as_deref().unwrap_or("latest")
                    );
                    if let Some(ref url) = info.release_url {
                        println!("  Release:  {url}");
                    }
                    if let Some(ref cli_url) = info.cli_download_url {
                        println!("  CLI asset: {cli_url}");
                    }
                    if let Some(ref gui_url) = info.gui_download_url {
                        println!("  GUI asset: {gui_url}");
                    }
                    println!("  Upgrade:  {}", info.upgrade_hint);
                }
                UpdateCheckState::Disabled => {
                    println!("Update checks are disabled ({})", info.upgrade_hint);
                }
                UpdateCheckState::Failed => {
                    println!(
                        "Update check failed: {}",
                        info.error.as_deref().unwrap_or("unknown error")
                    );
                }
            });
        }
    }
    Ok(())
}

async fn handle_providers(
    cfg: &SteadloopConfig,
    action: ProviderAction,
    json_out: bool,
) -> Result<()> {
    let client = make_client(cfg)?;
    match action {
        ProviderAction::List | ProviderAction::Health => {
            let list = client.providers().await?;
            print_out(&list, json_out, || {
                for p in &list {
                    println!(
                        "{} | {:?} | installed={} | disabled={}",
                        p.provider, p.state, p.installed, p.manually_disabled
                    );
                }
            });
        }
        ProviderAction::Enable { id } => {
            let res = client.enable_provider(&id).await?;
            print_out(&res, json_out, || println!("Enabled {id}"));
        }
        ProviderAction::Disable { id } => {
            let res = client.disable_provider(&id).await?;
            print_out(&res, json_out, || println!("Disabled {id}"));
        }
        ProviderAction::ResetHealth { id } => {
            let res = client.reset_provider_health(&id).await?;
            print_out(&res, json_out, || {
                println!("Reset health for {} ({:?})", res.provider, res.state)
            });
        }
    }
    Ok(())
}

async fn handle_tasks(cfg: &SteadloopConfig, action: TaskAction, json_out: bool) -> Result<()> {
    let client = make_client(cfg)?;
    match action {
        TaskAction::Submit {
            title,
            prompt,
            repo,
            role,
            base_branch,
            wait,
        } => {
            let parsed_role =
                serde_json::from_value(serde_json::json!(role)).unwrap_or(AgentRole::Coder);
            let spec = TaskSpec {
                title,
                prompt,
                role: parsed_role,
                complexity: TaskComplexity::Medium,
                effort: EffortLevel::Medium,
                repo_path: std::fs::canonicalize(&repo).unwrap_or(repo),
                base_branch,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            };
            let mut task = client.submit_task(&spec).await?;
            if wait {
                task = client.wait_task(task.id.as_str()).await?;
            }
            print_out(&task, json_out, || {
                println!("Task {} | {} | state={}", task.id, task.title, task.state);
            });
        }
        TaskAction::List => {
            let tasks = client.list_tasks().await?;
            print_out(&tasks, json_out, || {
                for t in &tasks {
                    println!(
                        "{} | {} | {} | provider={:?}",
                        t.id, t.title, t.state, t.assigned_provider
                    );
                }
            });
        }
        TaskAction::Inspect { id } => {
            let detail = client.get_task(&id).await?;
            let execs = client.list_executions(Some(&id)).await.unwrap_or_default();
            print_out(&detail, json_out, || {
                println!("Task {} ({})", detail.task.id, detail.task.state);
                println!(
                    "  Provider: {:?} ({:?})",
                    detail.task.assigned_provider, detail.task.assigned_model
                );
                if let Some(ref wt) = detail.task.worktree_path {
                    println!("  Worktree: {}", wt.display());
                }
                if let Some(ref note) = detail.task.last_error {
                    println!("  Note: {note}");
                }
                if detail.progress.is_some() {
                    println!("  Checked by Steadloop:");
                    match (&detail.check, &detail.check_command) {
                        (Some(run), _) => {
                            let outcome = match run.outcome {
                                CheckOutcome::Passed => "passed",
                                CheckOutcome::Failed => "failed",
                                CheckOutcome::TimedOut => "timed out",
                                CheckOutcome::CouldNotRun => "could not run",
                            };
                            println!("    {outcome}: {} ({})", run.command, run.summary);
                        }
                        (None, Some(command)) => println!("    not run: {command}"),
                        (None, None) => println!("    nothing, no check command is set"),
                    }
                    println!("  Claimed by the agent:");
                    if detail
                        .progress
                        .iter()
                        .all(|p| p.last_test_results.is_empty() && p.criteria.is_empty())
                    {
                        println!("    no test runs or acceptance criteria");
                    }
                }
                for run in detail.progress.iter().flat_map(|p| &p.last_test_results) {
                    let outcome = match run.outcome {
                        TestOutcome::Passed => "passed",
                        TestOutcome::Failed => "failed",
                        TestOutcome::Unknown => "unknown",
                    };
                    println!("    Tests {outcome}: {} ({})", run.command, run.summary);
                }
                for (i, c) in detail.progress.iter().flat_map(|p| &p.criteria).enumerate() {
                    let state = match c.state {
                        CriterionState::Met => "reported met",
                        CriterionState::NotMet => "reported not met",
                        CriterionState::Unreported => "not reported",
                    };
                    let note = c.note.as_ref().map(|n| format!(" ({n})"));
                    println!(
                        "    Criterion {} {state}: {}{}",
                        i + 1,
                        c.criterion,
                        note.unwrap_or_default()
                    );
                }
                if let Some(ref live) = detail.live_session {
                    println!(
                        "  Live Session: attempt #{} | phase={} | activity={}",
                        live.attempt_number, live.phase, live.current_activity
                    );
                    if let Some(ref sid) = live.provider_session_id {
                        println!("  Provider Session ID: {sid}");
                        if let Some(cmd) = format_resume_cmd(cfg, &live.provider, sid) {
                            println!("  Resume Cmd (active lease — cancel first): {cmd}");
                        }
                    }
                } else if let Some(last_exec) = execs.last()
                    && let Some(ref sid) = last_exec.provider_session_id
                {
                    println!("  Last Provider Session ID: {sid}");
                    if let Some(cmd) = format_resume_cmd(cfg, &last_exec.provider, sid) {
                        println!("  Resume Cmd: {cmd}");
                    }
                }
            });
        }
        TaskAction::Watch { id, raw } => {
            let mut cursor: u64 = 0;
            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        break;
                    }
                    res = client.task_events(&id, cursor, 200, 2000) => {
                        let resp = res?;
                        for ev in &resp.events {
                            cursor = cursor.max(ev.seq);
                            if json_out {
                                println!("{}", serde_json::to_string(ev).unwrap_or_default());
                            } else if raw {
                                if let AgentEventKind::RawLine { stream, text } = &ev.kind {
                                    println!("[{:?}] {text}", stream);
                                } else {
                                    println!(
                                        "[#{} {} {}] {}",
                                        ev.attempt_number,
                                        ev.provider,
                                        ev.timestamp.format("%H:%M:%S"),
                                        format_event_human(&ev.kind)
                                    );
                                }
                            } else if !matches!(ev.kind, AgentEventKind::RawLine { .. }) {
                                println!(
                                    "[#{} {} {}] {}",
                                    ev.attempt_number,
                                    ev.provider,
                                    ev.timestamp.format("%H:%M:%S"),
                                    format_event_human(&ev.kind)
                                );
                            }
                        }
                        if !resp.running && resp.events.is_empty() {
                            break;
                        }
                    }
                }
            }
        }
        TaskAction::Resume { id } => {
            let task = client.resume_task(&id).await?;
            print_out(&task, json_out, || println!("Resumed {}", task.id));
        }
        TaskAction::Pause { id } => {
            let task = client.pause_task(&id).await?;
            print_out(&task, json_out, || println!("Paused {}", task.id));
        }
        TaskAction::Handoff { id, to, reason } => {
            let task = client
                .handoff_task(&id, to.as_deref(), reason.as_deref())
                .await?;
            print_out(&task, json_out, || println!("Handed off {}", task.id));
        }
        TaskAction::Cancel { id } => {
            let task = client.cancel_task(&id).await?;
            print_out(&task, json_out, || println!("Cancelled {}", task.id));
        }
        TaskAction::IntegrationCheck { id } => {
            let check = client.integration_check(&id).await?;
            print_out(&check, json_out, || {
                println!(
                    "{} -> {} (ahead {}, behind {}, can_merge={}, can_ff={}, conflicts={})",
                    check.task_branch,
                    check.base_branch,
                    check.ahead_count,
                    check.behind_count,
                    check.can_merge,
                    check.can_ff,
                    check.has_conflicts
                );
                for w in &check.warnings {
                    println!("  warning: {w}");
                }
            });
        }
        TaskAction::Integrate {
            id,
            strategy,
            approve,
            commit_message,
        } => {
            let parsed_strategy = parse_integration_strategy(&strategy)?;
            let res = client
                .integrate_task(&id, parsed_strategy, approve, commit_message.as_deref())
                .await?;
            print_out(&res, json_out, || {
                println!("{}", res.message);
                if let Some(ref patch) = res.patch {
                    println!("{patch}");
                }
            });
        }
        TaskAction::Cleanup { id, delete_branch } => {
            let res = client.cleanup_task_worktree(&id, delete_branch).await?;
            print_out(&res, json_out, || {
                println!(
                    "removed_worktree={}, deleted_branch={}, branch={}",
                    res.removed_worktree,
                    res.deleted_branch,
                    res.branch_name.as_deref().unwrap_or("-")
                );
            });
        }
    }
    Ok(())
}

fn parse_integration_strategy(s: &str) -> Result<IntegrationStrategy> {
    match s.trim().to_ascii_lowercase().as_str() {
        "merge-ff-only" | "merge_ff_only" => Ok(IntegrationStrategy::MergeFfOnly),
        "merge-no-ff" | "merge_no_ff" => Ok(IntegrationStrategy::MergeNoFf),
        "export-patch" | "export_patch" => Ok(IntegrationStrategy::ExportPatch),
        other => anyhow::bail!(
            "unknown integration strategy '{other}' (expected merge-ff-only, merge-no-ff, or export-patch)"
        ),
    }
}

async fn handle_project(
    cfg: &SteadloopConfig,
    action: ProjectAction,
    json_out: bool,
) -> Result<()> {
    let client = make_client(cfg)?;
    match action {
        ProjectAction::Add {
            name,
            path,
            default_branch,
            checks,
        } => {
            let mut proj = client
                .add_project(&AddProjectRequest {
                    name,
                    repo_path: std::fs::canonicalize(&path).unwrap_or(path),
                    default_branch,
                })
                .await?;
            if let Some(req) = checks.into_request() {
                proj = client.set_project_checks(proj.id.as_str(), &req).await?;
            }
            print_out(&proj, json_out, || {
                println!("Added project {} ({})", proj.name, proj.id);
                print_project_checks(&proj);
            });
        }
        ProjectAction::List => {
            let list = client.list_projects().await?;
            print_out(&list, json_out, || {
                for p in &list {
                    println!("{} | {} | {}", p.id, p.name, p.repo_path.display());
                    print_project_checks(p);
                }
            });
        }
        ProjectAction::Set { id_or_name, checks } => {
            let Some(req) = checks.into_request() else {
                anyhow::bail!("nothing to change: pass --setup, --check or --copy");
            };
            let projects = client.list_projects().await?;
            let id = projects
                .iter()
                .find(|p| p.id.as_str() == id_or_name)
                .or_else(|| projects.iter().find(|p| p.name == id_or_name))
                .map(|p| p.id.as_str())
                .ok_or_else(|| anyhow::anyhow!("project {id_or_name} not found"))?;
            let proj = client.set_project_checks(id, &req).await?;
            print_out(&proj, json_out, || {
                println!("Updated project {} ({})", proj.name, proj.id);
                print_project_checks(&proj);
            });
        }
        ProjectAction::Remove { id_or_name } => {
            let res = client.remove_project(&id_or_name).await?;
            print_out(&res, json_out, || println!("Removed: {}", res["removed"]));
        }
    }
    Ok(())
}

fn print_project_checks(project: &ProjectRecord) {
    println!(
        "  Setup: {}",
        project.setup_command.as_deref().unwrap_or("not set")
    );
    println!(
        "  Check: {}",
        project.check_command.as_deref().unwrap_or("not set")
    );
    if !project.copy_files.is_empty() {
        println!("  Copied files: {}", project.copy_files.join(", "));
    }
}

fn select_hosts(host: HostArg) -> Vec<Box<dyn HostIntegration>> {
    match host {
        HostArg::ClaudeCode => vec![Box::new(ClaudeCodeIntegration)],
        HostArg::Antigravity => vec![Box::new(AntigravityIntegration)],
        HostArg::Codex => vec![Box::new(CodexIntegration)],
        HostArg::GenericMcp => vec![Box::new(GenericMcpIntegration)],
        HostArg::All => all_integrations(),
    }
}

fn handle_integration(action: IntegrationAction, json_out: bool) -> Result<()> {
    let bin = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "steadloop".to_string());

    match action {
        IntegrationAction::Detect | IntegrationAction::Status | IntegrationAction::Validate => {
            let statuses: Vec<_> = all_integrations().into_iter().map(|h| h.detect()).collect();
            print_out(&statuses, json_out, || {
                for s in &statuses {
                    println!(
                        "{} | detected={} | configured={}",
                        s.host.as_str(),
                        s.detected,
                        s.integration_configured
                    );
                }
            });
        }
        IntegrationAction::Install {
            host,
            scope,
            dry_run,
        } => {
            let mut receipts = Vec::new();
            for h in select_hosts(host) {
                if matches!(host, HostArg::All) && !h.detect().detected {
                    continue;
                }
                receipts.push(h.install(&bin, scope.into(), dry_run)?);
            }
            print_out(&receipts, json_out, || {
                for r in &receipts {
                    println!("{}: {}", r.host.as_str(), r.command_executed);
                }
            });
        }
        IntegrationAction::Uninstall {
            host,
            scope,
            dry_run,
        } => {
            let mut receipts = Vec::new();
            for h in select_hosts(host) {
                if matches!(host, HostArg::All) && !h.detect().detected {
                    continue;
                }
                receipts.push(h.uninstall(scope.into(), dry_run)?);
            }
            print_out(&receipts, json_out, || {
                for r in &receipts {
                    println!("{}: {}", r.host.as_str(), r.command_executed);
                }
            });
        }
    }
    Ok(())
}

fn print_out<T: serde::Serialize>(val: &T, json_out: bool, text_fn: impl FnOnce()) {
    if json_out {
        println!("{}", serde_json::to_string_pretty(val).unwrap());
    } else {
        text_fn();
    }
}

fn render_launchd_plist(bin_path: &str, steadloop_home: &std::path::Path) -> String {
    let log_path = steadloop_home.join("steadloopd.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>dev.steadloop.daemon</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin_path}</string>
    <string>daemon</string>
    <string>run</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardInPath</key>
  <string>/dev/null</string>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        log_path.display(),
        log_path.display()
    )
}

fn render_systemd_unit(bin_path: &str, _steadloop_home: &std::path::Path) -> String {
    format!(
        "[Unit]\n\
         Description=Steadloop Agent Continuity Daemon\n\
         After=network.target\n\n\
         [Service]\n\
         ExecStart={bin_path} daemon run\n\
         StandardInput=null\n\
         Restart=on-failure\n\
         RestartSec=3\n\n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

fn format_resume_cmd(
    cfg: &SteadloopConfig,
    provider: &ProviderId,
    session_id: &str,
) -> Option<String> {
    match provider {
        ProviderId::ClaudeCode => Some(format!("claude --resume {session_id}")),
        ProviderId::Antigravity => Some(format!("agy --resume {session_id}")),
        ProviderId::Codex => Some(format!("codex exec resume {session_id}")),
        ProviderId::Custom(_) => AgentFiles::load(&cfg.home_dir)
            .get(provider)?
            .resume_command(session_id),
    }
}

fn format_event_human(kind: &AgentEventKind) -> String {
    match kind {
        AgentEventKind::SessionStarted {
            model,
            provider_session_id,
            ..
        } => match provider_session_id {
            Some(sid) => format!("Session started (model: {model}, session: {sid})"),
            None => format!("Session started (model: {model})"),
        },
        AgentEventKind::PhaseChanged { phase, summary } => {
            format!("Phase [{phase}]: {summary}")
        }
        AgentEventKind::AssistantDelta { text, is_thinking } => {
            if *is_thinking {
                format!("[thinking] {}", text.trim())
            } else {
                text.trim_end().to_string()
            }
        }
        AgentEventKind::AssistantMessage { text } => text.trim_end().to_string(),
        AgentEventKind::UserMessage { text } => format!("[user] {}", text.trim_end()),
        AgentEventKind::ToolCallStarted {
            tool_name,
            input_summary,
            ..
        } => {
            if input_summary.is_empty() {
                format!("-> Tool {tool_name}")
            } else {
                format!("-> Tool {tool_name}: {input_summary}")
            }
        }
        AgentEventKind::ToolCallFinished {
            tool_name,
            ok,
            output_summary,
            ..
        } => {
            let status = if *ok { "ok" } else { "err" };
            if output_summary.is_empty() {
                format!("<- Tool {tool_name} ({status})")
            } else {
                format!("<- Tool {tool_name} ({status}): {output_summary}")
            }
        }
        AgentEventKind::UsageUpdated {
            input_tokens,
            output_tokens,
            cost_usd,
        } => format!(
            "Usage: in={:?} out={:?} cost={:?}",
            input_tokens, output_tokens, cost_usd
        ),
        AgentEventKind::HandoffTriggered {
            from_provider,
            reason,
            ..
        } => format!("=== HANDOFF from {from_provider}: {reason} ==="),
        AgentEventKind::SessionFinished {
            status,
            duration_ms,
            error,
        } => match error {
            Some(e) => format!("Session {:?} ({}ms): {e}", status, duration_ms),
            None => format!("Session {:?} ({}ms)", status, duration_ms),
        },
        AgentEventKind::CheckStarted { command, .. } => format!("Steadloop runs: {command}"),
        AgentEventKind::CheckFinished { run } => {
            format!("Steadloop ran: {} ({})", run.command, run.summary)
        }
        AgentEventKind::RawLine { stream, text } => format!("[{:?}] {text}", stream),
    }
}

/// Luminous Continuity ANSI styling helper for human-readable CLI output.
#[derive(Clone, Copy)]
struct CliStyle {
    enabled: bool,
}

impl CliStyle {
    fn detect() -> Self {
        Self {
            enabled: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.enabled {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn iris(self, text: &str) -> String {
        self.paint("1;38;2;129;140;248", text)
    }

    fn teal(self, text: &str) -> String {
        self.paint("1;38;2;45;212;191", text)
    }

    fn amber(self, text: &str) -> String {
        self.paint("38;2;245;158;11", text)
    }

    fn muted(self, text: &str) -> String {
        self.paint("38;2;148;163;184", text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_style_respects_enabled_flag() {
        let plain = CliStyle { enabled: false };
        assert_eq!(plain.iris("Steadloop"), "Steadloop");
        assert_eq!(plain.teal("ONLINE"), "ONLINE");
        assert_eq!(plain.amber("OFFLINE"), "OFFLINE");
        assert_eq!(plain.muted("meta"), "meta");

        let colored = CliStyle { enabled: true };
        assert_eq!(
            colored.iris("Steadloop"),
            "\x1b[1;38;2;129;140;248mSteadloop\x1b[0m"
        );
        assert_eq!(
            colored.teal("ONLINE"),
            "\x1b[1;38;2;45;212;191mONLINE\x1b[0m"
        );
        assert_eq!(
            colored.amber("OFFLINE"),
            "\x1b[38;2;245;158;11mOFFLINE\x1b[0m"
        );
        assert_eq!(colored.muted("meta"), "\x1b[38;2;148;163;184mmeta\x1b[0m");
    }

    #[test]
    fn renders_valid_service_definitions() {
        let plist = render_launchd_plist(
            "/usr/local/bin/steadloop",
            std::path::Path::new("/tmp/.steadloop"),
        );
        assert!(plist.contains("dev.steadloop.daemon"));
        assert!(plist.contains("/usr/local/bin/steadloop"));
        assert!(plist.contains("<key>StandardInPath</key>"));
        assert!(plist.contains("<string>/dev/null</string>"));

        let unit = render_systemd_unit(
            "/usr/local/bin/steadloop",
            std::path::Path::new("/tmp/.steadloop"),
        );
        assert!(unit.contains("ExecStart=/usr/local/bin/steadloop daemon run"));
        assert!(unit.contains("StandardInput=null"));
        assert!(unit.contains("WantedBy=default.target"));
    }
}
