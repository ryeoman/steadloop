use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, Tabs, Wrap},
};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use steadloop_api::{ApiClient, DaemonStatus, TaskDetailResponse};
use steadloop_core::{
    AgentRole, EffortLevel, ExecutionRecord, ProviderHealthRecord, RoutingPolicy, TaskComplexity,
    TaskRecord, TaskSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Tasks,
    Providers,
    Logs,
}

impl Tab {
    pub fn all() -> [Tab; 4] {
        [Tab::Dashboard, Tab::Tasks, Tab::Providers, Tab::Logs]
    }

    pub fn title(&self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Tasks => "Tasks",
            Tab::Providers => "Providers",
            Tab::Logs => "Executions",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Tab::Dashboard => Tab::Tasks,
            Tab::Tasks => Tab::Providers,
            Tab::Providers => Tab::Logs,
            Tab::Logs => Tab::Dashboard,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Tab::Dashboard => Tab::Logs,
            Tab::Tasks => Tab::Dashboard,
            Tab::Providers => Tab::Tasks,
            Tab::Logs => Tab::Providers,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewTaskForm {
    pub title: String,
    pub prompt: String,
    pub repo_path: String,
    pub active_field: usize,
}

impl NewTaskForm {
    pub fn new(default_repo: &str) -> Self {
        Self {
            title: String::new(),
            prompt: String::new(),
            repo_path: default_repo.to_string(),
            active_field: 0,
        }
    }

    pub fn active_mut(&mut self) -> &mut String {
        match self.active_field {
            0 => &mut self.title,
            1 => &mut self.prompt,
            _ => &mut self.repo_path,
        }
    }
}

#[derive(Default)]
pub struct TuiState {
    pub tab: Option<Tab>,
    pub daemon_online: bool,
    pub status: Option<DaemonStatus>,
    pub providers: Vec<ProviderHealthRecord>,
    pub tasks: Vec<TaskRecord>,
    pub executions: Vec<ExecutionRecord>,
    pub selected_task_idx: usize,
    pub selected_provider_idx: usize,
    pub detail_modal: Option<TaskDetailResponse>,
    pub new_task_modal: Option<NewTaskForm>,
    pub status_banner: Option<String>,
    pub last_error: Option<String>,
}

impl TuiState {
    pub fn current_tab(&self) -> Tab {
        self.tab.unwrap_or(Tab::Dashboard)
    }

    pub fn clamp_selection(&mut self) {
        if self.tasks.is_empty() {
            self.selected_task_idx = 0;
        } else if self.selected_task_idx >= self.tasks.len() {
            self.selected_task_idx = self.tasks.len() - 1;
        }
        if self.providers.is_empty() {
            self.selected_provider_idx = 0;
        } else if self.selected_provider_idx >= self.providers.len() {
            self.selected_provider_idx = self.providers.len() - 1;
        }
    }

    pub async fn refresh(&mut self, client: &ApiClient) {
        if !client.health().await {
            self.daemon_online = false;
            self.last_error = Some("Daemon offline. Run `steadloop daemon start`.".to_string());
            return;
        }
        self.daemon_online = true;
        self.last_error = None;
        if let Ok(s) = client.status().await {
            self.status = Some(s);
        }
        if let Ok(p) = client.providers().await {
            self.providers = p;
        }
        if let Ok(t) = client.list_tasks().await {
            self.tasks = t;
        }
        if let Ok(e) = client.list_executions(None).await {
            self.executions = e;
        }
        self.clamp_selection();
    }
}

pub fn render(f: &mut Frame<'_>, state: &TuiState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(f.area());

    let titles: Vec<Line<'_>> = Tab::all()
        .iter()
        .map(|t| Line::from(Span::raw(t.title())))
        .collect();
    let idx = Tab::all()
        .iter()
        .position(|t| *t == state.current_tab())
        .unwrap_or(0);
    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Steadloop — Agents change. Work continues. "),
        )
        .select(idx)
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    f.render_widget(tabs, chunks[0]);

    match state.current_tab() {
        Tab::Dashboard => render_dashboard(f, chunks[1], state),
        Tab::Tasks => render_tasks(f, chunks[1], state),
        Tab::Providers => render_providers(f, chunks[1], state),
        Tab::Logs => render_executions(f, chunks[1], state),
    }

    let hint = match state.current_tab() {
        Tab::Tasks => {
            " [Tab] Switch  [j/k] Select  [Enter] Diff/Detail  [n] New  [u] Resume  [x] Cancel  [R] Refresh  [Q] Quit"
        }
        Tab::Providers => " [Tab] Switch  [j/k] Select  [d] Enable/Disable  [R] Refresh  [Q] Quit",
        _ => " [Tab/Shift-Tab] Switch  [R] Refresh  [Q] Quit",
    };

    let footer_text = if let Some(ref err) = state.last_error {
        format!("{hint}  |  {err}")
    } else if let Some(ref msg) = state.status_banner {
        format!("{hint}  |  {msg}")
    } else {
        hint.to_string()
    };
    let footer = Paragraph::new(footer_text).style(Style::default().fg(Color::Gray));
    f.render_widget(footer, chunks[2]);

    if let Some(ref detail) = state.detail_modal {
        render_detail_modal(f, detail);
    } else if let Some(ref form) = state.new_task_modal {
        render_new_task_modal(f, form);
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

fn render_detail_modal(f: &mut Frame<'_>, detail: &TaskDetailResponse) {
    let area = centered_rect(82, 75, f.area());
    f.render_widget(Clear, area);

    let wt = detail
        .task
        .worktree_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "-".into());
    let branch = detail.task.branch_name.as_deref().unwrap_or("-");
    let diff_stat = detail
        .worktree_snapshot
        .as_ref()
        .map(|s| s.diff_stat.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("No uncommitted diff");
    let changed = detail
        .worktree_snapshot
        .as_ref()
        .map(|s| {
            s.changed_files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "none".into());
    let cp_summary = detail
        .latest_checkpoint
        .as_ref()
        .map(|c| c.completed_summary.as_str())
        .unwrap_or("none");

    let text = format!(
        "ID: {}\nTitle: {}\nState: {}  |  Provider: {:?} ({:?})\nBranch: {}\nWorktree: {}\nChanged Files: {}\n\nDiff Stat:\n{}\n\nLatest Checkpoint:\n{}\n\n[Esc] Close",
        detail.task.id,
        detail.task.title,
        detail.task.state,
        detail.task.assigned_provider,
        detail.task.assigned_model,
        branch,
        wt,
        changed,
        diff_stat,
        cp_summary,
    );

    let p = Paragraph::new(text).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Task Detail & Diff "),
    );
    f.render_widget(p, area);
}

fn render_new_task_modal(f: &mut Frame<'_>, form: &NewTaskForm) {
    let area = centered_rect(70, 50, f.area());
    f.render_widget(Clear, area);

    let marker = |idx: usize| if form.active_field == idx { ">" } else { " " };
    let text = format!(
        "{} Title:  {}\n{} Prompt: {}\n{} Repo:   {}\n\n[Tab] Next Field   [Enter] Submit   [Esc] Cancel",
        marker(0),
        form.title,
        marker(1),
        form.prompt,
        marker(2),
        form.repo_path,
    );

    let p = Paragraph::new(text).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Green))
            .title(" Submit New Task "),
    );
    f.render_widget(p, area);
}

