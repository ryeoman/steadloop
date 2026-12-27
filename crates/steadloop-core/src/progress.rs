//! Works out how far a task got, from the events that its agents left behind.
//!
//! An agent that hits a limit cannot be asked for a summary, so everything here is derived from
//! what was already recorded. Work and criteria come from progress notes that the prompt asks
//! agents to write as they go; test results come from the test commands they ran.

use crate::{
    AgentEvent, AgentEventKind, CheckKind, CheckOutcome, CheckRun, CheckpointProgress,
    CriterionProgress, CriterionState, ExecutionId, ProviderId, SessionPhase, TestOutcome, TestRun,
    TestSummary, redact_secrets, truncate_utf8,
};
use std::collections::HashMap;

const MAX_STEPS: usize = 20;
const MAX_TEST_RUNS: usize = 5;
const MAX_FAILING_NAMES: usize = 10;
const MAX_NOTE_BYTES: usize = 300;
const MAX_LAST_MESSAGE_BYTES: usize = 1200;

const NO_TESTS_RAN: &str = "the command finished, but no tests ran";

const DONE_NOTE: &str = "STEADLOOP DONE:";
const CRITERION_NOTE: &str = "STEADLOOP CRITERION ";

/// The part of the prompt that asks an agent to leave notes for whoever takes over.
pub fn progress_note_instructions(has_criteria: bool) -> String {
    let mut out = format!(
        "\nProgress Notes:\n\
        Another agent may have to take over from you without warning. As soon as one of these \
        happens, say so in your reply text, on a line of its own:\n\
        {DONE_NOTE} <a step you finished>\n"
    );
    if has_criteria {
        out.push_str(&format!(
            "{CRITERION_NOTE}<number> MET: <how you checked it>\n\
            {CRITERION_NOTE}<number> NOT MET: <what is missing>\n"
        ));
    }
    out
}

/// Builds the progress of a task from all of its events, oldest first. Later reports replace
/// earlier ones, so an attempt that failed at once does not hide the work before it.
pub fn progress_from_events(events: &[AgentEvent], criteria: &[String]) -> CheckpointProgress {
    let mut progress = CheckpointProgress {
        criteria: unreported(criteria),
        ..Default::default()
    };
    let mut sessions: Vec<Session> = Vec::new();
    // Call ids are only unique within one execution.
    let mut open_commands: HashMap<(ExecutionId, Option<String>), String> = HashMap::new();

    for event in events {
        if let AgentEventKind::UserMessage { .. } = event.kind {
            // A follow-up may change what the criteria mean, so earlier claims no longer count.
            for session in &mut sessions {
                session.take_notes(&mut progress);
            }
            progress.criteria = unreported(criteria);
            progress.failed_checks = 0;
            continue;
        }
        match &event.kind {
            AgentEventKind::CheckStarted { check, .. } => {
                // Setup that was interrupted has to run again.
                if *check == CheckKind::Setup {
                    progress.last_setup = None;
                }
                continue;
            }
            AgentEventKind::CheckFinished { run } => {
                match run.kind {
                    CheckKind::Setup => progress.last_setup = Some(run.clone()),
                    CheckKind::Check => {
                        progress.failed_checks += u32::from(run.outcome != CheckOutcome::Passed);
                        progress.last_check = Some(run.clone());
                    }
                }
                continue;
            }
            _ => {}
        }
        if sessions.last().map(|s| &s.id) != Some(&event.execution_id) {
            sessions.push(Session::new(event));
        }
        let session = sessions.last_mut().expect("just pushed");
        let call = |id: &Option<String>| (event.execution_id.clone(), id.clone());

        match &event.kind {
            AgentEventKind::AssistantDelta {
                text,
                is_thinking: false,
            } => session.text.push_str(text),
            AgentEventKind::AssistantMessage { text } => {
                session.end_line();
                session.text.push_str(text);
                session.end_line();
            }
            AgentEventKind::PhaseChanged { phase, .. } => {
                session.end_line();
                if *phase == SessionPhase::Writing {
                    mark_edited(&mut progress);
                }
            }
            AgentEventKind::ToolCallStarted {
                call_id,
                tool_name,
                command,
                old_text,
                new_text,
                ..
            } => {
                session.end_line();
                session.used_tools = true;
                if let Some(command) = command {
                    if is_test_command(command) {
                        record_test_run(
                            &mut progress,
                            event,
                            command,
                            TestOutcome::Unknown,
                            None,
                            "started, but no result was recorded",
                        );
                    }
                    open_commands.insert(call(call_id), command.clone());
                } else if old_text.is_some() || new_text.is_some() || is_edit_tool(tool_name) {
                    mark_edited(&mut progress);
                }
            }
            AgentEventKind::ToolCallFinished {
                call_id,
                ok,
                output_summary,
                test_results,
                ..
            } => {
                if let Some(command) = open_commands.remove(&call(call_id))
                    && (is_test_command(&command)
                        || (test_results.is_some() && !only_reads_files(&command)))
                {
                    let (outcome, summary) =
                        judge_test_run(&command, *ok, output_summary, test_results.as_ref());
                    record_test_run(
                        &mut progress,
                        event,
                        &command,
                        outcome,
                        test_results.clone(),
                        &summary,
                    );
                }
            }
            _ => {}
        }
    }

    for session in &mut sessions {
        session.take_notes(&mut progress);
    }
    // A session that never used a tool usually holds nothing but the CLI's own limit message.
    progress.last_message = sessions
        .iter()
        .rev()
        .filter(|s| s.used_tools)
        .chain(sessions.iter().rev())
        .find_map(Session::closing_text);
    progress
}

