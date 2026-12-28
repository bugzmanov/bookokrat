use crate::inputs::KeySeq;
use crate::main_app::VimNavMotions;
use crate::parsing::html_to_markdown::{HtmlToMarkdownConverter, extract_chapter_title};
use crate::parsing::markdown_renderer::MarkdownRenderer;
use crate::parsing::toc_parser::TocParser;
use crate::table_of_contents::TocItem;
use crate::theme::current_theme;
use crate::widget::popup::Popup;
use anyhow::Result;
use epub::doc::EpubDoc;
use log::{debug, error};
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use std::collections::HashMap;
use std::io::{Read, Seek};

/// URL-decode percent-encoded characters in a string (e.g., %27 -> ')
fn percent_decode(input: &str) -> String {
    // Collect the decoded bytes: a non-ASCII character is percent-encoded as
    // several UTF-8 bytes (e.g. %C3%A9 -> é), which only form a char together.
    // If they are not valid UTF-8 (e.g. a Latin-1 %E9), fall back to mapping
    // each decoded byte to its own char, as this function used to.
    let mut bytes = Vec::with_capacity(input.len());
    let mut latin1 = String::with_capacity(input.len());
    let mut chars = input.chars();

    while let Some(c) = chars.next() {
        if c == '%' {
            let mut ahead = chars.clone();
            if let (Some(hi), Some(lo)) = (
                ahead.next().and_then(|h| h.to_digit(16)),
                ahead.next().and_then(|l| l.to_digit(16)),
            ) {
                let byte = (hi * 16 + lo) as u8;
                bytes.push(byte);
                latin1.push(char::from(byte));
                chars = ahead;
                continue;
            }
        }
        // Not a valid %XX sequence: keep the character as-is
        bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        latin1.push(c);
    }

    String::from_utf8(bytes).unwrap_or(latin1)
}

pub struct BookStat {
    chapter_stats: Vec<ChapterStat>,
    list_state: ListState,
    visible: bool,
    terminal_size: (u16, u16),
    last_popup_area: Option<Rect>,
    stat_unit: StatUnit,
    current_stat_index: Option<usize>,
}

#[derive(Clone, Debug)]
struct ChapterStat {
    title: String,
    count: usize,
    chapter_index: usize, // The spine index in the EPUB
}

#[derive(Clone, Copy, Debug)]
enum StatUnit {
    Screens,
    #[cfg(feature = "pdf")]
    Pages,
}

impl StatUnit {
    fn format_count(self, count: usize) -> String {
        match self {
            StatUnit::Screens => {
                if count == 1 {
                    "1 screen".to_string()
                } else {
                    format!("{count} screens")
                }
            }
            #[cfg(feature = "pdf")]
            StatUnit::Pages => {
                if count == 1 {
                    "1 page".to_string()
                } else {
                    format!("{count} pages")
                }
            }
        }
    }
}

pub enum BookStatAction {
    JumpToChapter { chapter_index: usize },
    Close,
}

impl Default for BookStat {
    fn default() -> Self {
        Self::new()
    }
}

impl BookStat {
    pub fn new() -> Self {
        Self {
            chapter_stats: Vec::new(),
            list_state: ListState::default(),
            visible: false,
            terminal_size: (80, 24),
            last_popup_area: None,
            stat_unit: StatUnit::Screens,
            current_stat_index: None,
        }
    }

    pub fn calculate_stats<R: Read + Seek>(
        &mut self,
        epub: &mut EpubDoc<R>,
        terminal_size: (u16, u16),
    ) -> Result<()> {
        self.terminal_size = terminal_size;
        self.chapter_stats.clear();
        self.stat_unit = StatUnit::Screens;

        let popup_height = terminal_size.1.saturating_sub(4) as usize;
        let text_width = terminal_size.0.saturating_sub(6) as usize;
        let lines_per_screen = popup_height.saturating_sub(4);

        let toc = TocParser::parse_toc_structure(epub);
        let toc_title_map = Self::build_toc_title_map(&toc);

        let original_chapter = epub.get_current_chapter();
        let num_chapters = epub.spine.len();

        for idx in 0..num_chapters {
            if !epub.set_current_chapter(idx) {
                continue;
            }

            let content = match epub.get_current_str() {
                Some((content, _)) => content,
                None => {
                    error!("BookStat: Failed to get content for spine index {idx}");
                    continue;
                }
            };

            let title = self
                .resolve_spine_title(epub, idx, &toc_title_map, &content)
                .unwrap_or_else(|| format!("Chapter {}", idx + 1));

            self.add_chapter_stat(&title, &content, text_width, lines_per_screen, idx);
        }

        epub.set_current_chapter(original_chapter);
        self.select_stat_for_position(original_chapter);

        debug!("Chapter stats: {:?}", self.chapter_stats);

        Ok(())
    }

