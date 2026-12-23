#[cfg(feature = "pdf")]
use crate::book_manager::BookFormat;
use crate::book_manager::{BookInfo, BookManager};
use crate::search::{SearchMode, SearchState, SearchablePanel, find_matches_in_text};
use crate::settings::{BookSortOrder, RuntimeSettings};
use crate::theme::{Base16Palette, theme_background_for};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub struct BookList {
    pub selected: usize,
    pub list_state: ListState,
    book_infos: Vec<BookInfo>,
    search_state: SearchState,
    settings: RuntimeSettings,
}

impl BookList {
    pub fn new(book_manager: &BookManager) -> Self {
        let books = book_manager.get_books();
        let has_files = !books.is_empty();
        let mut list_state = ListState::default();
        if has_files {
            list_state.select(Some(0));
        }

        Self {
            selected: 0,
            list_state,
            book_infos: books,
            search_state: SearchState::new(),
            settings: book_manager.settings.clone(),
        }
    }

    pub fn set_books(&mut self, books: Vec<BookInfo>) {
        // When list changes, reset selection to first item
        // This prevents index pointing to wrong book after filtering
        self.book_infos = books;
        if self.book_infos.is_empty() {
            self.selected = 0;
            self.list_state = ListState::default();
        } else {
            self.selected = 0;
            self.list_state = ListState::default().with_selected(Some(0)).with_offset(0);
        }
        if self.search_state.active {
            let matches =
                find_matches_in_text(&self.search_state.query, &self.get_searchable_content());
            self.search_state.set_matches(matches);
            // set_matches picks a current match from where the cursor was in the old rows.
            self.search_state.current_match_index = None;
        }
    }

    pub fn move_selection_down(&mut self) {
        if self.selected < self.book_infos.len().saturating_sub(1) {
            self.selected += 1;
            self.list_state.select(Some(self.selected));
            // Clear current match when manually navigating so next 'n' finds from new position
            if self.search_state.active && self.search_state.mode == SearchMode::NavigationMode {
                self.search_state.current_match_index = None;
            }
        }
    }

