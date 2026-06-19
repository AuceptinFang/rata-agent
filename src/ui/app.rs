use std::sync::{Arc, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use color_eyre::Result;
use crossterm::event::{self, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use crate::llm::LlmClient;
use crate::proactive::{build_subconscious_tools, load_subconscious_prompts};
use crate::runtime::AgentRuntime;
use crate::skill::SkillRegistry;
use crate::tool::ToolRegistry;

use super::layout::centered_rect;
use super::message::{BedroomMessage, Speaker, UiMessage, wrapped_line_count};
use super::worker::{WorkerEvent, WorkerRequest, run_bedroom_loop, run_worker};

pub struct App<C> {
    request_tx: mpsc::Sender<WorkerRequest>,
    response_rx: mpsc::Receiver<WorkerEvent>,
    input: String,
    character_index: usize,
    input_mode: InputMode,
    messages: Vec<UiMessage>,
    bedroom_messages: Vec<BedroomMessage>,
    status: String,
    pending: bool,
    message_scroll: u16,
    message_view_height: u16,
    message_view_width: u16,
    bedroom_scroll: u16,
    bedroom_view_height: u16,
    bedroom_view_width: u16,
    latest_main_prompt: String,
    prompt_overlay_open: bool,
    prompt_overlay_scroll: u16,
    prompt_overlay_view_height: u16,
    prompt_overlay_view_width: u16,
    input_scroll: u16,
    activity_tick: u8,
    cancel_flag: Arc<AtomicBool>,
    transcript_line_counts: Vec<usize>,
    transcript_line_count_width: u16,
    bedroom_line_counts: Vec<usize>,
    bedroom_line_count_width: u16,
    _marker: std::marker::PhantomData<C>,
}

#[derive(Debug, Clone, Copy)]
enum InputMode {
    Normal,
    Editing,
}

impl<C: LlmClient + Clone + 'static> App<C> {
    pub fn new(
        agent: Arc<AgentRuntime<C>>,
        executor: tokio::runtime::Runtime,
        status: impl Into<String>,
    ) -> Self {
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let cancel_flag = agent.shared_cancel_flag();
        let (
            heartbeat_enabled,
            heartbeat_interval,
            subconscious_llm,
            emotion,
            subconscious_state,
            emotion_path,
            events,
            short_term_max_messages,
        ) = (
            agent.config().heartbeat.enabled,
            Duration::from_secs(agent.config().heartbeat.interval_seconds),
            agent.clone_llm(),
            agent.shared_emotion(),
            agent.subconscious_state(),
            agent.emotion_path(),
            agent.shared_events(),
            agent.config().memory.short_term_max_messages,
        );
        std::thread::spawn({
            let response_tx = response_tx.clone();
            move || run_worker(agent, executor, request_rx, response_tx)
        });
        if heartbeat_enabled {
            // 构造潜意识 ToolRegistry：inner.lua 的 shell 工具 + 原生状态工具
            let mut sub_tools = ToolRegistry::load_lua_file("inner.lua")
                .unwrap_or_else(|error| {
                    eprintln!("failed to load inner.lua: {error:#}; subconscious tools limited");
                    ToolRegistry::default()
                });
            for native in build_subconscious_tools(
                emotion.clone(),
                subconscious_state.clone(),
                emotion_path.clone(),
            ) {
                if let Err(error) = sub_tools.register_native(native) {
                    eprintln!("failed to register subconscious native tool: {error:#}");
                }
            }
            // 加载潜意识 day/night skill 全文作系统提示词
            let prompts = SkillRegistry::load_from_dir("skills")
                .map(|registry| load_subconscious_prompts(&registry))
                .unwrap_or_else(|error| {
                    eprintln!("failed to load skills for subconscious: {error:#}");
                    load_subconscious_prompts(&SkillRegistry::default())
                });
            std::thread::spawn(move || {
                run_bedroom_loop(
                    events,
                    response_tx,
                    heartbeat_interval,
                    subconscious_llm,
                    emotion,
                    subconscious_state,
                    emotion_path,
                    sub_tools,
                    short_term_max_messages,
                    prompts,
                )
            });
        }

        Self {
            request_tx,
            response_rx,
            input: String::new(),
            input_mode: InputMode::Normal,
            messages: vec![UiMessage {
                speaker: Speaker::System,
                content: "Ready. Press e to edit, Enter to send.".to_string(),
            }],
            bedroom_messages: vec![BedroomMessage {
                title: "bedroom online".to_string(),
                content: "subconscious loop is listening".to_string(),
            }],
            character_index: 0,
            status: status.into(),
            pending: false,
            message_scroll: 0,
            message_view_height: 1,
            message_view_width: 1,
            bedroom_scroll: 0,
            bedroom_view_height: 1,
            bedroom_view_width: 1,
            latest_main_prompt: "No main-agent prompt captured yet. Submit a message first."
                .to_string(),
            prompt_overlay_open: false,
            prompt_overlay_scroll: 0,
            prompt_overlay_view_height: 1,
            prompt_overlay_view_width: 1,
            input_scroll: 0,
            activity_tick: 0,
            cancel_flag,
            transcript_line_counts: Vec::new(),
            transcript_line_count_width: 0,
            bedroom_line_counts: Vec::new(),
            bedroom_line_count_width: 0,
            _marker: std::marker::PhantomData,
        }
    }

    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        loop {
            if self.pending {
                self.activity_tick = self.activity_tick.wrapping_add(1);
            }
            self.collect_worker_responses();
            terminal.draw(|frame| self.render(frame))?;

            if !event::poll(Duration::from_millis(50))? {
                continue;
            }

            if let Some(key) = event::read()?.as_key_press_event() {
                if self.prompt_overlay_open {
                    self.handle_prompt_overlay_key(key.code);
                    continue;
                }

                match self.input_mode {
                    InputMode::Normal => match key.code {
                        KeyCode::Char('e') => {
                            self.input_mode = InputMode::Editing;
                        }
                        KeyCode::Char('p') => {
                            self.prompt_overlay_open = true;
                            self.prompt_overlay_scroll = self
                                .prompt_overlay_scroll
                                .min(self.max_prompt_overlay_scroll());
                        }
                        KeyCode::Char('q') => {
                            return Ok(());
                        }
                        KeyCode::Up | KeyCode::Char('k') => self.scroll_messages_up(1),
                        KeyCode::Down | KeyCode::Char('j') => self.scroll_messages_down(1),
                        KeyCode::PageUp => self.scroll_messages_up(8),
                        KeyCode::PageDown => self.scroll_messages_down(8),
                        KeyCode::Home => self.message_scroll = 0,
                        KeyCode::End => self.scroll_messages_to_bottom(),
                        KeyCode::Char('[') => self.scroll_bedroom_up(1),
                        KeyCode::Char(']') => self.scroll_bedroom_down(1),
                        KeyCode::Char('c')
                            if key.modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            if self.pending {
                                self.cancel_flag.store(true, Ordering::SeqCst);
                                self.status = "Cancelling...".to_string();
                            }
                        }
                        _ => {}
                    },
                    InputMode::Editing if key.kind == KeyEventKind::Press => match key.code {
                        KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            self.submit_message();
                        }
                        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            self.prompt_overlay_open = true;
                            self.prompt_overlay_scroll = self
                                .prompt_overlay_scroll
                                .min(self.max_prompt_overlay_scroll());
                        }
                        KeyCode::Enter => self.submit_message(),
                        KeyCode::Char('[') => self.scroll_bedroom_up(1),
                        KeyCode::Char(']') => self.scroll_bedroom_down(1),
                        KeyCode::Char(to_insert) => self.enter_char(to_insert),
                        KeyCode::Backspace => self.delete_char(),
                        KeyCode::Left => self.move_cursor_left(),
                        KeyCode::Right => self.move_cursor_right(),
                        KeyCode::Up => self.scroll_messages_up(1),
                        KeyCode::Down => self.scroll_messages_down(1),
                        KeyCode::PageUp => self.scroll_messages_up(8),
                        KeyCode::PageDown => self.scroll_messages_down(8),
                        KeyCode::Esc => self.input_mode = InputMode::Normal,
                        _ => {}
                    },
                    InputMode::Editing => {}
                }
            }
        }
    }

    fn submit_message(&mut self) {
        if self.pending {
            self.status = "Waiting for model response...".to_string();
            return;
        }

        let content = self.input.trim().to_string();
        if content.is_empty() {
            return;
        }

        self.messages.push(UiMessage {
            speaker: Speaker::User,
            content: content.clone(),
        });
        self.input.clear();
        self.reset_cursor();
        self.input_scroll = 0;
        self.status = "Waiting for model response...".to_string();
        self.pending = true;
        self.scroll_messages_to_bottom();

        if self
            .request_tx
            .send(WorkerRequest::UserMessage(content))
            .is_err()
        {
            self.pending = false;
            self.status = "Worker stopped. Press e to continue editing.".to_string();
            self.messages.push(UiMessage {
                speaker: Speaker::Error,
                content: "agent worker stopped".to_string(),
            });
        }
    }

    fn collect_worker_responses(&mut self) {
        while let Ok(event) = self.response_rx.try_recv() {
            match event {
                WorkerEvent::Progress(update) => {
                    self.status = update.status;
                    self.messages.push(UiMessage {
                        speaker: update.speaker,
                        content: update.content,
                    });
                    self.scroll_messages_to_bottom();
                }
                WorkerEvent::Bedroom(update) => {
                    self.bedroom_messages.push(BedroomMessage {
                        title: update.title,
                        content: update.content,
                    });
                    self.scroll_bedroom_to_bottom();
                }
                WorkerEvent::PromptSnapshot(prompt) => {
                    self.latest_main_prompt = prompt;
                    self.prompt_overlay_scroll = self
                        .prompt_overlay_scroll
                        .min(self.max_prompt_overlay_scroll());
                }
                WorkerEvent::Complete(response) => {
                    self.pending = false;
                    match response.result {
                        Ok(content) => {
                            self.status =
                                format!("Ready. {} events recorded.", response.event_count);
                            self.messages.push(UiMessage {
                                speaker: Speaker::Assistant,
                                content,
                            });
                            self.scroll_messages_to_bottom();
                        }
                        Err(error) => {
                            let message = error.to_string();
                            self.status = "Error. Press e to continue editing.".to_string();
                            self.messages.push(UiMessage {
                                speaker: Speaker::Error,
                                content: message.clone(),
                            });
                            self.scroll_messages_to_bottom();
                        }
                    }
                }
            }
        }
    }

    fn move_cursor_left(&mut self) {
        let cursor_moved_left = self.character_index.saturating_sub(1);
        self.character_index = self.clamp_cursor(cursor_moved_left);
    }

    fn move_cursor_right(&mut self) {
        let cursor_moved_right = self.character_index.saturating_add(1);
        self.character_index = self.clamp_cursor(cursor_moved_right);
    }

    fn enter_char(&mut self, new_char: char) {
        let index = self.byte_index();
        self.input.insert(index, new_char);
        self.move_cursor_right();
        self.keep_cursor_visible();
    }

    fn byte_index(&self) -> usize {
        self.input
            .char_indices()
            .map(|(i, _)| i)
            .nth(self.character_index)
            .unwrap_or(self.input.len())
    }

    fn delete_char(&mut self) {
        if self.character_index == 0 {
            return;
        }

        let current_index = self.character_index;
        let before_char_to_delete = self.input.chars().take(current_index - 1);
        let after_char_to_delete = self.input.chars().skip(current_index);
        self.input = before_char_to_delete.chain(after_char_to_delete).collect();
        self.move_cursor_left();
        self.keep_cursor_visible();
    }

    fn clamp_cursor(&self, new_cursor_pos: usize) -> usize {
        new_cursor_pos.clamp(0, self.input.chars().count())
    }

    const fn reset_cursor(&mut self) {
        self.character_index = 0;
    }

    fn keep_cursor_visible(&mut self) {
        let cursor_line = self.input[..self.byte_index()]
            .chars()
            .filter(|value| *value == '\n')
            .count() as u16;
        if cursor_line < self.input_scroll {
            self.input_scroll = cursor_line;
        } else if cursor_line > self.input_scroll.saturating_add(2) {
            self.input_scroll = cursor_line.saturating_sub(2);
        }
    }

    fn scroll_messages_up(&mut self, amount: u16) {
        self.message_scroll = self.message_scroll.saturating_sub(amount);
    }

    fn scroll_messages_down(&mut self, amount: u16) {
        self.message_scroll = self
            .message_scroll
            .saturating_add(amount)
            .min(self.max_message_scroll());
    }

    fn scroll_messages_to_bottom(&mut self) {
        self.message_scroll = self.max_message_scroll();
    }

    fn scroll_bedroom_up(&mut self, amount: u16) {
        self.bedroom_scroll = self.bedroom_scroll.saturating_sub(amount);
    }

    fn scroll_bedroom_down(&mut self, amount: u16) {
        self.bedroom_scroll = self
            .bedroom_scroll
            .saturating_add(amount)
            .min(self.max_bedroom_scroll());
    }

    fn scroll_bedroom_to_bottom(&mut self) {
        self.bedroom_scroll = self.max_bedroom_scroll();
    }

    fn handle_prompt_overlay_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Esc | KeyCode::Char('p') => self.prompt_overlay_open = false,
            KeyCode::Up | KeyCode::Char('k') => self.scroll_prompt_overlay_up(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_prompt_overlay_down(1),
            KeyCode::PageUp => self.scroll_prompt_overlay_up(8),
            KeyCode::PageDown => self.scroll_prompt_overlay_down(8),
            KeyCode::Home => self.prompt_overlay_scroll = 0,
            KeyCode::End => self.scroll_prompt_overlay_to_bottom(),
            _ => {}
        }
    }

    fn scroll_prompt_overlay_up(&mut self, amount: u16) {
        self.prompt_overlay_scroll = self.prompt_overlay_scroll.saturating_sub(amount);
    }

    fn scroll_prompt_overlay_down(&mut self, amount: u16) {
        self.prompt_overlay_scroll = self
            .prompt_overlay_scroll
            .saturating_add(amount)
            .min(self.max_prompt_overlay_scroll());
    }

    fn scroll_prompt_overlay_to_bottom(&mut self) {
        self.prompt_overlay_scroll = self.max_prompt_overlay_scroll();
    }

    fn max_message_scroll(&mut self) -> u16 {
        self.transcript_line_count()
            .saturating_sub(self.message_view_height as usize)
            .min(u16::MAX as usize) as u16
    }

    fn transcript_line_count(&mut self) -> usize {
        self.ensure_transcript_line_counts();
        let total: usize = self.transcript_line_counts.iter().sum();
        let separators = self.messages.len().saturating_sub(1);
        total.saturating_add(separators).max(1)
    }

    fn max_bedroom_scroll(&mut self) -> u16 {
        self.bedroom_line_count()
            .saturating_sub(self.bedroom_view_height as usize)
            .min(u16::MAX as usize) as u16
    }

    fn max_prompt_overlay_scroll(&self) -> u16 {
        self.prompt_overlay_line_count()
            .saturating_sub(self.prompt_overlay_view_height as usize)
            .min(u16::MAX as usize) as u16
    }

    fn bedroom_line_count(&mut self) -> usize {
        self.ensure_bedroom_line_counts();
        let total: usize = self.bedroom_line_counts.iter().sum();
        let separators = self.bedroom_messages.len().saturating_sub(1);
        total.saturating_add(separators).max(1)
    }

    fn ensure_transcript_line_counts(&mut self) {
        let width = self.message_view_width;
        if self.transcript_line_count_width == width
            && self.transcript_line_counts.len() == self.messages.len()
        {
            return;
        }
        let w = width.max(1) as usize;
        self.transcript_line_counts = self
            .messages
            .iter()
            .map(|msg| msg.visual_line_count(w))
            .collect();
        self.transcript_line_count_width = width;
    }

    fn ensure_bedroom_line_counts(&mut self) {
        let width = self.bedroom_view_width;
        if self.bedroom_line_count_width == width
            && self.bedroom_line_counts.len() == self.bedroom_messages.len()
        {
            return;
        }
        let w = width.max(1) as usize;
        self.bedroom_line_counts = self
            .bedroom_messages
            .iter()
            .map(|msg| msg.visual_line_count(w))
            .collect();
        self.bedroom_line_count_width = width;
    }

    fn prompt_overlay_line_count(&self) -> usize {
        let content_width = self.prompt_overlay_view_width.max(1) as usize;
        self.latest_main_prompt
            .lines()
            .map(|line| wrapped_line_count(line, content_width))
            .sum::<usize>()
            .max(1)
    }

    fn render(&mut self, frame: &mut Frame) {
        let layout = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(6),
            Constraint::Length(2),
        ]);
        let [header_area, messages_area, input_area, footer_area] = frame.area().layout(&layout);
        let [conversation_area, bedroom_area] = if messages_area.width >= 100 {
            Layout::horizontal([Constraint::Percentage(68), Constraint::Percentage(32)])
                .areas(messages_area)
        } else {
            Layout::vertical([Constraint::Percentage(64), Constraint::Percentage(36)])
                .areas(messages_area)
        };
        let messages_at_bottom = self.message_scroll == self.max_message_scroll();
        let bedroom_at_bottom = self.bedroom_scroll == self.max_bedroom_scroll();

        self.message_view_height = conversation_area.height.saturating_sub(2).max(1);
        self.message_view_width = conversation_area.width.saturating_sub(4).max(1);
        self.bedroom_view_height = bedroom_area.height.saturating_sub(2).max(1);
        self.bedroom_view_width = bedroom_area.width.saturating_sub(4).max(1);

        if messages_at_bottom {
            self.message_scroll = self.max_message_scroll();
        } else {
            self.message_scroll = self.message_scroll.min(self.max_message_scroll());
        }
        if bedroom_at_bottom {
            self.bedroom_scroll = self.max_bedroom_scroll();
        } else {
            self.bedroom_scroll = self.bedroom_scroll.min(self.max_bedroom_scroll());
        }

        self.render_header(frame, header_area);
        self.render_messages(frame, conversation_area);
        self.render_bedroom(frame, bedroom_area);
        self.render_input(frame, input_area);
        self.render_footer(frame, footer_area);

        if self.prompt_overlay_open {
            self.render_prompt_overlay(frame);
        }

        if let (false, InputMode::Editing) = (self.prompt_overlay_open, self.input_mode) {
            self.render_cursor(frame, input_area);
        }
    }

    fn render_header(&self, frame: &mut Frame, area: Rect) {
        let state = if self.pending {
            self.cooking_frame()
        } else {
            "READY"
        };
        let state_color = if self.pending {
            Color::Yellow
        } else {
            Color::Green
        };
        let mode = match self.input_mode {
            InputMode::Normal => "NORMAL",
            InputMode::Editing => "EDIT",
        };
        let title = Line::from(vec![
            Span::styled("rata-agent", Style::default().fg(Color::Cyan).bold()),
            Span::raw("  "),
            Span::styled(state, Style::default().fg(state_color).bold()),
            Span::raw("  "),
            Span::styled(mode, Style::default().fg(Color::Blue)),
        ]);
        let subtitle = Line::from(vec![Span::styled(
            self.status.as_str(),
            Style::default().fg(Color::Gray),
        )]);
        let header = Paragraph::new(Text::from(vec![title, subtitle]))
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .padding(Padding::horizontal(1)),
            )
            .alignment(Alignment::Left);
        frame.render_widget(header, area);
    }

    fn cooking_frame(&self) -> &'static str {
        match (self.activity_tick / 6) % 4 {
            0 => "COOKING",
            1 => "COOKING.",
            2 => "COOKING..",
            _ => "COOKING...",
        }
    }

    fn render_messages(&self, frame: &mut Frame, area: Rect) {
        let title = format!(
            "Transcript {} messages scroll {}",
            self.messages.len(),
            self.message_scroll
        );
        let transcript = Paragraph::new(self.transcript_text())
            .block(
                Block::bordered()
                    .title(title)
                    .border_type(BorderType::Rounded)
                    .padding(Padding::horizontal(1)),
            )
            .scroll((0, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(transcript, area);
    }

    fn render_bedroom(&self, frame: &mut Frame, area: Rect) {
        let title = format!(
            "bedroom {} dreams scroll {}",
            self.bedroom_messages.len(),
            self.bedroom_scroll
        );
        let bedroom = Paragraph::new(self.bedroom_text())
            .block(
                Block::bordered()
                    .title(title)
                    .border_type(BorderType::Rounded)
                    .padding(Padding::horizontal(1)),
            )
            .scroll((0, 0))
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(Color::Gray));
        frame.render_widget(bedroom, area);
    }

    fn render_input(&self, frame: &mut Frame, area: Rect) {
        let title = if self.pending {
            "Input locked while waiting"
        } else {
            "Input"
        };
        let input_content = if self.input.is_empty() {
            Text::from(Line::styled(
                "Press e, then type a message",
                Style::default().fg(Color::DarkGray),
            ))
        } else {
            Text::from(self.input.as_str())
        };
        let input = Paragraph::new(input_content)
            .style(match self.input_mode {
                InputMode::Normal => Style::default().fg(Color::Gray),
                InputMode::Editing => Style::default().fg(Color::White),
            })
            .block(
                Block::bordered()
                    .title(title)
                    .border_type(BorderType::Rounded)
                    .padding(Padding::horizontal(1)),
            )
            .scroll((self.input_scroll, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(input, area);
    }

    fn render_footer(&self, frame: &mut Frame, area: Rect) {
        let help = match self.input_mode {
            InputMode::Normal => Line::from(vec![
                Span::styled("e", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" edit  "),
                Span::styled("q", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" quit  "),
                Span::styled("j/k", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" scroll  "),
                Span::styled("PgUp/PgDn", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" page  "),
                Span::styled("[/]", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" bedroom  "),
                Span::styled("p", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" prompt"),
            ]),
            InputMode::Editing => Line::from(vec![
                Span::styled("Enter", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" send  "),
                Span::styled("Esc", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" normal  "),
                Span::styled("Left/Right", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" cursor  "),
                Span::styled("PgUp/PgDn", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" transcript  "),
                Span::styled("[/]", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" bedroom  "),
                Span::styled("Ctrl+p", Style::default().fg(Color::Yellow).bold()),
                Span::raw(" prompt"),
            ]),
        };
        let footer = Paragraph::new(help)
            .block(Block::default().padding(Padding::horizontal(1)))
            .style(Style::default().fg(Color::Gray));
        frame.render_widget(footer, area);
    }

    fn render_prompt_overlay(&mut self, frame: &mut Frame) {
        let area = centered_rect(frame.area(), 86, 82);
        self.prompt_overlay_view_height = area.height.saturating_sub(2).max(1);
        self.prompt_overlay_view_width = area.width.saturating_sub(4).max(1);
        self.prompt_overlay_scroll = self
            .prompt_overlay_scroll
            .min(self.max_prompt_overlay_scroll());

        frame.render_widget(Clear, area);
        let title = format!(
            "main prompt scroll {}  p/Esc close  j/k PgUp/PgDn",
            self.prompt_overlay_scroll
        );
        let prompt = Paragraph::new(self.latest_main_prompt.as_str())
            .block(
                Block::bordered()
                    .title(title)
                    .border_type(BorderType::Rounded)
                    .padding(Padding::horizontal(1)),
            )
            .scroll((self.prompt_overlay_scroll, 0))
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(Color::Gray));
        frame.render_widget(prompt, area);
    }

    fn render_cursor(&self, frame: &mut Frame, input_area: Rect) {
        let inner_x = input_area.x.saturating_add(2);
        let inner_y = input_area.y.saturating_add(1);
        let width = input_area.width.saturating_sub(4).max(1);
        let (line, column) = self.cursor_visual_position(width as usize);
        let visible_line = line.saturating_sub(self.input_scroll as usize);
        let max_visible_line = input_area.height.saturating_sub(2).saturating_sub(1) as usize;
        #[expect(clippy::cast_possible_truncation)]
        frame.set_cursor_position(Position::new(
            inner_x.saturating_add(column.min(width as usize - 1) as u16),
            inner_y.saturating_add(visible_line.min(max_visible_line) as u16),
        ));
    }

    fn cursor_visual_position(&self, width: usize) -> (usize, usize) {
        let mut line = 0usize;
        let mut column = 0usize;
        for value in self.input[..self.byte_index()].chars() {
            if value == '\n' {
                line += 1;
                column = 0;
                continue;
            }
            column += 1;
            if column >= width {
                line += 1;
                column = 0;
            }
        }
        (line, column)
    }

    fn transcript_text(&self) -> Text<'_> {
        visible_text(
            &self.messages,
            &self.transcript_line_counts,
            self.message_scroll as usize,
            self.message_view_height.max(1) as usize,
            |msg| msg.to_lines(),
        )
    }

    fn bedroom_text(&self) -> Text<'_> {
        visible_text(
            &self.bedroom_messages,
            &self.bedroom_line_counts,
            self.bedroom_scroll as usize,
            self.bedroom_view_height.max(1) as usize,
            |msg| msg.to_lines(),
        )
    }
}