    #[cfg(feature = "pdf")]
    pub fn calculate_pdf_stats(
        &mut self,
        toc_entries: &[crate::pdf::TocEntry],
        page_count: usize,
        page_numbers: &crate::pdf::PageNumberTracker,
        terminal_size: (u16, u16),
        current_page: usize,
    ) -> Result<()> {
        use crate::pdf::TocTarget;

        self.terminal_size = terminal_size;
        self.chapter_stats.clear();
        self.stat_unit = StatUnit::Pages;

        if page_count == 0 {
            self.select_stat_for_position(current_page);
            return Ok(());
        }

        let mut resolved_entries: Vec<(String, usize, usize)> = Vec::new();
        for entry in toc_entries {
            let page = match &entry.target {
                TocTarget::InternalPage(page) => Some(*page),
                TocTarget::PrintedPage(printed) => page_numbers
                    .map_printed_to_pdf(*printed, page_count)
                    .or_else(|| printed.checked_sub(1)),
                TocTarget::External(_) => None,
            };

            if let Some(page) = page {
                resolved_entries.push((entry.title.clone(), entry.level, page));
            }
        }

        let has_level_one = resolved_entries.iter().any(|(_, level, _)| *level == 1);
        let target_level = if has_level_one { 1 } else { 0 };
        let anchors: Vec<(String, usize)> = resolved_entries
            .into_iter()
            .filter(|(_, level, _)| *level == target_level)
            .map(|(title, _, page)| (title, page))
            .collect();

        for (idx, (title, start_page)) in anchors.iter().enumerate() {
            if *start_page >= page_count {
                continue;
            }

            let mut end_page = if let Some((_, next_start)) = anchors.get(idx + 1) {
                *next_start
            } else {
                page_count
            };

            if end_page <= *start_page {
                end_page = (*start_page + 1).min(page_count);
            } else {
                end_page = end_page.min(page_count);
            }

            let pages = end_page.saturating_sub(*start_page).max(1);

            self.chapter_stats.push(ChapterStat {
                title: title.clone(),
                count: pages,
                chapter_index: *start_page,
            });
        }

        self.select_stat_for_position(current_page);

        debug!("PDF chapter stats: {:?}", self.chapter_stats);

        Ok(())
    }

    /// Build a flat map from resource path suffix → TOC title by recursively walking the TOC.
    /// Strips anchors from hrefs (e.g. "ch1.xhtml#section" → "ch1.xhtml") since spine items
    /// don't have anchors. When multiple TOC entries map to the same file, the first one wins.
    fn build_toc_title_map(items: &[TocItem]) -> HashMap<String, String> {
        let mut map = HashMap::new();
        Self::collect_toc_titles(items, &mut map);
        map
    }

    fn collect_toc_titles(items: &[TocItem], map: &mut HashMap<String, String>) {
        for item in items {
            match item {
                TocItem::Chapter { title, href, .. } => {
                    let stripped = Self::strip_anchor(href);
                    let decoded = percent_decode(&stripped);
                    map.entry(decoded).or_insert_with(|| title.clone());
                }
                TocItem::Section {
                    title,
                    href,
                    children,
                    ..
                } => {
                    if let Some(href_str) = href {
                        let stripped = Self::strip_anchor(href_str);
                        let decoded = percent_decode(&stripped);
                        map.entry(decoded).or_insert_with(|| title.clone());
                    }
                    Self::collect_toc_titles(children, map);
                }
            }
        }
    }

    fn strip_anchor(href: &str) -> String {
        match href.find('#') {
            Some(pos) => href[..pos].to_string(),
            None => href.to_string(),
        }
    }

