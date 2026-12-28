use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ignore::WalkBuilder;
use isli_core::agent::r#loop::{AgentEvent, AgentSession};
use isli_core::brain::models::ModelCatalog;
use isli_core::config::AutoMode;
use isli_core::session::store::SessionStore;
use isli_core::skills::{discover_skills, load_custom_command, load_skill_body};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap};
use ratatui::Terminal;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

struct PendingApproval {
    tool: String,
    reason: String,
    reply: tokio::sync::oneshot::Sender<bool>,
}

enum UiLine {
    User(String),
    Assistant(String),
    Tool(String),
    System(String),
    Warning(String),
}

pub async fn run_tui(mut session: AgentSession, catalog: Arc<ModelCatalog>) -> anyhow::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = tui_loop(&mut terminal, &mut session, catalog).await;

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    res
}

fn collect_workspace_files(workspace: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for entry in WalkBuilder::new(workspace).build().flatten() {
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            let rel = entry
                .path()
                .strip_prefix(workspace)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            files.push(rel);
            if files.len() >= 1500 {
                break;
            }
        }
    }
    files.sort();
    files
}

fn active_at_query(input: &str) -> Option<&str> {
    let last_token = input.split_whitespace().last()?;
    last_token.strip_prefix('@')
}

struct SlashCmdDef {
    cmd: &'static str,
    desc: &'static str,
    takes_arg: bool,
}

const SLASH_COMMANDS: &[SlashCmdDef] = &[
    SlashCmdDef { cmd: "/help", desc: "Show available commands", takes_arg: false },
    SlashCmdDef { cmd: "/exit", desc: "Exit ISLI", takes_arg: false },
    SlashCmdDef { cmd: "/quit", desc: "Exit ISLI", takes_arg: false },
    SlashCmdDef { cmd: "/clear", desc: "Clear conversation history", takes_arg: false },
    SlashCmdDef { cmd: "/model", desc: "Switch Brain model (deepseek, glm, ...)", takes_arg: true },
    SlashCmdDef { cmd: "/mode", desc: "Set permission mode (auto|ask|plan)", takes_arg: true },
    SlashCmdDef { cmd: "/context", desc: "Show token breakdown by category", takes_arg: false },
    SlashCmdDef { cmd: "/cost", desc: "Show session token & USD cost", takes_arg: false },
    SlashCmdDef { cmd: "/cache", desc: "Show L1 prompt cache hit ratio", takes_arg: false },
    SlashCmdDef { cmd: "/worker", desc: "Check local GPU Worker VRAM status", takes_arg: false },
    SlashCmdDef { cmd: "/compact", desc: "Compact older turns via local SLM", takes_arg: false },
    SlashCmdDef { cmd: "/rewind", desc: "Rewind files & history to turn N", takes_arg: true },
    SlashCmdDef { cmd: "/resume", desc: "List or resume saved JSONL session", takes_arg: true },
    SlashCmdDef { cmd: "/skills", desc: "List discovered SKILL.md bundles", takes_arg: false },
    SlashCmdDef { cmd: "/skill", desc: "Run a SKILL.md bundle on demand", takes_arg: true },
    SlashCmdDef { cmd: "/mcp", desc: "Show deferred MCP tool count", takes_arg: false },
    SlashCmdDef { cmd: "/bg", desc: "List background shell tasks", takes_arg: false },
];

fn collect_custom_commands(workspace: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for dir in [
        workspace.join(".isli").join("commands"),
        workspace.join(".claude").join("commands"),
    ] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    let cmd = format!("/{stem}");
                    if !names.contains(&cmd) {
                        names.push(cmd);
                    }
                }
            }
        }
    }
    names.sort();
    names
}