    pub fn move_selection_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
            self.list_state.select(Some(self.selected));
            // Clear current match when manually navigating so next 'n' finds from new position
            if self.search_state.active && self.search_state.mode == SearchMode::NavigationMode {
                self.search_state.current_match_index = None;
            }
        }
    }

    pub fn set_selection_to_index(&mut self, index: usize) {
        self.selected = index;
        self.list_state.select(Some(index));
    }

    pub fn find_book_index_by_path(&self, path: &str) -> Option<usize> {
        self.book_infos.iter().position(|b| b.path == path)
    }

    pub fn scroll_down(&mut self, area_height: u16) {
        if self.book_infos.is_empty() {
            return;
        }

        let visible_height = area_height.saturating_sub(2) as usize; // Account for borders
        let total_items = self.book_infos.len();
        let current_offset = self.list_state.offset();

        let cursor_viewport_pos = self.selected.saturating_sub(current_offset);

        if current_offset + visible_height < total_items {
            let new_offset = current_offset + 1;

            let new_selected = (new_offset + cursor_viewport_pos).min(total_items - 1);

            self.selected = new_selected;
            self.list_state.select(Some(self.selected));
            self.list_state = ListState::default()
                .with_selected(Some(self.selected))
                .with_offset(new_offset);
        } else if self.selected < total_items - 1 {
            self.selected += 1;
            self.list_state.select(Some(self.selected));
        }
    }

    /// Scroll the view up while keeping cursor at same screen position if possible
    pub fn scroll_up(&mut self, area_height: u16) {
        if self.book_infos.is_empty() {
            return;
        }

        let visible_height = area_height.saturating_sub(2) as usize; // Account for borders
        let current_offset = self.list_state.offset();

        let cursor_viewport_pos = self.selected.saturating_sub(current_offset);

        if current_offset > 0 {
            let new_offset = current_offset - 1;
            let new_selected = new_offset + cursor_viewport_pos;

            self.selected = new_selected;
            self.list_state.select(Some(self.selected));
            self.list_state = ListState::default()
                .with_selected(Some(self.selected))
                .with_offset(new_offset);
        } else if self.selected > 0 {
            self.selected -= 1;
            self.list_state.select(Some(self.selected));
        }

        // Keep selection inside the visible viewport when we cannot scroll up further
        if visible_height > 0 {
            let current_offset = self.list_state.offset();
            let max_visible_index = current_offset.saturating_add(visible_height.saturating_sub(1));
            if self.selected > max_visible_index {
                self.selected = max_visible_index.min(self.book_infos.len().saturating_sub(1));
                self.list_state = ListState::default()
                    .with_selected(Some(self.selected))
                    .with_offset(current_offset);
            }
        }
    }

    pub fn get_selected_book(&self) -> Option<&BookInfo> {
        self.book_infos.get(self.selected)
    }

    pub fn book_count(&self) -> usize {
        self.book_infos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.book_infos.is_empty()
    }

    /// Handle mouse click at the given position
    /// Returns true if an item was clicked
    pub fn handle_mouse_click(&mut self, _x: u16, y: u16, area: Rect) -> bool {
        // Account for the border (1 line at top and bottom)
        if y > area.y && y < area.y + area.height - 1 {
            let relative_y = y - area.y - 1; // Subtract 1 for the top border

            // Get the current scroll offset from the list_state
            let offset = self.list_state.offset();

            // Calculate the actual index in the list
            let new_index = offset + relative_y as usize;

            // Check if the click is within the valid range
            if new_index < self.book_infos.len() {
                self.selected = new_index;
                self.list_state.select(Some(new_index));
                return true;
            }
        }
        false
    }

    /// The panel title: the path from the library root to the folder shown,
    /// shortened from the left to fit `room` columns.
    fn location_title(folders: &[String], room: usize) -> String {
        const ROOT: &str = "Books";
        if folders.is_empty() {
            return ROOT.to_string();
        }
        let full = format!("{ROOT}/{}", folders.join("/"));
        if full.width() <= room {
            return full;
        }
        for kept in (1..=folders.len()).rev() {
            let tail = format!("…/{}", folders[folders.len() - kept..].join("/"));
            if tail.width() <= room {
                return tail;
            }
        }

        let mut shortened = String::from("…/");
        let mut used = shortened.width() + 1;
        for ch in folders[folders.len() - 1].chars() {
            used += ch.width().unwrap_or(0);
            if used > room {
                break;
            }
            shortened.push(ch);
        }
        shortened.push('…');
        shortened
    }

    pub fn render(
        &mut self,
        f: &mut Frame,
        area: Rect,
        is_focused: bool,
        palette: &Base16Palette,
        current_book_path: Option<&str>,
        is_calibre_mode: bool,
        is_scanning: bool,
        folders: &[String],
    ) {
        // Get focus-aware colors
        let (text_color, border_color, _bg_color) = palette.get_panel_colors(is_focused);
        let (selection_bg, selection_fg) = palette.get_selection_colors(is_focused);

        // Find index of currently open book by path
        let current_book_index =
            current_book_path.and_then(|path| self.book_infos.iter().position(|b| b.path == path));

        // Create list items
        let mut items: Vec<ListItem> = Vec::new();

        for (idx, book_info) in self.book_infos.iter().enumerate() {
            // Check if this is a PDF or DjVu
            #[cfg(feature = "pdf")]
            let is_pdf = book_info.format == BookFormat::Pdf;
            #[cfg(not(feature = "pdf"))]
            let is_pdf = false;

            #[cfg(feature = "pdf")]
            let is_djvu = book_info.format == BookFormat::Djvu;
            #[cfg(not(feature = "pdf"))]
            let is_djvu = false;

            // Determine base style for this book (PDFs now have same color as EPUBs)
            let base_style = if Some(idx) == current_book_index {
                Style::default().fg(palette.base_08) // Red for currently open book
            } else {
                Style::default().fg(text_color)
            };

            // PDF prefix style (magenta color)
            let pdf_prefix_style = Style::default().fg(palette.base_0e);

            // Check if this item is a search match
            let is_search_match = self.search_state.is_match(idx);
            let is_current_search_match = self.search_state.is_current_match(idx);
            let marker_text = if Some(idx) == current_book_index {
                "* "
            } else {
                ""
            };

            // Build the line with potential search highlights
            let mut content = if self.search_state.active && is_search_match {
                // Find the highlight ranges for this match
                let empty_vec = vec![];
                let highlight_ranges = self
                    .search_state
                    .matches
                    .iter()
                    .find(|m| m.index == idx)
                    .map(|m| &m.highlight_ranges)
                    .unwrap_or(&empty_vec);

                let mut spans = Vec::new();
                spans.push(Span::styled(marker_text, base_style));

                // Add format prefix if this is a PDF or DjVu
                if is_pdf {
                    spans.push(Span::styled("[pdf]", pdf_prefix_style));
                } else if is_djvu {
                    spans.push(Span::styled("[djvu]", pdf_prefix_style));
                }

                let text = &book_info.display_name;

                // Build char-to-byte mapping for proper Unicode handling
                // highlight_ranges contains character indices, not byte indices
                let char_to_byte: Vec<usize> =
                    text.char_indices().map(|(byte_idx, _)| byte_idx).collect();
                let text_byte_len = text.len();

                let mut last_end_char = 0;

                for (start_char, end_char) in highlight_ranges {
                    // Add non-highlighted text before this match
                    if *start_char > last_end_char {
                        let start_byte = char_to_byte.get(last_end_char).copied().unwrap_or(0);
                        let end_byte = char_to_byte
                            .get(*start_char)
                            .copied()
                            .unwrap_or(text_byte_len);
                        spans.push(Span::styled(
                            text[start_byte..end_byte].to_string(),
                            base_style,
                        ));
                    }

                    // Add highlighted match text
                    let highlight_style = if is_current_search_match {
                        // Current match: bright yellow background with black text
                        Style::default().bg(Color::Yellow).fg(Color::Black)
                    } else {
                        // Other matches: dim yellow background
                        Style::default().bg(Color::Rgb(100, 100, 0)).fg(text_color)
                    };

                    let start_byte = char_to_byte.get(*start_char).copied().unwrap_or(0);
                    let end_byte = char_to_byte
                        .get(*end_char)
                        .copied()
                        .unwrap_or(text_byte_len);
                    spans.push(Span::styled(
                        text[start_byte..end_byte].to_string(),
                        highlight_style,
                    ));

                    last_end_char = *end_char;
                }

                // Add remaining non-highlighted text
                let char_count = char_to_byte.len();
                if last_end_char < char_count {
                    let start_byte = char_to_byte
                        .get(last_end_char)
                        .copied()
                        .unwrap_or(text_byte_len);
                    spans.push(Span::styled(text[start_byte..].to_string(), base_style));
                }

                Line::from(spans)
            } else {
                // No search active or not a match - render normally
                let mut spans = Vec::new();
                spans.push(Span::styled(marker_text, base_style));
                if is_pdf {
                    spans.push(Span::styled("[pdf]", pdf_prefix_style));
                } else if is_djvu {
                    spans.push(Span::styled("[djvu]", pdf_prefix_style));
                }
                spans.push(Span::styled(book_info.display_name.clone(), base_style));
                Line::from(spans)
            };

            if is_focused && idx == self.selected {
                super::underline_line(&mut content);
            }
            items.push(ListItem::new(content));
        }

        if items.is_empty() && is_scanning {
            items.push(ListItem::new(Span::styled(
                "Scanning library...",
                Style::default().fg(palette.base_03),
            )));
        }

        let settings = self.settings.load();
        let mode = match (is_calibre_mode, settings.book_sort_order) {
            (true, BookSortOrder::ByType) => " [Calibre] [by type]",
            (true, BookSortOrder::ByName) => " [Calibre]",
            (false, BookSortOrder::ByType) => " [by type]",
            (false, BookSortOrder::ByName) => "",
        };
        let focus = if is_focused { " • " } else { "" };
        let room = (area.width as usize).saturating_sub(2 + mode.width() + focus.width());
        let title = format!("{}{mode}{focus}", Self::location_title(folders, room));

        // For the currently open book, keep red color even when selected
        let highlight_style = if Some(self.selected) == current_book_index {
            Style::default().bg(selection_bg).fg(palette.base_08)
        } else {
            Style::default().bg(selection_bg).fg(selection_fg)
        };

        let background = theme_background_for(settings.transparent_background);
        let files = List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .border_style(Style::default().fg(border_color))
                    .style(Style::default().bg(background)),
            )
            .highlight_style(highlight_style)
            .style(Style::default().bg(background));

        f.render_stateful_widget(files, area, &mut self.list_state);
    }
}