    /// Resolve a title for a spine item by looking up the TOC map, then falling back
    /// to extracting a title from the HTML content.
    fn resolve_spine_title<R: Read + Seek>(
        &self,
        epub: &EpubDoc<R>,
        spine_index: usize,
        toc_title_map: &HashMap<String, String>,
        content: &str,
    ) -> Option<String> {
        if let Some(spine_item) = epub.spine.get(spine_index)
            && let Some(resource) = epub.resources.get(&spine_item.idref)
        {
            let path_str = resource.path.to_string_lossy();
            // Try matching against TOC entries by path suffix
            for (toc_href, title) in toc_title_map {
                if path_str.ends_with(toc_href.as_str()) || toc_href.ends_with(&*path_str) {
                    return Some(title.clone());
                }
            }
        }

        // Fallback: extract title from HTML content
        if let Some(title) = extract_chapter_title(content) {
            return Some(title);
        }

        // Last resort: use the spine idref
        epub.spine.get(spine_index).map(|item| item.idref.clone())
    }

    fn add_chapter_stat(
        &mut self,
        title: &str,
        content: &str,
        text_width: usize,
        lines_per_screen: usize,
        chapter_index: usize,
    ) {
        let mut converter = HtmlToMarkdownConverter::new();
        let document = converter.convert(content);

        let renderer = MarkdownRenderer::new();
        let rendered_text = renderer.render(&document);

        let screens = self.calculate_screens(&rendered_text, text_width, lines_per_screen);

        self.chapter_stats.push(ChapterStat {
            title: title.to_string(),
            count: screens,
            chapter_index,
        });
    }

    fn calculate_screens(&self, text: &str, width: usize, lines_per_screen: usize) -> usize {
        if lines_per_screen == 0 || width == 0 {
            return 0;
        }

        let mut total_lines = 0;

        for line in text.lines() {
            if line.is_empty() {
                total_lines += 1;
            } else {
                // Calculate wrapped lines
                let line_length = line.chars().count();
                let wrapped_lines = line_length.div_ceil(width);
                total_lines += wrapped_lines.max(1);
            }
        }

        // Calculate number of screens
        total_lines.div_ceil(lines_per_screen)
    }

    fn select_stat_for_position(&mut self, position: usize) {
        let Some((idx, _)) = self
            .chapter_stats
            .iter()
            .enumerate()
            .rev()
            .find(|(_, stat)| stat.chapter_index <= position)
            .or_else(|| self.chapter_stats.iter().enumerate().next())
        else {
            self.list_state.select(None);
            self.current_stat_index = None;
            *self.list_state.offset_mut() = 0;
            return;
        };

        self.current_stat_index = Some(idx);
        self.list_state.select(Some(idx));
        self.ensure_selected_visible(Self::visible_item_count_for_terminal_height(
            self.terminal_size.1,
        ));
    }

    fn visible_item_count_for_terminal_height(terminal_height: u16) -> usize {
        terminal_height.saturating_sub(4).min(30).saturating_sub(2) as usize
    }

    fn ensure_selected_visible(&mut self, visible_items: usize) {
        let Some(selected) = self.list_state.selected() else {
            return;
        };

        if visible_items == 0 {
            *self.list_state.offset_mut() = selected;
            return;
        }

        let current_offset = self.list_state.offset();
        let max_offset = self.chapter_stats.len().saturating_sub(visible_items);
        let new_offset = if selected < current_offset {
            selected
        } else if selected >= current_offset.saturating_add(visible_items) {
            selected.saturating_sub(visible_items.saturating_sub(1))
        } else {
            current_offset
        };

        *self.list_state.offset_mut() = new_offset.min(max_offset);
    }

