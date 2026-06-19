use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone)]
pub(super) struct UiMessage {
    pub(super) speaker: Speaker,
    pub(super) content: String,
}

#[derive(Debug, Clone)]
pub(super) struct BedroomMessage {
    pub(super) title: String,
    pub(super) content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Speaker {
    User,
    Assistant,
    System,
    Thinking,
    Tool,
    Error,
}

impl UiMessage {
    pub(super) fn to_lines(&self) -> Vec<Line<'_>> {
        let (label, color) = match self.speaker {
            Speaker::User => ("You", Color::Cyan),
            Speaker::Assistant => ("Rata", Color::Green),
            Speaker::System => ("System", Color::Blue),
            Speaker::Thinking => ("Cook", Color::Yellow),
            Speaker::Tool => ("Tool", Color::Magenta),
            Speaker::Error => ("Error", Color::Red),
        };

        let mut lines = Vec::new();
        for (index, line) in self.content.lines().enumerate() {
            if index == 0 {
                lines.push(Line::from(vec![
                    Span::styled(format!("{label}: "), Style::default().fg(color).bold()),
                    Span::raw(line),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::raw("      "),
                    Span::styled(line, Style::default().fg(Self::content_color(self.speaker))),
                ]));
            }
        }
        if lines.is_empty() {
            lines.push(Line::from(vec![
                Span::styled(format!("{label}: "), Style::default().fg(color).bold()),
                Span::styled("(empty)", Style::default().fg(Color::DarkGray)),
            ]));
        }
        lines
    }

    pub(super) fn visual_line_count(&self, width: usize) -> usize {
        let label = self.label();
        let mut total = 0usize;
        for (index, line) in self.content.lines().enumerate() {
            let text = if index == 0 {
                format!("{label}: {line}")
            } else {
                format!("      {line}")
            };
            total += wrapped_line_count(&text, width);
        }
        if total == 0 {
            wrapped_line_count(&format!("{label}: (empty)"), width)
        } else {
            total
        }
    }

    fn content_color(speaker: Speaker) -> Color {
        match speaker {
            Speaker::User => Color::White,
            Speaker::Assistant => Color::Gray,
            Speaker::System => Color::DarkGray,
            Speaker::Thinking => Color::Yellow,
            Speaker::Tool => Color::Magenta,
            Speaker::Error => Color::Red,
        }
    }

    fn label(&self) -> &'static str {
        match self.speaker {
            Speaker::User => "You",
            Speaker::Assistant => "Rata",
            Speaker::System => "System",
            Speaker::Thinking => "Cook",
            Speaker::Tool => "Tool",
            Speaker::Error => "Error",
        }
    }
}

impl BedroomMessage {
    pub(super) fn to_lines(&self) -> Vec<Line<'_>> {
        let mut lines = vec![Line::from(vec![Span::styled(
            format!("bedroom / {}", self.title),
            Style::default().fg(Color::Magenta).bold(),
        )])];
        for line in self.content.lines() {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(line, Style::default().fg(Color::Gray)),
            ]));
        }
        lines
    }

    pub(super) fn visual_line_count(&self, width: usize) -> usize {
        let mut total = wrapped_line_count(&format!("bedroom / {}", self.title), width);
        for line in self.content.lines() {
            total += wrapped_line_count(&format!("  {line}"), width);
        }
        total.max(1)
    }
}

pub(super) fn wrapped_line_count(text: &str, width: usize) -> usize {
    textwrap::wrap(text, width).len().max(1)
}