fn matching_slash_commands(
    input: &str,
    custom_cmds: &[String],
) -> Vec<(String, &'static str, bool)> {
    if !input.starts_with('/') || input.contains(' ') || input.contains('\n') {
        return vec![];
    }
    let lower = input.to_lowercase();
    let mut matches: Vec<(String, &'static str, bool)> = SLASH_COMMANDS
        .iter()
        .filter(|c| c.cmd.starts_with(&lower))
        .map(|c| (c.cmd.to_string(), c.desc, c.takes_arg))
        .collect();
    for c in custom_cmds {
        if c.to_lowercase().starts_with(&lower) {
            matches.push((c.clone(), "Custom command", false));
        }
    }
    matches.truncate(10);
    matches
}

async fn tui_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    session: &mut AgentSession,
    catalog: Arc<ModelCatalog>,
) -> anyhow::Result<()> {
    let mut lines: Vec<UiLine> = vec![UiLine::System(format!(
        "ISLI ready. Brain: {} | Mode: {:?} | @file, ↑/↓ history, Shift+Enter newline, /rewind, /help",
        session.model.id, session.mode
    ))];
    let mut input = String::new();
    let mut input_history: Vec<String> = Vec::new();
    let mut history_cursor: Option<usize> = None;
    let mut at_selected: usize = 0;
    let mut slash_selected: usize = 0;
    let mut workspace_files = collect_workspace_files(&session.workspace);
    let custom_commands = collect_custom_commands(&session.workspace);

    let mut scroll_offset: u16 = 0;
    let mut running = false;
    let mut streaming_buf = String::new();
    let mut pending_approval: Option<PendingApproval> = None;
    let mut cancel_flag = Arc::new(AtomicBool::new(false));

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<anyhow::Result<String>>();

    let mut session_slot: Option<AgentSession> = Some(std::mem::replace(
        session,
        AgentSession::new(
            std::env::current_dir()?,
            Arc::new(isli_core::brain::openrouter::OpenRouterClient::new("", "")?),
            catalog.resolve("deepseek"),
            "medium".to_string(),
            AutoMode::Auto,
            true,
        ),
    ));
    let (ret_tx, mut ret_rx) = mpsc::unbounded_channel::<AgentSession>();

    loop {
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                AgentEvent::TextDelta(t) => streaming_buf.push_str(&t),
                AgentEvent::ReasoningDelta(_) => {}
                AgentEvent::ToolStart { name, args } => {
                    flush_stream(&mut streaming_buf, &mut lines);
                    let short: String = args.chars().take(70).collect();
                    lines.push(UiLine::Tool(format!("▸ {name} {short}")));
                }
                AgentEvent::ToolEnd { name, summary } => {
                    lines.push(UiLine::Tool(format!("✓ {name}: {summary}")));
                    if name == "write" || name == "edit" {
                        if let Some(s) = session_slot.as_ref() {
                            workspace_files = collect_workspace_files(&s.workspace);
                        }
                    }
                }
                AgentEvent::TurnUsage(_) => {}
                AgentEvent::CacheBustWarning(w) => {
                    lines.push(UiLine::Warning(format!("⚠ Cache bust: {w}")));
                }
                AgentEvent::AskApproval { tool, reason, reply } => {
                    pending_approval = Some(PendingApproval { tool, reason, reply });
                }
            }
        }

        if let Ok(returned) = ret_rx.try_recv() {
            workspace_files = collect_workspace_files(&returned.workspace);
            session_slot = Some(returned);
        }

        if let Ok(turn_res) = done_rx.try_recv() {
            running = false;
            flush_stream(&mut streaming_buf, &mut lines);
            if let Err(e) = turn_res {
                lines.push(UiLine::Warning(format!("Error: {e}")));
            }
        }

        let active_session = session_slot.as_ref();
        let (header_line, current_mode) = if let Some(s) = active_session {
            let saved = s.meter.tokens_saved_by_filter + s.meter.tokens_saved_by_dedupe;
            let worker_label = s
                .worker
                .as_ref()
                .map(|w| w.model.as_str())
                .unwrap_or("off");
            let cwd_label = format_cwd(&s.workspace, 32);
            let run_tag = if running { " [running]" } else { "" };
            let line = Line::from(vec![
                Span::styled(" ◆ ISLI ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::styled("│ ", Style::default().fg(Color::DarkGray)),
                Span::styled(s.model.id.clone(), Style::default().fg(Color::White)),
                Span::styled(" │ ", Style::default().fg(Color::DarkGray)),
                Span::styled(worker_label.to_string(), Style::default().fg(Color::Green)),
                Span::styled(" │ ", Style::default().fg(Color::DarkGray)),
                Span::styled(cwd_label, Style::default().fg(Color::Yellow)),
                Span::styled(" │ ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!(
                        "Cache {:.0}% · Saved ~{}t · ${:.4}{}",
                        s.meter.last_cache_hit_ratio() * 100.0,
                        saved,
                        s.meter.total_cost_usd(),
                        run_tag
                    ),
                    Style::default().fg(Color::Gray),
                ),
            ]);
            (line, s.mode)
        } else {
            (
                Line::from(Span::styled(
                    " ◆ ISLI │ working... (Esc to interrupt)",
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                )),
                AutoMode::Auto,
            )
        };

        let at_matches: Vec<&String> = if !running {
            if let Some(q) = active_at_query(&input) {
                let ql = q.to_lowercase();
                workspace_files
                    .iter()
                    .filter(|f| f.to_lowercase().contains(&ql))
                    .take(8)
                    .collect()
            } else {
                vec![]
            }
        } else {
            vec![]
        };
        if at_selected >= at_matches.len() && !at_matches.is_empty() {
            at_selected = at_matches.len() - 1;
        }

        let slash_matches = if !running && at_matches.is_empty() {
            matching_slash_commands(&input, &custom_commands)
        } else {
            vec![]
        };
        if slash_selected >= slash_matches.len() && !slash_matches.is_empty() {
            slash_selected = slash_matches.len() - 1;
        }

        let input_lines = (input.matches('\n').count() as u16 + 1).clamp(1, 5);
        terminal.draw(|f| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Min(5),
                    Constraint::Length(input_lines + 2),
                    Constraint::Length(1),
                ])
                .split(f.area());

            let header = Paragraph::new(header_line)
                .style(Style::default().bg(Color::Rgb(30, 34, 42)));
            f.render_widget(header, chunks[0]);

            let rendered: Vec<Line> = lines
                .iter()
                .flat_map(|l| render_ui_line(l))
                .chain(if streaming_buf.is_empty() {
                    vec![]
                } else {
                    render_markdown(&streaming_buf)
                })
                .collect();

            let total_lines = rendered.len() as u16;
            let view_h = chunks[1].height.saturating_sub(2);
            let max_scroll = total_lines.saturating_sub(view_h);
            let effective_scroll = max_scroll.saturating_sub(scroll_offset);

            let transcript = Paragraph::new(rendered)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(Color::DarkGray))
                        .title(" Transcript "),
                )
                .wrap(Wrap { trim: false })
                .scroll((effective_scroll, 0));
            f.render_widget(transcript, chunks[1]);

            // Bottom input row: [Mode badge] | [Prompt input]
            let input_chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(12), Constraint::Min(20)])
                .split(chunks[2]);

            let (mode_label, mode_color) = match current_mode {
                AutoMode::Auto => ("AUTO", Color::Green),
                AutoMode::Ask => ("ASK", Color::Yellow),
                AutoMode::Plan => ("PLAN", Color::Magenta),
            };
            let mode_box = Paragraph::new(Line::from(Span::styled(
                format!(" {mode_label} "),
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            )))
            .alignment(Alignment::Center)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(mode_color))
                    .title(" Mode "),
            );
            f.render_widget(mode_box, input_chunks[0]);

            let prompt_title = if running { " Working... " } else { " Prompt " };
            let prompt_border_color = if running { Color::Yellow } else { Color::Cyan };
            let prompt_display = format!("❯ {input}");
            let input_box = Paragraph::new(prompt_display)
                .wrap(Wrap { trim: false })
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(prompt_border_color))
                        .title(prompt_title),
                );
            f.render_widget(input_box, input_chunks[1]);

            let footer = Paragraph::new(
                " Enter send · Ctrl+J newline · Shift+Tab mode · @file · Esc stop · /help",
            )
            .style(Style::default().fg(Color::DarkGray));
            f.render_widget(footer, chunks[3]);

            if !at_matches.is_empty() {
                let h = (at_matches.len() as u16 + 2).min(10);
                let popup_area = Rect {
                    x: input_chunks[1].x + 1,
                    y: input_chunks[1].y.saturating_sub(h),
                    width: input_chunks[1].width.min(60),
                    height: h,
                };
                f.render_widget(Clear, popup_area);
                let items: Vec<ListItem> = at_matches
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let style = if i == at_selected {
                            Style::default().bg(Color::Blue).fg(Color::White)
                        } else {
                            Style::default()
                        };
                        ListItem::new(p.as_str()).style(style)
                    })
                    .collect();
                let list = List::new(items).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .title(" @file (Tab to insert) "),
                );
                f.render_widget(list, popup_area);
            } else if !slash_matches.is_empty() {
                let h = (slash_matches.len() as u16 + 2).min(12);
                let popup_area = Rect {
                    x: input_chunks[1].x + 1,
                    y: input_chunks[1].y.saturating_sub(h),
                    width: input_chunks[1].width.min(64),
                    height: h,
                };
                f.render_widget(Clear, popup_area);
                let items: Vec<ListItem> = slash_matches
                    .iter()
                    .enumerate()
                    .map(|(i, (cmd, desc, _))| {
                        let style = if i == slash_selected {
                            Style::default().bg(Color::Blue).fg(Color::White)
                        } else {
                            Style::default()
                        };
                        ListItem::new(format!(" {cmd:<12} {desc}")).style(style)
                    })
                    .collect();
                let list = List::new(items).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .title(" Commands (Tab to complete) "),
                );
                f.render_widget(list, popup_area);
            }

            if let Some(ref appr) = pending_approval {
                let area = centered_rect(70, 30, f.area());
                f.render_widget(Clear, area);
                let msg = format!(
                    "Tool `{}` requests approval:\n\n{}\n\n[y] Allow    [n] Deny",
                    appr.tool, appr.reason
                );
                let popup = Paragraph::new(msg)
                    .wrap(Wrap { trim: false })
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title("Approval Required")
                            .style(Style::default().fg(Color::Yellow)),
                    );
                f.render_widget(popup, area);
            }
        })?;

        if event::poll(Duration::from_millis(40))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if let Some(appr) = pending_approval.take() {
                    // Slash-command autocomplete navigation when open
                if !slash_matches.is_empty() && !running {
                    match key.code {
                        KeyCode::Up => {
                            slash_selected = slash_selected.saturating_sub(1);
                            continue;
                        }
                        KeyCode::Down => {
                            if slash_selected + 1 < slash_matches.len() {
                                slash_selected += 1;
                            }
                            continue;
                        }
                        KeyCode::Tab => {
                            if let Some((cmd, _, takes_arg)) = slash_matches.get(slash_selected) {
                                input = if *takes_arg {
                                    format!("{cmd} ")
                                } else {
                                    cmd.clone()
                                };
                            }
                            slash_selected = 0;
                            continue;
                        }
                        KeyCode::Enter if !slash_matches.iter().any(|(c, _, _)| c == input.trim()) => {
                            if let Some((cmd, _, takes_arg)) = slash_matches.get(slash_selected) {
                                input = if *takes_arg {
                                    format!("{cmd} ")
                                } else {
                                    cmd.clone()
                                };
                            }
                            slash_selected = 0;
                            continue;
                        }
                        _ => {}
                    }
                }

                match key.code {
                        KeyCode::Char('y') | KeyCode::Char('Y') => {
                            let _ = appr.reply.send(true);
                            continue;
                        }
                        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                            let _ = appr.reply.send(false);
                            continue;
                        }
                        _ => {
                            pending_approval = Some(appr);
                            continue;
                        }
                    }
                }

                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    break;
                }

                if key.code == KeyCode::BackTab
                    || (key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT))
                {
                    if let Some(s) = session_slot.as_mut() {
                        s.mode = cycle_mode(s.mode);
                        lines.push(UiLine::System(format!("Mode switched to {:?}", s.mode)));
                    }
                    continue;
                }

                // @file autocomplete navigation when open
                if !at_matches.is_empty() && !running {
                    // Slash-command autocomplete navigation when open
                if !slash_matches.is_empty() && !running {
                    match key.code {
                        KeyCode::Up => {
                            slash_selected = slash_selected.saturating_sub(1);
                            continue;
                        }
                        KeyCode::Down => {
                            if slash_selected + 1 < slash_matches.len() {
                                slash_selected += 1;
                            }
                            continue;
                        }
                        KeyCode::Tab => {
                            if let Some((cmd, _, takes_arg)) = slash_matches.get(slash_selected) {
                                input = if *takes_arg {
                                    format!("{cmd} ")
                                } else {
                                    cmd.clone()
                                };
                            }
                            slash_selected = 0;
                            continue;
                        }
                        KeyCode::Enter if !slash_matches.iter().any(|(c, _, _)| c == input.trim()) => {
                            if let Some((cmd, _, takes_arg)) = slash_matches.get(slash_selected) {
                                input = if *takes_arg {
                                    format!("{cmd} ")
                                } else {
                                    cmd.clone()
                                };
                            }
                            slash_selected = 0;
                            continue;
                        }
                        _ => {}
                    }
                }

                match key.code {
                        KeyCode::Up => {
                            at_selected = at_selected.saturating_sub(1);
                            continue;
                        }
                        KeyCode::Down => {
                            if at_selected + 1 < at_matches.len() {
                                at_selected += 1;
                            }
                            continue;
                        }
                        KeyCode::Tab => {
                            if let Some(chosen) = at_matches.get(at_selected) {
                                replace_last_at_token(&mut input, chosen);
                            }
                            at_selected = 0;
                            continue;
                        }
                        _ => {}
                    }
                }

                // Slash-command autocomplete navigation when open
                if !slash_matches.is_empty() && !running {
                    match key.code {
                        KeyCode::Up => {
                            slash_selected = slash_selected.saturating_sub(1);
                            continue;
                        }
                        KeyCode::Down => {
                            if slash_selected + 1 < slash_matches.len() {
                                slash_selected += 1;
                            }
                            continue;
                        }
                        KeyCode::Tab => {
                            if let Some((cmd, _, takes_arg)) = slash_matches.get(slash_selected) {
                                input = if *takes_arg {
                                    format!("{cmd} ")
                                } else {
                                    cmd.clone()
                                };
                            }
                            slash_selected = 0;
                            continue;
                        }
                        KeyCode::Enter if !slash_matches.iter().any(|(c, _, _)| c == input.trim()) => {
                            if let Some((cmd, _, takes_arg)) = slash_matches.get(slash_selected) {
                                input = if *takes_arg {
                                    format!("{cmd} ")
                                } else {
                                    cmd.clone()
                                };
                            }
                            slash_selected = 0;
                            continue;
                        }
                        _ => {}
                    }
                }

                match key.code {
                    KeyCode::Esc if running => {
                        cancel_flag.store(true, Ordering::Relaxed);
                    }
                    KeyCode::PageUp => scroll_offset = scroll_offset.saturating_add(5),
                    KeyCode::PageDown => scroll_offset = scroll_offset.saturating_sub(5),
                    KeyCode::Up if !running => {
                        if !input_history.is_empty() {
                            let next = match history_cursor {
                                None => input_history.len() - 1,
                                Some(i) => i.saturating_sub(1),
                            };
                            history_cursor = Some(next);
                            input = input_history[next].clone();
                        }
                    }
                    KeyCode::Down if !running => {
                        if let Some(i) = history_cursor {
                            if i + 1 < input_history.len() {
                                history_cursor = Some(i + 1);
                                input = input_history[i + 1].clone();
                            } else {
                                history_cursor = None;
                                input.clear();
                            }
                        }
                    }
                    KeyCode::Char('j') if !running && key.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.push('\n');
                    }
                    KeyCode::Enter
                        if !running
                            && (key.modifiers.contains(KeyModifiers::SHIFT)
                                || key.modifiers.contains(KeyModifiers::ALT)) =>
                    {
                        input.push('\n');
                    }
                    KeyCode::Enter if !running => {
                        let cmd = input.trim().to_string();
                        input.clear();
                        history_cursor = None;
                        scroll_offset = 0;
                        if cmd.is_empty() {
                            continue;
                        }
                        input_history.push(cmd.clone());
                        if cmd == "/quit" || cmd == "/exit" {
                            break;
                        }
                        if cmd.starts_with('/') {
                            if let Some(s) = session_slot.as_mut() {
                                if let Some(rest) = cmd.strip_prefix("/skill ") {
                                    let mut it = rest.splitn(2, ' ');
                                    let name = it.next().unwrap_or("").trim();
                                    let extra = it.next().unwrap_or("").trim();
                                    if let Some(body) = load_skill_body(&s.workspace, name) {
                                        let prompt = if extra.is_empty() {
                                            format!("<skill name=\"{name}\">\n{body}\n</skill>\nFollow this skill.")
                                        } else {
                                            format!("<skill name=\"{name}\">\n{body}\n</skill>\n{extra}")
                                        };
                                        lines.push(UiLine::User(format!("/skill {name} {extra}")));
                                        if let Some(mut sess) = session_slot.take() {
                                            running = true;
                                            cancel_flag = Arc::new(AtomicBool::new(false));
                                            let ev_t = ev_tx.clone();
                                            let d_tx = done_tx.clone();
                                            let r_tx = ret_tx.clone();
                                            let cf = cancel_flag.clone();
                                            tokio::spawn(async move {
                                                let r = sess.run_turn(&prompt, &ev_t, cf).await;
                                                let _ = r_tx.send(sess);
                                                let _ = d_tx.send(r);
                                            });
                                        }
                                        continue;
                                    }
                                } else if let Some(custom) = load_custom_command(&s.workspace, &cmd) {
                                    lines.push(UiLine::User(cmd.clone()));
                                    if let Some(mut sess) = session_slot.take() {
                                        running = true;
                                        cancel_flag = Arc::new(AtomicBool::new(false));
                                        let ev_t = ev_tx.clone();
                                        let d_tx = done_tx.clone();
                                        let r_tx = ret_tx.clone();
                                        let cf = cancel_flag.clone();
                                        tokio::spawn(async move {
                                            let r = sess.run_turn(&custom, &ev_t, cf).await;
                                            let _ = r_tx.send(sess);
                                            let _ = d_tx.send(r);
                                        });
                                    }
                                    continue;
                                }
                                let out = handle_async_slash(&cmd, s, &catalog).await;
                                lines.push(UiLine::System(out));
                            }
                            continue;
                        }
                        lines.push(UiLine::User(cmd.clone()));
                        if let Some(mut s) = session_slot.take() {
                            running = true;
                            cancel_flag = Arc::new(AtomicBool::new(false));
                            let ev_t = ev_tx.clone();
                            let d_tx = done_tx.clone();
                            let r_tx = ret_tx.clone();
                            let cf = cancel_flag.clone();
                            tokio::spawn(async move {
                                let r = s.run_turn(&cmd, &ev_t, cf).await;
                                let _ = r_tx.send(s);
                                let _ = d_tx.send(r);
                            });
                        }
                    }
                    KeyCode::Backspace if !running => {
                        input.pop();
                    }
                    KeyCode::Char(c) if !running => {
                        input.push(c);
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(s) = session_slot {
        *session = s;
    }
    Ok(())
}