fn render_dashboard(f: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let summary = if let Some(ref s) = state.status {
        format!(
            "Daemon: ONLINE (pid {})\nTotal Tasks: {}\nActive Tasks: {}\nBlocked Tasks: {}\nProviders Tracked: {}",
            s.pid,
            s.total_tasks,
            s.active_tasks,
            s.blocked_tasks,
            s.providers.len()
        )
    } else if state.daemon_online {
        "Daemon: ONLINE (loading...)".to_string()
    } else {
        "Daemon: OFFLINE\nStart with `steadloop daemon start` or `steadloop daemon run`."
            .to_string()
    };

    let block = Paragraph::new(summary).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" System Overview "),
    );
    f.render_widget(block, area);
}

fn render_tasks(f: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let rows: Vec<Row<'_>> = state
        .tasks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let style = if i == state.selected_task_idx {
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Row::new(vec![
                Cell::from(t.id.as_str().chars().take(8).collect::<String>()),
                Cell::from(t.title.clone()),
                Cell::from(t.state.to_string()),
                Cell::from(
                    t.assigned_provider
                        .as_ref()
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "-".into()),
                ),
                Cell::from(format!("{} / {}", t.attempt_count, t.handoff_count)),
            ])
            .style(style)
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Min(20),
            Constraint::Length(16),
            Constraint::Length(14),
            Constraint::Length(12),
        ],
    )
    .header(
        Row::new(vec!["ID", "Title", "State", "Provider", "Att/Handoff"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(Block::default().borders(Borders::ALL).title(" Tasks "));
    f.render_widget(table, area);
}

fn render_providers(f: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let rows: Vec<Row<'_>> = state
        .providers
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let style = if i == state.selected_provider_idx {
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Row::new(vec![
                Cell::from(p.provider.to_string()),
                Cell::from(p.state.to_string()),
                Cell::from(if p.installed { "yes" } else { "no" }),
                Cell::from(if p.manually_disabled {
                    "disabled"
                } else {
                    "active"
                }),
                Cell::from(p.last_error.clone().unwrap_or_else(|| "-".into())),
            ])
            .style(style)
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(14),
            Constraint::Length(15),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Min(20),
        ],
    )
    .header(
        Row::new(vec![
            "Provider",
            "State",
            "Installed",
            "Enabled",
            "Last Error",
        ])
        .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(Block::default().borders(Borders::ALL).title(" Providers "));
    f.render_widget(table, area);
}

fn render_executions(f: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let rows: Vec<Row<'_>> = state
        .executions
        .iter()
        .map(|e| {
            Row::new(vec![
                Cell::from(e.task_id.as_str().chars().take(8).collect::<String>()),
                Cell::from(e.provider.to_string()),
                Cell::from(e.model.clone()),
                Cell::from(format!("{:?}", e.status)),
                Cell::from(format!("{}ms", e.duration_ms)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Length(14),
            Constraint::Length(16),
            Constraint::Length(12),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(vec!["Task", "Provider", "Model", "Status", "Duration"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Execution History "),
    );
    f.render_widget(table, area);
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
}

pub async fn run_tui(client: ApiClient, refresh_ms: u64) -> io::Result<()> {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = run_loop(&mut terminal, client, refresh_ms).await;

    restore_terminal();
    terminal.show_cursor()?;
    res
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    client: ApiClient,
    refresh_ms: u64,
) -> io::Result<()> {
    let mut state = TuiState {
        tab: Some(Tab::Dashboard),
        ..Default::default()
    };
    state.refresh(&client).await;
    let mut last_tick = Instant::now();
    let refresh_interval = Duration::from_millis(refresh_ms);

    loop {
        terminal.draw(|f| render(f, &state))?;

        if event::poll(Duration::from_millis(100))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            if state.detail_modal.is_some() {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                    state.detail_modal = None;
                }
                continue;
            }

            if let Some(ref mut form) = state.new_task_modal {
                match key.code {
                    KeyCode::Esc => state.new_task_modal = None,
                    KeyCode::Tab => form.active_field = (form.active_field + 1) % 3,
                    KeyCode::Backspace => {
                        form.active_mut().pop();
                    }
                    KeyCode::Char(c) => form.active_mut().push(c),
                    KeyCode::Enter => {
                        let built = state.new_task_modal.take().unwrap();
                        if !built.title.trim().is_empty() {
                            let spec = TaskSpec {
                                title: built.title,
                                prompt: built.prompt,
                                role: AgentRole::Coder,
                                complexity: TaskComplexity::Medium,
                                effort: EffortLevel::Medium,
                                repo_path: PathBuf::from(built.repo_path),
                                base_branch: None,
                                routing_policy: RoutingPolicy::Balanced,
                                idempotency_key: None,
                                acceptance_criteria: vec![],
                            };
                            match client.submit_task(&spec).await {
                                Ok(t) => {
                                    state.status_banner = Some(format!("Submitted task {}", t.id));
                                    state.refresh(&client).await;
                                }
                                Err(e) => state.last_error = Some(e.to_string()),
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }

            match key.code {
                KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
                KeyCode::Tab => state.tab = Some(state.current_tab().next()),
                KeyCode::BackTab => state.tab = Some(state.current_tab().prev()),
                KeyCode::Char('r') | KeyCode::Char('R') => state.refresh(&client).await,
                KeyCode::Down | KeyCode::Char('j') => match state.current_tab() {
                    Tab::Tasks if !state.tasks.is_empty() => {
                        state.selected_task_idx =
                            (state.selected_task_idx + 1).min(state.tasks.len() - 1);
                    }
                    Tab::Providers if !state.providers.is_empty() => {
                        state.selected_provider_idx =
                            (state.selected_provider_idx + 1).min(state.providers.len() - 1);
                    }
                    _ => {}
                },
                KeyCode::Up | KeyCode::Char('k') => match state.current_tab() {
                    Tab::Tasks => {
                        state.selected_task_idx = state.selected_task_idx.saturating_sub(1);
                    }
                    Tab::Providers => {
                        state.selected_provider_idx = state.selected_provider_idx.saturating_sub(1);
                    }
                    _ => {}
                },
                KeyCode::Enter if state.current_tab() == Tab::Tasks => {
                    if let Some(t) = state.tasks.get(state.selected_task_idx) {
                        match client.get_task(t.id.as_str()).await {
                            Ok(detail) => state.detail_modal = Some(detail),
                            Err(e) => state.last_error = Some(e.to_string()),
                        }
                    }
                }
                KeyCode::Char('n') if state.current_tab() == Tab::Tasks => {
                    let cwd = std::env::current_dir()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|_| ".".into());
                    state.new_task_modal = Some(NewTaskForm::new(&cwd));
                }
                KeyCode::Char('x') if state.current_tab() == Tab::Tasks => {
                    if let Some(t) = state.tasks.get(state.selected_task_idx) {
                        let id = t.id.as_str().to_string();
                        match client.cancel_task(&id).await {
                            Ok(_) => {
                                state.status_banner = Some(format!("Cancelled {id}"));
                                state.refresh(&client).await;
                            }
                            Err(e) => state.last_error = Some(e.to_string()),
                        }
                    }
                }
                KeyCode::Char('u') if state.current_tab() == Tab::Tasks => {
                    if let Some(t) = state.tasks.get(state.selected_task_idx) {
                        let id = t.id.as_str().to_string();
                        match client.resume_task(&id).await {
                            Ok(_) => {
                                state.status_banner = Some(format!("Resumed {id}"));
                                state.refresh(&client).await;
                            }
                            Err(e) => state.last_error = Some(e.to_string()),
                        }
                    }
                }
                KeyCode::Char('d') if state.current_tab() == Tab::Providers => {
                    if let Some(p) = state.providers.get(state.selected_provider_idx) {
                        let pid = p.provider.as_str().to_string();
                        let res = if p.manually_disabled {
                            client.enable_provider(&pid).await
                        } else {
                            client.disable_provider(&pid).await
                        };
                        match res {
                            Ok(_) => state.refresh(&client).await,
                            Err(e) => state.last_error = Some(e.to_string()),
                        }
                    }
                }
                _ => {}
            }
        }

        if last_tick.elapsed() >= refresh_interval {
            state.refresh(&client).await;
            last_tick = Instant::now();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ratatui::backend::TestBackend;
    use steadloop_core::{ProviderId, ProviderState, TaskId, TaskState};

    fn sample_task() -> TaskRecord {
        let now = Utc::now();
        TaskRecord {
            id: TaskId::new(),
            title: "Add JWT auth".into(),
            prompt: "Implement JWT".into(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Medium,
            effort: EffortLevel::Medium,
            repo_path: PathBuf::from("/tmp/repo"),
            base_branch: Some("main".into()),
            worktree_path: Some(PathBuf::from("/tmp/repo/.steadloop/worktrees/t1")),
            branch_name: Some("steadloop/t1".into()),
            routing_policy: RoutingPolicy::Balanced,
            state: TaskState::ReviewRequired,
            assigned_provider: Some(ProviderId::Antigravity),
            assigned_model: Some("Gemini Helium".into()),
            attempt_count: 2,
            handoff_count: 1,
            lease_owner: None,
            lease_pid: None,
            lease_expires_at: None,
            idempotency_key: None,
            acceptance_criteria: vec![],
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn renders_all_tabs_and_modals_with_test_backend() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let task = sample_task();
        let mut state = TuiState {
            daemon_online: true,
            tasks: vec![task.clone()],
            providers: vec![ProviderHealthRecord::unknown(ProviderId::ClaudeCode)],
            ..Default::default()
        };
        state.providers[0].state = ProviderState::Available;

        for tab in Tab::all() {
            state.tab = Some(tab);
            terminal.draw(|f| render(f, &state)).unwrap();
        }

        state.tab = Some(Tab::Tasks);
        state.detail_modal = Some(TaskDetailResponse {
            task,
            latest_checkpoint: None,
            worktree_snapshot: None,
        });
        terminal.draw(|f| render(f, &state)).unwrap();

        state.detail_modal = None;
        state.new_task_modal = Some(NewTaskForm::new("/tmp/repo"));
        terminal.draw(|f| render(f, &state)).unwrap();
    }
}
