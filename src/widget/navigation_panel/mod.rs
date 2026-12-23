pub mod book_list;
pub mod table_of_contents;

pub use book_list::BookList;
pub use table_of_contents::{SelectedTocItem, TableOfContents, TocItem};

use crate::book_manager::{BookFormat, BookManager};
use crate::inputs::KeySeq;
use crate::main_app::VimNavMotions;
use crate::markdown_text_reader::ActiveSection;
use crate::search::{SearchMode, SearchState, SearchablePanel};
use crate::settings::RuntimeSettings;
use crate::theme::Base16Palette;
use ratatui::{Frame, layout::Rect, style::Modifier, text::Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseClickOutcome {
    NotHandled,
    ItemSelected,
    ExpansionToggled,
}

impl MouseClickOutcome {
    pub fn handled(self) -> bool {
        !matches!(self, MouseClickOutcome::NotHandled)
    }
}

pub enum NavigationPanelAction {
    SelectBook {
        book_path: String,
    },
    NavigateToChapter {
        href: String,
        anchor: Option<String>,
    },
    ToggleSection,
    TocExpansionChanged,
    SwitchToBookList,
    NavigateToDir {
        dir_path: String,
    },
    ToggleSortOrder,
    Bypass, // when the component assumes the upper layer should handle the action
}

#[derive(Clone)]
pub struct CurrentBookInfo {
    pub path: String,
    pub toc_items: Vec<TocItem>,
    pub current_chapter: usize,
    pub current_chapter_href: Option<String>, // The href of the current chapter
    pub active_section: ActiveSection,
}

#[derive(Clone, PartialEq, Debug)]
pub enum NavigationMode {
    BookSelection,
    TableOfContents,
}

pub struct NavigationPanel {
    pub mode: NavigationMode,
    pub book_list: BookList,
    pub table_of_contents: TableOfContents,
    pub current_book_path: Option<String>,
    settings: RuntimeSettings,
}

impl NavigationPanel {
    pub fn new(book_manager: &BookManager) -> Self {
        let settings = book_manager.settings.clone();
        Self {
            mode: NavigationMode::BookSelection,
            book_list: BookList::new(book_manager),
            table_of_contents: TableOfContents::new(settings.clone()),
            current_book_path: None,
            settings,
        }
    }

    pub fn move_selection_down(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list.move_selection_down();
            }
            NavigationMode::TableOfContents => {
                self.table_of_contents.move_selection_down();
            }
        }
    }

    pub fn move_selection_up(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list.move_selection_up();
            }
            NavigationMode::TableOfContents => {
                self.table_of_contents.move_selection_up();
            }
        }
    }

    /// Scroll the view down (for mouse scroll) while keeping cursor position stable
    pub fn scroll_down(&mut self, area_height: u16) {
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list.scroll_down(area_height);
            }
            NavigationMode::TableOfContents => {
                self.table_of_contents.scroll_down(area_height);
            }
        }
    }

    /// Scroll the view up (for mouse scroll) while keeping cursor position stable
    pub fn scroll_up(&mut self, area_height: u16) {
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list.scroll_up(area_height);
            }
            NavigationMode::TableOfContents => {
                self.table_of_contents.scroll_up(area_height);
            }
        }
    }

    pub fn switch_to_toc_mode(&mut self, book_info: CurrentBookInfo) {
        self.mode = NavigationMode::TableOfContents;

        if self.table_of_contents.get_current_book_info().is_none() {
            self.table_of_contents = TableOfContents::new(self.settings.clone());
            self.table_of_contents.set_current_book_info(book_info);
        } else {
            self.table_of_contents
                .update_current_book_info_preserve_state(book_info);
        }
    }

    pub fn switch_to_book_mode(&mut self) {
        self.mode = NavigationMode::BookSelection;
        // Keep current_book_path so we can highlight the open book
        // Also update selection to point to the current book if one is open
        if let Some(ref path) = self.current_book_path
            && let Some(index) = self.book_list.find_book_index_by_path(path)
        {
            self.book_list.set_selection_to_index(index);
        }
    }

    pub fn is_in_book_mode(&self) -> bool {
        matches!(self.mode, NavigationMode::BookSelection)
    }

    pub fn get_selected_book_index(&self) -> usize {
        self.book_list.selected
    }

    /// Handle mouse click at the given position.
    pub fn handle_mouse_click(&mut self, x: u16, y: u16, area: Rect) -> MouseClickOutcome {
        match self.mode {
            NavigationMode::BookSelection => {
                if self.book_list.handle_mouse_click(x, y, area) {
                    MouseClickOutcome::ItemSelected
                } else {
                    MouseClickOutcome::NotHandled
                }
            }
            NavigationMode::TableOfContents => {
                self.table_of_contents.handle_mouse_click(x, y, area)
            }
        }
    }

    /// Handle uppercase H to collapse all TOC items
    pub fn handle_shift_h(&mut self) {
        if self.mode == NavigationMode::TableOfContents {
            self.table_of_contents.collapse_all();
        }
    }

    /// Handle uppercase L to expand all TOC items
    pub fn handle_shift_l(&mut self) {
        if self.mode == NavigationMode::TableOfContents {
            self.table_of_contents.expand_all();
        }
    }

    /// Get the action for "Enter" key based on current mode and selection
    pub fn get_enter_action(&self) -> Option<NavigationPanelAction> {
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list
                    .get_selected_book()
                    .map(|book| match book.format {
                        BookFormat::Dir => NavigationPanelAction::NavigateToDir {
                            dir_path: book.path.clone(),
                        },
                        _ => NavigationPanelAction::SelectBook {
                            book_path: book.path.clone(),
                        },
                    })
            }
            NavigationMode::TableOfContents => match self.table_of_contents.get_selected_item() {
                Some(SelectedTocItem::BackToBooks) => Some(NavigationPanelAction::SwitchToBookList),
                Some(SelectedTocItem::TocItem(toc_item)) => match toc_item {
                    TocItem::Chapter { href, anchor, .. } => {
                        Some(NavigationPanelAction::NavigateToChapter {
                            href: href.clone(),
                            anchor: anchor.clone(),
                        })
                    }
                    TocItem::Section { href, anchor, .. } => {
                        if let Some(href_str) = href {
                            Some(NavigationPanelAction::NavigateToChapter {
                                href: href_str.clone(),
                                anchor: anchor.clone(),
                            })
                        } else {
                            // No href - just toggle expansion
                            Some(NavigationPanelAction::ToggleSection)
                        }
                    }
                },
                None => None,
            },
        }
    }

    pub fn render(
        &mut self,
        f: &mut Frame,
        area: Rect,
        is_focused: bool,
        palette: &Base16Palette,
        book_manager: &BookManager,
    ) {
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list.render(
                    f,
                    area,
                    is_focused,
                    palette,
                    self.current_book_path.as_deref(),
                    book_manager.is_calibre_mode(),
                    book_manager.is_scanning(),
                    &book_manager.folder_trail(),
                );
            }
            NavigationMode::TableOfContents => {
                let current_path = self.current_book_path.clone().or_else(|| {
                    self.table_of_contents
                        .get_current_book_info()
                        .map(|info| info.path.clone())
                });
                if let Some(current_path) = current_path {
                    let fallback_display_name;
                    let display_name =
                        if let Some(book) = book_manager.get_book_by_path(&current_path) {
                            book.display_name.as_str()
                        } else {
                            fallback_display_name = Self::fallback_book_display_name(&current_path);
                            fallback_display_name.as_str()
                        };
                    self.table_of_contents
                        .render(f, area, is_focused, palette, display_name);
                }
            }
        }
    }

    fn fallback_book_display_name(path: &str) -> String {
        let path = std::path::Path::new(path);
        path.file_stem()
            .or_else(|| path.file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Book")
            .to_string()
    }

    pub fn handle_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        key_seq: &mut KeySeq,
    ) -> Option<NavigationPanelAction> {
        use crate::keybindings::context::KeyContext;
        use crate::keybindings::keymap::LookupResult;
        use crate::keybindings::notation::key_event_to_input;

        let input = key_event_to_input(&key);
        let km = crate::keybindings::keymap();

        // Build prospective sequence from key_seq + new key
        let mut prospective: Vec<_> = key_seq.keys().iter().map(key_event_to_input).collect();
        prospective.push(input);

        match km.lookup(KeyContext::Navigation, &prospective) {
            LookupResult::Found(action) => {
                key_seq.clear();
                self.dispatch_nav_action(action)
            }
            LookupResult::Prefix => {
                key_seq.push(key);
                None // wait for more keys
            }
            LookupResult::NoMatch => {
                if !key_seq.is_empty() {
                    // Accumulated keys + this key didn't match.
                    // Clear and try single key.
                    key_seq.clear();
                    match km.lookup(KeyContext::Navigation, &[key_event_to_input(&key)]) {
                        LookupResult::Found(action) => self.dispatch_nav_action(action),
                        LookupResult::Prefix => {
                            key_seq.push(key);
                            None
                        }
                        LookupResult::NoMatch => None,
                    }
                } else {
                    None
                }
            }
        }
    }

    fn dispatch_nav_action(
        &mut self,
        action: crate::keybindings::action::Action,
    ) -> Option<NavigationPanelAction> {
        use crate::keybindings::action::Action;

        match action {
            Action::SwitchFocus => Some(NavigationPanelAction::Bypass),
            Action::StartSearch => {
                self.start_search();
                None
            }
            Action::MoveDown => {
                self.handle_j();
                None
            }
            Action::MoveUp => {
                self.move_selection_up();
                None
            }
            Action::ToggleSortOrder if self.mode == NavigationMode::BookSelection => {
                Some(NavigationPanelAction::ToggleSortOrder)
            }
            Action::CollapseAll => {
                self.handle_shift_h();
                if self.mode == NavigationMode::TableOfContents {
                    Some(NavigationPanelAction::TocExpansionChanged)
                } else {
                    None
                }
            }
            Action::ExpandAll => {
                self.handle_shift_l();
                if self.mode == NavigationMode::TableOfContents {
                    Some(NavigationPanelAction::TocExpansionChanged)
                } else {
                    None
                }
            }
            Action::Collapse => {
                self.handle_h();
                if self.mode == NavigationMode::TableOfContents {
                    Some(NavigationPanelAction::TocExpansionChanged)
                } else {
                    None
                }
            }
            Action::Expand => {
                self.handle_l();
                if self.mode == NavigationMode::TableOfContents {
                    Some(NavigationPanelAction::TocExpansionChanged)
                } else {
                    None
                }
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
            Action::NextSearchMatch => {
                if self.is_searching() {
                    let search_state = self.get_search_state();
                    if search_state.mode == SearchMode::NavigationMode {
                        self.next_match();
                    }
                }
                None
            }
            Action::PrevSearchMatch => {
                if self.is_searching() {
                    let search_state = self.get_search_state();
                    if search_state.mode == SearchMode::NavigationMode {
                        self.previous_match();
                    }
                }
                None
            }
            Action::Select => self.get_enter_action(),
            Action::SwitchNavMode => {
                // 'b' key to switch back to book list
                Some(NavigationPanelAction::SwitchToBookList)
            }
            _ => None,
        }
    }

    pub fn get_toc_items(&self) -> Vec<TocItem> {
        self.table_of_contents
            .get_current_book_info()
            .map(|info| info.toc_items.clone())
            .unwrap_or_default()
    }
}