    pub fn show(&mut self) {
        self.visible = true;
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    /// Get the actual EPUB chapter index of the currently selected chapter
    pub fn get_selected_chapter_index(&self) -> Option<usize> {
        self.list_state
            .selected()
            .and_then(|idx| self.chapter_stats.get(idx).map(|stat| stat.chapter_index))
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        if !self.visible {
            return;
        }

        // Calculate popup dimensions
        let popup_width = area.width.saturating_sub(10).min(80);
        let popup_height = area.height.saturating_sub(4).min(30);

        let popup_area = Rect {
            x: (area.width.saturating_sub(popup_width)) / 2,
            y: (area.height.saturating_sub(popup_height)) / 2,
            width: popup_width,
            height: popup_height,
        };

        self.last_popup_area = Some(popup_area);
        self.ensure_selected_visible(popup_height.saturating_sub(2) as usize);

        // Clear background
        frame.render_widget(Clear, popup_area);

        // Calculate cumulative percentages
        let total_screens: usize = self.chapter_stats.iter().map(|s| s.count).sum();
        let mut cumulative_screens = 0;

        // Create the list items
        let items: Vec<ListItem> = if self.chapter_stats.is_empty() {
            // Show a message if no chapters found
            vec![ListItem::new(vec![Line::from(vec![Span::styled(
                "No chapters found. Processing...",
                Style::default().fg(current_theme().base_0a),
            )])])]
        } else {
            // Available width inside the popup (borders=2, highlight symbol "» "=2)
            let inner_width = popup_width.saturating_sub(4) as usize;

            self.chapter_stats
                .iter()
                .enumerate()
                .map(|(idx, stat)| {
                    let is_current = self.current_stat_index == Some(idx);
                    let percentage = if total_screens > 0 {
                        (cumulative_screens * 100) / total_screens
                    } else {
                        0
                    };

                    cumulative_screens += stat.count;
                    let count_text = self.stat_unit.format_count(stat.count);
                    let count_suffix = format!(" [{count_text}]");
                    let prefix = format!("{percentage:3}% ");
                    let marker = if is_current { "* " } else { "  " };

                    // Truncate title so the full line fits within inner_width
                    let title_clean = stat.title.replace('\n', " ");
                    let overhead = marker.chars().count()
                        + prefix.chars().count()
                        + count_suffix.chars().count();
                    let max_title = inner_width.saturating_sub(overhead);
                    let title_chars: Vec<char> = title_clean.chars().collect();
                    let title = if title_chars.len() > max_title {
                        let truncated: String =
                            title_chars[..max_title.saturating_sub(1)].iter().collect();
                        format!("{truncated}…")
                    } else {
                        title_clean
                    };
                    let marker_style = if is_current {
                        Style::default()
                            .fg(current_theme().base_0a)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(current_theme().base_03)
                    };
                    let title_style = if is_current {
                        Style::default()
                            .fg(current_theme().base_0a)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };

                    let content = vec![Line::from(vec![
                        Span::styled(marker, marker_style),
                        Span::styled(prefix, Style::default().fg(current_theme().base_03)),
                        Span::styled(title, title_style),
                        Span::styled(count_suffix, Style::default().fg(current_theme().base_0c)),
                    ])];

                    ListItem::new(content)
                })
                .collect()
        };

        // Create the list widget
        let list = List::new(items)
            .block(
                Block::default()
                    .title(" Chapter Statistics ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(current_theme().popup_border_color()))
                    .style(Style::default().bg(current_theme().base_00)),
            )
            .highlight_style(
                Style::default()
                    .bg(current_theme().base_02)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("» ");

        // Render the list
        frame.render_stateful_widget(list, popup_area, &mut self.list_state);

        // Add help text at the bottom
        let help_text =
            "j/k/Scroll: Navigate | Enter/DblClick: Jump | G/gg: Bottom/Top | Esc: Close";
        let help = Paragraph::new(help_text)
            .style(Style::default().fg(current_theme().base_03))
            .alignment(Alignment::Center);

        let help_area = Rect {
            x: popup_area.x,
            y: popup_area.y + popup_area.height - 1,
            width: popup_area.width,
            height: 1,
        };

        frame.render_widget(help, help_area);
    }

    pub fn handle_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        key_seq: &mut KeySeq,
    ) -> Option<BookStatAction> {
        use crate::keybindings::action::Action;
        use crate::keybindings::context::KeyContext;
        use crate::keybindings::keymap::LookupResult;
        use crate::keybindings::notation::key_event_to_input;

        let input = key_event_to_input(&key);
        let km = crate::keybindings::keymap();

        let mut prospective: Vec<_> = key_seq.keys().iter().map(key_event_to_input).collect();
        prospective.push(input);

        match km.lookup(KeyContext::PopupStats, &prospective) {
            LookupResult::Found(action) => {
                key_seq.clear();
                match action {
                    Action::MoveDown => {
                        self.handle_j();
                        None
                    }
                    Action::MoveUp => {
                        self.handle_k();
                        None
                    }
                    Action::GoTop => {
                        self.handle_gg();
                        None
                    }
                    Action::GoBottom => {
                        self.handle_upper_g();
                        None
                    }
                    Action::ScrollHalfDown => {
                        self.handle_ctrl_d();
                        None
                    }
                    Action::ScrollHalfUp => {
                        self.handle_ctrl_u();
                        None
                    }
                    Action::ScrollPageDown => {
                        self.handle_ctrl_f();
                        None
                    }
                    Action::ScrollPageUp => {
                        self.handle_ctrl_b();
                        None
                    }
                    Action::Cancel => Some(BookStatAction::Close),
                    Action::Select => Some(BookStatAction::JumpToChapter {
                        chapter_index: self.get_selected_chapter_index().unwrap_or(0),
                    }),
                    _ => None,
                }
            }
            LookupResult::Prefix => {
                key_seq.push(key);
                None
            }
            LookupResult::NoMatch => {
                if !key_seq.is_empty() {
                    key_seq.clear();
                    return self.handle_key(key, key_seq);
                }
                None
            }
        }
    }

    /// Handle mouse click at the given position
    /// Returns true if an item was clicked (for double-click detection)
    pub fn handle_mouse_click(&mut self, x: u16, y: u16) -> bool {
        debug!("BookStat: Mouse click at ({x}, {y})");

        if let Some(popup_area) = self.last_popup_area {
            debug!(
                "BookStat: Popup area: x={}, y={}, w={}, h={}",
                popup_area.x, popup_area.y, popup_area.width, popup_area.height
            );

            // Check if click is within the popup area
            if x >= popup_area.x
                && x < popup_area.x + popup_area.width
                && y > popup_area.y
                && y < popup_area.y + popup_area.height.saturating_sub(2)
            {
                // Calculate which item was clicked
                // Account for the border (1 line at top)
                let relative_y = y.saturating_sub(popup_area.y).saturating_sub(1);

                // Get the current scroll offset from the list state
                let offset = self.list_state.offset();

                // Calculate the actual index in the list
                let new_index = offset + relative_y as usize;

                debug!(
                    "BookStat: relative_y={}, offset={}, new_index={}, items_len={}",
                    relative_y,
                    offset,
                    new_index,
                    self.chapter_stats.len()
                );

                if new_index < self.chapter_stats.len() {
                    self.list_state.select(Some(new_index));
                    debug!("BookStat: Selected item at index {new_index}");
                    return true;
                }
            } else {
                debug!("BookStat: Click outside popup area");
            }
        } else {
            debug!("BookStat: No popup area set");
        }
        false
    }
}

impl Popup for BookStat {
    fn get_last_popup_area(&self) -> Option<Rect> {
        self.last_popup_area
    }
}

impl VimNavMotions for BookStat {
    fn handle_h(&mut self) {
        // No horizontal movement in list
    }

    fn handle_j(&mut self) {
        let current = self.list_state.selected().unwrap_or(0);
        let max_pos = self.chapter_stats.len().saturating_sub(1);
        let new_pos = (current + 1).min(max_pos);
        self.list_state.select(Some(new_pos));
    }

    fn handle_k(&mut self) {
        let current = self.list_state.selected().unwrap_or(0);
        let new_pos = current.saturating_sub(1);
        self.list_state.select(Some(new_pos));
    }

    fn handle_l(&mut self) {
        // No horizontal movement in list
    }

    fn handle_ctrl_d(&mut self) {
        let half_height = self.popup_height(10) / 2;
        self.list_state.scroll_down_by(half_height);
    }

    fn handle_ctrl_u(&mut self) {
        let half_height = self.popup_height(10) / 2;
        self.list_state.scroll_up_by(half_height);
    }

    fn handle_ctrl_f(&mut self) {
        self.list_state.scroll_down_by(self.popup_height(20));
        if let Some(selected) = self.list_state.selected() {
            *self.list_state.offset_mut() = selected;
        }
    }

    fn handle_ctrl_b(&mut self) {
        self.list_state.scroll_up_by(self.popup_height(20));
        if let Some(selected) = self.list_state.selected() {
            *self.list_state.offset_mut() = selected;
        }
    }

    fn handle_gg(&mut self) {
        if !self.chapter_stats.is_empty() {
            self.list_state.select(Some(0));
        }
    }

    fn handle_upper_g(&mut self) {
        if !self.chapter_stats.is_empty() {
            self.list_state.select(Some(self.chapter_stats.len() - 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::percent_decode;

    #[test]
    fn percent_decode_decodes_multibyte_utf8() {
        assert_eq!(percent_decode("it%27s.xhtml"), "it's.xhtml");
        assert_eq!(
            percent_decode("%E7%AC%AC%E4%B8%80%E7%AB%A0.xhtml"),
            "第一章.xhtml"
        );
        assert_eq!(percent_decode("caf%E9.xhtml"), "café.xhtml");
        assert_eq!(percent_decode("100%.xhtml"), "100%.xhtml");
    }
}