fn replace_last_at_token(input: &mut String, chosen: &str) {
    if let Some(idx) = input.rfind('@') {
        input.truncate(idx);
        input.push_str(chosen);
        input.push(' ');
    }
}

fn flush_stream(buf: &mut String, lines: &mut Vec<UiLine>) {
    if !buf.trim().is_empty() {
        lines.push(UiLine::Assistant(std::mem::take(buf)));
    } else {
        buf.clear();
    }
}

fn render_markdown(text: &str) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut in_code = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            out.push(Line::from(Span::styled(
                raw.to_string(),
                Style::default().fg(Color::DarkGray),
            )));
            continue;
        }
        if in_code {
            let style = if trimmed.starts_with('+') && !trimmed.starts_with("+++") {
                Style::default().fg(Color::Green)
            } else if trimmed.starts_with('-') && !trimmed.starts_with("---") {
                Style::default().fg(Color::Red)
            } else if trimmed.starts_with("@@") {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::Gray)
            };
            out.push(Line::from(Span::styled(raw.to_string(), style)));
            continue;
        }
        if trimmed.starts_with('#') {
            out.push(Line::from(Span::styled(
                raw.to_string(),
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            )));
        } else {
            out.push(Line::from(raw.to_string()));
        }
    }
    out
}

fn render_ui_line(line: &UiLine) -> Vec<Line<'static>> {
    match line {
        UiLine::User(s) => s
            .lines()
            .enumerate()
            .map(|(i, l)| {
                let prefix = if i == 0 { "> " } else { "  " };
                Line::from(Span::styled(
                    format!("{prefix}{l}"),
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ))
            })
            .collect(),
        UiLine::Assistant(s) => render_markdown(s),
        UiLine::Tool(s) => vec![Line::from(Span::styled(
            s.clone(),
            Style::default().fg(Color::DarkGray),
        ))],
        UiLine::System(s) => s
            .lines()
            .map(|l| Line::from(Span::styled(l.to_string(), Style::default().fg(Color::Green))))
            .collect(),
        UiLine::Warning(s) => vec![Line::from(Span::styled(
            s.clone(),
            Style::default().fg(Color::Yellow),
        ))],
    }
}