impl VimNavMotions for NavigationPanel {
    fn handle_h(&mut self) {
        // Left movement - collapse section in TOC mode, switch to book mode otherwise
        if self.mode == NavigationMode::TableOfContents {
            // Try to collapse the selected section first
            self.table_of_contents.collapse_selected();
            // Note: We don't switch to book mode here anymore - 'h' is for folding
        } else {
            // In book selection mode, h doesn't do anything special
        }
    }

    fn handle_j(&mut self) {
        // Down movement - move selection down
        self.move_selection_down();
    }

    fn handle_k(&mut self) {
        // Up movement - move selection up
        self.move_selection_up();
    }

    fn handle_l(&mut self) {
        // Right movement - expand section in TOC mode
        if self.mode == NavigationMode::TableOfContents {
            // Expand the selected section if it's collapsed
            self.table_of_contents.expand_selected();
        }
        // In book selection mode, l doesn't do anything special
    }

    fn handle_ctrl_d(&mut self) {
        // Page down - move selection down by half page
        match self.mode {
            NavigationMode::BookSelection => {
                // Move down by multiple items (e.g., 10 items or half visible page)
                for _ in 0..10 {
                    self.book_list.move_selection_down();
                }
            }
            NavigationMode::TableOfContents => {
                // Move down by multiple items in TOC
                for _ in 0..10 {
                    self.table_of_contents.move_selection_down();
                }
            }
        }
    }