struct Session {
    id: ExecutionId,
    provider: ProviderId,
    attempt_number: u32,
    text: String,
    noted_up_to: usize,
    used_tools: bool,
}

impl Session {
    fn new(event: &AgentEvent) -> Self {
        Self {
            id: event.execution_id.clone(),
            provider: event.provider.clone(),
            attempt_number: event.attempt_number,
            text: String::new(),
            noted_up_to: 0,
            used_tools: false,
        }
    }

    fn end_line(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
    }

    fn take_notes(&mut self, progress: &mut CheckpointProgress) {
        let text = &self.text[self.noted_up_to..];
        for line in text.lines() {
            match parse_note(line) {
                Some(Note::Done(step)) => {
                    progress.completed_steps.retain(|s| *s != step);
                    progress.completed_steps.push(step);
                    if progress.completed_steps.len() > MAX_STEPS {
                        progress.completed_steps.remove(0);
                    }
                }
                Some(Note::Criterion {
                    number,
                    state,
                    note,
                }) => {
                    let entry = number
                        .checked_sub(1)
                        .and_then(|i| progress.criteria.get_mut(i));
                    if let Some(entry) = entry {
                        entry.state = state;
                        entry.note = note;
                        entry.reported_by = Some(self.provider.clone());
                        entry.attempt_number = Some(self.attempt_number);
                    }
                }
                None => {}
            }
        }
        self.noted_up_to = self.text.len();
    }

    /// The end of what the agent said, without its progress notes.
    fn closing_text(&self) -> Option<String> {
        let prose: Vec<&str> = self
            .text
            .lines()
            .filter(|l| parse_note(l).is_none())
            .collect();
        // Text arrives in pieces that were redacted one by one, so check the joined text again.
        let prose = redact_secrets(prose.join("\n").trim());
        (!prose.is_empty()).then(|| keep_end(&prose, MAX_LAST_MESSAGE_BYTES))
    }
}

/// Says which acceptance criteria the agents did not confirm, for the person who reviews the task.
pub fn unconfirmed_criteria_note(criteria: &[CriterionProgress]) -> Option<String> {
    let numbers = |state: CriterionState| {
        let found: Vec<String> = criteria
            .iter()
            .enumerate()
            .filter(|(_, c)| c.state == state)
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        (!found.is_empty()).then(|| found.join(", "))
    };
    let parts: Vec<String> = [
        (CriterionState::NotMet, "reported as not met"),
        (CriterionState::Unreported, "not reported"),
    ]
    .into_iter()
    .filter_map(|(state, label)| Some(format!("{label}: {}", numbers(state)?)))
    .collect();
    if parts.is_empty() {
        return None;
    }
    let met = criteria
        .iter()
        .filter(|c| c.state == CriterionState::Met)
        .count();
    Some(format!(
        "The agent confirmed {met} of {} acceptance criteria ({}).",
        criteria.len(),
        parts.join("; ")
    ))
}