impl SearchablePanel for BookList {
    fn start_search(&mut self) {
        self.search_state.start_search(self.selected);
    }

    fn cancel_search(&mut self) {
        let original_position = self.search_state.cancel_search();
        self.set_selection_to_index(original_position);
    }

    fn confirm_search(&mut self) {
        self.search_state.confirm_search();
        // If search was cancelled (empty query), restore position
        if !self.search_state.active {
            let original_position = self.search_state.original_position;
            self.set_selection_to_index(original_position);
        }
    }

    fn exit_search(&mut self) {
        self.search_state.exit_search();
        // Keep current position
    }

    fn update_search_query(&mut self, query: &str) {
        self.search_state.update_query(query.to_string());

        // Find matches in book names
        let searchable = self.get_searchable_content();
        let matches = find_matches_in_text(query, &searchable);
        self.search_state.set_matches(matches);

        // Jump to match if found
        if let Some(match_index) = self.search_state.get_current_match() {
            self.jump_to_match(match_index);
        }
    }

    fn next_match(&mut self) {
        if self.search_state.matches.is_empty() {
            return;
        }

        // If we have a current match index, go to the next one
        if let Some(current_idx) = self.search_state.current_match_index {
            // Move to next match
            let next_idx = (current_idx + 1) % self.search_state.matches.len();
            self.search_state.current_match_index = Some(next_idx);

            if let Some(search_match) = self.search_state.matches.get(next_idx) {
                self.jump_to_match(search_match.index);
            }
        } else {
            // No current match, find the first match after current selected position
            let current_position = self.selected;

            // Find the first match that's after the current position
            let mut next_match_idx = None;
            for (idx, search_match) in self.search_state.matches.iter().enumerate() {
                if search_match.index > current_position {
                    next_match_idx = Some(idx);
                    break;
                }
            }

            // If no match found after current position, wrap to beginning
            let target_idx = next_match_idx.unwrap_or(0);
            self.search_state.current_match_index = Some(target_idx);

            if let Some(search_match) = self.search_state.matches.get(target_idx) {
                self.jump_to_match(search_match.index);
            }
        }
    }