/// 只渲染可见范围内的消息，跳过视口外的 Line/Span 构建
fn visible_text<'a, M>(
    messages: &'a [M],
    line_counts: &[usize],
    scroll: usize,
    view_height: usize,
    mut to_lines: impl FnMut(&'a M) -> Vec<Line<'a>>,
) -> Text<'a> {
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(view_height);
    let mut line_cursor = 0usize;
    let visible_end = scroll.saturating_add(view_height);

    for (index, message) in messages.iter().enumerate() {
        let msg_lines = line_counts[index];
        let separator = if index > 0 { 1 } else { 0 };
        let msg_start = line_cursor + separator;
        let msg_end = msg_start + msg_lines;
        line_cursor = msg_end;

        if msg_end <= scroll {
            continue; // 完全在视口上方
        }
        if msg_start >= visible_end {
            break; // 完全在视口下方，后面的也不用看了
        }

        if index > 0 {
            lines.push(Line::raw(""));
        }

        let message_lines = to_lines(message);
        let skip = scroll.saturating_sub(msg_start);
        let remaining = view_height.saturating_sub(lines.len());
        let take = message_lines.len().saturating_sub(skip).min(remaining);
        lines.extend(message_lines.into_iter().skip(skip).take(take));

        if lines.len() >= view_height {
            break;
        }
    }

    if lines.is_empty() {
        lines.push(Line::raw(""));
    }
    Text::from(lines)
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