fn unreported(criteria: &[String]) -> Vec<CriterionProgress> {
    criteria
        .iter()
        .map(|c| CriterionProgress {
            criterion: c.clone(),
            state: CriterionState::Unreported,
            note: None,
            reported_by: None,
            attempt_number: None,
        })
        .collect()
}

fn mark_edited(progress: &mut CheckpointProgress) {
    for run in &mut progress.last_test_results {
        run.edited_since = true;
    }
}

fn record_test_run(
    progress: &mut CheckpointProgress,
    event: &AgentEvent,
    command: &str,
    outcome: TestOutcome,
    counts: Option<TestSummary>,
    summary: &str,
) {
    let command = truncate_utf8(command, MAX_NOTE_BYTES);
    let runs = &mut progress.last_test_results;
    runs.retain(|r| r.command != command);
    runs.push(TestRun {
        command,
        outcome,
        counts,
        summary: summary.to_string(),
        provider: event.provider.clone(),
        attempt_number: event.attempt_number,
        edited_since: false,
    });
    if runs.len() > MAX_TEST_RUNS {
        runs.remove(0);
    }
}

fn judge_test_run(
    command: &str,
    ok: bool,
    output: &str,
    counts: Option<&TestSummary>,
) -> (TestOutcome, String) {
    match counts {
        Some(c) if c.failed > 0 || !ok => (TestOutcome::Failed, c.summary.clone()),
        // Runners also exit 0 when a filter matches nothing.
        Some(c) if c.passed == 0 => (TestOutcome::Unknown, NO_TESTS_RAN.into()),
        Some(c) => (TestOutcome::Passed, c.summary.clone()),
        // Headless agents may only edit files unless the user's own rules allow more.
        None if !ok && was_denied(output) => (
            TestOutcome::Unknown,
            "the agent was not allowed to run this command".into(),
        ),
        None if !ok => (
            TestOutcome::Failed,
            "the command failed without reporting test counts".into(),
        ),
        None if reports_no_tests(output) => (TestOutcome::Unknown, NO_TESTS_RAN.into()),
        // In `cargo test | tail` or `cargo test; echo done`, the exit status is not the tests'.
        None if command.contains(['|', ';', '\n']) => (
            TestOutcome::Unknown,
            "the command finished, but its output had no test counts".into(),
        ),
        None => (
            TestOutcome::Passed,
            "exit status 0, no test counts in the output".into(),
        ),
    }
}

/// Jest and Vitest say this instead of printing totals, and exit 0 if told to pass anyway.
fn reports_no_tests(output: &str) -> bool {
    let output = output.to_ascii_lowercase();
    ["no tests found", "no test files found"]
        .iter()
        .any(|w| output.contains(w))
}

fn was_denied(output: &str) -> bool {
    let output = output.to_ascii_lowercase();
    // A test may itself hit a file it can't read, so an exit code means that the command ran.
    !output.starts_with("exit code")
        && ["requires approval", "permission", "denied"]
            .iter()
            .any(|w| output.contains(w))
}

enum Note {
    Done(String),
    Criterion {
        number: usize,
        state: CriterionState,
        note: Option<String>,
    },
}

fn parse_note(line: &str) -> Option<Note> {
    // Agents like to turn such lines into list items, bold text or inline code.
    let decoration = |c: char| c.is_whitespace() || matches!(c, '-' | '*' | '`' | '>' | '•');
    let line = line.trim_matches(decoration);
    let clean = |s: &str| {
        let s = s.trim_matches(decoration);
        // `<...>` is an echo of the instructions, not a report.
        (!s.is_empty() && !s.starts_with('<'))
            .then(|| truncate_utf8(&redact_secrets(s), MAX_NOTE_BYTES))
    };
    if let Some(step) = line.strip_prefix(DONE_NOTE) {
        return clean(step).map(Note::Done);
    }
    let rest = line.strip_prefix(CRITERION_NOTE)?;
    let (number, rest) = rest.trim_start().split_once(' ')?;
    let number = number.trim_end_matches(':').parse().ok()?;
    let rest = rest.trim_start();
    let (state, note) = if let Some(note) = rest.strip_prefix("NOT MET") {
        (CriterionState::NotMet, note)
    } else {
        (CriterionState::Met, rest.strip_prefix("MET")?)
    };
    if !note.is_empty() && !note.starts_with([':', ' ', '*', '`', '.']) {
        return None;
    }
    Some(Note::Criterion {
        number,
        state,
        note: clean(note.trim_start_matches([':', '.'])),
    })
}