async fn handle_async_slash(
    cmd: &str,
    session: &mut AgentSession,
    catalog: &ModelCatalog,
) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts[0] {
        "/worker" => {
            if let Some(ref w) = session.worker {
                let st = w.probe_status().await;
                format!(
                    "Worker: {} @ {} ctx\nLoaded: {} | GPU: {:.0}% ({:.1}/{:.1} GB)\n{}",
                    st.model,
                    st.context_length,
                    st.loaded,
                    st.gpu_percent,
                    st.size_vram_bytes as f64 / 1e9,
                    st.size_bytes as f64 / 1e9,
                    st.note
                )
            } else {
                "Worker: disabled".to_string()
            }
        }
        "/compact" => match session.compact().await {
            Some(o) => format!(
                "Compacted {} older messages into summary (kept {} recent).",
                o.compacted_count, o.kept_count
            ),
            None => "History is too short to compact.".to_string(),
        },
        "/rewind" => match parts.get(1).copied() {
            Some("list") => {
                let cps = session.checkpoints.list();
                if cps.is_empty() {
                    "No checkpoints recorded yet.".to_string()
                } else {
                    cps.into_iter()
                        .map(|(t, p, f)| format!("  turn {t}: \"{p}\" ({f} file(s) touched)"))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            Some(n) => match n.parse::<usize>() {
                Ok(turn) => session.rewind(Some(turn)).unwrap_or_else(|e| format!("Rewind error: {e}")),
                Err(_) => "Usage: /rewind [turn_number | list]".to_string(),
            },
            None => session.rewind(None).unwrap_or_else(|e| format!("Rewind error: {e}")),
        },
        "/resume" => match parts.get(1).copied() {
            None | Some("list") => match SessionStore::list_recent(&session.workspace) {
                Ok(list) if !list.is_empty() => list
                    .into_iter()
                    .take(8)
                    .map(|x| format!("  {} [{}] {}", x.id, x.model, x.preview))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => "No saved sessions.".to_string(),
            },
            Some(id) => match SessionStore::open_existing(&session.workspace, id) {
                Ok((st, msgs)) => {
                    let count = msgs.len();
                    session.context.replace_history(msgs);
                    session.session_store = Some(st);
                    format!("Resumed session `{id}` ({count} messages).")
                }
                Err(e) => format!("Failed to resume `{id}`: {e}"),
            },
        },
        _ => handle_slash_command(cmd, session, catalog),
    }
}

fn handle_slash_command(cmd: &str, session: &mut AgentSession, catalog: &ModelCatalog) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts[0] {
        "/help" => "/help /clear /model <name> /mode <auto|ask|plan> /context /cost /cache /worker /compact /rewind [N|list] /resume [id] /skills /mcp /bg /quit".to_string(),
        "/bg" => session.bg.lock().unwrap().list(),
        "/skills" => {
            let list = discover_skills(&session.workspace);
            if list.is_empty() {
                "No skills found in .isli/skills/, .claude/skills/, or ~/.isli/skills/.".to_string()
            } else {
                list.into_iter()
                    .map(|s| format!("  /skill {} — {}", s.name, s.description))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "/mcp" => format!(
            "MCP deferred tools loaded: {} (exposed via tool_search + mcp_call)",
            session.mcp.tool_count()
        ),
        "/clear" => {
            session.context.clear_history();
            session.checkpoints.clear();
            "Cleared conversation history (static prefix stays cached).".to_string()
        }
        "/model" => {
            if let Some(m) = parts.get(1) {
                let resolved = catalog.resolve(m);
                session.model = resolved.clone();
                format!("Switched Brain model to {} (note: L1 provider cache resets).", resolved.id)
            } else {
                format!("Current Brain model: {}", session.model.id)
            }
        }
        "/mode" => {
            if let Some(m) = parts.get(1) {
                match *m {
                    "auto" => session.mode = AutoMode::Auto,
                    "ask" => session.mode = AutoMode::Ask,
                    "plan" => session.mode = AutoMode::Plan,
                    _ => return "Usage: /mode <auto|ask|plan>".to_string(),
                }
                format!("Mode set to {:?}", session.mode)
            } else {
                format!("Current mode: {:?}", session.mode)
            }
        }
        "/cost" => session.meter.format_cost_report(&session.model.id),
        "/cache" => session.meter.format_cache_report(),
        "/context" => session
            .meter
            .format_context_report(session.context.system_tokens_estimate(), session.context.history().len()),
        other => format!("Unknown command: {other}. Type /help."),
    }
}

fn format_cwd(workspace: &Path, max_len: usize) -> String {
    let raw = workspace.to_string_lossy();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if clean.chars().count() <= max_len {
        return clean.to_string();
    }
    let tail: String = clean
        .chars()
        .rev()
        .take(max_len.saturating_sub(3))
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("...{tail}")
}

fn cycle_mode(mode: AutoMode) -> AutoMode {
    match mode {
        AutoMode::Auto => AutoMode::Ask,
        AutoMode::Ask => AutoMode::Plan,
        AutoMode::Plan => AutoMode::Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_tab_cycles_all_three_modes() {
        let m1 = cycle_mode(AutoMode::Auto);
        assert_eq!(m1, AutoMode::Ask);
        let m2 = cycle_mode(m1);
        assert_eq!(m2, AutoMode::Plan);
        let m3 = cycle_mode(m2);
        assert_eq!(m3, AutoMode::Auto);
    }

    #[test]
    fn formats_and_shortens_windows_unc_cwd() {
        let p = Path::new(r"\\?\X:\Private\ISLI_CLI_BETA");
        assert_eq!(format_cwd(p, 40), r"X:\Private\ISLI_CLI_BETA");
        let short = format_cwd(p, 16);
        assert!(short.starts_with("..."));
        assert!(short.ends_with("ISLI_CLI_BETA"));
    }

    #[test]
    fn matches_slash_command_prefixes() {
        let custom = vec!["/deploy".to_string()];
        let m = matching_slash_commands("/ex", &custom);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, "/exit");
        let m2 = matching_slash_commands("/dep", &custom);
        assert_eq!(m2.len(), 1);
        assert_eq!(m2[0].0, "/deploy");
        assert!(matching_slash_commands("/model deep", &custom).is_empty());
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(v[1])[1]
}