    fn previous_match(&mut self) {
        if self.search_state.matches.is_empty() {
            return;
        }

        // If we have a current match index, go to the previous one
        if let Some(current_idx) = self.search_state.current_match_index {
            // Move to previous match
            let prev_idx = if current_idx == 0 {
                self.search_state.matches.len() - 1
            } else {
                current_idx - 1
            };
            self.search_state.current_match_index = Some(prev_idx);

            if let Some(search_match) = self.search_state.matches.get(prev_idx) {
                self.jump_to_match(search_match.index);
            }
        } else {
            // No current match, find the last match before current selected position
            let current_position = self.selected;

            // Find the last match that's before the current position
            let mut prev_match_idx = None;
            for (idx, search_match) in self.search_state.matches.iter().enumerate().rev() {
                if search_match.index < current_position {
                    prev_match_idx = Some(idx);
                    break;
                }
            }

            // If no match found before current position, wrap to end
            let target_idx = prev_match_idx.unwrap_or(self.search_state.matches.len() - 1);
            self.search_state.current_match_index = Some(target_idx);

            if let Some(search_match) = self.search_state.matches.get(target_idx) {
                self.jump_to_match(search_match.index);
            }
        }
    }

    fn get_search_state(&self) -> &SearchState {
        &self.search_state
    }