fn is_edit_tool(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["edit", "write", "replace", "patch", "file_change"]
        .iter()
        .any(|w| name.contains(w))
        && !name.contains("todo")
}

/// The commands in a shell line, each as words, without shell wrappers and variable assignments.
fn command_words(command: &str) -> impl Iterator<Item = Vec<&str>> {
    let mut command = command.trim();
    // Codex reports commands as `/bin/bash -lc "cargo test"`.
    for flag in [" -lc ", " -c "] {
        if let Some((shell, script)) = command.split_once(flag)
            && !shell.contains(' ')
            && shell.ends_with("sh")
        {
            command = script.trim().trim_matches(['"', '\'']);
        }
    }
    command.split(['\n', ';', '&', '|']).filter_map(|part| {
        let words: Vec<&str> = part
            .split_whitespace()
            .skip_while(|w| w.contains('=') && !w.starts_with('-'))
            .collect();
        // `2>&1` leaves a lone `1` behind.
        (!words.is_empty() && words[0] != "1").then_some(words)
    })
}

fn is_test_command(command: &str) -> bool {
    const RUNNERS: &[&str] = &[
        "cargo test",
        "cargo nextest",
        "npm test",
        "npm run test",
        "pnpm test",
        "pnpm run test",
        "yarn test",
        "bun test",
        "deno test",
        "npx jest",
        "npx vitest",
        "jest",
        "vitest",
        "pytest",
        "python -m pytest",
        "python3 -m pytest",
        "python -m unittest",
        "python3 -m unittest",
        "uv run pytest",
        "poetry run pytest",
        "tox",
        "go test",
        "make test",
        "make check",
        "mvn test",
        "gradle test",
        "./gradlew test",
        "dotnet test",
        "swift test",
        "mix test",
        "rspec",
        "bundle exec rspec",
        "ctest",
    ];
    command_words(command).any(|words| {
        RUNNERS.iter().any(|runner| {
            let runner: Vec<&str> = runner.split(' ').collect();
            words.starts_with(&runner)
        })
    })
}

/// Printing a log that holds test results is not a test run.
fn only_reads_files(command: &str) -> bool {
    command_words(command).all(|words| {
        matches!(
            words[0],
            "cat" | "head" | "tail" | "less" | "grep" | "rg" | "sed" | "awk" | "cd" | "git" | "gh"
        )
    })
}

/// Reads the totals that common test runners print: cargo test, nextest, pytest, Jest, Vitest
/// and Mocha. Returns `None` for anything else.
pub fn parse_test_output(output: &str) -> Option<TestSummary> {
    let (mut passed, mut failed) = (0u32, 0u32);
    let mut found = false;
    let mut failing: Vec<&str> = Vec::new();

    for line in output.lines().map(str::trim) {
        let name = line
            .strip_prefix("test ")
            .and_then(|l| l.strip_suffix(" ... FAILED"))
            .or_else(|| line.strip_prefix("FAILED ").filter(|l| l.contains("::")));
        if let Some(name) = name {
            let name = name.split(" - ").next().unwrap_or(name);
            if !failing.contains(&name) {
                failing.push(name);
            }
            continue;
        }
        let bare = line.trim_matches('=').trim();
        let is_total = line.starts_with("test result:")
            || (line.starts_with("Summary [") && line.contains("tests run:"))
            || line.starts_with("Tests:")
            || line.starts_with("Tests ")
            || (bare.starts_with(|c: char| c.is_ascii_digit())
                && bare.contains(" in ")
                && bare.ends_with(['s', ')']));
        let mocha = if line.contains(" passing (") {
            Some("passing")
        } else if line.ends_with(" failing") {
            Some("failing")
        } else {
            None
        };
        let (p, f) = match mocha {
            Some(word) => (
                count_before(line, word).filter(|_| word == "passing"),
                count_before(line, word).filter(|_| word == "failing"),
            ),
            None if is_total => (count_before(line, "passed"), count_before(line, "failed")),
            None => continue,
        };
        if p.is_some() || f.is_some() {
            found = true;
            passed = passed.saturating_add(p.unwrap_or(0));
            failed = failed.saturating_add(f.unwrap_or(0));
        }
    }
    if !found {
        return None;
    }

    let mut summary = format!("{passed} passed, {failed} failed");
    if !failing.is_empty() {
        let shown = &failing[..failing.len().min(MAX_FAILING_NAMES)];
        summary.push_str(&format!("; failing: {}", shown.join(", ")));
        if failing.len() > shown.len() {
            summary.push_str(&format!(" and {} more", failing.len() - shown.len()));
        }
    }
    Some(TestSummary {
        passed,
        failed,
        summary: truncate_utf8(&summary, 1000),
    })
}