    fn handle_ctrl_u(&mut self) {
        // Page up - move selection up by half page
        match self.mode {
            NavigationMode::BookSelection => {
                for _ in 0..10 {
                    self.book_list.move_selection_up();
                }
            }
            NavigationMode::TableOfContents => {
                for _ in 0..10 {
                    self.table_of_contents.move_selection_up();
                }
            }
        }
    }

    fn handle_ctrl_f(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => {
                for _ in 0..20 {
                    self.book_list.move_selection_down();
                }
            }
            NavigationMode::TableOfContents => {
                for _ in 0..20 {
                    self.table_of_contents.move_selection_down();
                }
            }
        }
    }

    fn handle_ctrl_b(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => {
                for _ in 0..20 {
                    self.book_list.move_selection_up();
                }
            }
            NavigationMode::TableOfContents => {
                for _ in 0..20 {
                    self.table_of_contents.move_selection_up();
                }
            }
        }
    }

    fn handle_gg(&mut self) {
        // Go to top - move selection to first item
        match self.mode {
            NavigationMode::BookSelection => {
                self.book_list.selected = 0;
                self.book_list.list_state.select(Some(0));
            }
            NavigationMode::TableOfContents => {
                self.table_of_contents.selected_index = 0;
                self.table_of_contents.list_state.select(Some(0));
            }
        }
    }

    fn handle_upper_g(&mut self) {
        // Go to bottom - move selection to last item
        match self.mode {
            NavigationMode::BookSelection => {
                if !self.book_list.is_empty() {
                    self.book_list.selected = self.book_list.book_count() - 1;
                    self.book_list
                        .list_state
                        .select(Some(self.book_list.book_count() - 1));
                }
            }
            NavigationMode::TableOfContents => {
                // Get the total count and go to the last item
                let total_items = self.table_of_contents.get_total_items();
                if total_items > 0 {
                    let last_index = total_items - 1;
                    self.table_of_contents.selected_index = last_index;
                    self.table_of_contents.list_state.select(Some(last_index));
                }
            }
        }
    }
}