    fn is_searching(&self) -> bool {
        self.search_state.active
    }

    fn has_matches(&self) -> bool {
        !self.search_state.matches.is_empty()
    }

    fn jump_to_match(&mut self, match_index: usize) {
        if match_index < self.book_infos.len() {
            self.set_selection_to_index(match_index);
        }
    }

    fn get_searchable_content(&self) -> Vec<String> {
        self.book_infos
            .iter()
            .map(|book| book.display_name.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(folders: &[&str], room: usize) -> String {
        let folders: Vec<String> = folders.iter().map(|name| name.to_string()).collect();
        BookList::location_title(&folders, room)
    }

    #[test]
    fn location_title_is_the_path_from_the_library_root() {
        assert_eq!(title(&[], 40), "Books");
        assert_eq!(title(&["sci-fi"], 40), "Books/sci-fi");
        assert_eq!(
            title(&["sci-fi", "space-opera"], 40),
            "Books/sci-fi/space-opera"
        );
    }

    #[test]
    fn location_title_drops_leading_folders_to_fit() {
        let folders = ["programming", "rust", "async"];
        assert_eq!(title(&folders, 28), "Books/programming/rust/async");
        assert_eq!(title(&folders, 27), "…/programming/rust/async");
        assert_eq!(title(&folders, 12), "…/rust/async");
        assert_eq!(title(&folders, 11), "…/async");
        assert_eq!(title(&folders, 6), "…/asy…");
    }

    #[test]
    fn location_title_measures_wide_characters_by_display_width() {
        assert_eq!(title(&["сказки"], 12), "Books/сказки");
        assert_eq!(title(&["漢字漢字"], 13), "…/漢字漢字");
        assert_eq!(title(&["漢字漢字"], 9), "…/漢字漢…");
    }

    #[test]
    fn library_root_title_is_never_shortened() {
        assert_eq!(title(&[], 2), "Books");
    }

    fn rows(names: &[&str]) -> Vec<BookInfo> {
        names
            .iter()
            .map(|name| BookInfo {
                path: format!("/lib/{name}"),
                display_name: name.to_string(),
                format: crate::book_manager::BookFormat::Epub,
            })
            .collect()
    }

    fn book_list(names: &[&str]) -> BookList {
        let dir = tempfile::TempDir::new().unwrap();
        let settings = RuntimeSettings::in_memory(crate::settings::Settings::default());
        let manager = BookManager::new_with_directory(dir.path().to_str().unwrap(), settings);
        let mut list = BookList::new(&manager);
        list.set_books(rows(names));
        list
    }

    fn matched_rows(list: &BookList) -> Vec<usize> {
        let search = list.get_search_state();
        search.matches.iter().map(|found| found.index).collect()
    }

    #[test]
    fn confirmed_search_matches_the_new_rows_after_the_list_changes() {
        let mut list = book_list(&["alpha/", "sci/", "sci-fi/", "zeta/"]);
        list.start_search();
        list.update_search_query("sci");
        list.confirm_search();
        assert_eq!(matched_rows(&list), [1, 2]);

        list.set_books(rows(&["← Go Back", "aardvark", "beta", "sci-notes"]));

        assert_eq!(matched_rows(&list), [3]);
        assert_eq!(
            list.get_search_state().get_current_match(),
            None,
            "no row is the current match until the next jump"
        );
        list.next_match();
        assert_eq!(list.selected, 3);

        list.set_books(rows(&["← Go Back", "aardvark", "beta"]));

        assert_eq!(matched_rows(&list), Vec::<usize>::new());
        list.next_match();
        assert_eq!(list.selected, 0, "nothing to jump to");
    }
}
