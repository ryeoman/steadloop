use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table, Tabs},
    Frame, Terminal,
};
use steadloop_api::{ApiClient, DaemonStatus};
use steadloop_core::{ExecutionRecord, ProviderHealthRecord, TaskRecord};
use std::io;
use std::time::{Duration, Instant};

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

#[derive(Default)]
pub struct TuiState {
    pub tab: Option<Tab>,
    pub daemon_online: bool,
    pub status: Option<DaemonStatus>,
    pub providers: Vec<ProviderHealthRecord>,
    pub tasks: Vec<TaskRecord>,
    pub executions: Vec<ExecutionRecord>,
    pub last_error: Option<String>,
}

impl TuiState {
    pub fn current_tab(&self) -> Tab {
        self.tab.unwrap_or(Tab::Dashboard)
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

    let footer_text = if let Some(ref err) = state.last_error {
        format!(" [Tab/Shift-Tab] Switch  [R] Refresh  [Q] Quit  |  {err}")
    } else {
        " [Tab/Shift-Tab] Switch  [R] Refresh  [Q] Quit".to_string()
    };
    let footer = Paragraph::new(footer_text).style(Style::default().fg(Color::Gray));
    f.render_widget(footer, chunks[2]);
}

fn render_dashboard(f: &mut Frame<'_>, area: ratatui::layout::Rect, state: &TuiState) {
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

fn render_tasks(f: &mut Frame<'_>, area: ratatui::layout::Rect, state: &TuiState) {
    let rows: Vec<Row<'_>> = state
        .tasks
        .iter()
        .map(|t| {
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

fn render_providers(f: &mut Frame<'_>, area: ratatui::layout::Rect, state: &TuiState) {
    let rows: Vec<Row<'_>> = state
        .providers
        .iter()
        .map(|p| {
            Row::new(vec![
                Cell::from(p.provider.to_string()),
                Cell::from(p.state.to_string()),
                Cell::from(if p.installed { "yes" } else { "no" }),
                Cell::from(if p.manually_disabled { "disabled" } else { "active" }),
                Cell::from(p.last_error.clone().unwrap_or_else(|| "-".into())),
            ])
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
        Row::new(vec!["Provider", "State", "Installed", "Enabled", "Last Error"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(Block::default().borders(Borders::ALL).title(" Providers "));
    f.render_widget(table, area);
}

fn render_executions(f: &mut Frame<'_>, area: ratatui::layout::Rect, state: &TuiState) {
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

pub async fn run_tui(client: ApiClient, refresh_ms: u64) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = run_loop(&mut terminal, client, refresh_ms).await;

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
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

        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    match key.code {
                        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
                        KeyCode::Tab => state.tab = Some(state.current_tab().next()),
                        KeyCode::BackTab => state.tab = Some(state.current_tab().prev()),
                        KeyCode::Char('r') | KeyCode::Char('R') => state.refresh(&client).await,
                        _ => {}
                    }
                }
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
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_all_tabs_with_test_backend() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut state = TuiState::default();
        for tab in Tab::all() {
            state.tab = Some(tab);
            terminal.draw(|f| render(f, &state)).unwrap();
        }
    }
}