/// The number in front of `word`, as in `3 passed`.
fn count_before(line: &str, word: &str) -> Option<u32> {
    let words: Vec<&str> = line
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '|' | '='))
        .filter(|w| !w.is_empty())
        .collect();
    words
        .windows(2)
        .find(|w| w[1] == word)
        .and_then(|w| w[0].parse().ok())
}

/// Sums up a finished setup or check command. `exit_code` is `None` if a signal ended it.
pub fn judge_check(
    exit_code: Option<i32>,
    timed_out: bool,
    output: &str,
) -> (CheckOutcome, String) {
    if timed_out {
        return (CheckOutcome::TimedOut, "stopped at the time limit".into());
    }
    let (outcome, mut summary) = match exit_code {
        Some(0) => (CheckOutcome::Passed, "exit status 0".to_string()),
        Some(126 | 127) => (
            CheckOutcome::CouldNotRun,
            "a command in it was not found or could not be started".to_string(),
        ),
        Some(code) => (CheckOutcome::Failed, format!("exit status {code}")),
        None => (CheckOutcome::Failed, "ended by a signal".to_string()),
    };
    if let Some(counts) = parse_test_output(output) {
        summary.push_str(&format!("; {}", counts.summary));
    }
    (outcome, summary)
}

/// Says that the project's checks did not pass, or `None` if they did.
pub fn failed_check_note(run: &CheckRun) -> Option<String> {
    let what = match run.outcome {
        CheckOutcome::Passed => return None,
        CheckOutcome::Failed => "failed",
        CheckOutcome::TimedOut => "timed out",
        CheckOutcome::CouldNotRun => "could not run",
    };
    let name = match run.kind {
        CheckKind::Setup => "Setup command",
        CheckKind::Check => "Checks",
    };
    Some(format!(
        "{name} {what}: `{}` ({}).",
        run.command, run.summary
    ))
}

