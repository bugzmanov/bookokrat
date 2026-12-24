use crate::theme::current_theme;
use crate::widget::popup::Popup;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

const POPUP_WIDTH: u16 = 60;
const POPUP_HEIGHT: u16 = 7;
const PADDING: u16 = 2;
const LABEL: &str = "Password: ";
const NAME_SUFFIX: &str = " is password-protected.";
const MASK: &str = "•";

#[derive(Debug, PartialEq, Eq)]
pub enum PdfPasswordAction {
    Submit,
    Cancel,
}

pub struct PdfPasswordPopup {
    file_name: String,
    input: String,
    rejected: bool,
    last_popup_area: Option<Rect>,
}

impl PdfPasswordPopup {
    pub fn new(file_name: String) -> Self {
        Self {
            file_name,
            input: String::new(),
            rejected: false,
            last_popup_area: None,
        }
    }

    pub fn password(&self) -> &str {
        &self.input
    }

    /// Empties the field and says that the password did not fit.
    pub fn reject(&mut self) {
        self.input.clear();
        self.rejected = true;
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<PdfPasswordAction> {
        match key.code {
            KeyCode::Esc => return Some(PdfPasswordAction::Cancel),
            KeyCode::Enter if !self.input.is_empty() => return Some(PdfPasswordAction::Submit),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(c) => {
                // Ctrl+Alt is how AltGr arrives on Windows, and it types a character.
                let ctrl_only = key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT);
                if !ctrl_only {
                    self.input.push(c);
                    self.rejected = false;
                } else if c == 'u' {
                    self.input.clear();
                }
            }
            _ => {}
        }
        None
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect) {
        let width = POPUP_WIDTH.min(area.width.saturating_sub(4));
        let height = POPUP_HEIGHT.min(area.height);
        let popup_area = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + (area.height - height) / 2,
            width,
            height,
        };
        self.last_popup_area = Some(popup_area);

        f.render_widget(Clear, popup_area);

        let palette = current_theme();
        let block = Block::default()
            .title(Span::styled(
                " Password required ",
                Style::default()
                    .fg(palette.base_0a)
                    .add_modifier(Modifier::BOLD),
            ))
            .title_bottom(Line::from(" Enter: Unlock  Esc: Cancel ").right_aligned())
            .borders(Borders::ALL)
            .border_style(Style::default().fg(palette.popup_border_color()))
            .style(Style::default().bg(palette.base_00).fg(palette.base_05));
        let inner = block.inner(popup_area);
        f.render_widget(block, popup_area);

        let text_width = inner.width.saturating_sub(PADDING * 2) as usize;
        let pad = " ".repeat(PADDING as usize);

        let name = fit_to_width(
            &self.file_name,
            text_width.saturating_sub(NAME_SUFFIX.chars().count()),
        );
        let mask_room = text_width.saturating_sub(LABEL.chars().count() + 1);
        let mask_len = self.input.chars().count().min(mask_room);

        let error = if self.rejected {
            Span::styled(
                "Incorrect password. Try again.",
                Style::default().fg(palette.base_08),
            )
        } else {
            Span::raw("")
        };

        let lines = vec![
            Line::from(""),
            Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(name, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(NAME_SUFFIX),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(LABEL, Style::default().fg(palette.base_04)),
                Span::styled(
                    MASK.repeat(mask_len),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                // Drawn rather than the terminal's own cursor, which blinks.
                Span::styled(" ", Style::default().bg(palette.base_05)),
            ]),
            Line::from(vec![Span::raw(pad), error]),
        ];
        f.render_widget(Paragraph::new(lines), inner);
    }
}

impl Popup for PdfPasswordPopup {
    fn get_last_popup_area(&self) -> Option<Rect> {
        self.last_popup_area
    }
}

fn fit_to_width(text: &str, max_width: usize) -> String {
    if Line::from(text).width() <= max_width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.pop().is_some() {
        let mut candidate: String = chars.iter().collect();
        candidate.push('…');
        if Line::from(candidate.as_str()).width() <= max_width {
            return candidate;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(popup: &mut PdfPasswordPopup, code: KeyCode) -> Option<PdfPasswordAction> {
        popup.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_text(popup: &mut PdfPasswordPopup, text: &str) {
        for c in text.chars() {
            assert_eq!(press(popup, KeyCode::Char(c)), None);
        }
    }

    #[test]
    fn typed_password_is_submitted_on_enter() {
        let mut popup = PdfPasswordPopup::new("book.pdf".to_string());
        type_text(&mut popup, "sécret 1");
        assert_eq!(popup.password(), "sécret 1");
        assert_eq!(
            press(&mut popup, KeyCode::Enter),
            Some(PdfPasswordAction::Submit)
        );
    }

    #[test]
    fn enter_on_an_empty_field_does_nothing() {
        let mut popup = PdfPasswordPopup::new("book.pdf".to_string());
        assert_eq!(press(&mut popup, KeyCode::Enter), None);
    }

    #[test]
    fn escape_cancels() {
        let mut popup = PdfPasswordPopup::new("book.pdf".to_string());
        type_text(&mut popup, "abc");
        assert_eq!(
            press(&mut popup, KeyCode::Esc),
            Some(PdfPasswordAction::Cancel)
        );
    }

    #[test]
    fn backspace_and_ctrl_u_edit_the_field() {
        let mut popup = PdfPasswordPopup::new("book.pdf".to_string());
        type_text(&mut popup, "abcé");
        press(&mut popup, KeyCode::Backspace);
        assert_eq!(popup.password(), "abc");

        popup.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(popup.password(), "");
    }

    #[test]
    fn control_chords_are_not_typed_but_altgr_characters_are() {
        let mut popup = PdfPasswordPopup::new("book.pdf".to_string());
        popup.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(popup.password(), "");

        popup.handle_key(KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert_eq!(popup.password(), "@");
    }

    #[test]
    fn rejection_clears_the_field_until_typing_resumes() {
        let mut popup = PdfPasswordPopup::new("book.pdf".to_string());
        type_text(&mut popup, "wrong");
        popup.reject();
        assert_eq!(popup.password(), "");
        assert!(popup.rejected);

        type_text(&mut popup, "r");
        assert!(!popup.rejected);
    }

    #[test]
    fn long_names_are_cut_to_the_available_width() {
        assert_eq!(fit_to_width("book.pdf", 20), "book.pdf");
        assert_eq!(fit_to_width("a-very-long-name.pdf", 8), "a-very-…");
        assert_eq!(fit_to_width("中文书名.pdf", 5), "中文…");
        assert_eq!(fit_to_width("book.pdf", 0), "");
    }
}