impl SearchablePanel for NavigationPanel {
    fn start_search(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.start_search(),
            NavigationMode::TableOfContents => self.table_of_contents.start_search(),
        }
    }

    fn cancel_search(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.cancel_search(),
            NavigationMode::TableOfContents => self.table_of_contents.cancel_search(),
        }
    }

    fn confirm_search(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.confirm_search(),
            NavigationMode::TableOfContents => self.table_of_contents.confirm_search(),
        }
    }

    fn exit_search(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.exit_search(),
            NavigationMode::TableOfContents => self.table_of_contents.exit_search(),
        }
    }

    fn update_search_query(&mut self, query: &str) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.update_search_query(query),
            NavigationMode::TableOfContents => self.table_of_contents.update_search_query(query),
        }
    }

    fn next_match(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.next_match(),
            NavigationMode::TableOfContents => self.table_of_contents.next_match(),
        }
    }

    fn previous_match(&mut self) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.previous_match(),
            NavigationMode::TableOfContents => self.table_of_contents.previous_match(),
        }
    }

    fn get_search_state(&self) -> &SearchState {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.get_search_state(),
            NavigationMode::TableOfContents => self.table_of_contents.get_search_state(),
        }
    }

    fn is_searching(&self) -> bool {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.is_searching(),
            NavigationMode::TableOfContents => self.table_of_contents.is_searching(),
        }
    }

    fn has_matches(&self) -> bool {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.has_matches(),
            NavigationMode::TableOfContents => self.table_of_contents.has_matches(),
        }
    }

    fn jump_to_match(&mut self, match_index: usize) {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.jump_to_match(match_index),
            NavigationMode::TableOfContents => self.table_of_contents.jump_to_match(match_index),
        }
    }

    fn get_searchable_content(&self) -> Vec<String> {
        match self.mode {
            NavigationMode::BookSelection => self.book_list.get_searchable_content(),
            NavigationMode::TableOfContents => self.table_of_contents.get_searchable_content(),
        }
    }
}

/// Adds underline modifier to a Line's spans, skipping leading whitespace.
pub(super) fn underline_line(line: &mut ratatui::text::Line<'static>) {
    let mut past_leading = false;
    let original_spans = std::mem::take(&mut line.spans);
    for span in original_spans {
        if !past_leading {
            let trimmed = span.content.trim_start();
            if trimmed.is_empty() {
                line.spans.push(span);
                continue;
            }
            past_leading = true;
            let leading_len = span.content.len() - trimmed.len();
            if leading_len > 0 {
                line.spans.push(Span::styled(
                    span.content[..leading_len].to_string(),
                    span.style,
                ));
                line.spans.push(Span::styled(
                    trimmed.to_string(),
                    span.style.add_modifier(Modifier::UNDERLINED),
                ));
                continue;
            }
        }
        line.spans.push(Span::styled(
            span.content.clone(),
            span.style.add_modifier(Modifier::UNDERLINED),
        ));
    }
}