pub fn keep_end(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("[earlier text cut]...{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TaskId;

    fn events(sessions: Vec<Vec<AgentEventKind>>) -> Vec<AgentEvent> {
        let task_id = TaskId::new();
        let mut out = Vec::new();
        for (i, kinds) in sessions.into_iter().enumerate() {
            let execution_id = ExecutionId::new();
            for kind in kinds {
                out.push(AgentEvent {
                    seq: out.len() as u64 + 1,
                    task_id: task_id.clone(),
                    execution_id: execution_id.clone(),
                    attempt_number: i as u32 + 1,
                    provider: ProviderId::ClaudeCode,
                    timestamp: chrono::Utc::now(),
                    kind,
                });
            }
        }
        out
    }

    fn say(text: &str) -> AgentEventKind {
        AgentEventKind::AssistantDelta {
            text: text.into(),
            is_thinking: false,
        }
    }

    fn start(id: &str, tool: &str, command: Option<&str>) -> AgentEventKind {
        AgentEventKind::ToolCallStarted {
            call_id: Some(id.into()),
            tool_name: tool.into(),
            input_summary: String::new(),
            command: command.map(str::to_string),
            file_path: None,
            old_text: None,
            new_text: None,
            input_json: None,
        }
    }

    fn finish(id: &str, ok: bool, output: &str) -> AgentEventKind {
        AgentEventKind::ToolCallFinished {
            call_id: Some(id.into()),
            tool_name: "Bash".into(),
            ok,
            output_summary: truncate_utf8(output, 300),
            duration_ms: None,
            test_results: parse_test_output(output),
        }
    }

    #[test]
    fn reads_totals_from_common_test_runners() {
        for (output, passed, failed) in [
            (
                "test a::b ... FAILED\ntest result: FAILED. 4 passed; 1 failed; 0 ignored\n\
                 test result: ok. 3 passed; 0 failed; 0 ignored",
                7,
                1,
            ),
            (
                "Summary [   0.5s] 10 tests run: 9 passed, 1 failed, 0 skipped",
                9,
                1,
            ),
            (
                "FAILED t.py::x - assert 1\n==== 2 failed, 5 passed in 0.12s ====",
                5,
                2,
            ),
            ("3 passed in 0.01s", 3, 0),
            ("Tests:       1 failed, 4 passed, 5 total", 4, 1),
            ("      Tests  2 failed | 6 passed (8)", 6, 2),
            ("  5 passing (12ms)\n  1 failing", 5, 1),
        ] {
            let s = parse_test_output(output).unwrap_or_else(|| panic!("no totals in {output}"));
            assert_eq!((s.passed, s.failed), (passed, failed), "{output}");
        }
        let named =
            parse_test_output("test a::b ... FAILED\ntest result: FAILED. 0 passed; 1 failed");
        assert!(named.unwrap().summary.contains("failing: a::b"));
        assert!(parse_test_output("error[E0308]: mismatched types").is_none());
        assert!(parse_test_output("I passed 3 files to the linter").is_none());
    }

    #[test]
    fn notes_survive_split_deltas_and_markdown_but_not_echoes() {
        let p = progress_from_events(
            &events(vec![vec![
                say("Starting.\nSTEADLOOP DO"),
                say("NE: added the parser\n- **STEADLOOP CRITERION 1 MET: ran it**\n"),
                say("STEADLOOP CRITERION 2 NOT MET: docs missing\nSTEADLOOP CRITERION 9 MET: x\n"),
                say("STEADLOOP DONE: <a step you finished>\nSTEADLOOP CRITERION 1 METHOD: y"),
            ]]),
            &["parses".into(), "documented".into(), "fast".into()],
        );
        assert_eq!(p.completed_steps, ["added the parser"]);
        let states: Vec<_> = p.criteria.iter().map(|c| c.state).collect();
        assert_eq!(
            states,
            [
                CriterionState::Met,
                CriterionState::NotMet,
                CriterionState::Unreported
            ]
        );
        assert_eq!(p.criteria[0].note.as_deref(), Some("ran it"));
        assert_eq!(p.criteria[1].note.as_deref(), Some("docs missing"));
    }

    #[test]
    fn test_runs_track_the_last_result_and_later_edits() {
        let p = progress_from_events(
            &events(vec![vec![
                start("1", "Bash", Some("cargo test")),
                finish("1", false, "test result: FAILED. 1 passed; 1 failed;"),
                start("2", "Edit", None),
                start("3", "Bash", Some("cargo test")),
                finish("3", true, "test result: ok. 2 passed; 0 failed;"),
                start("4", "Bash", Some("npm test | tail -3")),
                finish("4", true, "nothing useful"),
                start("5", "Bash", Some("cat old.log 2>&1")),
                finish("5", true, "test result: ok. 9 passed; 0 failed;"),
                start("6", "Write", None),
                start("7", "Bash", Some("/bin/bash -lc \"CI=1 pytest -q\"")),
            ]]),
            &[],
        );
        let got: Vec<_> = p
            .last_test_results
            .iter()
            .map(|r| (r.command.as_str(), r.outcome, r.edited_since))
            .collect();
        assert_eq!(
            got,
            [
                ("cargo test", TestOutcome::Passed, true),
                ("npm test | tail -3", TestOutcome::Unknown, true),
                (
                    "/bin/bash -lc \"CI=1 pytest -q\"",
                    TestOutcome::Unknown,
                    false
                ),
            ]
        );
    }

    #[test]
    fn failures_hidden_by_a_pipe_still_count_as_failed() {
        let p = progress_from_events(
            &events(vec![vec![
                start("1", "Bash", Some("cargo test | tail")),
                finish("1", true, "test result: FAILED. 1 passed; 1 failed;"),
            ]]),
            &[],
        );
        assert_eq!(p.last_test_results[0].outcome, TestOutcome::Failed);
    }

    #[test]
    fn a_codex_edit_makes_earlier_test_results_out_of_date() {
        let p = progress_from_events(
            &events(vec![vec![
                start("1", "command_execution", Some("cargo test")),
                finish("1", true, "test result: ok. 2 passed; 0 failed;"),
                start("2", "file_change", None),
            ]]),
            &[],
        );
        assert!(p.last_test_results[0].edited_since);
    }

    #[test]
    fn a_command_that_ran_no_tests_did_not_pass() {
        let none = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 25 filtered out";
        for (output, ok, expected) in [
            (none, true, TestOutcome::Unknown),
            (
                "No tests found, exiting with code 0",
                true,
                TestOutcome::Unknown,
            ),
            (none, false, TestOutcome::Failed),
            // One crate without tests does not hide the results of another.
            (
                "test result: ok. 0 passed; 0 failed\ntest result: ok. 3 passed; 0 failed",
                true,
                TestOutcome::Passed,
            ),
        ] {
            let p = progress_from_events(
                &events(vec![vec![
                    start("c", "command_execution", Some("cargo test some_name")),
                    finish("c", ok, output),
                ]]),
                &[],
            );
            assert_eq!(p.last_test_results[0].outcome, expected, "{output}");
        }
    }

    #[test]
    fn a_denied_test_command_is_not_a_test_failure() {
        for (output, expected) in [
            ("This command requires approval", TestOutcome::Unknown),
            ("permission denied", TestOutcome::Unknown),
            ("Exit code 1 open: Permission denied", TestOutcome::Failed),
            ("error[E0308]: mismatched types", TestOutcome::Failed),
        ] {
            let p = progress_from_events(
                &events(vec![vec![
                    start("1", "Bash", Some("cargo test")),
                    AgentEventKind::ToolCallFinished {
                        call_id: Some("1".into()),
                        tool_name: "Bash".into(),
                        ok: false,
                        output_summary: output.into(),
                        duration_ms: None,
                        test_results: None,
                    },
                ]]),
                &[],
            );
            assert_eq!(p.last_test_results[0].outcome, expected, "{output}");
        }
    }

    #[test]
    fn an_attempt_that_failed_at_once_keeps_earlier_progress() {
        let p = progress_from_events(
            &events(vec![
                vec![
                    start("1", "Edit", None),
                    say("STEADLOOP DONE: wrote part 1\nPart 2 comes next."),
                ],
                vec![say("You've hit your usage limit")],
            ]),
            &[],
        );
        assert_eq!(p.completed_steps, ["wrote part 1"]);
        assert_eq!(p.last_message.as_deref(), Some("Part 2 comes next."));
    }

    #[test]
    fn criteria_that_were_not_confirmed_are_named() {
        let mut criteria = unreported(&["a".into(), "b".into(), "c".into(), "d".into()]);
        criteria[0].state = CriterionState::Met;
        criteria[1].state = CriterionState::NotMet;
        criteria[2].state = CriterionState::NotMet;
        assert_eq!(
            unconfirmed_criteria_note(&criteria).unwrap(),
            "The agent confirmed 1 of 4 acceptance criteria (reported as not met: 2, 3; not \
             reported: 4)."
        );
        for c in &mut criteria {
            c.state = CriterionState::Met;
        }
        assert_eq!(unconfirmed_criteria_note(&criteria), None);
        assert_eq!(unconfirmed_criteria_note(&[]), None);
    }

    #[test]
    fn a_follow_up_resets_criteria_but_keeps_finished_steps() {
        let p = progress_from_events(
            &events(vec![
                vec![say("STEADLOOP DONE: a\nSTEADLOOP CRITERION 1 MET: yes")],
                vec![AgentEventKind::UserMessage {
                    text: "not good enough".into(),
                }],
            ]),
            &["works".into()],
        );
        assert_eq!(p.completed_steps, ["a"]);
        assert_eq!(p.criteria[0].state, CriterionState::Unreported);
    }
}
