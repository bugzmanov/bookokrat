use crate::book_manager::{BookFormat, BookManager};
use crate::book_search::{BookSearch, BookSearchAction};
use crate::book_stat::{BookStat, BookStatAction};
use crate::bookmarks::Bookmarks;
use crate::comments::BookComments;
use crate::dialog_anchor_migration::DialogAnchorMap;
use crate::epub_analysis::{AnalyzedChapter, analyze_epub};
use crate::event_source::EventSource;
use crate::images::book_images::BookImages;
use crate::images::image_popup::ImagePopup;
use crate::images::image_storage::ImageStorage;
use crate::inputs::{ClickType, KeySeq, MouseTracker, map_keys_to_input};
use crate::jump_list::{JumpList, JumpLocation};
use crate::markdown_text_reader::MarkdownTextReader;
use crate::navigation_panel::{CurrentBookInfo, NavigationPanel, TableOfContents};
use crate::notification::NotificationManager;
use crate::parsing::html_to_markdown::extract_chapter_title;
use crate::parsing::toc_parser::TocParser;
use crate::reading_history::ReadingHistory;
use crate::search::{SearchMode, SearchablePanel};
use crate::search_engine::SearchEngine;
#[cfg(feature = "pdf")]
use crate::search_engine::SearchLine;
use crate::settings;
use crate::system_command::{RealSystemCommandExecutor, SystemCommandExecutor};
use crate::table_of_contents::TocItem;
use crate::theme::{current_theme, current_theme_name, theme_background_for};
use crate::types::LinkInfo;
use crate::widget::help_popup::{HelpPopup, HelpPopupAction};
use crate::widget::highlight_palette::{
    HighlightPaletteAction, HighlightPaletteSwatchStyle, HighlightPaletteTheme,
    classify_palette_key, palette_edit_hud_message, palette_hud_message,
    render_centered_highlight_palette,
};
use crate::widget::lookup_popup::{LookupPopup, LookupPopupAction};
use crate::widget::marks_popup::{MarkScopeKey, MarksPopup, MarksPopupAction};
use crate::widget::popup::Popup;
use image::GenericImageView;
use log::warn;

// Settings popup (used for themes in all modes)
use crate::widget::settings_popup::{SettingsAction, SettingsPopup, SettingsTab};

/// Where one library keeps its bookmarks, comments and extracted images.
#[derive(Clone)]
struct LibraryLocation {
    bookmarks_file: Option<String>,
    comments_dir: Option<PathBuf>,
    image_cache_dir: Option<PathBuf>,
}

impl From<crate::library::LibraryPaths> for LibraryLocation {
    fn from(paths: crate::library::LibraryPaths) -> Self {
        Self {
            bookmarks_file: Some(paths.bookmarks_file.to_string_lossy().into_owned()),
            comments_dir: Some(paths.comments_dir),
            image_cache_dir: Some(paths.image_cache_dir),
        }
    }
}

pub struct LibraryContext {
    bookmarks: Bookmarks,
    comments_dir: Option<PathBuf>,
    image_cache_dir: Option<PathBuf>,
}

impl LibraryContext {
    fn open(location: LibraryLocation) -> Self {
        Self {
            bookmarks: Bookmarks::load_or_ephemeral(location.bookmarks_file.as_deref()),
            comments_dir: location.comments_dir,
            image_cache_dir: location.image_cache_dir,
        }
    }

    fn load_from_bookmarks_path(bookmarks_path: &str) -> anyhow::Result<Self> {
        let bookmarks = Bookmarks::load_from_file(bookmarks_path)?;
        let comments_dir = std::path::Path::new(bookmarks_path)
            .parent()
            .map(|p| p.join("comments"));
        Ok(Self {
            bookmarks,
            comments_dir,
            image_cache_dir: None,
        })
    }

    fn bookmarks(&self) -> &Bookmarks {
        &self.bookmarks
    }

    fn bookmarks_mut(&mut self) -> &mut Bookmarks {
        &mut self.bookmarks
    }

    fn comments_dir(&self) -> Option<&Path> {
        self.comments_dir.as_deref()
    }

    fn file_path(&self) -> Option<&str> {
        self.bookmarks.file_path()
    }
}

// PDF support (feature-gated)
#[cfg(feature = "pdf")]
use crate::pdf::{
    CellSize, DEFAULT_CACHE_SIZE, DEFAULT_CACHE_SIZE_KITTY, DEFAULT_PREFETCH_RADIUS,
    DEFAULT_WORKERS, PageSelectionBounds, RenderService, TocTarget,
};
#[cfg(feature = "pdf")]
use crate::widget::pdf_password_popup::{PdfPasswordAction, PdfPasswordPopup};
#[cfg(feature = "pdf")]
use crate::widget::pdf_reader::{InputAction, InputOutcome, PdfDisplayPlan, PdfReaderState};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChapterDirection {
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OpenPosition {
    Chapter(usize),
    Page(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenOutcome {
    Opened,
    /// An encrypted PDF waits for its password. Whatever was open stays open
    /// until the password prompt is answered.
    #[cfg(feature = "pdf")]
    PasswordRequired,
}

/// An encrypted PDF the user was asked to unlock, with everything needed to
/// finish opening it once the password fits. It is shown, and takes all input,
/// for as long as it exists: it is deliberately not a `focused_panel` state,
/// which other code is free to change underneath it.
#[cfg(feature = "pdf")]
struct PdfPasswordPrompt {
    popup: PdfPasswordPopup,
    path: String,
    context_override: Option<LibraryContext>,
    position: Option<OpenPosition>,
    mark_jump: Option<(usize, u32, Option<usize>)>,
    watch: bool,
}

use std::collections::HashMap;
use std::io::{BufReader, IsTerminal, stdout};
use std::path::{Path, PathBuf};
#[cfg(feature = "pdf")]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    Event, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate, SetTitle};
use epub::doc::EpubDoc;
use log::{debug, error, info};
use ratatui::{
    Terminal,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

#[cfg(feature = "profile")]
type ProfilerSlot = pprof::ProfilerGuard<'static>;
#[cfg(not(feature = "profile"))]
type ProfilerSlot = ();

struct ChapterNodeCounts {
    counts: Vec<usize>,
    total: usize,
}

struct EpubBook {
    file: String,
    epub: EpubDoc<BufReader<std::fs::File>>,
    chapter_node_counts: ChapterNodeCounts,
    initial_chapter_analysis: Option<AnalyzedChapter>,
    /// Chapters whose blocks moved when dialog lines stopped being merged,
    /// keyed by chapter index. Used to resolve marks saved by older releases.
    dialog_anchor_maps: HashMap<usize, DialogAnchorMap>,
}
impl EpubBook {
    fn new(
        file: String,
        doc: EpubDoc<BufReader<std::fs::File>>,
        chapter_node_counts: ChapterNodeCounts,
        initial_chapter_analysis: Option<AnalyzedChapter>,
        dialog_anchor_maps: HashMap<usize, DialogAnchorMap>,
    ) -> Self {
        Self {
            file,
            epub: doc,
            chapter_node_counts,
            initial_chapter_analysis,
            dialog_anchor_maps,
        }
    }

    fn total_chapters(&self) -> usize {
        self.epub.get_num_chapters()
    }

    fn current_chapter(&self) -> usize {
        self.epub.get_current_chapter()
    }

    /// Returns book progress and the exact total node count from chapter analysis.
    fn compute_book_progress(&self, current_node_index: usize) -> (Option<f32>, Option<usize>) {
        let counts = &self.chapter_node_counts;
        if counts.total == 0 {
            return (Some(0.0), Some(0));
        }
        let current_chapter = self.epub.get_current_chapter();
        let completed: usize = counts.counts.iter().take(current_chapter).sum();
        let current_chapter_total = counts.counts.get(current_chapter).copied().unwrap_or(0);
        let clamped_node = current_node_index.min(current_chapter_total);
        let progress = (completed + clamped_node) as f32 / counts.total as f32;
        (Some(progress.clamp(0.0, 1.0)), Some(counts.total))
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    Quit,
}

pub fn should_auto_load_recent(
    file_path: Option<&str>,
    test_mode: bool,
    continue_reading: bool,
) -> bool {
    file_path.is_none() && !test_mode && !continue_reading
}

#[cfg(feature = "pdf")]
struct PdfEventResult {
    handled: bool,
    action: Option<AppAction>,
}

#[cfg(feature = "pdf")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PdfScrollAxis {
    Vertical,
    Horizontal,
}

#[cfg(feature = "pdf")]
#[derive(Clone, Copy, Debug)]
struct PdfScrollAxisLock {
    axis: PdfScrollAxis,
    last_event: Instant,
}

#[cfg(feature = "pdf")]
const PDF_SCROLL_AXIS_LOCK_TIMEOUT_MS: u64 = 140;
#[cfg(feature = "pdf")]
const PDF_SCROLL_AXIS_SWITCH_MARGIN: usize = 3;

pub struct App {
    pub book_manager: BookManager,
    pub navigation_panel: NavigationPanel,
    text_reader: MarkdownTextReader,
    home_context: LibraryContext,
    book_images: BookImages,
    current_book: Option<EpubBook>,
    pub focused_panel: FocusedPanel,
    previous_main_panel: MainPanel,
    pub system_command_executor: Box<dyn SystemCommandExecutor>,
    last_bookmark_save: std::time::Instant,
    mouse_tracker: MouseTracker,
    key_sequence: KeySeq,
    reading_history: Option<ReadingHistory>,
    image_popup: Option<ImagePopup>,
    terminal_size: Rect,
    profiler: Arc<Mutex<Option<ProfilerSlot>>>,
    book_stat: BookStat,
    marks_popup: Option<MarksPopup>,
    jump_list: JumpList,
    book_search: Option<BookSearch>,
    help_popup: Option<HelpPopup>,
    keybinding_errors_popup: Option<crate::widget::keybinding_errors_popup::KeybindingErrorsPopup>,
    comments_viewer: Option<crate::widget::comments_viewer::CommentsViewer>,
    settings_popup: Option<SettingsPopup>,
    settings: settings::RuntimeSettings,
    lookup_popup: Option<LookupPopup>,
    pending_visual_inner: bool,
    pending_highlight_palette: bool,
    /// When the highlight palette targets an existing highlight (recolor /
    /// remove), this holds its comment id and current color. `None` means the
    /// palette will create a new highlight from the visual selection.
    highlight_palette_target: Option<(String, crate::annotations::HighlightColor)>,
    notifications: NotificationManager,
    help_bar_area: Rect,
    zen_mode: bool,
    test_mode: bool,
    nav_panel_width_override: Option<u16>,
    resizing_nav_panel: bool,
    current_context_override: Option<LibraryContext>,
    /// Present when every folder below the root is a library of its own.
    library_store: Option<crate::library::LibraryStore>,
    root_library: LibraryLocation,
    image_cache_dir: PathBuf,
    pub pending_force_redraw: bool,
    /// One-shot terminal.clear() without touching images. Used on the
    /// non-kitty PDF path when a freshly converted page image arrives while a
    /// modal is open: the re-emitted image escape paints over the modal's
    /// (diff-unchanged) cells, so the whole screen must be re-emitted to put
    /// the modal back on top.
    pub pending_screen_refresh: bool,
    #[cfg(unix)]
    pub pending_suspend: bool,
    // PDF support (feature-gated)
    #[cfg(feature = "pdf")]
    pdf_service: Option<RenderService>,
    #[cfg(feature = "pdf")]
    pdf_reader: Option<PdfReaderState>,
    #[cfg(feature = "pdf")]
    pdf_font_size: CellSize,
    #[cfg(feature = "pdf")]
    pdf_picker: Option<crate::vendored::ratatui_image::picker::Picker>,
    #[cfg(feature = "pdf")]
    pdf_conversion_tx: Option<flume::Sender<crate::pdf::ConversionCommand>>,
    #[cfg(feature = "pdf")]
    pdf_conversion_rx:
        Option<flume::Receiver<Result<crate::pdf::RenderedFrame, crate::pdf::WorkerFault>>>,
    #[cfg(feature = "pdf")]
    pdf_pending_display: Option<PdfDisplayPlan>,
    #[cfg(feature = "pdf")]
    pdf_kitty_shm_support: Option<bool>,
    #[cfg(feature = "pdf")]
    pdf_kitty_delete_range_support: Option<bool>,
    /// For non-Kitty protocols: track which page we're waiting for to avoid
    /// unnecessary redraws while the page is being converted.
    #[cfg(feature = "pdf")]
    pdf_waiting_for_page: Option<usize>,
    /// For non-Kitty protocols: suppress redraw while waiting for viewport update.
    /// Set when scroll/viewport changes, cleared when frame arrives.
    #[cfg(feature = "pdf")]
    pdf_waiting_for_viewport: bool,
    /// Path to the currently opened PDF document (for search indexing)
    #[cfg(feature = "pdf")]
    pdf_document_path: Option<PathBuf>,
    #[cfg(feature = "pdf")]
    pdf_password_prompt: Option<PdfPasswordPrompt>,
    #[cfg(feature = "pdf")]
    pdf_supports_graphics: bool,
    #[cfg(feature = "pdf")]
    pdf_supports_scroll_mode: bool,
    #[cfg(feature = "pdf")]
    pdf_scroll_axis_lock: Option<PdfScrollAxisLock>,
    // SyncTeX support (for LaTeX ↔ PDF synchronization)
    #[cfg(feature = "pdf")]
    synctex_scanner: Option<std::sync::Arc<crate::pdf::synctex::SyncTexScanner>>,
    #[cfg(feature = "pdf")]
    #[allow(dead_code)]
    // Held alive for its Drop cleanup (stops listener thread, removes socket)
    synctex_listener: Option<crate::pdf::synctex::SyncTexListener>,
    #[cfg(feature = "pdf")]
    synctex_rx: Option<flume::Receiver<crate::pdf::synctex::SyncTexCommand>>,
    #[cfg(feature = "pdf")]
    pending_synctex_forward: Option<PendingSyncTexForward>,
    pending_mark_op: Option<PendingMarkOp>,
    global_marks: crate::marks::GlobalMarks,
    last_terminal_title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingMarkOp {
    Set,
    Goto,
}

#[cfg(any(test, feature = "test-utils"))]
fn load_app_global_marks() -> crate::marks::GlobalMarks {
    crate::marks::GlobalMarks::ephemeral()
}

#[cfg(not(any(test, feature = "test-utils")))]
fn load_app_global_marks() -> crate::marks::GlobalMarks {
    match crate::library::global_marks_file() {
        Ok(p) => crate::marks::GlobalMarks::load(p),
        Err(e) => {
            log::error!("Failed to resolve global marks path: {e}");
            crate::marks::GlobalMarks::ephemeral()
        }
    }
}

#[cfg(feature = "pdf")]
#[derive(Clone, Debug)]
struct PendingSyncTexForward {
    page: usize,
    pdf_x_pts: f64,
    pdf_y_pts: f64,
}

#[cfg(feature = "pdf")]
static PDF_KITTY_SHM_SUPPORT: OnceLock<Option<bool>> = OnceLock::new();
#[cfg(feature = "pdf")]
static PDF_KITTY_DELETE_RANGE_SUPPORT: OnceLock<Option<bool>> = OnceLock::new();

#[cfg(feature = "pdf")]
pub fn set_kitty_shm_support_override(support: Option<bool>) {
    let _ = PDF_KITTY_SHM_SUPPORT.set(support);
}

#[cfg(feature = "pdf")]
pub fn set_kitty_delete_range_support_override(support: Option<bool>) {
    let _ = PDF_KITTY_DELETE_RANGE_SUPPORT.set(support);
}

pub trait VimNavMotions {
    fn handle_h(&mut self);
    fn handle_j(&mut self);
    fn handle_k(&mut self);
    fn handle_l(&mut self);
    fn handle_ctrl_d(&mut self);
    fn handle_ctrl_u(&mut self);
    fn handle_ctrl_f(&mut self);
    fn handle_ctrl_b(&mut self);
    fn handle_gg(&mut self);
    fn handle_upper_g(&mut self);
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum FocusedPanel {
    Main(MainPanel),
    Popup(PopupWindow),
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum MainPanel {
    NavigationList,
    Content,
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum PopupWindow {
    ReadingHistory,
    BookStats,
    MarksList,
    ImagePopup,
    BookSearch,
    Help,
    CommentsViewer,
    Settings,
    Lookup,
    KeybindingErrors,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self::new_with_config(None, Some("bookmarks.json"), true, None, None)
    }

    fn default_runtime_settings() -> settings::RuntimeSettings {
        #[cfg(any(test, feature = "test-utils"))]
        {
            settings::RuntimeSettings::in_memory(settings::Settings::default())
        }
        #[cfg(not(any(test, feature = "test-utils")))]
        {
            settings::RuntimeSettings::global()
        }
    }

    pub fn settings_snapshot(&self) -> std::sync::Arc<settings::Settings> {
        self.settings.load()
    }

    pub fn update_settings(&self, edit: impl FnOnce(&mut settings::Settings)) {
        self.settings.update(edit);
    }

    fn theme_background(&self) -> Color {
        theme_background_for(self.settings.load().transparent_background)
    }

    /// Helper method to check if focus is on a main panel (not a popup)
    fn is_main_panel(&self, panel: MainPanel) -> bool {
        if self.awaiting_pdf_password() {
            return false;
        }
        match self.focused_panel {
            FocusedPanel::Main(p) => p == panel,
            FocusedPanel::Popup(_) => false,
        }
    }

    fn awaiting_pdf_password(&self) -> bool {
        #[cfg(feature = "pdf")]
        {
            self.pdf_password_prompt.is_some()
        }
        #[cfg(not(feature = "pdf"))]
        {
            false
        }
    }

    /// Set focus to a main panel and track it for popup dismissal
    fn set_main_panel_focus(&mut self, panel: MainPanel) {
        self.previous_main_panel = panel;
        self.focused_panel = FocusedPanel::Main(panel);
    }

    /// Close current popup and return focus to previous main panel
    fn close_popup_to_previous(&mut self) {
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::ImagePopup) {
            // Force one cleanup pass when closing image popup so stale overlay
            // fragments are removed before returning to content view.
            self.text_reader.request_overlay_cleanup_on_next_frame();
            // Rebuild image protocols so terminal-side evictions/deletes are recovered.
            self.text_reader.invalidate_loaded_image_protocols();
        }
        let panel = if self.zen_mode {
            MainPanel::Content
        } else {
            self.previous_main_panel
        };
        self.focused_panel = FocusedPanel::Main(panel);
    }

    /// Check if we're in search mode
    pub fn is_in_search_mode(&self) -> bool {
        self.navigation_panel.is_searching() || self.text_reader.is_searching()
    }

    /// Check if we're actively typing a search query (InputMode)
    fn is_search_input_mode(&self) -> bool {
        if self.navigation_panel.is_searching() {
            self.navigation_panel.get_search_state().mode == SearchMode::InputMode
        } else if self.text_reader.is_searching() {
            self.text_reader.get_search_state().mode == SearchMode::InputMode
        } else {
            false
        }
    }

    /// Handle search input
    fn handle_search_input(&mut self, c: char) {
        if self.navigation_panel.is_searching() {
            let mut query = self.navigation_panel.get_search_state().query.clone();
            query.push(c);
            self.navigation_panel.update_search_query(&query);
        } else if self.text_reader.is_searching() {
            let mut query = self.text_reader.get_search_state().query.clone();
            query.push(c);
            self.text_reader.update_search_query(&query);
        }
    }

    /// Handle search backspace
    fn handle_search_backspace(&mut self) {
        if self.navigation_panel.is_searching() {
            let mut query = self.navigation_panel.get_search_state().query.clone();
            query.pop();
            self.navigation_panel.update_search_query(&query);
        } else if self.text_reader.is_searching() {
            let mut query = self.text_reader.get_search_state().query.clone();
            query.pop();
            self.text_reader.update_search_query(&query);
        }
    }

    /// Cancel current search
    fn cancel_current_search(&mut self) {
        if self.navigation_panel.is_searching() {
            let search_state = self.navigation_panel.get_search_state();
            if search_state.mode == SearchMode::InputMode {
                self.navigation_panel.cancel_search();
            } else {
                self.navigation_panel.exit_search();
            }
        } else if self.text_reader.is_searching() {
            let search_state = self.text_reader.get_search_state();
            if search_state.mode == SearchMode::InputMode {
                self.text_reader.cancel_search();
            } else {
                self.text_reader.exit_search();
            }
        }
    }

    /// Helper method to check if any popup is active
    fn has_active_popup(&self) -> bool {
        matches!(self.focused_panel, FocusedPanel::Popup(_)) || self.awaiting_pdf_password()
    }

    /// Show an informational notification to the user
    pub fn show_info(&mut self, message: impl Into<String>) {
        self.notifications.show_info(message);
    }

    /// Show a warning notification to the user
    pub fn show_warning(&mut self, message: impl Into<String>) {
        self.notifications.show_warning(message);
    }

    /// Show an error notification to the user
    pub fn show_error(&mut self, message: impl Into<String>) {
        self.notifications.show_error(message);
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn new_with_mock_system_executor(
        book_directory: Option<&str>,
        bookmark_file: Option<&str>,
        auto_load_recent: bool,
        system_executor: crate::system_command::MockSystemCommandExecutor,
        comments_dir: Option<&Path>,
        image_cache_dir: Option<PathBuf>,
    ) -> Self {
        let settings = Self::default_runtime_settings();
        Self::new_with_config_and_executor(
            BookManager::new_with_directory(book_directory.unwrap_or("."), settings.clone()),
            bookmark_file,
            auto_load_recent,
            Box::new(system_executor),
            comments_dir,
            image_cache_dir,
            settings,
            None,
        )
    }

    pub fn new_with_config(
        book_directory: Option<&str>,
        bookmark_file: Option<&str>,
        auto_load_recent: bool,
        comments_dir: Option<&Path>,
        image_cache_dir: Option<PathBuf>,
    ) -> Self {
        let settings = Self::default_runtime_settings();
        Self::new_with_config_and_executor(
            BookManager::new_with_directory(book_directory.unwrap_or("."), settings.clone()),
            bookmark_file,
            auto_load_recent,
            Box::new(RealSystemCommandExecutor),
            comments_dir,
            image_cache_dir,
            settings,
            None,
        )
    }

    /// Construct an application with explicit runtime settings. This is the
    /// test seam for isolated settings state and persistence.
    pub fn new_with_config_and_settings(
        book_directory: Option<&str>,
        bookmark_file: Option<&str>,
        auto_load_recent: bool,
        comments_dir: Option<&Path>,
        image_cache_dir: Option<PathBuf>,
        settings: settings::RuntimeSettings,
    ) -> Self {
        Self::new_with_config_and_executor(
            BookManager::new_with_directory(book_directory.unwrap_or("."), settings.clone()),
            bookmark_file,
            auto_load_recent,
            Box::new(RealSystemCommandExecutor),
            comments_dir,
            image_cache_dir,
            settings,
            None,
        )
    }

    /// Like `new_with_config_and_settings`, but scans the library on a
    /// background thread so a large library doesn't delay startup. With a
    /// `library_store`, every folder below `book_directory` is a library of
    /// its own.
    pub fn new_with_background_library_scan(
        book_directory: Option<&str>,
        bookmark_file: Option<&str>,
        auto_load_recent: bool,
        comments_dir: Option<&Path>,
        image_cache_dir: Option<PathBuf>,
        settings: settings::RuntimeSettings,
        library_store: Option<crate::library::LibraryStore>,
    ) -> Self {
        Self::new_with_config_and_executor(
            BookManager::new_with_directory_in_background(
                book_directory.unwrap_or("."),
                settings.clone(),
            ),
            bookmark_file,
            auto_load_recent,
            Box::new(RealSystemCommandExecutor),
            comments_dir,
            image_cache_dir,
            settings,
            library_store,
        )
    }

    fn new_with_config_and_executor(
        book_manager: BookManager,
        bookmark_file: Option<&str>,
        auto_load_recent: bool,
        system_executor: Box<dyn SystemCommandExecutor>,
        comments_dir: Option<&Path>,
        image_cache_dir: Option<PathBuf>,
        settings: settings::RuntimeSettings,
        library_store: Option<crate::library::LibraryStore>,
    ) -> Self {
        #[cfg(feature = "pdf")]
        let (book_manager, startup_caps) = {
            let startup_caps = crate::terminal::detect_terminal_with_probe();
            let mut book_manager = book_manager;
            book_manager.supports_graphics = startup_caps.supports_graphics;
            (book_manager, startup_caps)
        };
        #[cfg(not(feature = "pdf"))]
        let startup_caps = {
            let mut caps = crate::terminal::detect_terminal();
            caps.pdf.supported = false;
            caps.pdf.blocked_reason = Some("PDF feature disabled".into());
            caps.pdf.supports_comments = false;
            caps.pdf.supports_scroll_mode = false;
            caps.pdf.supports_normal_mode = false;
            caps.pdf.supports_kitty_shm = None;
            caps.pdf.supports_kitty_delete_range = None;
            caps
        };

        let navigation_panel = NavigationPanel::new(&book_manager);
        #[cfg(any(test, feature = "test-utils"))]
        let mut text_reader = MarkdownTextReader::new_without_image_support(settings.clone());
        #[cfg(not(any(test, feature = "test-utils")))]
        let mut text_reader = if crate::terminal::images_disabled() {
            MarkdownTextReader::new_without_image_support(settings.clone())
        } else {
            MarkdownTextReader::new(settings.clone())
        };
        text_reader.set_images_disabled(crate::terminal::images_disabled());
        let initial_settings = settings.load();
        text_reader.set_margin(initial_settings.margin);
        text_reader.set_justify_text(initial_settings.justify_text);
        text_reader
            .set_dual_columns(initial_settings.epub_column_mode == settings::EpubColumnMode::Dual);
        // Apple Terminal misrenders the colored-underline SGR; gate it off there
        // so annotation underlines fall back to a plain underline. Tests keep
        // the default (enabled) so snapshots don't depend on the host terminal.
        #[cfg(not(any(test, feature = "test-utils")))]
        text_reader.set_underline_color_enabled(startup_caps.supports_underline_color);
        let cache_dir =
            image_cache_dir.unwrap_or_else(|| std::env::temp_dir().join("bookokrat_images"));
        let root_library = LibraryLocation {
            bookmarks_file: bookmark_file.map(str::to_string),
            comments_dir: comments_dir.map(|p| p.to_path_buf()),
            image_cache_dir: Some(cache_dir.clone()),
        };
        let home_context = LibraryContext::open(root_library.clone());

        let image_storage = Arc::new(ImageStorage::new(cache_dir.clone()).unwrap_or_else(|e| {
            error!("Failed to initialize image storage: {e}. Using fallback.");
            ImageStorage::new(std::env::temp_dir().join("bookokrat_images"))
                .expect("Failed to create fallback image storage")
        }));

        let book_images = BookImages::new(image_storage.clone());

        #[cfg(any(test, feature = "test-utils"))]
        let terminal_size =
            if let Some((width, height)) = crate::test_utils::take_next_test_terminal_size() {
                debug!("Using test terminal size: {width}x{height}");
                Rect::new(0, 0, width, height)
            } else {
                crate::test_utils::clear_current_test_terminal_size();
                if let Ok((width, height)) = crossterm::terminal::size() {
                    debug!("Initial terminal size: {width}x{height}");
                    Rect::new(0, 0, width, height)
                } else {
                    Rect::new(0, 0, 80, 24)
                }
            };
        #[cfg(not(any(test, feature = "test-utils")))]
        let terminal_size = if let Ok((width, height)) = crossterm::terminal::size() {
            debug!("Initial terminal size: {width}x{height}");
            Rect::new(0, 0, width, height)
        } else {
            Rect::new(0, 0, 80, 24)
        };

        let mut app = Self {
            book_manager,
            navigation_panel,
            text_reader,
            home_context,
            book_images,
            current_book: None,
            focused_panel: FocusedPanel::Main(MainPanel::NavigationList),
            previous_main_panel: MainPanel::NavigationList,
            system_command_executor: system_executor,
            last_bookmark_save: std::time::Instant::now(),
            mouse_tracker: MouseTracker::new(),
            key_sequence: KeySeq::new(),
            reading_history: None,
            image_popup: None,
            terminal_size,
            profiler: Arc::new(Mutex::new(None)),
            book_stat: BookStat::new(),
            marks_popup: None,
            jump_list: JumpList::new(20),
            book_search: None,
            help_popup: None,
            keybinding_errors_popup: None,
            comments_viewer: None,
            settings_popup: None,
            settings,
            lookup_popup: None,
            pending_visual_inner: false,
            pending_highlight_palette: false,
            highlight_palette_target: None,
            notifications: NotificationManager::new(),
            help_bar_area: Rect::default(),
            zen_mode: false,
            test_mode: false,
            nav_panel_width_override: initial_settings.nav_panel_width,
            resizing_nav_panel: false,
            current_context_override: None,
            library_store,
            root_library,
            image_cache_dir: cache_dir,
            pending_force_redraw: false,
            pending_screen_refresh: false,
            #[cfg(unix)]
            pending_suspend: false,
            #[cfg(feature = "pdf")]
            pdf_service: None,
            #[cfg(feature = "pdf")]
            pdf_reader: None,
            #[cfg(feature = "pdf")]
            pdf_font_size: CellSize::new(8, 16), // Default, updated on PDF load
            #[cfg(feature = "pdf")]
            pdf_picker: None,
            #[cfg(feature = "pdf")]
            pdf_conversion_tx: None,
            #[cfg(feature = "pdf")]
            pdf_conversion_rx: None,
            #[cfg(feature = "pdf")]
            pdf_pending_display: None,
            #[cfg(feature = "pdf")]
            pdf_kitty_shm_support: PDF_KITTY_SHM_SUPPORT.get().copied().unwrap_or(None),
            #[cfg(feature = "pdf")]
            pdf_kitty_delete_range_support: PDF_KITTY_DELETE_RANGE_SUPPORT
                .get()
                .copied()
                .unwrap_or(None),
            #[cfg(feature = "pdf")]
            pdf_waiting_for_page: None,
            #[cfg(feature = "pdf")]
            pdf_waiting_for_viewport: false,
            #[cfg(feature = "pdf")]
            pdf_document_path: None,
            #[cfg(feature = "pdf")]
            pdf_password_prompt: None,
            #[cfg(feature = "pdf")]
            pdf_supports_graphics: startup_caps.supports_graphics,
            #[cfg(feature = "pdf")]
            pdf_supports_scroll_mode: startup_caps.pdf.supports_scroll_mode,
            #[cfg(feature = "pdf")]
            pdf_scroll_axis_lock: None,
            #[cfg(feature = "pdf")]
            synctex_scanner: None,
            #[cfg(feature = "pdf")]
            synctex_listener: None,
            #[cfg(feature = "pdf")]
            synctex_rx: None,
            #[cfg(feature = "pdf")]
            pending_synctex_forward: None,
            pending_mark_op: None,
            global_marks: load_app_global_marks(),
            last_terminal_title: None,
        };

        // Fix incompatible PDF settings (e.g., Scroll mode without Kitty protocol)
        // --no-images hides the real capabilities; don't persist a downgrade.
        #[cfg(feature = "pdf")]
        if !crate::terminal::images_disabled() {
            app.settings
                .fix_incompatible_pdf_settings(startup_caps.pdf.supports_scroll_mode);
        }

        let home_recent = app
            .home_bookmarks()
            .get_most_recent()
            .map(|(path, bookmark)| (path, bookmark.absolute_path.clone(), bookmark.last_read));
        let nested_recent = if auto_load_recent || home_recent.is_none() {
            app.most_recent_nested_book()
        } else {
            None
        };
        let is_first_time_user = home_recent.is_none() && nested_recent.is_none();
        let nested_recent = nested_recent.filter(|nested| {
            home_recent
                .as_ref()
                .is_none_or(|(_, _, home_read)| nested.last_read > *home_read)
        });

        if auto_load_recent
            && let Some(nested) = nested_recent
            && !Self::blocked_by_no_images(&nested.path)
        {
            if let Some(library_dir) = nested.library_dir.to_str() {
                app.change_display_dir(library_dir);
            }
            if let Some(listed) = app
                .book_manager
                .listed_path(&nested.path, Some(&nested.path))
                && let Err(e) = app.open_book_for_reading_by_path(&listed, None)
            {
                error!("Failed to auto-load most recent book: {e}");
                app.show_error(format!("Failed to auto-load recent book: {e}"));
            }
        } else if auto_load_recent
            && let Some((recent_path, absolute_path, _)) = home_recent
            && !Self::blocked_by_no_images(&recent_path)
        {
            // If `recent_path` is in a subdirectory of the current library
            // navigate to that subdirectory before opening book for reading
            if app.settings.load().show_folders
                && !app.book_manager.contains_book(&recent_path)
                && app.book_manager.is_within_current_library(&recent_path)
            {
                let recent_dir = Path::new(&recent_path).parent();
                if let Some(recent_dir) = recent_dir
                    && let Some(recent_dir) = recent_dir.to_str()
                {
                    app.change_display_dir(recent_dir);
                }
            }

            if let Some(listed) = app
                .book_manager
                .listed_path(&recent_path, absolute_path.as_deref())
                && let Err(e) = app.open_book_for_reading_by_path(&listed, None)
            {
                error!("Failed to auto-load most recent book: {e}");
                app.show_error(format!("Failed to auto-load recent book: {e}"));
            }
        } else if auto_load_recent && is_first_time_user {
            // No bookmarks exist - show help popup for first-time users
            // Set previous panel to NavigationList so ESC returns there
            app.previous_main_panel = MainPanel::NavigationList;
            app.help_popup = Some(HelpPopup::new());
            app.focused_panel = FocusedPanel::Popup(PopupWindow::Help);
        }

        // Show PDF settings popup for upgrading users who haven't configured PDF settings yet
        // (but only if terminal supports graphics and not first-time user)
        #[cfg(feature = "pdf")]
        if !is_first_time_user
            && !app.settings.load().pdf_settings_configured
            && app.pdf_supports_graphics
            && app.pdf_password_prompt.is_none()
        {
            app.previous_main_panel = MainPanel::NavigationList;
            app.settings_popup = Some(app.make_settings_popup(SettingsTab::General));
            app.focused_panel = FocusedPanel::Popup(PopupWindow::Settings);
            // Mark as configured so we don't show again
            app.settings
                .update(|settings| settings.pdf_settings_configured = true);
        }

        app
    }

    fn execute_lookup_command(&mut self, selected_text: &str) {
        let Some(command_template) = self.settings.load().lookup_command.clone() else {
            self.show_info(
                "No lookup command configured. Set lookup_command in settings (Space+s).",
            );
            return;
        };

        let trimmed = selected_text.trim();
        if trimmed.is_empty() {
            self.show_info("No text selected");
            return;
        }

        // Shell-escape the selected text with single quotes
        let escaped = trimmed.replace('\'', "'\\''");
        let command = if command_template.contains("{}") {
            command_template.replace("{}", &escaped)
        } else {
            format!("{} '{}'", command_template, escaped)
        };

        let display = self.settings.load().lookup_display;
        match display {
            settings::LookupDisplay::FireAndForget => {
                match std::process::Command::new("sh")
                    .arg("-c")
                    .arg(&command)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(_) => self.show_info(format!("Launched: {}", command_template)),
                    Err(e) => self.show_error(format!("Failed to launch command: {e}")),
                }
            }
            settings::LookupDisplay::Popup => {
                let word = if trimmed.len() > 40 {
                    format!(
                        "{}...",
                        &trimmed[..trimmed
                            .char_indices()
                            .nth(37)
                            .map(|(i, _)| i)
                            .unwrap_or(trimmed.len())]
                    )
                } else {
                    trimmed.to_string()
                };

                let result = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(&command)
                    .output();

                let popup_result = match result {
                    Ok(output) => {
                        if output.status.success() {
                            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
                        } else {
                            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                            if stderr.is_empty() {
                                Err(format!("Command exited with status {}", output.status))
                            } else {
                                Err(stderr)
                            }
                        }
                    }
                    Err(e) => Err(format!("Failed to run command: {e}")),
                };

                if let FocusedPanel::Main(panel) = self.focused_panel {
                    self.previous_main_panel = panel;
                }
                self.lookup_popup = Some(LookupPopup::new(word, popup_result));
                self.focused_panel = FocusedPanel::Popup(PopupWindow::Lookup);
            }
        }
    }

    pub fn is_profiling(&self) -> bool {
        self.profiler.lock().unwrap().is_some()
    }

    fn toggle_profiling(&mut self) {
        #[cfg(feature = "profile")]
        {
            let mut profiler_lock = self.profiler.lock().unwrap();

            if profiler_lock.is_none() {
                debug!("Profiling started");
                *profiler_lock = Some(pprof::ProfilerGuard::new(1000).unwrap());
            } else {
                debug!("Profiling stopped and saved");

                if let Some(guard) = profiler_lock.take() {
                    if let Ok(report) = guard.report().build() {
                        let file = std::fs::File::create("flamegraph.svg").unwrap();
                        report.flamegraph(file).unwrap();
                    } else {
                        debug!("Could not build profile report");
                    }
                }
            }
        }

        #[cfg(not(feature = "profile"))]
        {
            self.notifications
                .warn("Profiling requires a build with the `profile` feature");
        }
    }

    // =============================================================================
    // HIGH-LEVEL APPLICATION ACTIONS
    // =============================================================================
    // These methods encapsulate complete user actions and maintain consistent state

    /// Check if we're currently in PDF reading mode
    #[cfg(feature = "pdf")]
    pub fn is_pdf_mode(&self) -> bool {
        self.pdf_reader.is_some()
    }

    #[cfg(not(feature = "pdf"))]
    pub fn is_pdf_mode(&self) -> bool {
        false
    }

    /// Clear PDF graphics from terminal when switching away from PDF mode
    #[cfg(feature = "pdf")]
    fn clear_pdf_graphics(is_kitty: bool) {
        if is_kitty || crate::terminal_overlay::kitty_delete_overlay_hack_enabled() {
            let _ = crate::pdf::kittyv2::delete_all_images();
        }
    }

    /// PDF and DjVu pages are images, so `--no-images` makes them unopenable.
    fn blocked_by_no_images(path: &str) -> bool {
        #[cfg(feature = "pdf")]
        {
            crate::terminal::images_disabled()
                && matches!(
                    BookManager::detect_format(path),
                    Some(BookFormat::Pdf | BookFormat::Djvu)
                )
        }
        #[cfg(not(feature = "pdf"))]
        {
            let _ = path;
            false
        }
    }

    /// Open a book for reading by index - delegates to path-based opening
    pub fn open_book_for_reading(&mut self, book_index: usize) -> Result<OpenOutcome> {
        if let Some(book_info) = self.book_manager.get_book_info(book_index) {
            let path = book_info.path.clone();
            self.open_book_for_reading_by_path(&path, None)
        } else {
            anyhow::bail!("Invalid book index: {}", book_index)
        }
    }

    pub fn open_book_for_reading_by_path(
        &mut self,
        path: &str,
        position: Option<OpenPosition>,
    ) -> Result<OpenOutcome> {
        self.open_book_for_reading_with_context(path, None, position)
    }

    pub fn open_book_for_reading_with_source_bookmarks(
        &mut self,
        path: &str,
        source_bookmarks: &str,
    ) -> Result<OpenOutcome> {
        self.open_book_for_reading_in_library(path, source_bookmarks, None)
    }

    /// Open a book whose bookmarks and comments belong to the library of `source_bookmarks`.
    pub fn open_book_for_reading_in_library(
        &mut self,
        path: &str,
        source_bookmarks: &str,
        position: Option<OpenPosition>,
    ) -> Result<OpenOutcome> {
        let context_override = self.context_override_for_source_bookmarks(source_bookmarks)?;
        self.open_book_for_reading_with_context(path, context_override, position)
    }

    fn open_book_for_reading_with_context(
        &mut self,
        path: &str,
        context_override: Option<LibraryContext>,
        position: Option<OpenPosition>,
    ) -> Result<OpenOutcome> {
        self.save_bookmark_with_throttle(true);
        let previous_override = self.current_context_override.take();
        self.current_context_override = context_override;
        match self.open_book_for_reading_by_path_inner(path, position) {
            Ok(OpenOutcome::Opened) => Ok(OpenOutcome::Opened),
            #[cfg(feature = "pdf")]
            Ok(OpenOutcome::PasswordRequired) => {
                let context_override =
                    std::mem::replace(&mut self.current_context_override, previous_override);
                self.open_pdf_password_prompt(path, context_override, position);
                Ok(OpenOutcome::PasswordRequired)
            }
            Err(e) => {
                self.current_context_override = previous_override;
                Err(e)
            }
        }
    }

    fn open_book_for_reading_by_path_inner(
        &mut self,
        path: &str,
        position: Option<OpenPosition>,
    ) -> Result<OpenOutcome> {
        let format = BookManager::detect_format(path)
            .ok_or_else(|| anyhow::anyhow!("Unsupported file format: {}", path))?;
        if Self::blocked_by_no_images(path) {
            anyhow::bail!(crate::terminal::NO_IMAGES_PDF_MESSAGE);
        }

        match (&format, &position) {
            (BookFormat::Epub | BookFormat::Html, Some(OpenPosition::Page(_))) => {
                anyhow::bail!("--page is not supported for EPUB files, use --chapter");
            }
            #[cfg(feature = "pdf")]
            (BookFormat::Pdf | BookFormat::Djvu, Some(OpenPosition::Chapter(_))) => {
                anyhow::bail!("--chapter is not yet supported for PDF files, use --page");
            }
            _ => {}
        }

        let path_owned = path.to_string();
        let skip_bookmarks = position.is_some() || self.test_mode;

        match format {
            #[cfg(feature = "pdf")]
            BookFormat::Pdf => {
                if Self::pdf_awaits_password(&path_owned) {
                    return Ok(OpenOutcome::PasswordRequired);
                }
                self.load_pdf(&path_owned, skip_bookmarks)?;
            }
            #[cfg(feature = "pdf")]
            BookFormat::Djvu => {
                self.load_pdf(&path_owned, skip_bookmarks)?;
            }
            BookFormat::Epub | BookFormat::Html => {
                self.load_epub(&path_owned, skip_bookmarks)?;
            }
            BookFormat::Dir => anyhow::bail!("Not a book: {}", path),
        }

        self.navigation_panel.current_book_path = Some(path_owned);
        self.focused_panel = FocusedPanel::Main(MainPanel::Content);
        self.sync_terminal_title();

        match position {
            Some(OpenPosition::Chapter(ch)) => {
                self.navigate_to_chapter(ch)?;
            }
            #[cfg(feature = "pdf")]
            Some(OpenPosition::Page(pg)) => {
                if let Some(ref mut pdf_reader) = self.pdf_reader {
                    pdf_reader.set_page(pg);
                }
            }
            #[cfg(not(feature = "pdf"))]
            Some(OpenPosition::Page(_)) => {
                anyhow::bail!("PDF support is not enabled");
            }
            None => {}
        }

        Ok(OpenOutcome::Opened)
    }

    /// Navigate to a specific chapter - ensures all state is properly updated
    /// If `skip_jump_list` is true, don't save to jump list (used during Ctrl+O/I navigation)
    pub fn navigate_to_chapter_inner(
        &mut self,
        chapter_index: usize,
        skip_jump_list: bool,
    ) -> Result<()> {
        // Save current location to jump list if changing chapters (unless skipping)
        if !skip_jump_list
            && self
                .current_book
                .as_ref()
                .is_some_and(|b| b.current_chapter() != chapter_index)
        {
            self.save_to_jump_list();
        }

        if let Some(doc) = &mut self.current_book {
            if doc.epub.set_current_chapter(chapter_index) {
                self.text_reader.clear_active_anchor();
                self.update_content();
                self.update_toc_state();
                self.save_bookmark_with_throttle(true); //save new location as a bookmark

                Ok(())
            } else {
                anyhow::bail!(
                    "Failed to navigate to chapter {}. Chapter is out of the range",
                    chapter_index
                )
            }
        } else {
            anyhow::bail!("No EPUB document loaded")
        }
    }

    /// Navigate to a specific chapter - convenience wrapper that saves to jump list
    pub fn navigate_to_chapter(&mut self, chapter_index: usize) -> Result<()> {
        self.navigate_to_chapter_inner(chapter_index, false)
    }

    /// Navigate to next or previous chapter - maintains all state consistency
    pub fn navigate_chapter_relative(&mut self, direction: ChapterDirection) -> Result<()> {
        // Save current location to jump list before navigating
        self.save_to_jump_list();

        if let Some(book) = &mut self.current_book {
            if (direction == ChapterDirection::Next && book.epub.go_next())
                || (direction == ChapterDirection::Previous && book.epub.go_prev())
            {
                self.update_content();
                self.update_toc_state();
                self.save_bookmark_with_throttle(true);
                Ok(())
            } else {
                anyhow::bail!("Already at the end/beginning of the book")
            }
        } else {
            anyhow::bail!("No document loaded")
        }
    }

    pub fn navigate_to_chapter_by_href(&mut self, href: &str) -> Result<()> {
        if let Some(ref mut book) = self.current_book {
            let chapter_path = std::path::PathBuf::from(href);
            if let Some(chapter_idx) = book.epub.resource_uri_to_chapter(&chapter_path) {
                self.navigate_to_chapter(chapter_idx)
            } else {
                anyhow::bail!("Failed to find chapter with href: {}", href)
            }
        } else {
            anyhow::bail!("No EPUB document loaded")
        }
    }

    pub fn switch_to_book_list_mode(&mut self) {
        self.navigation_panel.switch_to_book_mode();
        self.focused_panel = FocusedPanel::Main(MainPanel::NavigationList);
    }

    // =============================================================================
    // LOW-LEVEL INTERNAL METHODS
    // =============================================================================
    // These methods should only be called by high-level actions above

    pub fn load_epub(&mut self, path: &str, ignore_bookmarks: bool) -> Result<()> {
        #[cfg(feature = "pdf")]
        {
            // SGR-pixel mouse is a PDF-only mode; turn it off when leaving PDF.
            crate::inputs::pixel_mouse::disable();
            // Clear any PDF graphics from terminal before switching to EPUB
            if let Some(ref pdf_reader) = self.pdf_reader {
                Self::clear_pdf_graphics(pdf_reader.is_kitty);
            }
            self.pdf_service = None;
            self.pdf_reader = None;
            self.pdf_picker = None;
            self.pdf_conversion_tx = None;
            self.pdf_conversion_rx = None;
            self.pdf_pending_display = None;
            self.pdf_document_path = None;
            self.clear_synctex_state();
        }

        let mut doc = self.book_manager.load_epub(path).map_err(|e| {
            error!("Failed to load EPUB document: {e}");
            self.show_error(format!("Failed to load EPUB: {e}"));
            anyhow::anyhow!("Failed to load EPUB: {}", e)
        })?;

        info!(
            "Successfully loaded EPUB document {}, total_chapter: {}, current position: {}",
            path,
            doc.get_num_chapters(),
            doc.get_current_chapter()
        );

        // Extract metadata early (before doc is moved)
        let epub_title = doc.mdata("title").map(|m| m.value.clone());
        let epub_author = doc.mdata("creator").map(|m| m.value.clone());
        let abs_path = std::fs::canonicalize(path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());

        // Clear jump list when opening a new book (jump list is per-book)
        self.jump_list.clear();

        let path_buf = std::path::PathBuf::from(path);
        self.use_image_cache_of_current_book();
        if !crate::terminal::images_disabled()
            && let Err(e) = self.book_images.load_book(&path_buf)
        {
            error!("Failed to load book in BookImages: {e}");
        }

        // In test mode (ignore_bookmarks=true), use empty comments to avoid loading persistent state
        let mut comments = if ignore_bookmarks {
            BookComments::new_empty()
        } else {
            match BookComments::new(&path_buf, self.current_book_comments_dir()) {
                Ok(c) => c,
                Err(e) => {
                    warn!("Failed to initialize book comments: {e}");
                    BookComments::new_empty()
                }
            }
        };

        // Variables to store position to restore after content is loaded
        let mut node_to_restore = None;
        let mut bookmark_in_legacy_layout = false;

        if !ignore_bookmarks
            && let Some(bookmark) = self.current_book_bookmarks().get_bookmark(path)
        {
            let chapter_to_restore = Self::find_chapter_index_by_href(&doc, &bookmark.chapter_href);

            if let Some(chapter_index) = chapter_to_restore {
                if !doc.set_current_chapter(chapter_index) {
                    // Fallback: ensure we're within bounds
                    let safe_chapter = chapter_index.min(doc.get_num_chapters().saturating_sub(1));
                    if !doc.set_current_chapter(safe_chapter) {
                        error!("Failed to restore bookmark, staying at chapter 0");
                    }
                }

                if let Some(node_idx) = bookmark.node_index {
                    node_to_restore = Some(node_idx);
                    bookmark_in_legacy_layout = bookmark.anchor_layout.is_none();
                }
            } else {
                warn!("Could not find chapter for href: {}", bookmark.chapter_href);
            }
        } else if doc.get_num_chapters() > 1 {
            if doc.go_next() {
                if doc.get_current_str().is_none() {
                    error!(
                        "WARNING: No content at new position {} after go_next()",
                        doc.get_current_chapter()
                    );
                }
            } else {
                error!("Failed to move to next chapter with go_next()");
                error!(
                    "Current position: {}, Total chapters: {}",
                    doc.get_current_chapter(),
                    doc.get_num_chapters()
                );

                // Try alternative: set_current_chapter
                info!("Attempting fallback: set_current_chapter(1)");
                if doc.set_current_chapter(1) {
                    info!("Fallback successful: moved to chapter 1 using set_current_chapter");
                } else {
                    error!("Fallback also failed - unable to navigate in this EPUB");
                    // Don't fail completely - stay at chapter 0
                    info!("Staying at chapter 0 as fallback");
                }
            }
        }

        let initial_chapter = doc.get_current_chapter();
        let analysis = analyze_epub(&mut doc, initial_chapter);

        let mut moved_to_new_layout = false;
        if comments.has_legacy_layout_comments() {
            let chapter_by_href: HashMap<String, usize> = (0..doc.get_num_chapters())
                .filter_map(|index| Self::get_chapter_href(&doc, index).map(|href| (href, index)))
                .collect();
            match comments.migrate_legacy_layout(|href, target| {
                let index = *chapter_by_href.get(href)?;
                let map = analysis.dialog_anchor_maps.get(index)?.as_ref()?;
                Some(map.map_target(target))
            }) {
                Ok(0) => {}
                Ok(moved) => {
                    info!("Moved {moved} comments to the unmerged dialog layout");
                    moved_to_new_layout = true;
                }
                Err(e) => {
                    error!("Failed to save comments moved to the unmerged dialog layout: {e}")
                }
            }
        }
        if bookmark_in_legacy_layout
            && let (Some(node), Some(Some(map))) = (
                node_to_restore,
                analysis.dialog_anchor_maps.get(initial_chapter),
            )
        {
            let mapped = map.map_node(node);
            if mapped != node {
                info!(
                    "Moved reading position from block {node} to {mapped} for the unmerged dialog layout"
                );
                node_to_restore = Some(mapped);
                moved_to_new_layout = true;
            }
        }
        self.text_reader
            .set_book_comments(Arc::new(Mutex::new(comments)));

        let mut search_engine = SearchEngine::new();
        search_engine.process_chapters(analysis.search_sections);
        self.book_search = Some(BookSearch::new(search_engine));

        let chapter_node_counts = ChapterNodeCounts {
            counts: analysis.node_counts,
            total: analysis.total_nodes,
        };
        let dialog_anchor_maps = analysis
            .dialog_anchor_maps
            .into_iter()
            .enumerate()
            .filter_map(|(index, map)| map.filter(|m| !m.is_identity()).map(|m| (index, m)))
            .collect();
        let mut current_book = EpubBook::new(
            path.to_string(),
            doc,
            chapter_node_counts,
            analysis.initial_chapter,
            dialog_anchor_maps,
        );
        self.switch_to_toc_mode(&mut current_book);

        self.current_book = Some(current_book);
        self.update_content();

        if let Some(node_idx) = node_to_restore {
            self.text_reader.restore_to_node_index(node_idx);
        }

        if moved_to_new_layout {
            self.notifications.notify_for(
                "Saved positions updated for the new dialogue layout; older versions will misplace them",
                crate::notification::NotificationLevel::Info,
                Duration::from_secs(12),
            );
        }

        // Save initial bookmark with metadata AFTER chapter restoration
        if !ignore_bookmarks {
            let book_state = self.current_book.as_ref().map(|book| {
                let href = Self::get_chapter_href(&book.epub, book.current_chapter())
                    .unwrap_or_else(|| format!("chapter_{}", book.current_chapter()));
                (href, book.current_chapter(), book.total_chapters())
            });
            if let Some((chapter_href, current_ch, total_ch)) = book_state {
                self.current_book_bookmarks_mut().save_initial_bookmark(
                    path,
                    chapter_href,
                    Some(current_ch),
                    Some(total_ch),
                    None,
                    epub_title,
                    epub_author,
                    abs_path,
                );
            }
        }

        Ok(())
    }

    /// Whether the PDF is encrypted and no password entered in this session fits it.
    #[cfg(feature = "pdf")]
    fn pdf_awaits_password(path: &str) -> bool {
        use crate::pdf::DocumentOpenError;
        matches!(
            crate::pdf::open_document(Path::new(path)),
            Err(DocumentOpenError::PasswordRequired | DocumentOpenError::WrongPassword)
        )
    }

    #[cfg(feature = "pdf")]
    fn open_pdf_password_prompt(
        &mut self,
        path: &str,
        context_override: Option<LibraryContext>,
        position: Option<OpenPosition>,
    ) {
        let file_name = Path::new(path).file_name().map_or_else(
            || path.to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.pdf_password_prompt = Some(PdfPasswordPrompt {
            popup: PdfPasswordPopup::new(file_name),
            path: path.to_string(),
            context_override,
            position,
            mark_jump: None,
            watch: false,
        });
    }

    #[cfg(feature = "pdf")]
    fn cancel_pdf_password_prompt(&mut self) {
        self.pdf_password_prompt = None;
    }

    #[cfg(feature = "pdf")]
    fn handle_pdf_password_key(&mut self, key: crossterm::event::KeyEvent) {
        let action = self
            .pdf_password_prompt
            .as_mut()
            .and_then(|prompt| prompt.popup.handle_key(key));
        match action {
            Some(PdfPasswordAction::Submit) => self.submit_pdf_password(),
            Some(PdfPasswordAction::Cancel) => self.cancel_pdf_password_prompt(),
            None => {}
        }
    }

    #[cfg(feature = "pdf")]
    fn submit_pdf_password(&mut self) {
        use crate::pdf::DocumentOpenError;

        let Some(prompt) = self.pdf_password_prompt.as_mut() else {
            return;
        };
        match crate::pdf::unlock_document(Path::new(&prompt.path), prompt.popup.password()) {
            Ok(()) => {}
            Err(DocumentOpenError::WrongPassword) => {
                prompt.popup.reject();
                return;
            }
            Err(e) => {
                error!("Failed to unlock {}: {e}", prompt.path);
                self.cancel_pdf_password_prompt();
                self.show_error(format!("Failed to open book: {e}"));
                return;
            }
        }

        let Some(prompt) = self.pdf_password_prompt.take() else {
            return;
        };
        let covered = self.focused_panel;
        match self.open_book_for_reading_with_context(
            &prompt.path,
            prompt.context_override,
            prompt.position,
        ) {
            Ok(OpenOutcome::Opened) => {
                // A popup that opened under the prompt stays up over the book.
                if let FocusedPanel::Popup(_) = covered {
                    self.previous_main_panel = MainPanel::Content;
                    self.focused_panel = covered;
                }
                if let Some((page, scroll_offset, line_idx)) = prompt.mark_jump {
                    self.apply_pdf_mark_jump(page, scroll_offset, line_idx);
                }
                if prompt.watch {
                    self.set_pdf_watching(true);
                }
            }
            Ok(OpenOutcome::PasswordRequired) => {}
            Err(e) => {
                error!("Failed to open book at path {}: {e}", prompt.path);
                self.show_error(format!("Failed to open book: {e}"));
            }
        }
    }

    /// Load a PDF document
    #[cfg(feature = "pdf")]
    pub fn load_pdf(&mut self, path: &str, ignore_bookmarks: bool) -> Result<()> {
        info!("Loading PDF document: {path}");

        // Close any existing EPUB
        self.current_book = None;
        // Clear any existing book search (will be re-initialized on demand for new PDF)
        self.book_search = None;

        // Query picker with retries and reuse it for both font-size and terminal capability
        // detection. On some terminals, the first query can fail during startup.
        let mut picker = None;
        for _ in 0..3 {
            if let Ok(p) = crate::vendored::ratatui_image::picker::Picker::from_query_stdio() {
                picker = Some(p);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let cell_size = picker
            .as_ref()
            .map(|picker| {
                let (width, height) = picker.font_size();
                CellSize::new(width, height)
            })
            .unwrap_or(self.pdf_font_size);

        // Get theme colors for rendering (MuPDF format: 0xRRGGBB)
        let palette = crate::theme::current_theme();
        let (black, white) = Self::palette_to_mupdf_colors(palette);

        // Detect terminal protocol and capabilities
        let caps = match picker.as_mut() {
            Some(picker) => crate::terminal::detect_terminal_with_picker(picker),
            None => crate::terminal::detect_terminal_with_probe(),
        };
        crate::pdf::kittyv2::set_kitty_tmux_placeholder_anchors(
            crate::terminal::supports_tmux_placeholder_anchors(&caps),
        );
        self.pdf_supports_graphics = caps.supports_graphics;
        self.book_manager.supports_graphics = caps.supports_graphics;
        self.pdf_supports_scroll_mode = caps.pdf.supports_scroll_mode;

        if let Some(reason) = caps.pdf.blocked_reason.as_ref() {
            warn!("{reason}");
            self.notifications.show_warning(reason.clone());
            return Ok(());
        }

        let is_kitty = matches!(
            caps.protocol,
            Some(crate::terminal::GraphicsProtocol::Kitty)
        );
        let use_kitty = is_kitty;

        // Create render service (use a smaller cache for Kitty to cap memory)
        let cache_size = if is_kitty {
            DEFAULT_CACHE_SIZE_KITTY
        } else {
            DEFAULT_CACHE_SIZE
        };
        let doc_path = std::path::PathBuf::from(path);
        let mut service = RenderService::with_config(
            doc_path.clone(),
            cell_size,
            black,
            white,
            DEFAULT_WORKERS,
            cache_size,
            DEFAULT_PREFETCH_RADIUS,
        );

        // Get document info
        let doc_info = service.document_info().cloned();
        let page_count = doc_info.as_ref().map_or(0, |info| info.page_count);
        let doc_title = doc_info.as_ref().and_then(|info| info.title.clone());
        let toc_entries = doc_info
            .as_ref()
            .map_or_else(Vec::new, |info| info.toc.clone());

        let doc_author = doc_info.as_ref().and_then(|info| info.author.clone());

        info!(
            "PDF loaded: {} pages, title: {:?}, author: {:?}",
            page_count,
            doc_title.as_deref().unwrap_or("(none)"),
            doc_author.as_deref().unwrap_or("(none)")
        );

        // Save initial bookmark with metadata
        let abs_path = std::fs::canonicalize(path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let restored_page = if !ignore_bookmarks {
            self.current_book_bookmarks()
                .get_bookmark(path)
                .and_then(|b| b.pdf_page)
        } else {
            None
        };
        self.current_book_bookmarks_mut().save_initial_bookmark(
            path,
            restored_page
                .map(|p: usize| p.to_string())
                .unwrap_or_else(|| "0".to_string()),
            None,
            Some(page_count),
            restored_page.or(Some(0)),
            doc_title.clone(),
            doc_author,
            abs_path,
        );

        // is_iterm = actual iTerm terminal (for feature restrictions like normal mode)
        let is_iterm = caps.kind == crate::terminal::TerminalKind::ITerm;
        let supports_comments = caps.pdf.supports_comments;

        // Get initial page and zoom from bookmark if available (unless ignored)
        let bookmark = if ignore_bookmarks {
            None
        } else {
            self.current_book_bookmarks().get_bookmark(path)
        };
        let mut initial_page = bookmark
            .and_then(|b| {
                b.pdf_page
                    .or(b.chapter_index)
                    .or_else(|| b.chapter_href.parse::<usize>().ok())
            })
            .unwrap_or(0);
        if page_count > 0 && initial_page >= page_count {
            initial_page = page_count - 1;
        }
        let bookmark_zoom = bookmark.and_then(|b| b.pdf_zoom);
        let bookmark_pan = bookmark.and_then(|b| b.pdf_pan);
        let bookmark_invert = bookmark.and_then(|b| b.pdf_invert_images);
        let bookmark_themed = bookmark.and_then(|b| b.pdf_themed_rendering);

        // Initialize PDF comments for terminals with image protocol support (Kitty, iTerm2).
        // Comments are always loaded so underlines are visible even in ToC mode.
        // comments_enabled controls sidebar UI and interactions (zen mode only).
        // In test mode (ignore_bookmarks=true), use empty comments to avoid loading persistent state.
        let (comments_enabled, book_comments) = if supports_comments {
            let comments = if ignore_bookmarks {
                crate::comments::BookComments::new_empty()
            } else {
                match crate::comments::BookComments::new(
                    std::path::Path::new(path),
                    self.current_book_comments_dir(),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        log::warn!("Failed to initialize PDF comments: {e}");
                        crate::comments::BookComments::new_empty()
                    }
                }
            };
            (
                supports_comments, // UI interactions available whenever protocol supports it
                Some(std::sync::Arc::new(std::sync::Mutex::new(comments))),
            )
        } else {
            (false, None)
        };

        // Create PDF reader state with persisted settings
        // Prefer per-book zoom from bookmark, fall back to global setting
        let runtime_settings = self.settings.load();
        let pdf_scale = bookmark_zoom.unwrap_or(runtime_settings.pdf_scale);
        let pdf_pan_shift = bookmark_pan.unwrap_or(runtime_settings.pdf_pan_shift);
        log::info!(
            "PDF startup params: path={}, cell_size={:?}, picker_ok={}, bookmark_zoom={:?}, effective_zoom={}, layout={:?}, mode={:?}",
            path,
            cell_size.as_tuple(),
            picker.is_some(),
            bookmark_zoom,
            pdf_scale,
            runtime_settings.pdf_page_layout_mode,
            runtime_settings.pdf_render_mode
        );
        let uses_iterm2_protocol = caps.protocol == Some(crate::terminal::GraphicsProtocol::Iterm2);
        let uses_sixel_protocol = caps.protocol == Some(crate::terminal::GraphicsProtocol::Sixel);
        let mut pdf_reader = PdfReaderState::new(
            path.to_string(),
            is_kitty,
            is_iterm,
            initial_page,
            pdf_scale,
            pdf_pan_shift,
            0, // global_scroll_offset
            palette.clone(),
            crate::theme::current_theme_index(),
            comments_enabled,
            supports_comments,
            book_comments,
            path.to_string(),
            self.settings.clone(),
        );
        pdf_reader.uses_iterm2_protocol = uses_iterm2_protocol;
        pdf_reader.uses_sixel_protocol = uses_sixel_protocol;
        pdf_reader.sixel_margin_scroll = caps.pdf.sixel_margin_scroll;
        if use_kitty
            && initial_page > 0
            && runtime_settings.pdf_render_mode == crate::settings::PdfRenderMode::Scroll
        {
            pdf_reader.pending_initial_scroll_page = Some(initial_page);
        }
        if let Some(inverted) = bookmark_invert {
            pdf_reader.invert_images = inverted;
            if !inverted {
                service.apply_command(crate::pdf::Command::ToggleInvertImages);
            }
        }
        if let Some(themed) = bookmark_themed {
            pdf_reader.themed_rendering = themed;
            if !themed {
                service.apply_command(crate::pdf::Command::SetColors {
                    black: -1,
                    white: -1,
                });
            }
        }
        // Transparent (alpha) rendering is only possible on the Kitty graphics protocol.
        if use_kitty && runtime_settings.transparent_background {
            service.apply_command(crate::pdf::Command::SetTransparent(true));
        }
        if let Some(supported) = self.pdf_kitty_delete_range_support {
            pdf_reader.kitty_delete_range_supported = supported;
        }

        pdf_reader.set_doc_title(doc_title);
        pdf_reader.toc_entries = toc_entries;
        let initial_comment_rects = pdf_reader.initial_comment_rects();
        let initial_highlight_overlays = pdf_reader.initial_highlight_overlays();
        if page_count > 0 {
            let mut rendered = Vec::with_capacity(page_count);
            for _ in 0..page_count {
                rendered.push(crate::widget::pdf_reader::RenderedInfo::default());
            }
            pdf_reader.rendered = rendered;
            pdf_reader.page_numbers.set_targets(page_count);

            // Feed pre-collected page number samples for content-page mode
            if let Some(info) = doc_info {
                for &(page_num, printed) in &info.page_number_samples {
                    pdf_reader.page_numbers.observe_sample(page_num, printed);
                }
            }
        }

        let mut conversion_tx = None;
        let mut conversion_rx = None;
        let cached_shm_support = self.pdf_kitty_shm_support;
        let disable_shm = std::env::var("BOOKOKRAT_DISABLE_KITTY_SHM").is_ok();
        let mut kitty_shm_support = cached_shm_support.unwrap_or(!disable_shm);
        let mut pdf_picker = picker;

        if let Some(picker) = pdf_picker.take() {
            let (cmd_tx, cmd_rx) = flume::unbounded();
            let (render_tx, render_rx) = flume::unbounded();
            const PRERENDER_PAGES: usize = 20;

            if use_kitty {
                self.pdf_kitty_shm_support = Some(kitty_shm_support);
            } else {
                kitty_shm_support = false;
            }

            if let Err(e) = std::thread::Builder::new()
                .name("pdf-converter".to_string())
                .spawn(move || {
                    let _ = crate::pdf::run_conversion_loop(
                        render_tx,
                        cmd_rx,
                        picker,
                        PRERENDER_PAGES,
                        kitty_shm_support,
                        runtime_settings.pdf_show_link_underlines,
                    );
                })
            {
                log::error!("Failed to spawn PDF converter thread: {e}");
            }

            conversion_tx = Some(cmd_tx);
            conversion_rx = Some(render_rx);
        }

        self.pdf_service = Some(service);
        self.pdf_reader = Some(pdf_reader);
        self.pdf_document_path = Some(doc_path.clone());
        self.pdf_font_size = cell_size;
        // Enable SGR-pixel mouse for this PDF session (no-op if unsupported),
        // using the renderer's authoritative cell size so sub-cell link
        // hit-testing aligns with what's drawn.
        crate::inputs::pixel_mouse::enable_for_pdf(cell_size.width, cell_size.height);
        self.pdf_picker = pdf_picker;
        self.pdf_conversion_tx = conversion_tx;
        self.pdf_conversion_rx = conversion_rx;

        self.refresh_synctex_state(&doc_path, true);

        // Sync initial page and scale to service so first render requests the correct page
        // at the correct zoom level. Use set_current_page_no_render to avoid triggering
        // a render with zero area.
        if let Some(ref mut service) = self.pdf_service {
            service.set_current_page_no_render(initial_page);
            // Kitty zoom is display-only; applying worker scale here would double-apply
            // persisted zoom (render-time scale * display-time zoom).
            if !use_kitty && (pdf_scale - 1.0).abs() > f32::EPSILON {
                service.apply_command(crate::pdf::Command::SetScale(pdf_scale));
            }
        }

        // Defer the initial render until the layout is known to avoid 0-sized pages.
        if let Some(cmd_tx) = self.pdf_conversion_tx.as_ref() {
            let _ = cmd_tx.send(crate::pdf::ConversionCommand::SetPageCount(page_count));
            let _ = cmd_tx.send(crate::pdf::ConversionCommand::NavigateTo(initial_page));
            if !initial_comment_rects.is_empty() {
                let _ = cmd_tx.send(crate::pdf::ConversionCommand::UpdateComments(
                    initial_comment_rects,
                ));
            }
            if !initial_highlight_overlays.is_empty() {
                let _ = cmd_tx.send(crate::pdf::ConversionCommand::UpdateHighlights(
                    initial_highlight_overlays,
                ));
            }
        }

        // Switch navigation panel to PDF TOC mode
        self.switch_to_pdf_toc_mode();
        self.save_bookmark_with_throttle(true);

        Ok(())
    }

    /// Convert palette colors to MuPDF format (0xRRGGBB as i32)
    #[cfg(feature = "pdf")]
    fn palette_to_mupdf_colors(palette: &crate::theme::Base16Palette) -> (i32, i32) {
        fn color_to_i32(color: Color) -> i32 {
            let (r, g, b) = crate::color_mode::color_to_rgb(color).unwrap_or((0, 0, 0));
            ((r as i32) << 16) | ((g as i32) << 8) | (b as i32)
        }

        let black = color_to_i32(palette.base_00); // Background
        let white = color_to_i32(palette.base_05); // Foreground
        (black, white)
    }

    #[cfg(feature = "pdf")]
    fn render_pdf_in_area(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let Some(mut pdf_reader) = self.pdf_reader.take() else {
            return;
        };
        pdf_reader.zen_mode = self.zen_mode;

        let (text_color, border_color, _bg_color) =
            current_theme().get_panel_colors(self.is_main_panel(MainPanel::Content));
        let toc_height = self.get_navigation_panel_area().height as usize;

        pdf_reader.render_in_area(
            f,
            area,
            self.is_main_panel(MainPanel::Content),
            self.pdf_font_size.as_tuple(),
            text_color,
            border_color,
            self.theme_background(),
            self.pdf_service.as_mut(),
            self.pdf_conversion_tx.as_ref(),
            &mut self.pdf_pending_display,
            self.current_context_override
                .as_mut()
                .map(LibraryContext::bookmarks_mut)
                .unwrap_or_else(|| self.home_context.bookmarks_mut()),
            &mut self.last_bookmark_save,
            &mut self.navigation_panel.table_of_contents,
            toc_height,
        );

        self.pdf_reader = Some(pdf_reader);
    }

    /// Switch navigation panel to PDF TOC mode
    #[cfg(feature = "pdf")]
    fn switch_to_pdf_toc_mode(&mut self) {
        let pdf_path = match self.pdf_reader.as_ref() {
            Some(pdf) => pdf.name.clone(),
            None => return,
        };
        let saved_expansion_state = self
            .current_book_bookmarks()
            .get_bookmark(&pdf_path)
            .and_then(|b| b.toc_expansion_state.clone());

        let Some(ref pdf_reader) = self.pdf_reader else {
            return;
        };
        pdf_reader.switch_to_toc_mode(&mut self.navigation_panel);

        if let Some(state) = saved_expansion_state {
            self.navigation_panel
                .table_of_contents
                .apply_expansion_state(&state);
        }
    }

    #[cfg(feature = "pdf")]
    fn execute_pdf_display_plan(&mut self) {
        let Some(plan) = self.pdf_pending_display.take() else {
            return;
        };

        let has_popup = self.has_active_popup();

        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            return;
        };

        crate::widget::pdf_reader::execute_display_plan(
            plan,
            pdf_reader,
            has_popup,
            self.pdf_conversion_tx.as_ref(),
        );
    }

    #[cfg(feature = "pdf")]
    fn update_non_kitty_viewport(&mut self) {
        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            return;
        };
        crate::widget::pdf_reader::update_non_kitty_viewport(
            pdf_reader,
            self.pdf_conversion_tx.as_ref(),
        );
    }

    /// Handle Kitty graphics protocol eviction responses.
    /// When Kitty evicts an image from its cache and we try to display it,
    /// it returns an ENOENT error. This method processes those errors and
    /// marks the affected pages for re-render.
    #[cfg(feature = "pdf")]
    fn handle_kitty_eviction_responses(&mut self, event_source: &mut dyn EventSource) {
        use crate::pdf::ConversionCommand;

        let responses = event_source.take_kitty_responses();
        if responses.is_empty() {
            return;
        }

        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            return;
        };

        let mut evicted_pages = Vec::new();

        for response in responses {
            if response.is_evicted() || response.is_error() {
                if let Some(image_id) = response.image_id {
                    // Image IDs are based on page numbers (page_image_id = page + 1)
                    let page = image_id.saturating_sub(1) as usize;
                    log::debug!(
                        "Kitty response error for image {} (page {}): {}",
                        image_id,
                        page,
                        response.message
                    );

                    // Clear the Uploaded state for this page so it gets re-converted
                    if let Some(info) = pdf_reader.rendered.get_mut(page)
                        && let Some(crate::pdf::ConvertedImage::Kitty { ref img, .. }) = info.img
                        && img.is_uploaded()
                    {
                        log::debug!("Clearing evicted page {page} for re-render");
                        info.img = None;
                        evicted_pages.push(page);
                    }
                }
            } else {
                log::info!(
                    "Kitty response (non-eviction): image_id={:?} message={}",
                    response.image_id,
                    response.message
                );
            }
        }

        // Notify converter about failed pages
        if !evicted_pages.is_empty() {
            if let Some(tx) = self.pdf_conversion_tx.as_ref() {
                let _ = tx.send(ConversionCommand::DisplayFailed(evicted_pages.clone()));
            }
            if let (Some(service), Some(tx)) =
                (self.pdf_service.as_ref(), self.pdf_conversion_tx.as_ref())
            {
                for &page in &evicted_pages {
                    if let Some(cached) = service.get_cached_page(page) {
                        let _ = tx.send(ConversionCommand::EnqueuePage(Arc::clone(&cached)));
                    }
                }
            }
            // Force a redraw to trigger re-render
            if let Some(reader) = self.pdf_reader.as_mut() {
                reader.force_redraw();
            }
        }
    }

    /// Invalidate all Kitty images and re-enqueue them for conversion.
    /// Used after `delete_all_images()` to rebuild terminal graphics state.
    #[cfg(feature = "pdf")]
    fn re_enqueue_pdf_images(&mut self) {
        use crate::pdf::ConversionCommand;
        use std::sync::Arc;

        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            return;
        };
        let invalidated = pdf_reader.invalidate_kitty_images();
        if invalidated.is_empty() {
            return;
        }
        if let Some(tx) = self.pdf_conversion_tx.as_ref() {
            let _ = tx.send(ConversionCommand::DisplayFailed(invalidated.clone()));
        }
        if let (Some(service), Some(tx)) =
            (self.pdf_service.as_ref(), self.pdf_conversion_tx.as_ref())
        {
            for &page in &invalidated {
                if let Some(cached) = service.get_cached_page(page) {
                    let _ = tx.send(ConversionCommand::EnqueuePage(Arc::clone(&cached)));
                }
            }
        }
    }

    /// Get the href/path for a chapter at a specific index using the EPUB spine
    fn get_chapter_href(
        doc: &EpubDoc<BufReader<std::fs::File>>,
        chapter_index: usize,
    ) -> Option<String> {
        if chapter_index < doc.spine.len() {
            let spine_item = &doc.spine[chapter_index];
            if let Some(resource) = doc.resources.get(&spine_item.idref) {
                return Some(resource.path.to_string_lossy().to_string());
            }
        }
        None
    }

    /// Extract book title from file path (without extension)
    fn extract_book_title(file_path: &str) -> String {
        std::path::Path::new(file_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("book")
            .to_string()
    }

    /// Find chapter index by href/path
    fn find_chapter_index_by_href(
        doc: &EpubDoc<BufReader<std::fs::File>>,
        target_href: &str,
    ) -> Option<usize> {
        for (index, spine_item) in doc.spine.iter().enumerate() {
            if let Some(resource) = doc.resources.get(&spine_item.idref) {
                let path_str = resource.path.to_string_lossy();
                if path_str == target_href
                    || path_str.contains(target_href)
                    || target_href.contains(&*path_str)
                {
                    return Some(index);
                }
            }
        }
        None
    }

    fn switch_to_toc_mode(&mut self, book: &mut EpubBook) {
        let toc_items = TocParser::parse_toc_structure(&mut book.epub);
        let current_chapter_href = Self::get_chapter_href(&book.epub, book.current_chapter());
        let available_anchors =
            TableOfContents::anchors_for_items(&toc_items, current_chapter_href.as_deref());
        let active_section = self.text_reader.get_active_section(
            book.current_chapter(),
            current_chapter_href.as_deref(),
            &available_anchors,
        );

        let book_info = CurrentBookInfo {
            path: book.file.clone(),
            toc_items,
            current_chapter: book.current_chapter(),
            current_chapter_href,
            active_section,
        };

        let saved_expansion_state = self
            .current_book_bookmarks()
            .get_bookmark(&book.file)
            .and_then(|b| b.toc_expansion_state.clone());

        self.navigation_panel.switch_to_toc_mode(book_info);

        if let Some(state) = saved_expansion_state {
            self.navigation_panel
                .table_of_contents
                .apply_expansion_state(&state);
        }
    }

    fn update_toc_state(&mut self) {
        let nav_area = self.get_navigation_panel_area();
        let toc_height = nav_area.height as usize;

        if let Some(book) = &self.current_book {
            let current_chapter_href = Self::get_chapter_href(&book.epub, book.current_chapter());
            let current_chapter = book.current_chapter();
            let available_anchors = self
                .navigation_panel
                .table_of_contents
                .anchors_for_chapter(current_chapter_href.as_deref());
            let active_selection = self.text_reader.get_active_section(
                book.current_chapter(),
                current_chapter_href.as_deref(),
                &available_anchors,
            );

            self.navigation_panel
                .table_of_contents
                .update_navigation_info(
                    current_chapter,
                    current_chapter_href.clone(),
                    active_selection.clone(),
                );

            self.navigation_panel
                .table_of_contents
                .update_active_section(&active_selection, toc_height); // todo: double update is dumb
        }
    }

    pub fn save_bookmark(&mut self) {
        self.save_bookmark_with_throttle(false);
    }

    fn persist_toc_expansion_state(&mut self) {
        let path = {
            #[cfg(feature = "pdf")]
            {
                if let Some(ref pdf) = self.pdf_reader {
                    Some(pdf.name.clone())
                } else {
                    self.current_book.as_ref().map(|b| b.file.clone())
                }
            }
            #[cfg(not(feature = "pdf"))]
            {
                self.current_book.as_ref().map(|b| b.file.clone())
            }
        };
        if let Some(path) = path {
            let state = self
                .navigation_panel
                .table_of_contents
                .collect_expansion_state();
            self.current_book_bookmarks_mut()
                .set_toc_expansion_state(&path, state);
        }
    }

    fn handle_reading_history_action(
        &mut self,
        action: crate::reading_history::ReadingHistoryAction,
    ) {
        use crate::reading_history::ReadingHistoryAction;
        match action {
            ReadingHistoryAction::Close => {
                self.close_popup_to_previous();
                self.reading_history = None;
            }
            ReadingHistoryAction::OpenBook { path } => {
                let absolute_path = self
                    .home_bookmarks()
                    .get_bookmark(&path)
                    .and_then(|bookmark| bookmark.absolute_path.clone());
                if let Some(path) = self
                    .book_manager
                    .listed_path(&path, absolute_path.as_deref())
                {
                    self.set_main_panel_focus(MainPanel::Content);
                    self.reading_history = None;
                    if let Err(e) = self.open_book_for_reading_by_path(&path, None) {
                        self.show_error(format!("Failed to open book: {e}"));
                    }
                }
            }
            ReadingHistoryAction::OpenBookAbsolute {
                path,
                source_bookmarks,
            } => {
                let context_override = match self
                    .context_override_for_source_bookmarks(&source_bookmarks)
                {
                    Ok(context) => context,
                    Err(e) => {
                        self.show_error(format!("Failed to load source library bookmarks: {e}"));
                        return;
                    }
                };

                match self.open_book_for_reading_with_context(&path, context_override, None) {
                    Ok(_) => {
                        self.set_main_panel_focus(MainPanel::Content);
                        self.reading_history = None;
                    }
                    Err(e) => {
                        self.show_error(format!("Failed to open book: {e}"));
                    }
                }
            }
            ReadingHistoryAction::DeleteBookmark {
                path,
                source_bookmarks,
            } => {
                let is_currently_open = self.current_book.as_ref().is_some_and(|b| {
                    b.file == path
                        || std::fs::canonicalize(&b.file)
                            .ok()
                            .is_some_and(|abs| abs.to_string_lossy() == path)
                }) || {
                    #[cfg(feature = "pdf")]
                    {
                        self.pdf_document_path.as_ref().is_some_and(|p| {
                            p.to_string_lossy() == path
                                || std::fs::canonicalize(p)
                                    .ok()
                                    .is_some_and(|abs| abs.to_string_lossy() == path)
                        })
                    }
                    #[cfg(not(feature = "pdf"))]
                    false
                };
                if is_currently_open {
                    self.show_warning("Cannot delete bookmark for the currently open book");
                    return;
                }

                let removed = if let Some(context) =
                    self.context_for_source_bookmarks_mut(source_bookmarks.as_deref())
                {
                    context.bookmarks_mut().remove_bookmark(&path)
                } else if let Some(ref sb) = source_bookmarks {
                    match LibraryContext::load_from_bookmarks_path(sb) {
                        Ok(mut context) => context.bookmarks_mut().remove_bookmark(&path),
                        Err(e) => {
                            log::error!("Failed to load bookmarks for delete: {e}");
                            false
                        }
                    }
                } else {
                    false
                };
                if removed {
                    let home_bookmarks = self.home_bookmarks().clone();
                    if let Some(ref mut history) = self.reading_history {
                        history.reload(&home_bookmarks);
                    }
                }
            }
        }
    }

    fn home_bookmarks(&self) -> &Bookmarks {
        self.home_context.bookmarks()
    }

    fn has_open_book(&self) -> bool {
        #[cfg(feature = "pdf")]
        if self.pdf_reader.is_some() {
            return true;
        }
        self.current_book.is_some()
    }

    /// Makes `library` the home library. A book that is open keeps reading
    /// from and writing to the library it was opened in.
    fn enter_library(&mut self, library: LibraryLocation) {
        let bookmarks_file = library.bookmarks_file.as_deref();
        if self.home_context.file_path() == bookmarks_file {
            return;
        }
        self.save_bookmark_with_throttle(true);

        // One bookmarks file must never be loaded twice: two copies would
        // overwrite each other's saves. So the open book's library is moved
        // between the override and home slots, never reloaded.
        let returning = self
            .current_context_override
            .take_if(|context| context.file_path() == bookmarks_file);
        let open_book_lives_there = returning.is_some();
        let home = returning.unwrap_or_else(|| LibraryContext::open(library));
        let left = std::mem::replace(&mut self.home_context, home);
        if self.has_open_book() && !open_book_lives_there && self.current_context_override.is_none()
        {
            self.current_context_override = Some(left);
        }
    }

    /// The library of `folder` and the path the book list shows it under.
    /// `None` when folders are not libraries of their own.
    fn folder_library(&self, folder: &str) -> Result<Option<(LibraryLocation, String)>> {
        let Some(store) = self.library_store.as_ref() else {
            return Ok(None);
        };
        if self.book_manager.is_root(folder) {
            return Ok(Some((self.root_library.clone(), folder.to_string())));
        }
        // A folder's library names its books by absolute path, like any
        // library opened from elsewhere.
        let folder = std::fs::canonicalize(folder)?;
        let listed_as = folder
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("folder name is not valid UTF-8"))?
            .to_string();
        Ok(Some((store.paths_for(&folder)?.into(), listed_as)))
    }

    /// The most recently read book in the libraries of folders below the root.
    fn most_recent_nested_book(&self) -> Option<crate::library::NestedRecentBook> {
        let store = self.library_store.as_ref()?;
        if !self.settings.load().show_folders || self.book_manager.is_calibre_mode() {
            return None;
        }
        let root = std::fs::canonicalize(self.book_manager.root_directory()).ok()?;
        store.most_recent_nested_book(&root)
    }

    /// Extracted images go to the cache of the library the open book belongs to.
    fn use_image_cache_of_current_book(&mut self) {
        let cache_dir = self
            .current_book_context()
            .image_cache_dir
            .clone()
            .or_else(|| self.root_library.image_cache_dir.clone());
        let Some(cache_dir) = cache_dir.filter(|dir| *dir != self.image_cache_dir) else {
            return;
        };
        match ImageStorage::new(cache_dir.clone()) {
            Ok(storage) => {
                self.book_images = BookImages::new(Arc::new(storage));
                self.image_cache_dir = cache_dir;
            }
            Err(e) => error!("Failed to switch the image cache to {cache_dir:?}: {e}"),
        }
    }

    fn current_book_context(&self) -> &LibraryContext {
        self.current_context_override
            .as_ref()
            .unwrap_or(&self.home_context)
    }

    fn current_book_context_mut(&mut self) -> &mut LibraryContext {
        self.current_context_override
            .as_mut()
            .unwrap_or(&mut self.home_context)
    }

    fn context_for_source_bookmarks_mut(
        &mut self,
        source_bookmarks: Option<&str>,
    ) -> Option<&mut LibraryContext> {
        let is_home =
            source_bookmarks.is_none_or(|source| self.home_context.file_path() == Some(source));
        if is_home {
            return Some(&mut self.home_context);
        }

        let matches_override = self
            .current_context_override
            .as_ref()
            .is_some_and(|context| {
                source_bookmarks.is_some_and(|source| context.file_path() == Some(source))
            });
        if matches_override {
            return self.current_context_override.as_mut();
        }

        None
    }

    fn current_book_bookmarks(&self) -> &Bookmarks {
        self.current_book_context().bookmarks()
    }

    fn current_book_bookmarks_mut(&mut self) -> &mut Bookmarks {
        self.current_book_context_mut().bookmarks_mut()
    }

    fn current_book_comments_dir(&self) -> Option<&Path> {
        self.current_book_context().comments_dir()
    }

    fn context_override_for_source_bookmarks(
        &self,
        source_bookmarks: &str,
    ) -> anyhow::Result<Option<LibraryContext>> {
        if source_bookmarks.is_empty() {
            return Ok(None);
        }
        if self.home_context.file_path() == Some(source_bookmarks) {
            return Ok(None);
        }
        LibraryContext::load_from_bookmarks_path(source_bookmarks).map(Some)
    }

    pub fn save_bookmark_with_throttle(&mut self, force: bool) {
        // Handle PDF bookmarks
        #[cfg(feature = "pdf")]
        {
            let App {
                pdf_reader,
                current_context_override,
                home_context,
                last_bookmark_save,
                ..
            } = self;
            if let Some(pdf_reader) = pdf_reader.as_ref() {
                let bookmarks = current_context_override
                    .as_mut()
                    .map(LibraryContext::bookmarks_mut)
                    .unwrap_or_else(|| home_context.bookmarks_mut());
                pdf_reader.save_bookmark_with_throttle(bookmarks, last_bookmark_save, force);
                return;
            }
        }
        // Handle EPUB bookmarks
        let epub_state = self.current_book.as_ref().map(|book| {
            let chapter_href = Self::get_chapter_href(&book.epub, book.current_chapter())
                .unwrap_or_else(|| format!("chapter_{}", book.current_chapter()));
            let current_node = self.text_reader.get_current_node_index();
            let (book_progress, total_nodes) = book.compute_book_progress(current_node);
            (
                book.file.clone(),
                chapter_href,
                current_node,
                book.current_chapter(),
                book.total_chapters(),
                book_progress,
                total_nodes,
            )
        });
        if let Some((
            file,
            chapter_href,
            current_node,
            current_ch,
            total_ch,
            progress,
            total_nodes,
        )) = epub_state
        {
            self.current_book_bookmarks_mut().update_bookmark(
                &file,
                chapter_href,
                Some(current_node),
                Some(current_ch),
                Some(total_ch),
                None,
                None,
                None,
                progress,
                total_nodes,
            );

            let now = std::time::Instant::now();
            if force
                || now.duration_since(self.last_bookmark_save)
                    > std::time::Duration::from_millis(500)
            {
                if let Err(e) = self.current_book_bookmarks_mut().save() {
                    error!("Failed to save bookmark: {e}");
                }
                self.last_bookmark_save = now;
            }
        }
    }

    fn update_content(&mut self) {
        if let Some(book) = &mut self.current_book {
            let current_chapter = book.current_chapter();
            let analyzed_chapter = if book
                .initial_chapter_analysis
                .as_ref()
                .is_some_and(|analysis| analysis.index == current_chapter)
            {
                book.initial_chapter_analysis.take()
            } else {
                None
            };

            if let Some(chapter_file) = Self::get_chapter_href(&book.epub, current_chapter) {
                self.text_reader
                    .set_current_chapter_file(Some(chapter_file));
            } else {
                self.text_reader.set_current_chapter_file(None);
            }

            if let Some(analysis) = analyzed_chapter {
                self.text_reader
                    .set_content_from_document(analysis.document, analysis.title);
            } else {
                let (content, title) = match book.epub.get_current_str() {
                    Some((raw_html, _mime)) => {
                        let title = extract_chapter_title(&raw_html);
                        (raw_html, title)
                    }
                    None => {
                        error!("Failed to get raw HTML");
                        ("Error reading chapter content.".to_string(), None)
                    }
                };
                self.text_reader.set_content_from_string(&content, title);
            }
            self.text_reader.preload_image_dimensions(&self.book_images);
        } else {
            error!("No EPUB document loaded");
            self.text_reader.clear_content();
        }
    }

    pub fn scroll_down(&mut self) {
        self.text_reader.scroll_down();
        self.save_bookmark();
        self.update_toc_state(); // This will update active section
    }

    pub fn scroll_up(&mut self) {
        self.text_reader.scroll_up();
        self.save_bookmark();
        self.update_toc_state(); // This will update active section
    }

    pub fn scroll_half_screen_down(&mut self, screen_height: usize) {
        self.text_reader.scroll_half_screen_down(screen_height);
        self.save_bookmark();
        self.update_toc_state(); // This will update active section
    }

    fn scroll_half_screen_up(&mut self, screen_height: usize) {
        self.text_reader.scroll_half_screen_up(screen_height);
        self.save_bookmark();
        self.update_toc_state(); // This will update active section
    }

    fn scroll_full_screen_down(&mut self) {
        let h = self.text_reader.get_visible_height();
        self.text_reader.scroll_full_screen_down(h);
        self.save_bookmark();
        self.update_toc_state();
    }

    fn scroll_full_screen_up(&mut self) {
        let h = self.text_reader.get_visible_height();
        self.text_reader.scroll_full_screen_up(h);
        self.save_bookmark();
        self.update_toc_state();
    }

    /// Handle a mouse event with optional batching for scroll events
    /// When event_source is provided, scroll events will be batched for smoother scrolling
    ///
    /// event_source = None is only for testing to simulate scroll signals
    pub fn handle_and_drain_mouse_events(
        &mut self,
        initial_mouse_event: MouseEvent,
        event_source: Option<&mut dyn crate::event_source::EventSource>,
    ) {
        use std::time::Duration;

        #[cfg(any(test, feature = "test-utils"))]
        self.sync_terminal_size_from_test_context();

        let is_scroll_event = matches!(
            initial_mouse_event.kind,
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
        );

        if !is_scroll_event {
            self.handle_non_scroll_mouse_event(initial_mouse_event);
            return;
        }

        // for testing: event_source is None -> don't need to drain events
        if event_source.is_none() {
            match initial_mouse_event.kind {
                MouseEventKind::ScrollDown => self.apply_scroll(1, initial_mouse_event.column),
                MouseEventKind::ScrollUp => self.apply_scroll(-1, initial_mouse_event.column),
                _ => unreachable!(),
            }
            return;
        }

        // Batching logic for scroll events
        let event_source = event_source.unwrap();
        let mut scroll_down_count = 0;
        let mut scroll_up_count = 0;

        let initial_column = initial_mouse_event.column;

        // Count the initial event
        match initial_mouse_event.kind {
            MouseEventKind::ScrollDown => {
                scroll_down_count += 1;
            }
            MouseEventKind::ScrollUp => {
                scroll_up_count += 1;
            }
            _ => unreachable!(), // We already checked this is a scroll event
        }

        // Drain additional mouse scroll events that are queued up
        let drain_timeout = Duration::from_millis(0); // Non-blocking poll
        let max_drain_iterations = 50; // Safety limit to prevent infinite loops
        let mut drain_count = 0;
        let batch_start_time = std::time::Instant::now();

        while drain_count < max_drain_iterations
            && event_source.poll(drain_timeout).unwrap_or(false)
        {
            drain_count += 1;

            // Timeout circuit breaker - prevent infinite loops or excessive processing
            if batch_start_time.elapsed() > std::time::Duration::from_millis(100) {
                break;
            }

            if drain_count > 20 {
                // Safety check
                warn!(
                    "Warning: draining many events ({drain_count}), may indicate event accumulation issue"
                );
            }

            match event_source.read() {
                Ok(Event::Mouse(mouse_event)) => match mouse_event.kind {
                    MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                        //ignore
                        break;
                    }
                    MouseEventKind::ScrollDown => scroll_down_count += 1,
                    MouseEventKind::ScrollUp => scroll_up_count += 1,
                    _ => {
                        self.handle_non_scroll_mouse_event(mouse_event);
                        break;
                    }
                },
                Ok(_) => {
                    // Non-mouse event, stop draining.
                    // TODO: this event will be losts. in practice this doesn't happen
                    break;
                }
                Err(e) => {
                    warn!("Error reading event during batching: {e:?}");
                    break;
                }
            }
        }

        let net_scroll = scroll_down_count - scroll_up_count;

        self.apply_scroll(net_scroll, initial_column);
    }

    #[cfg(feature = "pdf")]
    fn pdf_scroll_axis_for_kind(kind: MouseEventKind) -> Option<PdfScrollAxis> {
        match kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => Some(PdfScrollAxis::Vertical),
            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                Some(PdfScrollAxis::Horizontal)
            }
            _ => None,
        }
    }

    #[cfg(feature = "pdf")]
    fn choose_pdf_scroll_axis(&mut self, scroll_events: &[MouseEvent]) -> PdfScrollAxis {
        let vertical_count = scroll_events
            .iter()
            .filter(|event| {
                Self::pdf_scroll_axis_for_kind(event.kind) == Some(PdfScrollAxis::Vertical)
            })
            .count();
        let horizontal_count = scroll_events
            .iter()
            .filter(|event| {
                Self::pdf_scroll_axis_for_kind(event.kind) == Some(PdfScrollAxis::Horizontal)
            })
            .count();

        let candidate = if horizontal_count > vertical_count {
            PdfScrollAxis::Horizontal
        } else {
            PdfScrollAxis::Vertical
        };

        let now = Instant::now();
        let active_lock = self.pdf_scroll_axis_lock.filter(|lock| {
            now.duration_since(lock.last_event)
                <= Duration::from_millis(PDF_SCROLL_AXIS_LOCK_TIMEOUT_MS)
        });

        let axis = if let Some(lock) = active_lock {
            if lock.axis == candidate {
                candidate
            } else {
                let candidate_count = match candidate {
                    PdfScrollAxis::Vertical => vertical_count,
                    PdfScrollAxis::Horizontal => horizontal_count,
                };
                let locked_count = match lock.axis {
                    PdfScrollAxis::Vertical => vertical_count,
                    PdfScrollAxis::Horizontal => horizontal_count,
                };

                if candidate_count < locked_count.saturating_add(PDF_SCROLL_AXIS_SWITCH_MARGIN) {
                    lock.axis
                } else {
                    candidate
                }
            }
        } else {
            candidate
        };

        let selected_count = match axis {
            PdfScrollAxis::Vertical => vertical_count,
            PdfScrollAxis::Horizontal => horizontal_count,
        };

        if selected_count > 0 {
            self.pdf_scroll_axis_lock = Some(PdfScrollAxisLock {
                axis,
                last_event: now,
            });
        }

        axis
    }

    #[cfg(feature = "pdf")]
    fn handle_and_drain_pdf_mouse_scroll_events(
        &mut self,
        initial_mouse_event: MouseEvent,
        event_source: &mut dyn crate::event_source::EventSource,
    ) -> PdfEventResult {
        let Some(_) = Self::pdf_scroll_axis_for_kind(initial_mouse_event.kind) else {
            return self.handle_pdf_event(&Event::Mouse(initial_mouse_event));
        };

        let mut scroll_events = vec![initial_mouse_event];
        let mut deferred_event = None;
        let drain_timeout = Duration::from_millis(0);
        let max_drain_iterations = 50;
        let mut drain_count = 0;
        let batch_start_time = Instant::now();

        while drain_count < max_drain_iterations
            && event_source.poll(drain_timeout).unwrap_or(false)
        {
            drain_count += 1;

            if batch_start_time.elapsed() > Duration::from_millis(100) {
                break;
            }

            if drain_count > 20 {
                warn!(
                    "Warning: draining many PDF mouse events ({drain_count}), may indicate event accumulation issue"
                );
            }

            match event_source.read() {
                Ok(Event::Mouse(mouse_event))
                    if Self::pdf_scroll_axis_for_kind(mouse_event.kind).is_some() =>
                {
                    scroll_events.push(mouse_event);
                }
                Ok(event) => {
                    deferred_event = Some(event);
                    break;
                }
                Err(e) => {
                    warn!("Error reading PDF mouse event during batching: {e:?}");
                    break;
                }
            }
        }

        let axis = self.choose_pdf_scroll_axis(&scroll_events);
        let mut result = PdfEventResult {
            handled: true,
            action: None,
        };

        for mouse_event in scroll_events
            .into_iter()
            .filter(|event| Self::pdf_scroll_axis_for_kind(event.kind) == Some(axis))
        {
            let event = Event::Mouse(mouse_event);
            let event_result = self.handle_pdf_event(&event);
            result.handled |= event_result.handled;
            if event_result.action == Some(AppAction::Quit) {
                result.action = Some(AppAction::Quit);
                break;
            }
        }

        if result.action != Some(AppAction::Quit)
            && let Some(event) = deferred_event
        {
            let event_result = self.handle_pdf_event(&event);
            result.handled |= event_result.handled;
            if event_result.action == Some(AppAction::Quit) {
                result.action = Some(AppAction::Quit);
            }
        }

        result
    }

    #[cfg(feature = "pdf")]
    fn should_route_pdf_mouse_to_ui(&self, mouse_event: &MouseEvent) -> bool {
        crate::widget::pdf_reader::should_route_mouse_to_ui(
            mouse_event,
            self.has_active_popup(),
            self.zen_mode,
            self.nav_panel_width(),
            self.help_bar_area,
        )
    }

    /// Handle non-scroll mouse events (clicks, drags, etc.)
    fn handle_non_scroll_mouse_event(&mut self, mouse_event: MouseEvent) {
        #[cfg(feature = "pdf")]
        if let Some(prompt) = self.pdf_password_prompt.as_ref() {
            if mouse_event.kind == MouseEventKind::Down(MouseButton::Left)
                && prompt
                    .popup
                    .is_outside_popup_area(mouse_event.column, mouse_event.row)
            {
                self.cancel_pdf_password_prompt();
            }
            return;
        }

        match mouse_event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.clear_highlight_palette();

                if self.handle_help_bar_click(mouse_event.column, mouse_event.row) {
                    return;
                }

                if !self.zen_mode && !self.has_active_popup() {
                    let border = self.nav_panel_width();
                    let col = mouse_event.column;
                    if border > 0 && (col == border - 1 || col == border) {
                        self.resizing_nav_panel = true;
                        return;
                    }
                }

                // Check if image popup is shown first - close it on any click
                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::ImagePopup)
                ) {
                    let click_x = mouse_event.column;
                    let click_y = mouse_event.row;
                    if let Some(ref popup) = self.image_popup
                        && popup.is_outside_popup_area(click_x, click_y)
                    {
                        self.image_popup = None;
                        self.close_popup_to_previous();
                    }
                    return; // Block all other interactions
                }

                // Handle help popup mouse clicks
                if matches!(self.focused_panel, FocusedPanel::Popup(PopupWindow::Help)) {
                    let click_x = mouse_event.column;
                    let click_y = mouse_event.row;

                    if let Some(ref help_popup) = self.help_popup {
                        // Check if click is outside popup area - close it
                        if help_popup.is_outside_popup_area(click_x, click_y) {
                            self.help_popup = None;
                            self.close_popup_to_previous();
                        }
                    }
                    return; // Block all other interactions
                }

                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::ReadingHistory)
                ) {
                    let click_x = mouse_event.column;
                    let click_y = mouse_event.row;

                    let mut action = None;
                    if let Some(ref mut history) = self.reading_history {
                        // Check if click is outside popup area - close it
                        if history.is_outside_popup_area(click_x, click_y) {
                            self.reading_history = None;
                            self.close_popup_to_previous();
                            return;
                        }

                        let click_type = self
                            .mouse_tracker
                            .detect_click_type(mouse_event.column, mouse_event.row);

                        match click_type {
                            ClickType::Single | ClickType::Triple => {
                                history.handle_mouse_click(mouse_event.column, mouse_event.row);
                            }
                            ClickType::Double => {
                                history.handle_mouse_click(mouse_event.column, mouse_event.row);
                                action = history.selected_action_public();
                            }
                        }
                    }
                    if let Some(action) = action {
                        self.handle_reading_history_action(action);
                    }
                    return;
                }

                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::BookStats)
                ) {
                    let click_x = mouse_event.column;
                    let click_y = mouse_event.row;

                    // Check if click is outside popup area - close it
                    if self.book_stat.is_outside_popup_area(click_x, click_y) {
                        self.book_stat.hide();
                        self.close_popup_to_previous();
                        return;
                    }

                    let click_type = self
                        .mouse_tracker
                        .detect_click_type(mouse_event.column, mouse_event.row);

                    match click_type {
                        ClickType::Single | ClickType::Triple => {
                            self.book_stat
                                .handle_mouse_click(mouse_event.column, mouse_event.row);
                        }
                        ClickType::Double => {
                            if self
                                .book_stat
                                .handle_mouse_click(mouse_event.column, mouse_event.row)
                                && let Some(chapter_index) =
                                    self.book_stat.get_selected_chapter_index()
                            {
                                self.book_stat.hide();
                                self.set_main_panel_focus(MainPanel::Content);
                                if let Err(e) = self.navigate_to_chapter(chapter_index) {
                                    error!("Failed to navigate to chapter {chapter_index}: {e}");
                                }
                            }
                        }
                    }
                    return;
                }

                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::CommentsViewer)
                ) {
                    let click_x = mouse_event.column;
                    let click_y = mouse_event.row;

                    if let Some(ref mut viewer) = self.comments_viewer {
                        // Check if click is outside popup area - close it
                        if viewer.is_outside_popup_area(click_x, click_y) {
                            viewer.save_position();
                            self.comments_viewer = None;
                            self.close_popup_to_previous();
                            return;
                        }

                        let click_type = self
                            .mouse_tracker
                            .detect_click_type(mouse_event.column, mouse_event.row);

                        match click_type {
                            ClickType::Single | ClickType::Triple => {
                                viewer.handle_mouse_click(mouse_event.column, mouse_event.row);
                            }
                            ClickType::Double => {
                                if viewer.handle_mouse_click(mouse_event.column, mouse_event.row)
                                    && let Some(entry) = viewer.selected_comment()
                                {
                                    let chapter_href = entry.chapter_href.clone();
                                    let node_index =
                                        entry.primary_comment().node_index().unwrap_or(0);
                                    viewer.save_position();
                                    self.comments_viewer = None;
                                    self.close_popup_to_previous();
                                    self.set_main_panel_focus(MainPanel::Content);

                                    // Ensure the reader restores to the correct node after navigation
                                    self.text_reader.restore_to_node_index(node_index);

                                    if let Err(e) = self.navigate_to_chapter_by_href(&chapter_href)
                                    {
                                        error!("Failed to navigate to chapter {chapter_href}: {e}");
                                        self.show_error(format!(
                                            "Failed to navigate to comment: {e}"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    return;
                }

                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::Settings)
                ) {
                    if let Some(ref popup) = self.settings_popup
                        && popup.is_outside_popup_area(mouse_event.column, mouse_event.row)
                    {
                        self.settings_popup = None;
                        self.close_popup_to_previous();
                        return;
                    }
                    if let Some(ref mut popup) = self.settings_popup
                        && let Some(action) =
                            popup.handle_mouse_click(mouse_event.column, mouse_event.row)
                    {
                        self.handle_settings_action(action);
                    }
                    return;
                }

                if matches!(self.focused_panel, FocusedPanel::Popup(PopupWindow::Lookup)) {
                    if let Some(ref popup) = self.lookup_popup
                        && popup.is_outside_popup_area(mouse_event.column, mouse_event.row)
                    {
                        self.lookup_popup = None;
                        if self.settings_popup.is_some() {
                            self.focused_panel = FocusedPanel::Popup(PopupWindow::Settings);
                        } else {
                            self.close_popup_to_previous();
                        }
                    }
                    return;
                }

                let nav_panel_width = self.nav_panel_width();
                if mouse_event.column < nav_panel_width {
                    self.focused_panel = FocusedPanel::Main(MainPanel::NavigationList);
                    self.text_reader.clear_selection();

                    let nav_area = self.get_navigation_panel_area();
                    let click_type = self
                        .mouse_tracker
                        .detect_click_type(mouse_event.column, mouse_event.row);

                    match click_type {
                        ClickType::Single | ClickType::Triple => {
                            let outcome = self.navigation_panel.handle_mouse_click(
                                mouse_event.column,
                                mouse_event.row,
                                nav_area,
                            );
                            if outcome
                                == crate::navigation_panel::MouseClickOutcome::ExpansionToggled
                            {
                                self.persist_toc_expansion_state();
                            }
                        }
                        ClickType::Double => {
                            let outcome = self.navigation_panel.handle_mouse_click(
                                mouse_event.column,
                                mouse_event.row,
                                nav_area,
                            );
                            if outcome
                                == crate::navigation_panel::MouseClickOutcome::ExpansionToggled
                            {
                                self.persist_toc_expansion_state();
                            }
                            if outcome.handled()
                                && let Some(action) = self.navigation_panel.get_enter_action()
                            {
                                self.handle_navigation_panel_action(action);
                            }
                        }
                    }
                } else {
                    // Click in content area (right 70% of screen)
                    if !self.is_main_panel(MainPanel::Content) {
                        self.focused_panel = FocusedPanel::Main(MainPanel::Content);
                        // Clear manual navigation flag when switching to content
                        self.navigation_panel
                            .table_of_contents
                            .clear_manual_navigation();
                    }

                    let click_type = self
                        .mouse_tracker
                        .detect_click_type(mouse_event.column, mouse_event.row);

                    match click_type {
                        ClickType::Single => {
                            // Check if click is on an image
                            if let Some(image_src) = self
                                .text_reader
                                .check_image_click(mouse_event.column, mouse_event.row)
                            {
                                let is_ctrl_held =
                                    mouse_event.modifiers.contains(KeyModifiers::CONTROL);

                                if is_ctrl_held {
                                    // Ctrl+Click always opens image popup
                                    self.handle_image_click(&image_src, self.terminal_size);
                                } else if let Some(link_info) =
                                    self.text_reader.check_link_at_screen_position(
                                        mouse_event.column,
                                        mouse_event.row,
                                    )
                                {
                                    // Click on linked image navigates to link
                                    if let Err(e) = self.handle_link_click(&link_info) {
                                        error!("Failed to handle link click: {e}");
                                    }
                                } else {
                                    // Click on non-linked image opens popup
                                    self.handle_image_click(&image_src, self.terminal_size);
                                }
                            } else {
                                self.text_reader
                                    .handle_mouse_down(mouse_event.column, mouse_event.row);
                            }
                        }
                        ClickType::Double => {
                            self.text_reader
                                .handle_double_click(mouse_event.column, mouse_event.row);
                        }
                        ClickType::Triple => {
                            self.text_reader
                                .handle_triple_click(mouse_event.column, mouse_event.row);
                        }
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.resizing_nav_panel {
                    self.resizing_nav_panel = false;
                    let width = self.nav_panel_width_override;
                    self.settings
                        .update(|settings| settings.nav_panel_width = width);
                    return;
                }

                // Block mouse up events for all popups
                if self.has_active_popup() {
                    return;
                }

                let nav_panel_width = self.nav_panel_width();
                if mouse_event.column >= nav_panel_width
                    && let Some(url) = self
                        .text_reader
                        .handle_mouse_up(mouse_event.column, mouse_event.row)
                    && let Err(e) = self.handle_link_click(&LinkInfo::from_url(url))
                {
                    error!("Failed to handle link click: {e}");
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.resizing_nav_panel {
                    let new_width = (mouse_event.column).clamp(5, self.terminal_size.width / 2);
                    self.nav_panel_width_override = Some(new_width);
                    #[cfg(feature = "pdf")]
                    if let Some(pdf_reader) = self.pdf_reader.as_mut() {
                        pdf_reader.handle_viewport_width_change(self.pdf_conversion_tx.as_ref());
                    }
                    return;
                }

                // Block drag events for all popups
                if self.has_active_popup() {
                    return;
                }

                let nav_panel_width = self.nav_panel_width();
                if mouse_event.column >= nav_panel_width {
                    let old_scroll_offset = self.text_reader.get_scroll_offset();
                    self.text_reader
                        .handle_mouse_drag(mouse_event.column, mouse_event.row);
                    if self.text_reader.get_scroll_offset() != old_scroll_offset {
                        self.save_bookmark();
                    }
                }
            }
            _ => {
                //do nothing
            }
        }
    }

    fn handle_link_click(&mut self, link_info: &LinkInfo) -> std::io::Result<bool> {
        if self.text_reader.is_embedded_image(&link_info.url)
            || self
                .book_images
                .get_image_size_with_context(&link_info.url, None)
                .is_some()
        {
            self.handle_image_click(&link_info.url, self.terminal_size);
            return Ok(true);
        }

        if link_info.link_type != crate::markdown::LinkType::External
            && let Some(book) = &self.current_book
        {
            let current_location = JumpLocation::epub(
                book.file.clone(),
                book.current_chapter(),
                self.text_reader.get_current_node_index(),
            );
            self.jump_list.push(current_location);
        }

        match &link_info.link_type {
            crate::markdown::LinkType::External => {
                if let Err(e) = open::that(&link_info.url) {
                    error!("Failed to open external link: {e}");
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
            crate::markdown::LinkType::InternalAnchor => {
                // Save to jump list for same-chapter anchor navigation
                self.save_to_jump_list();
                if let Some(anchor_id) = &link_info.target_anchor {
                    self.scroll_to_anchor(anchor_id)
                } else {
                    Ok(false)
                }
            }
            crate::markdown::LinkType::InternalChapter => {
                if let Some(chapter_file) = &link_info.target_chapter {
                    if let Some(current_chapter_file) = self.text_reader.get_current_chapter_file()
                    {
                        let current_filename = std::path::Path::new(current_chapter_file)
                            .file_name()
                            .and_then(|f| f.to_str())
                            .unwrap_or(current_chapter_file);
                        let target_filename = std::path::Path::new(chapter_file)
                            .file_name()
                            .and_then(|f| f.to_str())
                            .unwrap_or(chapter_file);

                        if current_filename == target_filename {
                            // Same chapter - save to jump list for anchor navigation
                            self.save_to_jump_list();
                            if let Some(anchor_id) = &link_info.target_anchor {
                                self.scroll_to_anchor(anchor_id)
                            } else {
                                Ok(true)
                            }
                        } else {
                            self.navigate_to_chapter_by_file(
                                chapter_file,
                                link_info.target_anchor.as_ref(),
                            )
                        }
                    } else {
                        self.navigate_to_chapter_by_file(
                            chapter_file,
                            link_info.target_anchor.as_ref(),
                        )
                    }
                } else {
                    Ok(false)
                }
            }
        }
    }

    fn scroll_to_anchor(&mut self, anchor_id: &str) -> std::io::Result<bool> {
        if let Some(target_line) = self.text_reader.get_anchor_position(anchor_id) {
            self.text_reader.scroll_to_line(target_line);
            self.text_reader
                .highlight_line_temporarily(target_line, Duration::from_secs(2));
            Ok(true)
        } else {
            warn!("Anchor '{anchor_id}' not found in current chapter");
            Ok(false)
        }
    }

    fn navigate_to_chapter_by_file(
        &mut self,
        chapter_file: &str,
        anchor_id: Option<&String>,
    ) -> std::io::Result<bool> {
        if let Some(chapter_index) = self.find_chapter_by_filename(chapter_file) {
            if self.navigate_to_chapter(chapter_index).is_err() {
                return Ok(false);
            }

            if let Some(anchor) = anchor_id {
                self.text_reader.store_pending_anchor_scroll(anchor.clone());
            }

            Ok(true)
        } else {
            warn!("Chapter file '{chapter_file}' not found in TOC");
            Ok(false)
        }
    }

    /// todo: this is mislocated and feature envy including find_chapter_recursive
    /// Find chapter index by filename
    fn find_chapter_by_filename(&self, chapter_file: &str) -> Option<usize> {
        // First try TOC lookup
        if let Some(current_book_info) = &self
            .navigation_panel
            .table_of_contents
            .get_current_book_info()
            && let Some(index) =
                self.find_chapter_recursive(&current_book_info.toc_items, chapter_file)
        {
            return Some(index);
        }

        // Fall back to direct spine lookup if not found in TOC
        self.find_spine_index_by_href(chapter_file)
    }

    /// Recursively search for a chapter by filename in TOC items
    fn find_chapter_recursive(&self, items: &[TocItem], filename: &str) -> Option<usize> {
        for item in items {
            match item {
                TocItem::Chapter { href, .. } => {
                    let href_without_anchor = href.split('#').next().unwrap_or(href);

                    if href_without_anchor == filename
                        || href_without_anchor.ends_with(&format!("/{filename}"))
                        || (filename.contains('/') && href_without_anchor.ends_with(filename))
                    {
                        return self.find_spine_index_by_href(href);
                    }
                }
                TocItem::Section { href, children, .. } => {
                    if let Some(section_href) = href {
                        let href_without_anchor =
                            section_href.split('#').next().unwrap_or(section_href);

                        if href_without_anchor == filename
                            || href_without_anchor.ends_with(&format!("/{filename}"))
                            || (filename.contains('/') && href_without_anchor.ends_with(filename))
                        {
                            return self.find_spine_index_by_href(section_href);
                        }
                    }
                    if let Some(found) = self.find_chapter_recursive(children, filename) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    /// Find the spine index for a given href
    fn find_spine_index_by_href(&self, href: &str) -> Option<usize> {
        fn normalize_href(href: &str) -> String {
            let normalized = href
                .trim_start_matches("../")
                .trim_start_matches("./")
                .trim_start_matches("OEBPS/");

            // Remove fragment identifiers (e.g., "#ch1", "#tit") for matching
            let without_fragment = if let Some(fragment_pos) = normalized.find('#') {
                &normalized[..fragment_pos]
            } else {
                normalized
            };

            // URL-decode percent-encoded characters (e.g., %27 -> ')
            percent_decode(without_fragment)
        }

        let book = self.current_book.as_ref()?;

        let normalized_href = normalize_href(href);

        for (index, spine_item) in book.epub.spine.iter().enumerate() {
            if let Some(resource) = book.epub.resources.get(&spine_item.idref) {
                let path_str = resource.path.to_string_lossy();
                let normalized_path = normalize_href(&path_str);

                if normalized_path == normalized_href
                    || normalized_path.ends_with(&normalized_href)
                    || normalized_href.ends_with(&normalized_path)
                {
                    return Some(index);
                }
            }
        }

        None
    }

    fn handle_image_click(&mut self, image_src: &str, terminal_size: Rect) {
        let picker = match self.text_reader.get_image_picker() {
            Some(picker) => picker,
            None => {
                // image picker not available
                return;
            }
        };

        let original_image = if let Some(image) = self.text_reader.get_loaded_image(image_src) {
            image
        } else if let Some(image) = self.book_images.get_image(image_src) {
            Arc::new(image)
        } else {
            debug!("Image not loaded and could not be loaded: {image_src}");
            return;
        };

        let font_size = picker.font_size();
        let (img_width, img_height) = original_image.dimensions();

        // Calculate 2x scaled dimensions in pixels
        let scaled_width = img_width * 2;
        let scaled_height = img_height * 2;

        // Calculate max dimensions that fit on screen (in pixels)
        let max_width_pixels = terminal_size.width.saturating_sub(6) as u32 * font_size.0 as u32;
        let max_height_pixels = terminal_size.height.saturating_sub(6) as u32 * font_size.1 as u32;

        // Determine final dimensions maintaining aspect ratio
        let (final_width, final_height) =
            if scaled_width <= max_width_pixels && scaled_height <= max_height_pixels {
                // 2x scale fits
                (scaled_width, scaled_height)
            } else {
                // Scale to fit screen
                let width_scale = max_width_pixels as f32 / img_width as f32;
                let height_scale = max_height_pixels as f32 / img_height as f32;
                let scale = width_scale.min(height_scale);

                (
                    (img_width as f32 * scale) as u32,
                    (img_height as f32 * scale) as u32,
                )
            };

        // Pre-scale the image using fast_image_resize for better performance
        let prescaled_image = if final_width != img_width || final_height != img_height {
            match self
                .book_images
                .resize_image_to(&original_image, final_width, final_height)
            {
                Ok(resized) => Arc::new(resized),
                Err(e) => {
                    warn!("Failed to pre-scale image with fast_image_resize: {e}, using original");
                    original_image
                }
            }
        } else {
            original_image
        };

        // Save current main panel before opening image popup
        if let FocusedPanel::Main(panel) = self.focused_panel {
            self.previous_main_panel = panel;
        }

        let popup = ImagePopup::new(prescaled_image, picker, image_src.to_string());
        self.image_popup = Some(popup);
        self.focused_panel = FocusedPanel::Popup(PopupWindow::ImagePopup);
    }

    /// Apply scroll events (positive for down, negative for up)
    fn apply_scroll(&mut self, scroll_amount: i32, column: u16) {
        if scroll_amount == 0 {
            return;
        }

        if self.awaiting_pdf_password() {
            return;
        }

        let scroll_amount = if self.settings.load().invert_scroll_direction {
            -scroll_amount
        } else {
            scroll_amount
        };

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::BookSearch)
        ) {
            if let Some(ref mut book_search) = self.book_search {
                let search_height = self.terminal_size.height;
                if scroll_amount > 0 {
                    for _ in 0..scroll_amount.min(10) {
                        book_search.scroll_down(search_height);
                    }
                } else {
                    for _ in 0..(-scroll_amount).min(10) {
                        book_search.scroll_up(search_height);
                    }
                }
            }
            return;
        }

        if matches!(self.focused_panel, FocusedPanel::Popup(PopupWindow::Help)) {
            if let Some(ref mut help_popup) = self.help_popup {
                if scroll_amount > 0 {
                    for _ in 0..scroll_amount.min(10) {
                        help_popup.scroll_down();
                    }
                } else {
                    for _ in 0..(-scroll_amount).min(10) {
                        help_popup.scroll_up();
                    }
                }
            }
            return;
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::BookStats)
        ) {
            if scroll_amount > 0 {
                for _ in 0..scroll_amount.min(10) {
                    self.book_stat.handle_j();
                }
            } else {
                for _ in 0..(-scroll_amount).min(10) {
                    self.book_stat.handle_k();
                }
            }
            return;
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::ReadingHistory)
        ) {
            if let Some(ref mut history) = self.reading_history {
                if scroll_amount > 0 {
                    for _ in 0..scroll_amount.min(10) {
                        history.handle_j();
                    }
                } else {
                    for _ in 0..(-scroll_amount).min(10) {
                        history.handle_k();
                    }
                }
            }
            return;
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::CommentsViewer)
        ) {
            if let Some(ref mut viewer) = self.comments_viewer
                && !viewer.handle_mouse_scroll(column, scroll_amount)
            {
                if scroll_amount > 0 {
                    for _ in 0..scroll_amount.min(10) {
                        viewer.handle_j();
                    }
                } else {
                    for _ in 0..(-scroll_amount).min(10) {
                        viewer.handle_k();
                    }
                }
            }
            return;
        }

        if matches!(self.focused_panel, FocusedPanel::Popup(PopupWindow::Lookup)) {
            if let Some(ref mut popup) = self.lookup_popup {
                if scroll_amount > 0 {
                    for _ in 0..scroll_amount.min(10) {
                        popup.scroll_down();
                    }
                } else {
                    for _ in 0..(-scroll_amount).min(10) {
                        popup.scroll_up();
                    }
                }
            }
            return;
        }

        // Block scrolling for other popups
        if self.has_active_popup() {
            return;
        }

        let is_nav_panel = column < self.nav_panel_width();

        if is_nav_panel {
            let nav_panel_height = self.terminal_size.height.saturating_sub(2);
            if scroll_amount > 0 {
                for _ in 0..scroll_amount.min(10) {
                    self.navigation_panel.scroll_down(nav_panel_height);
                }
            } else {
                for _ in 0..(-scroll_amount).min(10) {
                    self.navigation_panel.scroll_up(nav_panel_height);
                }
            }
        } else if scroll_amount > 0 {
            for _ in 0..scroll_amount.min(10) {
                self.scroll_down();
            }
        } else {
            for _ in 0..(-scroll_amount).min(10) {
                self.scroll_up();
            }
        }
    }

    pub fn open_with_system_viewer(&mut self) {
        #[cfg(feature = "pdf")]
        if self.is_pdf_mode() {
            if let Some(path) = self.pdf_document_path.as_ref() {
                let path_str = path.to_string_lossy().to_string();
                match self.system_command_executor.open_file(&path_str) {
                    Ok(_) => {
                        info!(
                            "Successfully opened PDF with system viewer: {}",
                            path.display()
                        );
                        self.show_info("Opened in external viewer");
                    }
                    Err(e) => {
                        error!("Failed to open PDF with system viewer: {e}");
                        self.show_error(format!("Failed to open in external viewer: {e}"));
                    }
                }
            } else {
                error!("No PDF file currently loaded");
                self.show_error("No PDF file currently loaded");
            }
            return;
        }

        if let Some(book) = &self.current_book {
            match self
                .system_command_executor
                .open_file_at_chapter(&book.file, book.current_chapter())
            {
                Ok(_) => {
                    info!(
                        "Successfully opened EPUB with system viewer at chapter {}",
                        book.current_chapter()
                    );
                    self.show_info("Opened in external viewer");
                }
                Err(e) => {
                    error!("Failed to open EPUB with system viewer: {e}");
                    self.show_error(format!("Failed to open in external viewer: {e}"));
                }
            }
        } else {
            error!("No EPUB file currently loaded");
            self.show_error("No EPUB file currently loaded");
        }
    }

    pub fn get_scroll_offset(&self) -> usize {
        self.text_reader.get_scroll_offset()
    }

    // Read-only accessors — exposed primarily for integration testing.

    pub fn is_zen_mode(&self) -> bool {
        self.zen_mode
    }

    pub fn is_normal_mode(&self) -> bool {
        self.text_reader.is_normal_mode_active()
    }

    pub fn current_chapter(&self) -> Option<usize> {
        self.current_book.as_ref().map(|b| b.current_chapter())
    }

    pub fn text_reader(&self) -> &MarkdownTextReader {
        &self.text_reader
    }

    pub fn settings_popup(&self) -> Option<&SettingsPopup> {
        self.settings_popup.as_ref()
    }

    pub fn comments_viewer(&self) -> Option<&crate::widget::comments_viewer::CommentsViewer> {
        self.comments_viewer.as_ref()
    }

    pub fn has_notification(&self) -> bool {
        self.notifications.has_notification()
    }

    fn jump_to_location(&mut self, location: JumpLocation) -> Result<()> {
        match location {
            JumpLocation::Epub {
                path,
                chapter,
                node,
            } => {
                if self.current_book.as_ref().map(|x| &x.file) != Some(&path) {
                    self.load_epub(&path, true)?;
                }

                if self.current_book.as_ref().map(|x| x.current_chapter()) != Some(chapter) {
                    self.navigate_to_chapter(chapter)?;
                }

                self.text_reader.restore_to_node_index(node);

                self.save_bookmark();
            }
            #[cfg(feature = "pdf")]
            JumpLocation::Pdf {
                path,
                page,
                scroll_offset,
            } => {
                // PDF jump handling will be implemented when PDF reader is added
                log::debug!(
                    "PDF jump to {path} page {page} offset {scroll_offset} - not yet implemented"
                );
            }
        }

        Ok(())
    }

    fn capture_current_mark_location(&mut self) -> Option<crate::marks::MarkLocation> {
        #[cfg(feature = "pdf")]
        if let Some(pdf_reader) = self.pdf_reader.as_ref() {
            return Some(pdf_reader.capture_mark_location());
        }
        let snippet = self.text_reader.current_text_snippet(140);
        let node = self.text_reader.focused_node_index();
        let node_offset = self.text_reader.focused_node_char_offset();
        let book = self.current_book.as_mut()?;
        let chapter_title = book
            .epub
            .get_current_str()
            .and_then(|(html, _)| extract_chapter_title(&html));
        Some(crate::marks::MarkLocation::Epub {
            path: book.file.clone(),
            chapter: book.current_chapter(),
            node,
            node_offset,
            snippet,
            chapter_title,
            anchor_layout: Some(crate::dialog_anchor_migration::CURRENT_ANCHOR_LAYOUT),
        })
    }

    fn set_pending_mark_op(&mut self, op: PendingMarkOp) {
        self.pending_mark_op = Some(op);
    }

    /// Returns true if the key was consumed by the pending-mark state machine.
    fn handle_pending_mark_input(&mut self, key: &crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;
        let Some(op) = self.pending_mark_op.take() else {
            return false;
        };
        // Doubled trigger after Goto opens the marks-list popup. We do this
        // here rather than in the keymap because binding `` ` ` `` (or `''`)
        // in the keymap would turn the single-key form into a Prefix and
        // break immediate goto.
        if op == PendingMarkOp::Goto && matches!(key.code, KeyCode::Char('`') | KeyCode::Char('\''))
        {
            self.open_marks_popup();
            return true;
        }
        match key.code {
            KeyCode::Char(ch) if ch.is_ascii_alphabetic() => match op {
                PendingMarkOp::Set => self.set_mark(ch),
                PendingMarkOp::Goto => self.goto_mark(ch),
            },
            // Any other key (Esc, non-letter char, modifier-only) silently aborts —
            // matches vim semantics.
            _ => {}
        }
        true
    }

    fn set_mark(&mut self, ch: char) {
        let Some(scope) = crate::marks::validate_mark_char(ch) else {
            return;
        };
        let Some(loc) = self.capture_current_mark_location() else {
            self.show_warning("No book is open; cannot set a mark.");
            return;
        };
        match scope {
            crate::marks::MarkScope::Local(c) => {
                let path = loc.path().to_string();
                if self
                    .current_book_bookmarks_mut()
                    .set_local_mark(&path, c, loc)
                {
                    self.show_info(format!("Set mark '{c}'"));
                } else {
                    self.show_warning(format!("Could not set mark '{c}': no bookmark entry."));
                }
            }
            crate::marks::MarkScope::Global(c) => {
                self.global_marks.set(c, loc);
                self.show_info(format!("Set global mark '{c}'"));
            }
        }
    }

    fn goto_mark(&mut self, ch: char) {
        let Some(scope) = crate::marks::validate_mark_char(ch) else {
            return;
        };
        let mark = match scope {
            crate::marks::MarkScope::Local(c) => {
                let Some(path) = self.current_book_path_for_marks() else {
                    self.show_warning("No book is open.");
                    return;
                };
                match self.current_book_bookmarks().get_local_mark(&path, c) {
                    Some(m) => m.clone().retarget_path(path),
                    None => {
                        self.show_warning(format!("No mark '{c}' in this book."));
                        return;
                    }
                }
            }
            crate::marks::MarkScope::Global(c) => match self.global_marks.get(c) {
                Some(m) => m.clone(),
                None => {
                    self.show_warning(format!("No global mark '{c}'."));
                    return;
                }
            },
        };
        self.jump_to_mark(mark);
    }

    fn current_book_path_for_marks(&self) -> Option<String> {
        if let Some(book) = self.current_book.as_ref() {
            return Some(book.file.clone());
        }
        #[cfg(feature = "pdf")]
        if let Some(reader) = self.pdf_reader.as_ref() {
            return Some(reader.name.clone());
        }
        None
    }

    /// Node and offset of an EPUB mark in the open book's current layout.
    fn epub_mark_position(&self, mark: &crate::marks::MarkLocation) -> (usize, Option<usize>) {
        let mark = match (mark, self.current_book.as_ref()) {
            (crate::marks::MarkLocation::Epub { chapter, .. }, Some(book)) => book
                .dialog_anchor_maps
                .get(chapter)
                .map(|map| map.migrate_mark(mark)),
            _ => None,
        }
        .unwrap_or_else(|| mark.clone());
        match mark {
            crate::marks::MarkLocation::Epub {
                node, node_offset, ..
            } => (node, node_offset),
            crate::marks::MarkLocation::Pdf { .. } => (0, None),
        }
    }

    fn jump_to_mark(&mut self, mark: crate::marks::MarkLocation) {
        let path = mark.path().to_string();
        let path_exists = std::path::Path::new(&path).exists();
        match mark {
            crate::marks::MarkLocation::Epub { chapter, .. } => {
                if !path_exists {
                    self.show_error(format!("Book no longer exists: {path}"));
                    return;
                }
                let mut jumped = None;
                if self.current_book.as_ref().map(|x| &x.file) == Some(&path) {
                    self.save_to_jump_list();
                    if self.current_book.as_ref().map(|x| x.current_chapter()) != Some(chapter)
                        && let Err(e) = self.navigate_to_chapter(chapter)
                    {
                        self.show_error(format!("Failed to jump to mark: {e}"));
                        return;
                    }
                    let (node, node_offset) = self.epub_mark_position(&mark);
                    match node_offset {
                        Some(off) => self.text_reader.restore_to_node_position(node, off),
                        None => self.text_reader.restore_to_node_index(node),
                    }
                    self.save_bookmark();
                    jumped = Some((node, node_offset));
                } else if let Err(e) =
                    self.open_book_for_reading_by_path(&path, Some(OpenPosition::Chapter(chapter)))
                {
                    self.show_error(format!("Failed to open '{path}': {e}"));
                } else {
                    let (node, node_offset) = self.epub_mark_position(&mark);
                    match node_offset {
                        Some(off) => self.text_reader.restore_to_node_position(node, off),
                        None => self.text_reader.restore_to_node_index(node),
                    }
                    self.save_bookmark();
                    jumped = Some((node, node_offset));
                }
                if let Some((node, node_offset)) = jumped {
                    let duration = std::time::Duration::from_millis(1500);
                    match node_offset {
                        Some(off) => self
                            .text_reader
                            .flash_node_position_highlight(node, off, duration),
                        None => self.text_reader.flash_node_highlight(node, duration),
                    }
                }
            }
            #[cfg(feature = "pdf")]
            crate::marks::MarkLocation::Pdf {
                page,
                scroll_offset,
                line_idx,
                ..
            } => {
                if !path_exists {
                    self.show_error(format!("Book no longer exists: {path}"));
                    return;
                }
                let same_pdf = self
                    .pdf_reader
                    .as_ref()
                    .map(|r| r.name == path)
                    .unwrap_or(false);
                if !same_pdf {
                    match self.open_book_for_reading_by_path(&path, Some(OpenPosition::Page(page)))
                    {
                        Ok(OpenOutcome::Opened) => {}
                        Ok(OpenOutcome::PasswordRequired) => {
                            if let Some(prompt) = self.pdf_password_prompt.as_mut() {
                                prompt.mark_jump = Some((page, scroll_offset, line_idx));
                            }
                            return;
                        }
                        Err(e) => {
                            self.show_error(format!("Failed to open '{path}': {e}"));
                            return;
                        }
                    }
                }
                self.apply_pdf_mark_jump(page, scroll_offset, line_idx);
            }
            #[cfg(not(feature = "pdf"))]
            crate::marks::MarkLocation::Pdf { .. } => {
                self.show_error("PDF mark targets are not supported in this build.");
            }
        }
    }

    fn open_marks_popup(&mut self) {
        if let FocusedPanel::Main(panel) = self.focused_panel {
            self.previous_main_panel = panel;
        }
        let current_path = self.current_book_path_for_marks();
        let mut popup = MarksPopup::new();
        popup.rebuild(
            current_path.as_deref(),
            self.current_book_bookmarks(),
            &self.global_marks,
        );
        popup.show();
        self.marks_popup = Some(popup);
        self.focused_panel = FocusedPanel::Popup(PopupWindow::MarksList);
    }

    fn handle_marks_popup_action(&mut self, action: MarksPopupAction) {
        match action {
            MarksPopupAction::Close => {
                self.close_popup_to_previous();
                self.marks_popup = None;
            }
            MarksPopupAction::Jump(loc) => {
                self.close_popup_to_previous();
                self.marks_popup = None;
                self.jump_to_mark(loc);
            }
            MarksPopupAction::Delete(scope) => {
                let removed = match scope {
                    MarkScopeKey::Local { book_path, ch } => self
                        .current_book_bookmarks_mut()
                        .remove_local_mark(&book_path, ch),
                    MarkScopeKey::Global { ch } => self.global_marks.remove(ch),
                };
                if removed {
                    let current_path = self.current_book_path_for_marks();
                    let mut popup = match self.marks_popup.take() {
                        Some(p) => p,
                        None => return,
                    };
                    popup.rebuild(
                        current_path.as_deref(),
                        self.current_book_bookmarks(),
                        &self.global_marks,
                    );
                    self.marks_popup = Some(popup);
                }
            }
        }
    }

    /// Tick the PDF mark-jump highlight expiry. Returns true if it just
    /// expired (caller should request a redraw). Sends an empty selection
    /// command to clear the on-page highlight.
    #[cfg(feature = "pdf")]
    fn tick_pdf_mark_jump_highlight(&mut self) -> bool {
        let Some(reader) = self.pdf_reader.as_mut() else {
            return false;
        };
        if reader.tick_pending_highlight() {
            if let Some(tx) = self.pdf_conversion_tx.as_ref() {
                let _ = tx.send(crate::pdf::ConversionCommand::UpdateSelection(Vec::new()));
            }
            return true;
        }
        false
    }

    #[cfg(feature = "pdf")]
    fn apply_pdf_mark_jump(&mut self, page: usize, scroll_offset: u32, line_idx: Option<usize>) {
        let toc_height = self.get_navigation_panel_area().height as usize;
        let Some(mut pdf_reader) = self.pdf_reader.take() else {
            return;
        };
        let action = pdf_reader.jump_to_mark_position(page, scroll_offset);
        let _outcome = pdf_reader.apply_input_action(
            action,
            self.pdf_service.as_mut(),
            self.pdf_conversion_tx.as_ref(),
            &mut self.notifications,
            self.current_context_override
                .as_mut()
                .map(LibraryContext::bookmarks_mut)
                .unwrap_or_else(|| self.home_context.bookmarks_mut()),
            &mut self.last_bookmark_save,
            &mut self.navigation_panel.table_of_contents,
            toc_height,
            &self.profiler,
        );
        if !pdf_reader.is_kitty {
            self.pdf_waiting_for_page = Some(page);
        }
        if let Some(line) = line_idx {
            pdf_reader.start_mark_jump_highlight(
                page,
                line,
                std::time::Duration::from_millis(1500),
            );
            // Dispatch immediately if line bounds are already available
            // (same-document jump). For cross-document jumps the page won't
            // be rendered yet — the converter will pick up the rects on the
            // next render via the rendering loop hook.
            let rects = pdf_reader.pending_highlight_rects();
            if !rects.is_empty()
                && let Some(tx) = self.pdf_conversion_tx.as_ref()
            {
                let _ = tx.send(crate::pdf::ConversionCommand::UpdateSelection(rects));
            }
        }
        self.pdf_reader = Some(pdf_reader);
    }

    /// Save current location to jump list before navigating away
    fn save_to_jump_list(&mut self) {
        if let Some(book) = &self.current_book {
            let current_location = JumpLocation::epub(
                book.file.clone(),
                book.current_chapter(),
                self.text_reader.get_current_node_index(),
            );
            self.jump_list.push(current_location);
        }
    }

    /// Handle Ctrl+O - jump back in history
    fn jump_back(&mut self) {
        let current_location = self.current_book.as_ref().map(|book| {
            JumpLocation::epub(
                book.file.clone(),
                book.current_chapter(),
                self.text_reader.get_current_node_index(),
            )
        });

        if let Some(location) = self.jump_list.jump_back(current_location)
            && let Err(e) = self.jump_to_location(location)
        {
            error!("Failed to jump back: {e}");
            self.show_error(format!("Failed to jump back: {e}"));
        }
    }

    /// Handle Ctrl+I - jump forward in history
    fn jump_forward(&mut self) {
        if let Some(location) = self.jump_list.jump_forward()
            && let Err(e) = self.jump_to_location(location)
        {
            error!("Failed to jump forward: {e}");
            self.show_error(format!("Failed to jump forward: {e}"));
        }
    }

    fn default_nav_panel_width(&self) -> u16 {
        (self.terminal_size.width * 30) / 100
    }

    /// Calculate the navigation panel width based on stored terminal width
    pub fn nav_panel_width(&self) -> u16 {
        if self.zen_mode {
            0
        } else {
            self.nav_panel_width_override
                .unwrap_or_else(|| self.default_nav_panel_width())
        }
    }

    fn resize_nav_panel(&mut self, delta: i16) {
        let current = self.nav_panel_width();
        let new_width =
            (current as i16 + delta).clamp(5, (self.terminal_size.width / 2) as i16) as u16;
        self.nav_panel_width_override = Some(new_width);
        #[cfg(feature = "pdf")]
        if let Some(pdf_reader) = self.pdf_reader.as_mut() {
            pdf_reader.handle_viewport_width_change(self.pdf_conversion_tx.as_ref());
        }
    }

    /// Get the navigation panel area based on current terminal size
    fn get_navigation_panel_area(&self) -> Rect {
        if self.zen_mode {
            return Rect::default(); // No navigation panel in zen mode
        }
        use ratatui::layout::{Constraint, Direction, Layout};
        // Calculate the same layout as in render
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(0), Constraint::Length(3)])
            .split(self.terminal_size);
        let nav_width = self.nav_panel_width();
        let main_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(nav_width), Constraint::Min(0)])
            .split(chunks[0]);
        main_chunks[0]
    }

    /// Handle a navigation panel action (used by both keyboard Enter and mouse double-click)
    /// Returns true if the action was a Bypass (caller should continue processing)
    fn handle_navigation_panel_action(
        &mut self,
        action: crate::navigation_panel::NavigationPanelAction,
    ) -> bool {
        use crate::navigation_panel::NavigationPanelAction;
        match action {
            NavigationPanelAction::Bypass => true,
            NavigationPanelAction::SelectBook { book_path } => {
                if let Err(e) = self.open_book_for_reading_by_path(&book_path, None) {
                    error!("Failed to open book at path {book_path}: {e}");
                    self.show_error(format!("Failed to open book: {e}"));
                }
                false
            }
            NavigationPanelAction::SwitchToBookList => {
                self.switch_to_book_list_mode();
                false
            }
            NavigationPanelAction::NavigateToDir { dir_path } => {
                self.change_display_dir(dir_path.as_str());
                false
            }
            NavigationPanelAction::NavigateToChapter { href, anchor } => {
                // Check if this is a PDF navigation
                #[cfg(feature = "pdf")]
                {
                    if href.starts_with("pdf:page:") {
                        if let Some(page_str) = href.strip_prefix("pdf:page:")
                            && let Ok(page) = page_str.parse::<usize>()
                        {
                            self.navigate_pdf_to_page(page);
                            self.focused_panel = FocusedPanel::Main(MainPanel::Content);
                        }
                        return false;
                    } else if href.starts_with("pdf:printed:") {
                        if let Some(printed_str) = href.strip_prefix("pdf:printed:")
                            && let Ok(printed) = printed_str.parse::<usize>()
                            && let Some(ref pdf_reader) = self.pdf_reader
                        {
                            let n_pages = pdf_reader.rendered.len();
                            let page_idx = pdf_reader
                                .page_numbers
                                .map_printed_to_pdf(printed, n_pages)
                                .or_else(|| printed.checked_sub(1).filter(|&p| p < n_pages));
                            if let Some(page_idx) = page_idx {
                                self.navigate_pdf_to_page(page_idx);
                                self.focused_panel = FocusedPanel::Main(MainPanel::Content);
                            }
                        }
                        return false;
                    } else if href.starts_with("pdf:external:") {
                        if let Some(url) = href.strip_prefix("pdf:external:")
                            && let Err(e) = open::that(url)
                        {
                            error!("Failed to open external link: {e}");
                        }
                        return false;
                    }
                }

                // Find the spine index for this href (EPUB navigation)
                if let Some(chapter_index) = self.find_spine_index_by_href(&href) {
                    let _ = self.navigate_to_chapter(chapter_index);
                    let nav_area = self.get_navigation_panel_area();
                    let toc_height = nav_area.height as usize;
                    let anchor_ref = anchor.as_deref();
                    self.navigation_panel
                        .table_of_contents
                        .set_active_from_hint(&href, anchor_ref, Some(toc_height));

                    if let Some(anchor_id) = anchor {
                        self.text_reader.store_pending_anchor_scroll(anchor_id);
                    }
                    self.focused_panel = FocusedPanel::Main(MainPanel::Content);
                } else {
                    error!("Could not find spine index for href: {href}");
                    self.show_error("Chapter not found in book");
                }
                false
            }
            NavigationPanelAction::ToggleSection => {
                self.navigation_panel
                    .table_of_contents
                    .toggle_selected_expansion();
                self.persist_toc_expansion_state();
                false
            }
            NavigationPanelAction::TocExpansionChanged => {
                self.persist_toc_expansion_state();
                false
            }
            NavigationPanelAction::ToggleSortOrder => {
                use crate::settings::BookSortOrder;
                let new_order = match self.settings.load().book_sort_order {
                    BookSortOrder::ByName => BookSortOrder::ByType,
                    BookSortOrder::ByType => BookSortOrder::ByName,
                };
                self.settings
                    .update(|settings| settings.book_sort_order = new_order);
                self.reload_book_list();
                let label = match new_order {
                    BookSortOrder::ByName => "by name",
                    BookSortOrder::ByType => "by type",
                };
                self.show_info(format!("Sort: {label}"));
                false
            }
        }
    }

    /// Shows `display_dir` in the book list and makes its library the home library.
    fn change_display_dir(&mut self, display_dir: &str) {
        let destination = match self.folder_library(display_dir) {
            Ok(Some((library, listed_as))) => {
                self.enter_library(library);
                listed_as
            }
            Ok(None) => display_dir.to_string(),
            Err(e) => {
                error!("Failed to open the library of {display_dir}: {e}");
                self.show_error(format!("Failed to open folder: {e}"));
                return;
            }
        };
        let left = self.book_manager.current_directory().to_string();
        self.book_manager.navigate_to(&destination);
        self.navigation_panel
            .book_list
            .set_books(self.book_manager.get_books());
        // Coming back up, the cursor lands on the folder just left.
        if let Some(index) = self.book_manager.row_leading_to(&left).and_then(|row| {
            self.navigation_panel
                .book_list
                .find_book_index_by_path(&row)
        }) {
            self.navigation_panel
                .book_list
                .set_selection_to_index(index);
        }
    }

    pub fn draw(&mut self, f: &mut ratatui::Frame, fps_counter: &FPSCounter) {
        let draw_closure_start = std::time::Instant::now();
        #[cfg(feature = "pdf")]
        let mut pdf_area = None;
        #[cfg(feature = "pdf")]
        if let Some(pdf_reader) = self.pdf_reader.as_mut() {
            pdf_reader.sixel_frame_strips.clear();
        }
        let auto_scroll_updated = self.text_reader.update_auto_scroll();
        if auto_scroll_updated {
            self.save_bookmark();
        }

        self.terminal_size = f.area();

        let background_block = Block::default().style(Style::default().bg(self.theme_background()));
        f.render_widget(background_block, f.area());

        if self.zen_mode {
            // Zen mode: full screen content, no navigation panel or help bar
            #[cfg(feature = "pdf")]
            if self.pdf_reader.is_some() {
                self.render_pdf_in_area(f, f.area());
                pdf_area = Some(f.area());
            } else if let Some(ref book) = self.current_book {
                let suppress_images = self.has_active_popup();
                self.text_reader.render(
                    f,
                    f.area(),
                    book.current_chapter(),
                    book.total_chapters(),
                    current_theme(),
                    true, // always focused in zen mode
                    true, // zen mode
                    suppress_images,
                );
            } else {
                self.render_default_content(f, f.area(), "Select a file to view its content");
            }
            #[cfg(not(feature = "pdf"))]
            if let Some(ref book) = self.current_book {
                let suppress_images = self.has_active_popup();
                self.text_reader.render(
                    f,
                    f.area(),
                    book.current_chapter(),
                    book.total_chapters(),
                    current_theme(),
                    true, // always focused in zen mode
                    true, // zen_mode: show search hints on border
                    suppress_images,
                );
            } else {
                self.render_default_content(f, f.area(), "Select a file to view its content");
            }
            // Don't set help_bar_area in zen mode - it's hidden
        } else {
            // Normal mode: existing layout
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(0), Constraint::Length(3)])
                .split(f.area());

            let nav_width = self.nav_panel_width();
            let main_chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(nav_width), Constraint::Min(0)])
                .split(chunks[0]);

            self.navigation_panel.render(
                f,
                main_chunks[0],
                self.is_main_panel(MainPanel::NavigationList),
                current_theme(),
                &self.book_manager,
            );

            #[cfg(feature = "pdf")]
            if self.pdf_reader.is_some() {
                self.render_pdf_in_area(f, main_chunks[1]);
                pdf_area = Some(main_chunks[1]);
            } else if let Some(ref book) = self.current_book {
                let suppress_images = self.has_active_popup();
                self.text_reader.render(
                    f,
                    main_chunks[1],
                    book.current_chapter(),
                    book.total_chapters(),
                    current_theme(),
                    self.is_main_panel(MainPanel::Content),
                    false, // not zen mode
                    suppress_images,
                );
            } else {
                self.render_default_content(f, main_chunks[1], "Select a file to view its content");
            }
            #[cfg(not(feature = "pdf"))]
            if let Some(ref book) = self.current_book {
                let suppress_images = self.has_active_popup();
                self.text_reader.render(
                    f,
                    main_chunks[1],
                    book.current_chapter(),
                    book.total_chapters(),
                    current_theme(),
                    self.is_main_panel(MainPanel::Content),
                    false, // not zen_mode: search hints in help bar
                    suppress_images,
                );
            } else {
                self.render_default_content(f, main_chunks[1], "Select a file to view its content");
            }

            self.render_help_bar(f, chunks[1], fps_counter);
            self.help_bar_area = chunks[1];
        }

        self.render_highlight_palette(f);

        #[cfg(feature = "pdf")]
        if self.has_active_popup()
            && let Some(ref pdf_reader) = self.pdf_reader
            && let Some(area) = pdf_area
        {
            if pdf_reader.is_kitty {
                // Kitty: clear skip flags so dim overlay can render
                f.render_widget(crate::widget::pdf_reader::TextRegion, area);
            } else {
                // iTerm2 protocol (WezTerm, iTerm): fill with dark content to
                // overwrite the terminal image (just clearing skip flags causes
                // artifacts due to image placement coordinates).
                // Use inner area to preserve panel borders.
                let inner = ratatui::layout::Rect {
                    x: area.x.saturating_add(1),
                    y: area.y.saturating_add(1),
                    width: area.width.saturating_sub(2),
                    height: area.height.saturating_sub(2),
                };
                f.render_widget(crate::widget::pdf_reader::DimOverlay, inner);
                crate::terminal_overlay::clear_overlay_images_if_needed();
            }
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::ReadingHistory)
        ) {
            // First render a dimming overlay
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10)) // Very dark but not black
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut history) = self.reading_history {
                history.render(f, f.area());
            }
        }

        if let Some(ref mut image_popup) = self.image_popup {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10)) // todo: this is not from pallette
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            image_popup.render(f, f.area());
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::BookSearch)
        ) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut book_search) = self.book_search {
                book_search.render(f, f.area(), current_theme());
            }
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::BookStats)
        ) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            self.book_stat.render(f, f.area());
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::MarksList)
        ) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut popup) = self.marks_popup {
                popup.render(f, f.area());
            }
        }

        if matches!(self.focused_panel, FocusedPanel::Popup(PopupWindow::Help)) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut help_popup) = self.help_popup {
                help_popup.render(f, f.area());
            }
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::KeybindingErrors)
        ) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut popup) = self.keybinding_errors_popup {
                popup.render(f, f.area());
            }
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::CommentsViewer)
        ) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut comments_viewer) = self.comments_viewer {
                comments_viewer.render(f, f.area());
            }
        }

        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::Settings)
        ) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut settings_popup) = self.settings_popup {
                settings_popup.render(f, f.area());
            }
        }

        if matches!(self.focused_panel, FocusedPanel::Popup(PopupWindow::Lookup)) {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            if let Some(ref mut lookup_popup) = self.lookup_popup {
                lookup_popup.render(f, f.area());
            }
        }

        #[cfg(feature = "pdf")]
        if let Some(ref mut prompt) = self.pdf_password_prompt {
            let dim_block = Block::default().style(
                Style::default()
                    .bg(Color::Rgb(10, 10, 10))
                    .add_modifier(Modifier::DIM),
            );
            f.render_widget(dim_block, f.area());

            prompt.popup.render(f, f.area());
        }
        // Last, so it sees everything drawn over the page this frame.
        #[cfg(feature = "pdf")]
        if let Some(pdf_reader) = self.pdf_reader.as_mut() {
            pdf_reader.flush_sixel_strips(f.buffer_mut());
        }
        let draw_closure_elapsed = draw_closure_start.elapsed();
        if draw_closure_elapsed.as_millis() > 5 {
            log::debug!(
                "draw() render closure took {}ms",
                draw_closure_elapsed.as_millis()
            );
        }
    }

    /// The terminal was cleared, so Sixel strips previously drawn are gone.
    fn invalidate_sixel_screen(&mut self) {
        #[cfg(feature = "pdf")]
        if let Some(pdf_reader) = self.pdf_reader.as_mut() {
            pdf_reader.invalidate_sixel_screen();
        }
    }

    pub fn is_highlight_palette_active(&self) -> bool {
        self.pending_highlight_palette
            && (self.text_reader.is_visual_mode_active()
                || self.text_reader.has_text_selection()
                || self.highlight_palette_target.is_some())
    }

    fn render_highlight_palette(&self, f: &mut ratatui::Frame) {
        if !self.is_highlight_palette_active() {
            return;
        }

        let screen = f.area();
        if screen.width < 12 || screen.height < 5 {
            return;
        }

        let palette = current_theme();
        let (show_remove, current_color) = match &self.highlight_palette_target {
            Some((_, color)) => (true, Some(*color)),
            None => (false, None),
        };
        let _ = render_centered_highlight_palette(
            f,
            screen,
            palette,
            HighlightPaletteTheme {
                fg: palette.base_05,
                accent: palette.base_05,
                panel_bg: palette.base_00,
                header_bg: palette.base_00,
                swatch_style: HighlightPaletteSwatchStyle::Background,
                show_remove,
                current_color,
            },
        );
    }

    fn render_default_content(&self, f: &mut ratatui::Frame, area: Rect, content: &str) {
        // Use focus-aware colors instead of hardcoded false
        let content_focused = self.is_main_panel(MainPanel::Content);
        let (text_color, border_color, _bg_color) =
            current_theme().get_panel_colors(content_focused);
        let title = if content_focused {
            "Content • "
        } else {
            "Content"
        };

        let content_border = Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(self.theme_background()));

        let paragraph = Paragraph::new(content)
            .block(content_border)
            .style(Style::default().fg(text_color).bg(self.theme_background()));

        f.render_widget(paragraph, area);
    }

    fn desired_terminal_title(&self) -> String {
        if let Some(ref book) = self.current_book {
            let book_title = Self::extract_book_title(&book.file);
            return format!("bookokrat — {book_title}");
        }
        #[cfg(feature = "pdf")]
        {
            if self.pdf_reader.is_some()
                && let Some(path) = self.pdf_document_path.as_ref()
            {
                let book_title = Self::extract_book_title(&path.to_string_lossy());
                return format!("bookokrat — {book_title}");
            }
        }
        "bookokrat".to_string()
    }

    fn sync_terminal_title(&mut self) {
        if self.test_mode {
            return;
        }
        if !stdout().is_terminal() {
            return;
        }
        let title = self.desired_terminal_title();
        if self.last_terminal_title.as_deref() == Some(title.as_str()) {
            return;
        }
        if execute!(stdout(), SetTitle(title.clone())).is_ok() {
            self.last_terminal_title = Some(title);
        }
    }

    /// Build the clickable help bar button labels from the keymap.
    /// Returns: Vec<(label, Action)> e.g. [("Space+a: Comments", ToggleCommentsViewer), ...]
    fn help_bar_buttons() -> Vec<(String, crate::keybindings::action::Action)> {
        use crate::keybindings::action::Action;
        use crate::keybindings::context::KeyContext;

        let km = crate::keybindings::keymap();
        let btn = |action: Action, label: &str| -> (String, Action) {
            let key = km
                .describe_binding_display(KeyContext::Global, &action)
                .unwrap_or_else(|| "?".to_string());
            (format!("{key}: {label}"), action)
        };

        vec![
            btn(Action::ToggleCommentsViewer, "Comments"),
            btn(Action::ToggleReadingHistory, "History"),
            btn(Action::ToggleBookStats, "Stats"),
            btn(Action::OpenThemeSelector, "Theme"),
            btn(Action::ToggleHelp, "Help"),
        ]
    }

    fn handle_help_bar_click(&mut self, click_x: u16, click_y: u16) -> bool {
        let area = self.help_bar_area;
        if click_y < area.y || click_y >= area.y + area.height {
            return false;
        }
        if click_x < area.x || click_x >= area.x + area.width {
            return false;
        }

        let inner_x = click_x.saturating_sub(area.x + 1);
        let inner_y = click_y.saturating_sub(area.y + 1);

        if inner_y != 0 {
            return false;
        }

        let width = area.width.saturating_sub(2);
        let buttons = Self::help_bar_buttons();

        // Calculate total width: "[label1] [label2] [label3]..."
        let total_len: u16 = buttons
            .iter()
            .enumerate()
            .map(|(i, (label, _))| {
                let bracket_len = if i < buttons.len() - 1 { 3 } else { 2 }; // "[] " or "[]"
                label.len() as u16 + bracket_len as u16
            })
            .sum();
        let section_start = width.saturating_sub(total_len);

        // Find which button was clicked
        let mut offset = section_start;
        for (i, (label, _)) in buttons.iter().enumerate() {
            let content_start = offset + 1; // skip '['
            let content_end = content_start + label.len() as u16;
            if inner_x >= content_start && inner_x < content_end {
                return self.dispatch_global_action(buttons[i].1.clone());
            }
            offset = content_end + 1; // skip ']'
            if i < buttons.len() - 1 {
                offset += 1; // skip ' '
            }
        }

        false
    }

    /// Format a pair of keys compactly: "Ctrl+d/u" instead of "Ctrl+d/Ctrl+u".
    fn key_pair(
        ctx: crate::keybindings::context::KeyContext,
        a1: crate::keybindings::action::Action,
        a2: crate::keybindings::action::Action,
    ) -> String {
        let k1 = Self::key_for(ctx, a1);
        let k2 = Self::key_for(ctx, a2);
        // If both share a prefix like "Ctrl+", compact it
        if let Some(prefix_end) = k1.rfind('+') {
            let prefix = &k1[..=prefix_end];
            if let Some(stripped) = k2.strip_prefix(prefix) {
                return format!("{k1}/{stripped}");
            }
        }
        format!("{k1}/{k2}")
    }

    /// Look up the display-friendly key for an action. Returns "?" if unbound.
    fn key_for(
        ctx: crate::keybindings::context::KeyContext,
        action: crate::keybindings::action::Action,
    ) -> String {
        let km = crate::keybindings::keymap();
        km.describe_binding_display(ctx, &action)
            .unwrap_or_else(|| "?".to_string())
    }

    fn render_help_bar(&self, f: &mut ratatui::Frame, area: Rect, fps_counter: &FPSCounter) {
        use crate::keybindings::action::Action;
        use crate::keybindings::context::KeyContext;
        use crate::notification::NotificationLevel;
        let (_, _, border_color, _, _) = current_theme().get_interface_colors(false);

        let esc = Self::key_for(KeyContext::Navigation, Action::Cancel);

        let help_content = if let Some(notification) = self.notifications.get_current() {
            let level_str = match notification.level {
                NotificationLevel::Info => "INFO",
                NotificationLevel::Warning => "WARNING",
                NotificationLevel::Error => "ERROR",
            };
            format!(
                "[{}] {} | {}: Dismiss",
                level_str, notification.message, esc
            )
        } else if self.awaiting_pdf_password() {
            "Enter: Unlock | Esc: Cancel".to_string()
        } else if self.is_in_search_mode() {
            let search_state = if self.navigation_panel.is_searching() {
                self.navigation_panel.get_search_state()
            } else {
                self.text_reader.get_search_state()
            };
            match search_state.mode {
                SearchMode::InputMode => {
                    let query = &search_state.query;
                    let match_info = if search_state.matches.is_empty() && !query.is_empty() {
                        "No matches"
                    } else if !search_state.matches.is_empty() {
                        &format!("{} matches", search_state.matches.len())
                    } else {
                        ""
                    };
                    format!("/ {query}█  {match_info}  {esc}: Cancel | Enter: Search")
                }
                SearchMode::NavigationMode => {
                    let query = &search_state.query;
                    let match_info = search_state.get_match_info();
                    let n = Self::key_for(KeyContext::PopupHelp, Action::NextSearchMatch);
                    let nn = Self::key_for(KeyContext::PopupHelp, Action::PrevSearchMatch);
                    format!("/{query}  {match_info}  {n}/{nn}: Navigate | {esc}: Exit")
                }
                _ => "Search mode active".to_string(),
            }
        } else if self.text_reader.has_text_selection() {
            let a = Self::key_for(KeyContext::EpubContent, Action::AddComment);
            let c = Self::key_for(KeyContext::EpubContent, Action::CopySelection);
            format!("{a}: Add comment | {c}: Copy to clipboard | {esc}: Clear selection")
        } else {
            match self.focused_panel {
                FocusedPanel::Main(MainPanel::NavigationList) => {
                    let ctx = KeyContext::Navigation;
                    let j = Self::key_for(ctx, Action::MoveDown);
                    let k = Self::key_for(ctx, Action::MoveUp);
                    let sel = Self::key_for(ctx, Action::Select);
                    let h = Self::key_for(ctx, Action::Collapse);
                    let l = Self::key_for(ctx, Action::Expand);
                    let bh = Self::key_for(ctx, Action::CollapseAll);
                    let bl = Self::key_for(ctx, Action::ExpandAll);
                    let tab = Self::key_for(ctx, Action::SwitchFocus);
                    format!(
                        "{j}/{k}: Navigate | {sel}: Select | {h}/{l}: Fold/Unfold | {bh}/{bl}: Fold/Unfold All | {tab}: Switch | q: Quit"
                    )
                }
                FocusedPanel::Main(MainPanel::Content) => {
                    let ctx = KeyContext::EpubContent;
                    let jk = Self::key_pair(ctx, Action::ScrollDown, Action::ScrollUp);
                    let hl = Self::key_pair(ctx, Action::PrevChapter, Action::NextChapter);
                    let half = Self::key_pair(ctx, Action::ScrollHalfDown, Action::ScrollHalfUp);
                    let tab = Self::key_for(ctx, Action::SwitchFocus);
                    let open = Self::key_for(KeyContext::Global, Action::OpenExternalViewer);
                    let q = Self::key_for(ctx, Action::Quit);
                    format!(
                        "{jk}: Scroll | {hl}: Chapter | {half}: Half-screen | {tab}: Switch | {open}: Open | {q}: Quit"
                    )
                }
                FocusedPanel::Popup(PopupWindow::ReadingHistory) => {
                    let ctx = KeyContext::PopupHistory;
                    let j = Self::key_for(ctx, Action::MoveDown);
                    let k = Self::key_for(ctx, Action::MoveUp);
                    let tab = Self::key_for(ctx, Action::NextTab);
                    let sel = Self::key_for(ctx, Action::Select);
                    format!(
                        "{j}/{k}/Scroll: Navigate | {tab}: Switch Tab | {sel}/DblClick: Open | {esc}: Close"
                    )
                }
                FocusedPanel::Popup(PopupWindow::BookStats) => {
                    let ctx = KeyContext::PopupStats;
                    let jk = Self::key_pair(ctx, Action::MoveDown, Action::MoveUp);
                    let half = Self::key_pair(ctx, Action::ScrollHalfDown, Action::ScrollHalfUp);
                    let sel = Self::key_for(ctx, Action::Select);
                    format!("{jk}/{half}/Scroll: Scroll | {sel}/DblClick: Jump | {esc}: Close")
                }
                FocusedPanel::Popup(PopupWindow::ImagePopup) => format!("{esc}/Any key: Close"),
                FocusedPanel::Popup(PopupWindow::BookSearch) => {
                    let f = Self::key_for(KeyContext::Global, Action::OpenBookSearch);
                    let ff = Self::key_for(KeyContext::Global, Action::OpenBookSearchFresh);
                    format!("{f}: Reopen | {ff}: New Search")
                }
                FocusedPanel::Popup(PopupWindow::Help) => {
                    let ctx = KeyContext::PopupHelp;
                    let jk = Self::key_pair(ctx, Action::MoveDown, Action::MoveUp);
                    let half = Self::key_pair(ctx, Action::ScrollHalfDown, Action::ScrollHalfUp);
                    let gtgb = Self::key_pair(ctx, Action::GoTop, Action::GoBottom);
                    format!("{jk}/{half}: Scroll | {gtgb}: Top/Bottom | {esc}: Close")
                }
                FocusedPanel::Popup(PopupWindow::CommentsViewer) => {
                    let ctx = KeyContext::PopupComments;
                    let jk = Self::key_pair(ctx, Action::MoveDown, Action::MoveUp);
                    let half = Self::key_pair(ctx, Action::ScrollHalfDown, Action::ScrollHalfUp);
                    let search = Self::key_for(ctx, Action::StartSearch);
                    let sel = Self::key_for(ctx, Action::Select);
                    format!(
                        "{jk}/{half}: Scroll | {search}: Search | {sel}/DblClick: Jump | {esc}: Close"
                    )
                }
                FocusedPanel::Popup(PopupWindow::Settings) => {
                    let ctx = KeyContext::PopupSettings;
                    let tab = Self::key_for(ctx, Action::NextTab);
                    let hl = Self::key_pair(ctx, Action::MoveLeft, Action::MoveRight);
                    let jk = Self::key_pair(ctx, Action::MoveDown, Action::MoveUp);
                    let sel = Self::key_for(ctx, Action::Select);
                    format!("{tab}/{hl}: Tabs | {jk}: Navigate | {sel}: Apply | {esc}: Close")
                }
                FocusedPanel::Popup(PopupWindow::Lookup) => {
                    let ctx = KeyContext::PopupHelp;
                    let jk = Self::key_pair(ctx, Action::MoveDown, Action::MoveUp);
                    let half = Self::key_pair(ctx, Action::ScrollHalfDown, Action::ScrollHalfUp);
                    let gtgb = Self::key_pair(ctx, Action::GoTop, Action::GoBottom);
                    format!("{jk}: Scroll | {half}: Half-page | {gtgb}: Top/Bottom | {esc}: Close")
                }
                FocusedPanel::Popup(PopupWindow::KeybindingErrors) => {
                    let reload = Self::key_for(KeyContext::Global, Action::ReloadKeybindings);
                    format!("{reload}: Reload | {esc}: Close")
                }
                FocusedPanel::Popup(PopupWindow::MarksList) => {
                    let ctx = KeyContext::PopupMarks;
                    let jk = Self::key_pair(ctx, Action::MoveDown, Action::MoveUp);
                    let sel = Self::key_for(ctx, Action::Select);
                    let del = Self::key_for(ctx, Action::DeleteEntry);
                    format!("{jk}: Navigate | {sel}: Jump | {del}: Delete | {esc}/'/`: Close")
                }
            }
        };

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(self.theme_background()));

        let inner_area = block.inner(area);
        f.render_widget(block, area);

        let left_content = if self.is_profiling() {
            format!("{} | FPS: {}", help_content, fps_counter.current_fps)
        } else {
            help_content
        };
        let left_para = Paragraph::new(left_content).style(
            Style::default()
                .fg(current_theme().base_03)
                .bg(self.theme_background()),
        );
        f.render_widget(left_para, inner_area);

        let text_color = current_theme().base_03;
        let buttons = Self::help_bar_buttons();
        let mut spans = Vec::new();
        for (i, (label, _)) in buttons.iter().enumerate() {
            spans.push(Span::raw("["));
            spans.push(Span::styled(
                label.clone(),
                Style::default()
                    .fg(text_color)
                    .add_modifier(Modifier::UNDERLINED),
            ));
            spans.push(Span::raw(if i < buttons.len() - 1 { "] " } else { "]" }));
        }
        let right_content = Line::from(spans);

        let right_para = Paragraph::new(right_content)
            .alignment(Alignment::Right)
            .style(Style::default().bg(self.theme_background()));
        f.render_widget(right_para, inner_area);
    }

    fn toggle_zen_mode(&mut self) {
        // Save current content position before toggling zen mode
        let current_node = self.text_reader.get_current_node_index();
        self.zen_mode = !self.zen_mode;
        // Restore position after width change causes re-render
        self.text_reader.restore_to_node_index(current_node);
        // When entering zen mode while on NavigationList, switch to Content
        if self.zen_mode
            && self.is_main_panel(MainPanel::NavigationList)
            && self.current_book.is_some()
        {
            self.set_main_panel_focus(MainPanel::Content);
        }

        // For PDF in Kitty mode, treat zen toggle as reopening at the same page
        // This prevents glitches when the viewport size changes dramatically
        #[cfg(feature = "pdf")]
        {
            let nav_width = self
                .nav_panel_width_override
                .unwrap_or_else(|| self.default_nav_panel_width());
            let comments_dir = self.current_book_comments_dir().map(|p| p.to_path_buf());
            if let Some(ref mut pdf_reader) = self.pdf_reader {
                pdf_reader.handle_zen_mode_toggle(
                    self.zen_mode,
                    self.terminal_size.width,
                    nav_width,
                    comments_dir.as_deref(),
                    self.test_mode,
                    self.pdf_conversion_tx.as_ref(),
                    self.pdf_service.as_mut(),
                );
            }
        }
    }

    pub fn set_zen_mode(&mut self, enabled: bool) {
        if self.zen_mode != enabled {
            self.toggle_zen_mode();
        }
    }

    pub fn set_test_mode(&mut self, enabled: bool) {
        self.test_mode = enabled;
    }

    /// Open the modal listing keybinding-config errors. Used at startup when
    /// `reload_keymap()` reports issues in `keybindings.toml`.
    pub fn open_keybinding_errors_popup(
        &mut self,
        errors: Vec<crate::keybindings::config::LoadError>,
    ) {
        if errors.is_empty() {
            return;
        }
        if let FocusedPanel::Main(panel) = self.focused_panel {
            self.previous_main_panel = panel;
        }
        self.keybinding_errors_popup =
            Some(crate::widget::keybinding_errors_popup::KeybindingErrorsPopup::new(errors));
        self.focused_panel = FocusedPanel::Popup(PopupWindow::KeybindingErrors);
    }

    /// Check if a key is a global hotkey that should work regardless of focus.
    /// Uses the configurable keymap for Global context.
    /// Returns true if the key was handled as a global hotkey.
    fn handle_global_hotkeys(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crate::keybindings::context::KeyContext;
        use crate::keybindings::keymap::LookupResult;
        use crate::keybindings::notation::key_event_to_input;

        let input = key_event_to_input(&key);

        // Resolve inside a short-lived scope so the read guard is released
        // BEFORE dispatch runs. Actions like ReloadKeybindings need the write
        // lock; holding the read guard across dispatch would deadlock.
        enum Resolved {
            Found(crate::keybindings::action::Action),
            Prefix,
            NoMatch,
        }

        let resolved = {
            let km = crate::keybindings::keymap();

            if !self.key_sequence.is_empty() {
                let accumulated: Vec<_> = self
                    .key_sequence
                    .keys()
                    .iter()
                    .map(key_event_to_input)
                    .collect();

                if km.is_prefix(KeyContext::Global, &accumulated) {
                    let mut prospective = accumulated;
                    prospective.push(input.clone());

                    match km.lookup(KeyContext::Global, &prospective) {
                        LookupResult::Found(action) => {
                            self.key_sequence.clear();
                            Resolved::Found(action)
                        }
                        LookupResult::Prefix => {
                            self.key_sequence.push(key);
                            return true;
                        }
                        LookupResult::NoMatch => {
                            // Was a global prefix but this key doesn't continue it.
                            // #7: Clear sequence and let the key fall through to the
                            // focused context (matching old behavior).
                            self.key_sequence.clear();
                            match km.lookup(KeyContext::Global, &[input]) {
                                LookupResult::Found(a) => Resolved::Found(a),
                                LookupResult::Prefix => Resolved::Prefix,
                                LookupResult::NoMatch => Resolved::NoMatch,
                            }
                        }
                    }
                } else {
                    match km.lookup(KeyContext::Global, &[input]) {
                        LookupResult::Found(a) => Resolved::Found(a),
                        LookupResult::Prefix => Resolved::Prefix,
                        LookupResult::NoMatch => Resolved::NoMatch,
                    }
                }
            } else {
                match km.lookup(KeyContext::Global, &[input]) {
                    LookupResult::Found(a) => Resolved::Found(a),
                    LookupResult::Prefix => Resolved::Prefix,
                    LookupResult::NoMatch => Resolved::NoMatch,
                }
            }
        };

        match resolved {
            Resolved::Found(action) => self.dispatch_global_action(action),
            Resolved::Prefix => {
                self.key_sequence.push(key);
                true
            }
            Resolved::NoMatch => false,
        }
    }

    /// Execute a global action resolved from the keymap.
    /// Returns true if the action was executed, false if conditions prevented it.
    fn dispatch_global_action(&mut self, action: crate::keybindings::action::Action) -> bool {
        use crate::keybindings::action::Action;

        match action {
            Action::ToggleHelp => {
                if let FocusedPanel::Main(panel) = self.focused_panel {
                    self.previous_main_panel = panel;
                }
                self.help_popup = Some(HelpPopup::new());
                self.focused_panel = FocusedPanel::Popup(PopupWindow::Help);
                true
            }
            Action::ToggleMarksList => {
                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::MarksList)
                ) {
                    self.close_popup_to_previous();
                    self.marks_popup = None;
                } else {
                    self.open_marks_popup();
                }
                true
            }
            Action::ForceRedraw => {
                self.pending_force_redraw = true;
                true
            }
            Action::ReloadKeybindings => {
                let errors = crate::keybindings::reload_keymap();
                if errors.is_empty() {
                    self.notifications
                        .show_info("Keybindings reloaded.".to_string());
                } else {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    self.keybinding_errors_popup = Some(
                        crate::widget::keybinding_errors_popup::KeybindingErrorsPopup::new(errors),
                    );
                    self.focused_panel = FocusedPanel::Popup(PopupWindow::KeybindingErrors);
                }
                true
            }
            Action::OpenSettings => {
                #[cfg(feature = "pdf")]
                {
                    self.open_settings_popup();
                    true
                }
                #[cfg(not(feature = "pdf"))]
                false
            }
            Action::ShrinkNavPanel => {
                if !self.zen_mode && !self.has_active_popup() {
                    let current_node = self.text_reader.get_current_node_index();
                    self.resize_nav_panel(-3);
                    self.text_reader.restore_to_node_index(current_node);
                    let width = self.nav_panel_width_override;
                    self.settings
                        .update(|settings| settings.nav_panel_width = width);
                    true
                } else {
                    false
                }
            }
            Action::ExpandNavPanel => {
                if !self.zen_mode && !self.has_active_popup() {
                    let current_node = self.text_reader.get_current_node_index();
                    self.resize_nav_panel(3);
                    self.text_reader.restore_to_node_index(current_node);
                    let width = self.nav_panel_width_override;
                    self.settings
                        .update(|settings| settings.nav_panel_width = width);
                    true
                } else {
                    false
                }
            }
            Action::ToggleReadingHistory => {
                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::ReadingHistory)
                ) {
                    self.close_popup_to_previous();
                    self.reading_history = None;
                } else {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    self.reading_history = Some(ReadingHistory::new(self.home_bookmarks()));
                    self.focused_panel = FocusedPanel::Popup(PopupWindow::ReadingHistory);
                }
                true
            }
            Action::ToggleBookStats => {
                let terminal_size = (self.terminal_size.width, self.terminal_size.height);
                let mut opened = false;

                if let Some(ref mut book) = self.current_book {
                    if let Err(e) = self
                        .book_stat
                        .calculate_stats(&mut book.epub, terminal_size)
                    {
                        error!("Failed to calculate book statistics: {e}");
                        self.show_error(format!("Failed to calculate statistics: {e}"));
                    } else {
                        opened = true;
                    }
                } else if self.is_pdf_mode() {
                    #[cfg(feature = "pdf")]
                    if let Some(ref pdf_reader) = self.pdf_reader {
                        if let Err(e) = self.book_stat.calculate_pdf_stats(
                            &pdf_reader.toc_entries,
                            pdf_reader.rendered.len(),
                            &pdf_reader.page_numbers,
                            terminal_size,
                            pdf_reader.page,
                        ) {
                            error!("Failed to calculate PDF statistics: {e}");
                            self.show_error(format!("Failed to calculate statistics: {e}"));
                        } else {
                            opened = true;
                        }
                    }
                }

                if opened {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    self.book_stat.show();
                    self.focused_panel = FocusedPanel::Popup(PopupWindow::BookStats);
                }
                true
            }
            Action::OpenBookSearch => {
                let has_document = self.current_book.is_some() || self.is_pdf_mode();
                if has_document {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    self.open_book_search(false);
                }
                true
            }
            Action::OpenBookSearchFresh => {
                let has_document = self.current_book.is_some() || self.is_pdf_mode();
                if has_document {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    self.open_book_search(true);
                }
                true
            }
            Action::OpenExternalViewer => {
                self.open_with_system_viewer();
                true
            }
            Action::CopyChapterText => {
                if self.is_pdf_mode() {
                    #[cfg(feature = "pdf")]
                    {
                        let page = self.pdf_reader.as_ref().map(|reader| reader.page);
                        if let (Some(page), Some(service)) = (page, self.pdf_service.as_mut()) {
                            service.extract_text(vec![crate::pdf::PageSelectionBounds {
                                page,
                                start_x: 0.0,
                                end_x: f32::MAX,
                                min_y: 0.0,
                                max_y: f32::MAX,
                            }]);
                            self.notifications.info("Extracting current page text...");
                        }
                    }
                } else if self.is_main_panel(MainPanel::Content) {
                    if let Err(e) = self.text_reader.copy_chapter_to_clipboard() {
                        debug!("Copy chapter failed: {e}");
                    } else {
                        debug!("Successfully copied chapter content to clipboard");
                    }
                }
                true
            }
            Action::CopyTocItem => {
                if self.is_pdf_mode() {
                    #[cfg(feature = "pdf")]
                    {
                        if self.is_main_panel(MainPanel::NavigationList)
                            && self.navigation_panel.mode
                                == crate::navigation_panel::NavigationMode::TableOfContents
                        {
                            self.copy_pdf_toc_selection();
                        } else {
                            self.notifications
                                .warn("Space+C: Navigate to TOC first (Tab to switch)");
                        }
                    }
                } else if self.is_main_panel(MainPanel::Content) {
                    if let Err(e) = self.text_reader.copy_chapter_to_clipboard() {
                        debug!("Copy chapter failed: {e}");
                    } else {
                        debug!("Successfully copied chapter content to clipboard");
                    }
                }
                true
            }
            Action::ToggleJustifyText => {
                if self.current_book.is_some() {
                    let current_node = self.text_reader.get_current_node_index();
                    let enabled = self.text_reader.toggle_justify_text();
                    self.text_reader.restore_to_node_index(current_node);
                    self.settings
                        .update(|settings| settings.justify_text = enabled);
                    if enabled {
                        self.notifications.info("Text justification: on");
                    } else {
                        self.notifications.info("Text justification: off");
                    }
                }
                true
            }
            Action::ToggleInlineAnnotations => {
                if self.is_pdf_mode() {
                    self.set_pdf_error_hud("Hiding inline annotations is only available for EPUB");
                } else if self.current_book.is_some() {
                    let enabled = self.text_reader.toggle_inline_annotations();
                    self.settings
                        .update(|settings| settings.show_inline_annotations = enabled);
                    self.notifications.info(if enabled {
                        "Inline annotations: shown"
                    } else {
                        "Inline annotations: hidden"
                    });
                }
                true
            }
            Action::PeekAnnotation => {
                if self.is_pdf_mode() {
                    self.set_pdf_error_hud("Annotation peek is only available for EPUB");
                } else if self.is_main_panel(MainPanel::Content) {
                    self.toggle_annotation_peek();
                }
                true
            }
            Action::ToggleCommentsViewer => {
                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::CommentsViewer)
                ) {
                    if let Some(ref mut viewer) = self.comments_viewer {
                        viewer.save_position();
                    }
                    self.close_popup_to_previous();
                    self.comments_viewer = None;
                } else if self.is_pdf_mode() {
                    #[cfg(feature = "pdf")]
                    {
                        self.open_comments_viewer_for_pdf();
                    }
                } else if self.current_book.is_some() {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    if let Some(ref mut book) = self.current_book {
                        let toc_items = self.navigation_panel.get_toc_items();
                        let current_chapter_href =
                            Self::get_chapter_href(&book.epub, book.current_chapter());
                        let book_title = Self::extract_book_title(&book.file);
                        let mut viewer = crate::widget::comments_viewer::CommentsViewer::new(
                            self.text_reader.get_comments(),
                            &mut book.epub,
                            &toc_items,
                            current_chapter_href,
                            book_title,
                        );
                        viewer.restore_position();
                        self.comments_viewer = Some(viewer);
                        self.focused_panel = FocusedPanel::Popup(PopupWindow::CommentsViewer);
                    }
                }
                true
            }
            Action::ToggleZenMode => {
                self.toggle_zen_mode();
                true
            }
            Action::ToggleZenBorder => {
                let hide = !self.settings.load().zen_hide_border;
                self.settings
                    .update(|settings| settings.zen_hide_border = hide);
                // PDF re-renders in place (the next draw detects the content-area
                // change and re-tiles); EPUB re-wraps automatically on width change.
                #[cfg(feature = "pdf")]
                if let Some(ref mut pdf_reader) = self.pdf_reader {
                    pdf_reader.last_sent_viewport = None;
                    pdf_reader.force_redraw();
                }
                if hide {
                    self.notifications.info("Zen border: hidden");
                } else {
                    self.notifications.info("Zen border: shown");
                }
                true
            }
            Action::Suspend => {
                #[cfg(unix)]
                {
                    self.pending_suspend = true;
                }
                true
            }
            Action::OpenThemeSelector => {
                if matches!(
                    self.focused_panel,
                    FocusedPanel::Popup(PopupWindow::Settings)
                ) {
                    self.close_popup_to_previous();
                    self.settings_popup = None;
                } else {
                    if let FocusedPanel::Main(panel) = self.focused_panel {
                        self.previous_main_panel = panel;
                    }
                    self.settings_popup = Some(self.make_settings_popup(SettingsTab::Themes));
                    self.focused_panel = FocusedPanel::Popup(PopupWindow::Settings);
                }
                true
            }
            Action::TogglePdfWatching => {
                if self.current_book.is_some() {
                    self.notifications
                        .warn("Watching is only supported for PDF files".to_string());
                    true
                } else {
                    #[cfg(feature = "pdf")]
                    {
                        self.toggle_pdf_watching();
                        true
                    }
                    #[cfg(not(feature = "pdf"))]
                    false
                }
            }
            Action::TogglePdfPageLayout => {
                // `<Space>D` toggles "dual" layout for whichever reader is
                // active: side-by-side pages for PDF, a two-column book spread
                // for EPUB.
                #[cfg(feature = "pdf")]
                let handled_pdf = if self.is_pdf_mode() {
                    use crate::settings::PdfPageLayoutMode;
                    let new_mode = match self.settings.load().pdf_page_layout_mode {
                        PdfPageLayoutMode::Single => PdfPageLayoutMode::Dual,
                        PdfPageLayoutMode::Dual => PdfPageLayoutMode::Single,
                    };
                    self.settings
                        .update(|settings| settings.pdf_page_layout_mode = new_mode);
                    let toc_height = self.get_navigation_panel_area().height as usize;
                    if let Some(mut pdf_reader) = self.pdf_reader.take() {
                        // Dual pairs are even-aligned (0,1),(2,3),... so toggling
                        // dual while anchored on an odd page must snap to the pair
                        // start; otherwise the odd page renders solo with an empty
                        // right slot instead of a proper spread.
                        if new_mode == PdfPageLayoutMode::Dual {
                            let aligned = pdf_reader.page & !1;
                            pdf_reader.set_page(aligned);
                        }
                        let render_mode = self.settings.load().pdf_render_mode;
                        pdf_reader.align_scroll_for_render_mode(render_mode);
                        pdf_reader.last_sent_viewport = None;
                        pdf_reader.force_redraw();
                        // Non-kitty renders pages at a fixed scale, so the pair
                        // must be re-fit to the viewport; without this the two
                        // full-width pages can never share the window and the
                        // dual view deadlocks on [LOADING]. (Kitty scales at
                        // display time and needs no re-render.)
                        if !pdf_reader.is_kitty
                            && let Some(action) = pdf_reader.reset_zoom_to_fit_width()
                        {
                            let _ = pdf_reader.apply_input_action(
                                action,
                                self.pdf_service.as_mut(),
                                self.pdf_conversion_tx.as_ref(),
                                &mut self.notifications,
                                self.current_context_override
                                    .as_mut()
                                    .map(LibraryContext::bookmarks_mut)
                                    .unwrap_or_else(|| self.home_context.bookmarks_mut()),
                                &mut self.last_bookmark_save,
                                &mut self.navigation_panel.table_of_contents,
                                toc_height,
                                &self.profiler,
                            );
                        }
                        pdf_reader.set_hud_message(
                            format!("Page layout: {}", new_mode.as_str()),
                            crate::widget::hud_message::HudMode::Normal,
                            std::time::Duration::from_secs(2),
                        );
                        self.pdf_reader = Some(pdf_reader);
                    }
                    true
                } else {
                    false
                };
                #[cfg(not(feature = "pdf"))]
                let handled_pdf = false;

                if !handled_pdf && self.current_book.is_some() {
                    // EPUB: toggle the two-column "book spread" layout. It
                    // renders whenever the reader pane is wide enough.
                    use crate::settings::EpubColumnMode;
                    let new_mode = match self.settings.load().epub_column_mode {
                        EpubColumnMode::Single => EpubColumnMode::Dual,
                        EpubColumnMode::Dual => EpubColumnMode::Single,
                    };
                    self.settings
                        .update(|settings| settings.epub_column_mode = new_mode);
                    let current_node = self.text_reader.get_current_node_index();
                    self.text_reader
                        .set_dual_columns(new_mode == EpubColumnMode::Dual);
                    self.text_reader.restore_to_node_index(current_node);
                    let msg = format!("Column layout: {}", new_mode.as_str());
                    self.notifications.info(msg);
                }
                true
            }
            Action::GoToPage => {
                #[cfg(feature = "pdf")]
                if self.is_pdf_mode()
                    && let Some(ref mut pdf_reader) = self.pdf_reader
                {
                    pdf_reader.start_go_to_page_input();
                }
                true
            }
            Action::TogglePdfRenderMode => {
                #[cfg(feature = "pdf")]
                if self.is_pdf_mode() {
                    if self.pdf_supports_scroll_mode {
                        use crate::settings::PdfRenderMode;
                        let new_mode = match self.settings.load().pdf_render_mode {
                            PdfRenderMode::Page => PdfRenderMode::Scroll,
                            PdfRenderMode::Scroll => PdfRenderMode::Page,
                        };
                        self.settings
                            .update(|settings| settings.pdf_render_mode = new_mode);
                        if let Some(ref mut pdf_reader) = self.pdf_reader {
                            pdf_reader.align_scroll_for_render_mode(new_mode);
                            pdf_reader.last_sent_viewport = None;
                            pdf_reader.force_redraw();
                            pdf_reader.set_hud_message(
                                format!("Render mode: {}", new_mode.as_str()),
                                crate::widget::hud_message::HudMode::Normal,
                                std::time::Duration::from_secs(2),
                            );
                        }
                    } else if let Some(ref mut pdf_reader) = self.pdf_reader {
                        pdf_reader.set_error_hud(
                            "Scroll mode is only supported in Kitty terminal".to_string(),
                        );
                    }
                }
                true
            }
            Action::LookupSelection => {
                let selected = if self.is_pdf_mode() {
                    #[cfg(feature = "pdf")]
                    {
                        self.pdf_reader.as_ref().and_then(|r| r.get_selected_text())
                    }
                    #[cfg(not(feature = "pdf"))]
                    {
                        None
                    }
                } else {
                    self.text_reader.get_selected_text()
                };

                match selected {
                    Some(text) if !text.trim().is_empty() => {
                        self.execute_lookup_command(&text);
                    }
                    _ => {
                        self.show_info("No text selected. Select text first, then press Space+l.");
                    }
                }
                true
            }
            Action::ResetNavPanelWidth => {
                self.nav_panel_width_override = None;
                self.settings
                    .update(|settings| settings.nav_panel_width = None);
                #[cfg(feature = "pdf")]
                if let Some(pdf_reader) = self.pdf_reader.as_mut() {
                    pdf_reader.handle_viewport_width_change(self.pdf_conversion_tx.as_ref());
                }
                true
            }
            _ => false,
        }
    }

    #[cfg(feature = "pdf")]
    fn open_settings_popup(&mut self) {
        if let FocusedPanel::Main(panel) = self.focused_panel {
            self.previous_main_panel = panel;
        }
        self.settings_popup = Some(self.make_settings_popup(SettingsTab::General));
        self.focused_panel = FocusedPanel::Popup(PopupWindow::Settings);
    }

    fn make_settings_popup(&self, tab: SettingsTab) -> SettingsPopup {
        #[cfg(feature = "pdf")]
        {
            SettingsPopup::new(
                tab,
                self.pdf_supports_graphics,
                self.pdf_supports_scroll_mode,
                self.settings.clone(),
            )
        }
        #[cfg(not(feature = "pdf"))]
        {
            let caps = crate::terminal::detect_terminal_with_probe();
            SettingsPopup::new(
                tab,
                caps.supports_graphics,
                caps.pdf.supports_scroll_mode,
                self.settings.clone(),
            )
        }
    }

    fn handle_settings_action(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::Close => {
                self.close_popup_to_previous();
                self.settings_popup = None;
            }
            SettingsAction::PageLayoutChanged => {
                // Keep the current page in view across the layout change. Resetting
                // the scroll offset to 0 would jump to the first page and, in scroll
                // mode, strand the loop on [ LOADING ] (self.page snaps to 0 while the
                // converter is still rendering around the old page, so the frame that
                // clears the waiting flag never arrives).
                #[cfg(feature = "pdf")]
                if let Some(ref mut pdf_reader) = self.pdf_reader {
                    let render_mode = self.settings.load().pdf_render_mode;
                    pdf_reader.align_scroll_for_render_mode(render_mode);
                    pdf_reader.last_sent_viewport = None;
                    pdf_reader.force_redraw();
                }
                // Keep the EPUB reader's column layout in sync with the
                // setting the user just changed in the popup.
                let current_node = self.text_reader.get_current_node_index();
                let dual_columns =
                    self.settings.load().epub_column_mode == crate::settings::EpubColumnMode::Dual;
                self.text_reader.set_dual_columns(dual_columns);
                self.text_reader.restore_to_node_index(current_node);
            }
            SettingsAction::ZenBorderChanged => {
                // The border toggle only changes the content area, not the
                // reading position. Re-render in place — the next PDF draw
                // detects the area change and re-tiles; scroll offset is left
                // untouched so the reader stays where it was.
                #[cfg(feature = "pdf")]
                if let Some(ref mut pdf_reader) = self.pdf_reader {
                    pdf_reader.last_sent_viewport = None;
                    pdf_reader.force_redraw();
                }
            }
            SettingsAction::EpubImageSizeChanged => {
                self.text_reader.refresh_image_sizing();
            }
            SettingsAction::InlineAnnotationsChanged => {
                let enabled = self.settings.load().show_inline_annotations;
                self.text_reader.set_show_inline_annotations(enabled);
            }
            SettingsAction::FoldersChanged => {
                if !self.settings.load().show_folders {
                    let root = self.book_manager.root_directory().to_string();
                    self.change_display_dir(&root);
                }
                self.reload_book_list();
            }
            SettingsAction::RenderModeChanged => {
                // Page and scroll mode store the reading position differently, so
                // convert it instead of jumping to the first page.
                #[cfg(feature = "pdf")]
                if let Some(ref mut pdf_reader) = self.pdf_reader {
                    let render_mode = self.settings.load().pdf_render_mode;
                    pdf_reader.align_scroll_for_render_mode(render_mode);
                    pdf_reader.last_sent_viewport = None;
                    pdf_reader.force_redraw();
                }
            }
            SettingsAction::SettingsChanged => {
                // Invalidate render cache for theme changes
                self.text_reader.invalidate_render_cache();
                self.apply_theme_to_pdf_reader();
                self.show_info(format!("Theme: {}", current_theme_name()));

                // Re-filter the book list in case PDF support was toggled
                self.reload_book_list();

                #[cfg(feature = "pdf")]
                {
                    // Close any open PDF if PDF support was disabled
                    if !self.settings.load().pdf_enabled && self.is_pdf_mode() {
                        crate::inputs::pixel_mouse::disable();
                        if let Some(ref pdf_reader) = self.pdf_reader {
                            Self::clear_pdf_graphics(pdf_reader.is_kitty);
                        }
                        self.pdf_service = None;
                        self.pdf_reader = None;
                        self.pdf_picker = None;
                        self.pdf_conversion_tx = None;
                        self.pdf_conversion_rx = None;
                        self.pdf_pending_display = None;
                        self.pdf_document_path = None;
                        self.clear_synctex_state();
                        // Clear current book path since the PDF is no longer available
                        self.navigation_panel.current_book_path = None;
                        // Switch back to book list
                        self.navigation_panel.switch_to_book_mode();
                        self.focused_panel = FocusedPanel::Main(MainPanel::NavigationList);
                        self.sync_terminal_title();
                        self.close_popup_to_previous();
                        self.settings_popup = None;
                    }
                }
            }
            SettingsAction::TestLookupCommand => {
                self.execute_lookup_command("hello");
            }
            SettingsAction::TestSynctexEditor => {
                self.test_synctex_editor();
            }
        }
    }

    #[cfg(feature = "pdf")]
    fn pdf_text_input_active(&self) -> bool {
        self.pdf_reader
            .as_ref()
            .is_some_and(|reader| reader.is_text_input_active())
    }

    fn handle_pending_find_motion(&mut self, key: &crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;

        if self.text_reader.has_pending_motion() {
            if let KeyCode::Char(ch) = key.code {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.execute_pending_find(ch);
                }
            } else {
                self.text_reader.clear_pending_motion();
                self.text_reader.clear_count();
            }
            return true;
        }

        false
    }

    fn handle_normal_mode_count_prefix(&mut self, key: &crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;

        if let KeyCode::Char(ch) = key.code
            && ch.is_ascii_digit()
            && (ch != '0' || self.text_reader.has_pending_count())
        {
            return self.text_reader.append_count_digit(ch);
        }

        false
    }

    /// Look up and dispatch a normal mode motion using the EpubNormal keymap.
    /// Handles vim cursor motions, find/till, scrolling, etc.
    /// Returns true if the key was handled.
    fn handle_common_normal_mode_motions(&mut self, key: &crossterm::event::KeyEvent) -> bool {
        use crate::keybindings::context::KeyContext;
        use crate::keybindings::keymap::LookupResult;
        use crate::keybindings::notation::key_event_to_input;

        let input = key_event_to_input(key);
        let km = crate::keybindings::keymap();

        // Build prospective sequence
        let mut prospective: Vec<_> = self
            .key_sequence
            .keys()
            .iter()
            .map(key_event_to_input)
            .collect();
        prospective.push(input);

        match km.lookup(KeyContext::EpubNormal, &prospective) {
            LookupResult::Found(action) => {
                self.key_sequence.clear();
                self.dispatch_epub_normal_action(action)
            }
            LookupResult::Prefix => {
                self.key_sequence.push(*key);
                true
            }
            LookupResult::NoMatch => {
                if !self.key_sequence.is_empty() {
                    self.key_sequence.clear();
                    let single = key_event_to_input(key);
                    match km.lookup(KeyContext::EpubNormal, &[single]) {
                        LookupResult::Found(action) => self.dispatch_epub_normal_action(action),
                        LookupResult::Prefix => {
                            self.key_sequence.push(*key);
                            true
                        }
                        LookupResult::NoMatch => false,
                    }
                } else {
                    false
                }
            }
        }
    }

    fn show_highlight_palette_hud(&mut self) {
        let message = if self.highlight_palette_target.is_some() {
            palette_edit_hud_message()
        } else {
            palette_hud_message()
        };
        self.text_reader.set_normal_hud(message);
    }

    /// Clear the pending-palette flag, mirroring PDF's `clear_highlight_palette`.
    /// Use this on any path that exits visual mode so the modal can't outlive its selection.
    fn clear_highlight_palette(&mut self) {
        self.pending_highlight_palette = false;
        self.highlight_palette_target = None;
    }

    fn open_highlight_palette(&mut self) {
        self.text_reader.clear_count();
        let existing = self.text_reader.highlight_for_palette();
        if self.text_reader.is_visual_mode_active()
            || self.text_reader.has_text_selection()
            || existing.is_some()
        {
            self.highlight_palette_target = existing;
            self.pending_highlight_palette = true;
            self.show_highlight_palette_hud();
        } else {
            self.text_reader
                .set_error_hud("Select text, or place the cursor on a highlight, then press H");
        }
    }

    fn handle_highlight_palette_key(&mut self, key: &crossterm::event::KeyEvent) -> bool {
        if !self.pending_highlight_palette {
            return false;
        }

        match classify_palette_key(&key.code) {
            HighlightPaletteAction::ShowHelp => {
                self.show_highlight_palette_hud();
            }
            HighlightPaletteAction::Cancel => {
                self.clear_highlight_palette();
                self.text_reader.clear_count();
            }
            HighlightPaletteAction::Apply(color) => {
                let target = self.highlight_palette_target.take();
                self.clear_highlight_palette();
                let has_selection = self.text_reader.is_visual_mode_active()
                    || self.text_reader.has_text_selection();
                match target {
                    // Re-picking the highlight's own color clears it (toggle off).
                    Some((id, existing)) if existing == color => {
                        self.text_reader.remove_highlight_by_id(&id);
                    }
                    // With a selection, recolor means "replace": drop the
                    // existing highlight and create a new one covering the
                    // user's current selection range. Without this the user's
                    // selection range silently doesn't apply and only the old
                    // highlight changes color.
                    Some((id, _)) if has_selection => {
                        self.text_reader.delete_comment_by_id(&id);
                        self.text_reader.add_highlight_from_selection(color);
                    }
                    // Cursor sits inside a highlight (no selection): change
                    // color in place.
                    Some((id, _)) => {
                        self.text_reader.recolor_highlight(&id, color);
                    }
                    None => {
                        self.text_reader.add_highlight_from_selection(color);
                    }
                }
                self.text_reader.clear_count();
            }
            HighlightPaletteAction::Remove => {
                let target = self.highlight_palette_target.take();
                self.clear_highlight_palette();
                match target {
                    Some((id, _)) => self.text_reader.remove_highlight_by_id(&id),
                    None => self
                        .text_reader
                        .set_error_hud("No highlight here to remove"),
                }
                self.text_reader.clear_count();
            }
            HighlightPaletteAction::UnknownKey => {
                self.clear_highlight_palette();
                self.text_reader.set_error_hud("Unknown highlight color");
                self.text_reader.clear_count();
            }
        }
        true
    }

    fn toggle_annotation_peek(&mut self) {
        if !self.text_reader.toggle_annotation_peek() {
            self.text_reader
                .set_error_hud("No annotation under the cursor");
        }
    }

    fn set_pdf_error_hud(&mut self, message: &str) {
        #[cfg(feature = "pdf")]
        if let Some(ref mut pdf_reader) = self.pdf_reader {
            pdf_reader.set_error_hud(message.to_string());
        }
        #[cfg(not(feature = "pdf"))]
        let _ = message;
    }

    fn dispatch_epub_normal_action(&mut self, action: crate::keybindings::action::Action) -> bool {
        use crate::keybindings::action::Action;

        match action {
            Action::PeekAnnotation => {
                self.toggle_annotation_peek();
                true
            }
            Action::MoveLeft => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_left();
                }
                true
            }
            Action::MoveDown => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_down();
                }
                true
            }
            Action::MoveUp => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_up();
                }
                true
            }
            Action::MoveRight => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_right();
                }
                true
            }
            Action::WordForward => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_word_forward();
                }
                true
            }
            Action::WordBackward => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_word_backward();
                }
                true
            }
            Action::WordEnd => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_word_end();
                }
                true
            }
            Action::BigWordForward => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_big_word_forward();
                }
                true
            }
            Action::BigWordBackward => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_big_word_backward();
                }
                true
            }
            Action::BigWordEnd => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_big_word_end();
                }
                true
            }
            Action::LineStart => {
                self.text_reader.clear_count();
                self.text_reader.normal_mode_line_start();
                true
            }
            Action::FirstNonBlank => {
                self.text_reader.clear_count();
                self.text_reader.normal_mode_first_non_whitespace();
                true
            }
            Action::LineEnd => {
                self.text_reader.clear_count();
                self.text_reader.normal_mode_line_end();
                true
            }
            Action::ParagraphBackward => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_paragraph_up();
                }
                true
            }
            Action::ParagraphForward => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.normal_mode_paragraph_down();
                }
                true
            }
            Action::GoTop => {
                self.text_reader.clear_count();
                self.text_reader.normal_mode_document_top();
                true
            }
            Action::GoBottom => {
                self.text_reader.clear_count();
                self.text_reader.normal_mode_document_bottom();
                true
            }
            Action::ScrollHalfDown => {
                self.text_reader.clear_count();
                let h = self.text_reader.get_visible_height();
                self.text_reader.normal_mode_half_page_down(h);
                true
            }
            Action::ScrollHalfUp => {
                self.text_reader.clear_count();
                let h = self.text_reader.get_visible_height();
                self.text_reader.normal_mode_half_page_up(h);
                true
            }
            Action::ScrollPageDown => {
                self.text_reader.clear_count();
                let h = self.text_reader.get_visible_height();
                self.text_reader.normal_mode_full_page_down(h);
                true
            }
            Action::ScrollPageUp => {
                self.text_reader.clear_count();
                let h = self.text_reader.get_visible_height();
                self.text_reader.normal_mode_full_page_up(h);
                true
            }
            Action::FindForward => {
                self.text_reader.set_pending_find_forward();
                true
            }
            Action::FindBackward => {
                self.text_reader.set_pending_find_backward();
                true
            }
            Action::TillForward => {
                self.text_reader.set_pending_till_forward();
                true
            }
            Action::TillBackward => {
                self.text_reader.set_pending_till_backward();
                true
            }
            Action::RepeatFind => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.repeat_last_find();
                }
                true
            }
            Action::RepeatFindReverse => {
                let count = self.text_reader.take_count();
                for _ in 0..count {
                    self.text_reader.repeat_last_find_reverse();
                }
                true
            }
            Action::SetMark => {
                self.set_pending_mark_op(PendingMarkOp::Set);
                true
            }
            Action::GotoMark => {
                self.set_pending_mark_op(PendingMarkOp::Goto);
                true
            }
            Action::DeleteComment => {
                if !self.text_reader.is_comment_input_active() {
                    match self.text_reader.delete_comment_at_cursor() {
                        Ok(true) => {
                            info!("Annotation deleted successfully");
                            self.show_info("Annotation removed");
                        }
                        Ok(false) => {}
                        Err(e) => {
                            error!("Failed to delete annotation: {e}");
                            self.show_error(format!("Failed to delete annotation: {e}"));
                        }
                    }
                }
                true
            }
            Action::OpenHighlightPalette => {
                self.open_highlight_palette();
                true
            }
            _ => false,
        }
    }

    /// Execute an EPUB content action (standard scrolling mode).
    fn dispatch_epub_content_action(
        &mut self,
        action: crate::keybindings::action::Action,
    ) -> Option<AppAction> {
        use crate::keybindings::action::Action;

        match action {
            Action::StartSearch => {
                if self.is_main_panel(MainPanel::Content) {
                    self.text_reader.start_search();
                }
            }
            Action::ToggleNormalMode => {
                if self.is_main_panel(MainPanel::Content) {
                    self.text_reader.toggle_normal_mode();
                }
            }
            Action::ScrollPageUp => {
                self.scroll_full_screen_up();
            }
            Action::ScrollPageDown => {
                self.scroll_full_screen_down();
            }
            Action::ScrollHalfDown => {
                let h = self.text_reader.get_visible_height();
                self.scroll_half_screen_down(h);
            }
            Action::ScrollHalfUp => {
                let h = self.text_reader.get_visible_height();
                self.scroll_half_screen_up(h);
            }
            Action::ScrollDown => {
                self.scroll_down();
            }
            Action::ScrollUp => {
                self.scroll_up();
            }
            Action::ParagraphBackward => {
                self.text_reader.scroll_paragraph_up();
            }
            Action::ParagraphForward => {
                self.text_reader.scroll_paragraph_down();
            }
            Action::PrevChapter => {
                let _ = self.navigate_chapter_relative(ChapterDirection::Previous);
            }
            Action::NextChapter => {
                let _ = self.navigate_chapter_relative(ChapterDirection::Next);
            }
            Action::GoTop => {
                self.text_reader.handle_gg();
                self.save_bookmark();
            }
            Action::GoBottom => {
                if self.current_book.is_some() {
                    self.text_reader.handle_upper_g();
                }
            }
            Action::JumpForward => {
                self.jump_forward();
            }
            Action::JumpBackward => {
                self.jump_back();
            }
            Action::ToggleProfiling => {
                self.toggle_profiling();
            }
            Action::SwitchFocus => {
                if !self.has_active_popup() && !self.zen_mode {
                    match self.focused_panel {
                        FocusedPanel::Main(MainPanel::NavigationList) => {
                            self.navigation_panel
                                .table_of_contents
                                .clear_manual_navigation();
                            self.set_main_panel_focus(MainPanel::Content);
                        }
                        FocusedPanel::Main(MainPanel::Content) => {
                            self.set_main_panel_focus(MainPanel::NavigationList);
                        }
                        FocusedPanel::Popup(_) => {}
                    };
                }
            }
            Action::DeleteComment => {
                if !self.text_reader.is_comment_input_active() {
                    match self.text_reader.delete_comment_at_cursor() {
                        Ok(true) => {
                            info!("Annotation deleted successfully");
                            self.show_info("Annotation removed");
                        }
                        Ok(false) => {}
                        Err(e) => {
                            error!("Failed to delete annotation: {e}");
                            self.show_error(format!("Failed to delete annotation: {e}"));
                        }
                    }
                }
            }
            Action::AddComment => {
                if (self.text_reader.has_text_selection()
                    || self.text_reader.is_visual_mode_active())
                    && self.text_reader.start_comment_input()
                {
                    debug!("Started comment input mode");
                }
            }
            Action::OpenHighlightPalette => {
                self.open_highlight_palette();
            }
            Action::CopySelection => {
                if let Err(e) = self.text_reader.copy_selection_to_clipboard() {
                    error!("Copy failed: {e}");
                }
            }
            Action::FollowLink => {
                if let Some(link_info) = self.text_reader.get_link_at_cursor()
                    && let Err(e) = self.handle_link_click(&link_info)
                {
                    error!("Failed to handle link click: {e}");
                }
            }
            Action::ToggleHelp => {
                self.help_popup = Some(HelpPopup::new());
                self.focused_panel = FocusedPanel::Popup(PopupWindow::Help);
            }
            Action::Quit => {
                self.save_bookmark_with_throttle(true);
                return Some(AppAction::Quit);
            }
            Action::Cancel => {
                if self.notifications.has_notification() {
                    self.notifications.dismiss();
                } else if self.text_reader.has_text_selection() {
                    self.text_reader.clear_selection();
                } else if self.is_in_search_mode() {
                    self.cancel_current_search();
                }
            }
            Action::IncreaseMargin => {
                let current_node = self.text_reader.get_current_node_index();
                self.text_reader.increase_margin();
                self.text_reader.restore_to_node_index(current_node);
                let margin = self.text_reader.get_margin();
                self.settings.update(|settings| settings.margin = margin);
            }
            Action::DecreaseMargin => {
                let current_node = self.text_reader.get_current_node_index();
                self.text_reader.decrease_margin();
                self.text_reader.restore_to_node_index(current_node);
                let margin = self.text_reader.get_margin();
                self.settings.update(|settings| settings.margin = margin);
            }
            Action::EnterVisualMode => {
                use crate::markdown_text_reader::VisualMode;
                self.text_reader
                    .enter_visual_mode(VisualMode::CharacterWise);
            }
            Action::EnterVisualLineMode => {
                use crate::markdown_text_reader::VisualMode;
                self.text_reader.enter_visual_mode(VisualMode::LineWise);
            }
            Action::StartYank => {
                self.text_reader.start_yank();
            }
            Action::ToggleRawHtml => {
                if self.is_main_panel(MainPanel::Content)
                    && self.current_book.is_some()
                    && let Some(ref mut book) = self.current_book
                    && let Some((raw_html, _)) = book.epub.get_current_str()
                {
                    self.text_reader.set_raw_html(raw_html);
                    self.text_reader.toggle_raw_html();
                }
            }
            Action::SetMark => {
                self.set_pending_mark_op(PendingMarkOp::Set);
            }
            Action::GotoMark => {
                self.set_pending_mark_op(PendingMarkOp::Goto);
            }
            _ => {}
        }
        None
    }

    pub fn handle_key_event(&mut self, key: crossterm::event::KeyEvent) -> Option<AppAction> {
        #[cfg(feature = "pdf")]
        if self.pdf_password_prompt.is_some() {
            self.handle_pdf_password_key(key);
            return None;
        }

        let dismiss_peek =
            self.text_reader.is_annotation_peek_open() && self.key_sequence.is_empty() && {
                use crate::keybindings::{
                    action::Action, context::KeyContext, keymap::LookupResult,
                    notation::key_event_to_input,
                };
                let context = if self.text_reader.is_normal_mode_active() {
                    KeyContext::EpubNormal
                } else {
                    KeyContext::EpubContent
                };
                matches!(
                    crate::keybindings::keymap().lookup(context, &[key_event_to_input(&key)]),
                    LookupResult::Found(Action::Cancel)
                )
            };
        if dismiss_peek {
            self.text_reader.close_annotation_peek();
            self.key_sequence.clear();
            return None;
        }
        let action = self.handle_key_event_inner(key);
        if self.is_highlight_palette_active() {
            self.text_reader.close_annotation_peek();
        }
        action
    }

    fn handle_key_event_inner(&mut self, key: crossterm::event::KeyEvent) -> Option<AppAction> {
        use crossterm::event::KeyCode;

        #[cfg(any(test, feature = "test-utils"))]
        self.sync_terminal_size_from_test_context();

        let _ = self.text_reader.dismiss_error_hud();

        // If comment input is active, route all input to the text area
        if self.text_reader.is_comment_input_active()
            && let Some(input) = map_keys_to_input(key)
            && self.text_reader.handle_comment_input(input)
        {
            return None;
        }

        // Mark mode: m<x> sets mark, `<x> jumps to mark. The next char is consumed
        // here regardless of which reader/context produced the pending state.
        if self.handle_pending_mark_input(&key) {
            return None;
        }

        // If image popup is shown, close it on any key press
        if matches!(
            self.focused_panel,
            FocusedPanel::Popup(PopupWindow::ImagePopup)
        ) {
            self.image_popup = None;
            self.close_popup_to_previous();
            return None;
        }

        // If book search popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::BookSearch) {
            let action = if let Some(ref mut book_search) = self.book_search {
                book_search.handle_key_event(key, &mut self.key_sequence)
            } else {
                None
            };

            // Handle the action outside of the borrow
            if let Some(action) = action {
                match action {
                    BookSearchAction::JumpToChapter {
                        chapter_index,
                        node_index,
                        line_number: _,
                        query,
                    } => {
                        self.set_main_panel_focus(MainPanel::Content);
                        if let Err(e) = self.navigate_to_chapter(chapter_index) {
                            error!("Failed to navigate to chapter {chapter_index}: {e}");
                            self.show_error(format!("Failed to navigate to chapter: {e}"));
                        } else {
                            self.text_reader.restore_to_node_index(node_index);
                            self.text_reader
                                .queue_global_search_activation(query, node_index);
                        }
                    }
                    #[cfg(feature = "pdf")]
                    BookSearchAction::JumpToPdfPage {
                        page_index,
                        line_index,
                        line_y_bounds,
                        query,
                    } => {
                        self.set_main_panel_focus(MainPanel::Content);
                        self.jump_to_pdf_search_result(
                            page_index,
                            line_index,
                            line_y_bounds,
                            &query,
                        );
                    }
                    #[cfg(not(feature = "pdf"))]
                    BookSearchAction::JumpToPdfPage { .. } => {
                        // PDF not supported
                    }
                    BookSearchAction::Close => {
                        self.close_popup_to_previous();
                    }
                }
            }
            return None;
        }

        // If book stat popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::BookStats) {
            match self.book_stat.handle_key(key, &mut self.key_sequence) {
                Some(BookStatAction::Close) => {
                    self.book_stat.hide();
                    self.close_popup_to_previous();
                }
                Some(BookStatAction::JumpToChapter { chapter_index }) => {
                    self.book_stat.hide();
                    self.set_main_panel_focus(MainPanel::Content);
                    if self.is_pdf_mode() {
                        #[cfg(feature = "pdf")]
                        self.navigate_pdf_to_page(chapter_index);
                    } else if let Err(e) = self.navigate_to_chapter(chapter_index) {
                        error!("Failed to navigate to chapter {chapter_index}: {e}");
                        self.show_error(format!("Failed to navigate to chapter: {e}"));
                    }
                }
                None => {}
            }
            return None;
        }

        // If marks popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::MarksList) {
            let action = if let Some(ref mut popup) = self.marks_popup {
                popup.handle_key(key, &mut self.key_sequence)
            } else {
                None
            };
            if let Some(action) = action {
                self.handle_marks_popup_action(action);
            }
            return None;
        }

        // If reading history popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::ReadingHistory) {
            let action = if let Some(ref mut history) = self.reading_history {
                history.handle_key(key, &mut self.key_sequence)
            } else {
                None
            };

            if let Some(action) = action {
                self.handle_reading_history_action(action);
            }
            return None;
        }

        // If help popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::Help) {
            let action = if let Some(ref mut help) = self.help_popup {
                help.handle_key(key, &mut self.key_sequence)
            } else {
                None
            };

            if let Some(HelpPopupAction::Close) = action {
                self.close_popup_to_previous();
                self.help_popup = None;
            }
            return None;
        }

        // Keybinding errors popup: simple nav + Esc to close.
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::KeybindingErrors) {
            use crossterm::event::KeyCode;
            use crossterm::event::KeyModifiers;
            if let Some(ref mut popup) = self.keybinding_errors_popup {
                match (key.code, key.modifiers) {
                    (KeyCode::Esc, _) | (KeyCode::Char('q'), _) => {
                        self.close_popup_to_previous();
                        self.keybinding_errors_popup = None;
                    }
                    (KeyCode::Char('j'), _) | (KeyCode::Down, _) => popup.scroll_down(),
                    (KeyCode::Char('k'), _) | (KeyCode::Up, _) => popup.scroll_up(),
                    (KeyCode::Char('d'), KeyModifiers::CONTROL) => popup.scroll_half_page_down(20),
                    (KeyCode::Char('u'), KeyModifiers::CONTROL) => popup.scroll_half_page_up(20),
                    _ => {}
                }
            }
            return None;
        }

        // If comments viewer popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::CommentsViewer) {
            let action = if let Some(ref mut viewer) = self.comments_viewer {
                viewer.handle_key(key, &mut self.key_sequence)
            } else {
                None
            };

            if let Some(action) = action {
                use crate::widget::comments_viewer::CommentsViewerAction;
                match action {
                    CommentsViewerAction::Close => {
                        if let Some(ref mut viewer) = self.comments_viewer {
                            viewer.save_position();
                        }
                        self.close_popup_to_previous();
                        self.comments_viewer = None;
                    }
                    CommentsViewerAction::JumpToComment {
                        chapter_href,
                        target,
                    } => {
                        if let Some(ref mut viewer) = self.comments_viewer {
                            viewer.save_position();
                        }
                        self.close_popup_to_previous();
                        self.set_main_panel_focus(MainPanel::Content);

                        // Handle PDF comments (page-based)
                        #[cfg(feature = "pdf")]
                        if let Some(page) = target.page() {
                            if let Some(pdf_reader) = self.pdf_reader.as_mut() {
                                let action = pdf_reader.jump_to_page_action(page);
                                if let InputAction::JumpingToPage { page, .. } = action {
                                    if let Some(service) = self.pdf_service.as_mut() {
                                        service.apply_command(crate::pdf::Command::GoToPage(page));
                                    }
                                    if let Some(tx) = &self.pdf_conversion_tx {
                                        let _ = tx
                                            .send(crate::pdf::ConversionCommand::NavigateTo(page));
                                    }
                                }
                            }
                            self.comments_viewer = None;
                            return None;
                        }

                        // Set pending node restore before navigating (EPUB text comments only)
                        if let Some(node_index) = target.node_index() {
                            self.text_reader.restore_to_node_index(node_index);
                        }

                        if let Err(e) = self.navigate_to_chapter_by_href(&chapter_href) {
                            error!("Failed to navigate to chapter {chapter_href}: {e}");
                            self.show_error(format!("Failed to navigate to comment: {e}"));
                        }
                    }
                    CommentsViewerAction::DeleteSelectedComment => {
                        if let Some(entry) = self
                            .comments_viewer
                            .as_ref()
                            .and_then(|v| v.selected_comment().cloned())
                        {
                            let is_pdf_comment = entry.primary_comment().is_pdf();
                            let mut delete_success = false;
                            let mut error_msg: Option<String> = None;

                            #[cfg(feature = "pdf")]
                            if is_pdf_comment {
                                let book_comments = self
                                    .pdf_reader
                                    .as_ref()
                                    .and_then(|r| r.book_comments.clone());
                                if let Some(book_comments) = book_comments {
                                    match book_comments.lock() {
                                        Ok(mut guard) => {
                                            for comment in &entry.comments {
                                                if let Err(e) =
                                                    guard.delete_comment_by_id(&comment.id)
                                                {
                                                    error!("Failed to delete comment: {e}");
                                                    error_msg = Some(format!(
                                                        "Failed to delete comment: {e}"
                                                    ));
                                                    delete_success = false;
                                                    break;
                                                }
                                                delete_success = true;
                                            }
                                        }
                                        Err(_) => {
                                            error!("Failed to lock comments for deletion");
                                            error_msg = Some(
                                                "Failed to delete comment: lock error".to_string(),
                                            );
                                        }
                                    }
                                }
                                if delete_success && let Some(pdf_reader) = self.pdf_reader.as_mut()
                                {
                                    pdf_reader.refresh_comment_rects();
                                    pdf_reader.refresh_highlight_overlays();
                                    if let Some(tx) = self.pdf_conversion_tx.as_ref() {
                                        let _ =
                                            tx.send(crate::pdf::ConversionCommand::UpdateComments(
                                                pdf_reader.comment_rects.clone(),
                                            ));
                                        let _ = tx.send(
                                            crate::pdf::ConversionCommand::UpdateHighlights(
                                                pdf_reader.highlight_overlays.clone(),
                                            ),
                                        );
                                    }
                                }
                            }

                            #[cfg(not(feature = "pdf"))]
                            let _ = is_pdf_comment;

                            if !is_pdf_comment {
                                let comments = self.text_reader.get_comments();
                                match comments.lock() {
                                    Ok(mut guard) => {
                                        for comment in &entry.comments {
                                            if let Err(e) = guard.delete_comment_by_id(&comment.id)
                                            {
                                                error!("Failed to delete comment: {e}");
                                                error_msg =
                                                    Some(format!("Failed to delete comment: {e}"));
                                                delete_success = false;
                                                break;
                                            }
                                            delete_success = true;
                                        }
                                    }
                                    Err(_) => {
                                        error!("Failed to lock comments for deletion");
                                        error_msg = Some(
                                            "Failed to delete comment: lock error".to_string(),
                                        );
                                    }
                                }

                                if delete_success {
                                    for comment in &entry.comments {
                                        self.text_reader.delete_comment_by_id(&comment.id);
                                    }
                                }
                            }

                            if let Some(msg) = error_msg {
                                self.show_error(msg);
                            } else if delete_success {
                                if let Some(ref mut viewer) = self.comments_viewer {
                                    viewer.remove_selected_comment();
                                }
                                let msg = if entry.comments.len() > 1 {
                                    "Annotations deleted"
                                } else {
                                    "Annotation deleted"
                                };
                                self.show_info(msg);
                            }
                        }
                    }
                    CommentsViewerAction::ExportComments { filename } => {
                        if let Some(ref viewer) = self.comments_viewer {
                            let exporter = viewer.create_exporter();
                            let content = exporter.generate_markdown();
                            match std::fs::write(&filename, &content) {
                                Ok(_) => {
                                    self.show_info(format!("Exported to {filename}"));
                                }
                                Err(e) => {
                                    error!("Failed to export comments to {filename}: {e}");
                                    self.show_error(format!("Failed to export: {e}"));
                                }
                            }
                        }
                    }
                }
            }
            return None;
        }

        // If settings popup is shown, handle keys for it
        if self.focused_panel == FocusedPanel::Popup(PopupWindow::Settings) {
            let action = if let Some(ref mut popup) = self.settings_popup {
                popup.handle_key(key, &mut self.key_sequence)
            } else {
                None
            };

            if let Some(action) = action {
                self.handle_settings_action(action);
            }
            return None;
        }

        if self.focused_panel == FocusedPanel::Popup(PopupWindow::Lookup) {
            let action = if let Some(ref mut popup) = self.lookup_popup {
                popup.handle_key(key, &mut self.key_sequence)
            } else {
                None
            };

            if let Some(LookupPopupAction::Close) = action {
                self.lookup_popup = None;
                if self.settings_popup.is_some() {
                    self.focused_panel = FocusedPanel::Popup(PopupWindow::Settings);
                } else {
                    self.close_popup_to_previous();
                }
            }
            return None;
        }

        if self.is_search_input_mode() {
            match key.code {
                KeyCode::Char(c) => self.handle_search_input(c),
                KeyCode::Backspace => self.handle_search_backspace(),
                KeyCode::Esc => self.cancel_current_search(),

                KeyCode::Enter => {
                    // Handle Enter in search mode
                    if self.navigation_panel.is_searching() {
                        self.navigation_panel.confirm_search();
                    } else if self.text_reader.is_searching() {
                        self.text_reader.confirm_search();
                    }
                }
                _ => {}
            }
            return None;
        }

        // If navigation panel (file list) has focus, handle keys for it
        if self.is_main_panel(MainPanel::NavigationList) && !self.is_search_input_mode() {
            // Check for global hotkeys first
            if self.handle_global_hotkeys(key) {
                return None;
            }

            let action = self
                .navigation_panel
                .handle_key(key, &mut self.key_sequence);
            let bypass = action
                .map(|a| self.handle_navigation_panel_action(a))
                .unwrap_or(false);

            if key.code == KeyCode::Char('q') {
                self.save_bookmark_with_throttle(true);
                return Some(AppAction::Quit);
            }

            // Handle ESC in navigation panel mode - dismiss notifications or exit search
            if key.code == KeyCode::Esc {
                if self.notifications.has_notification() {
                    self.notifications.dismiss();
                } else if self.is_in_search_mode() {
                    self.cancel_current_search();
                }
                return None;
            }

            if !bypass {
                return None;
            }
        }

        // Handle vim normal mode keys when active
        if self.is_main_panel(MainPanel::Content) && self.text_reader.is_normal_mode_active() {
            // Global hotkeys (Space-prefixed sequences, ?, <, >, Ctrl+Z/L/Q, etc.)
            // must be checked before normal mode consumes the key.
            if self.handle_global_hotkeys(key) {
                return None;
            }

            // Clear expired yank highlight
            self.text_reader.clear_expired_yank_highlight();

            // Check for pending f/F motion first
            if self.handle_pending_find_motion(&key) {
                return None;
            }

            // Check for pending yank
            if self.text_reader.has_pending_yank() {
                use crate::markdown_text_reader::{PendingCharMotion, PendingYank};
                let pending = self.text_reader.get_pending_yank();

                match pending {
                    PendingYank::WaitingForMotion => {
                        if let KeyCode::Char(ch) = key.code {
                            // Check for sub-state transitions first (don't consume count)
                            match ch {
                                'g' => {
                                    self.text_reader.set_pending_yank(PendingYank::WaitingForG);
                                    return None;
                                }
                                'i' => {
                                    self.text_reader
                                        .set_pending_yank(PendingYank::WaitingForInnerObject);
                                    return None;
                                }
                                'a' => {
                                    self.text_reader
                                        .set_pending_yank(PendingYank::WaitingForAroundObject);
                                    return None;
                                }
                                'f' => {
                                    self.text_reader.set_pending_yank(
                                        PendingYank::WaitingForFindChar(
                                            PendingCharMotion::FindForward,
                                        ),
                                    );
                                    return None;
                                }
                                'F' => {
                                    self.text_reader.set_pending_yank(
                                        PendingYank::WaitingForFindChar(
                                            PendingCharMotion::FindBackward,
                                        ),
                                    );
                                    return None;
                                }
                                't' => {
                                    self.text_reader.set_pending_yank(
                                        PendingYank::WaitingForFindChar(
                                            PendingCharMotion::TillForward,
                                        ),
                                    );
                                    return None;
                                }
                                'T' => {
                                    self.text_reader.set_pending_yank(
                                        PendingYank::WaitingForFindChar(
                                            PendingCharMotion::TillBackward,
                                        ),
                                    );
                                    return None;
                                }
                                _ => {}
                            }
                            // Now consume count for actual yank operations
                            let count = self.text_reader.take_count();
                            let yanked = match ch {
                                'y' => self.text_reader.yank_line(count),
                                'w' => self.text_reader.yank_word_forward(count),
                                'W' => self.text_reader.yank_big_word_forward(count),
                                'e' => self.text_reader.yank_word_end(count),
                                'b' => self.text_reader.yank_word_backward(count),
                                '$' => self.text_reader.yank_to_line_end(),
                                '0' => self.text_reader.yank_to_line_start(),
                                '^' => self.text_reader.yank_to_first_non_whitespace(),
                                '{' => self.text_reader.yank_paragraph_up(count),
                                '}' => self.text_reader.yank_paragraph_down(count),
                                'G' => self.text_reader.yank_to_document_bottom(),
                                _ => {
                                    self.text_reader.clear_pending_yank();
                                    self.text_reader.clear_count();
                                    None
                                }
                            };
                            if let Some(text) = yanked {
                                let _ = self.text_reader.copy_to_clipboard(text);
                            }
                        } else {
                            self.text_reader.clear_pending_yank();
                            self.text_reader.clear_count();
                        }
                        return None;
                    }
                    PendingYank::WaitingForG => {
                        self.text_reader.clear_count();
                        if let KeyCode::Char('g') = key.code
                            && let Some(text) = self.text_reader.yank_to_document_top()
                        {
                            let _ = self.text_reader.copy_to_clipboard(text);
                        }
                        self.text_reader.clear_pending_yank();
                        return None;
                    }
                    PendingYank::WaitingForInnerObject => {
                        if let KeyCode::Char(ch) = key.code {
                            let count = self.text_reader.take_count();
                            let yanked = match ch {
                                'w' => self.text_reader.yank_inner_word(),
                                'W' => self.text_reader.yank_inner_big_word(),
                                'p' => self.text_reader.yank_inner_paragraph(count),
                                '"' => self.text_reader.yank_inner_quotes('"'),
                                '\'' => self.text_reader.yank_inner_quotes('\''),
                                '`' => self.text_reader.yank_inner_quotes('`'),
                                '(' | ')' => self.text_reader.yank_inner_brackets('(', ')'),
                                '[' | ']' => self.text_reader.yank_inner_brackets('[', ']'),
                                '{' | '}' => self.text_reader.yank_inner_brackets('{', '}'),
                                '<' | '>' => self.text_reader.yank_inner_brackets('<', '>'),
                                _ => None,
                            };
                            if let Some(text) = yanked {
                                let _ = self.text_reader.copy_to_clipboard(text);
                            }
                        }
                        self.text_reader.clear_pending_yank();
                        return None;
                    }
                    PendingYank::WaitingForAroundObject => {
                        if let KeyCode::Char(ch) = key.code {
                            let count = self.text_reader.take_count();
                            let yanked = match ch {
                                'w' => self.text_reader.yank_a_word(),
                                'W' => self.text_reader.yank_a_big_word(),
                                'p' => self.text_reader.yank_a_paragraph(count),
                                '"' => self.text_reader.yank_around_quotes('"'),
                                '\'' => self.text_reader.yank_around_quotes('\''),
                                '`' => self.text_reader.yank_around_quotes('`'),
                                '(' | ')' => self.text_reader.yank_around_brackets('(', ')'),
                                '[' | ']' => self.text_reader.yank_around_brackets('[', ']'),
                                '{' | '}' => self.text_reader.yank_around_brackets('{', '}'),
                                '<' | '>' => self.text_reader.yank_around_brackets('<', '>'),
                                _ => None,
                            };
                            if let Some(text) = yanked {
                                let _ = self.text_reader.copy_to_clipboard(text);
                            }
                        }
                        self.text_reader.clear_pending_yank();
                        return None;
                    }
                    PendingYank::WaitingForFindChar(motion) => {
                        if let KeyCode::Char(ch) = key.code {
                            let count = self.text_reader.take_count();
                            if let Some(text) = self
                                .text_reader
                                .yank_find_char_with_count(motion, ch, count)
                            {
                                let _ = self.text_reader.copy_to_clipboard(text);
                            }
                        } else {
                            self.text_reader.clear_count();
                        }
                        self.text_reader.clear_pending_yank();
                        return None;
                    }
                    PendingYank::None => {}
                }
            }

            // Handle visual mode keys when active
            if self.text_reader.is_visual_mode_active() {
                use crate::markdown_text_reader::VisualMode;
                let visual_mode = self.text_reader.get_visual_mode();

                if self.handle_highlight_palette_key(&key) {
                    return None;
                }

                // Handle text objects: iw, iW (inner word/WORD)
                if self.pending_visual_inner {
                    self.pending_visual_inner = false;
                    match key.code {
                        KeyCode::Char('w') => {
                            self.text_reader.visual_select_inner_word();
                            return None;
                        }
                        KeyCode::Char('W') => {
                            self.text_reader.visual_select_inner_big_word();
                            return None;
                        }
                        _ => {} // not a valid text object, fall through
                    }
                }

                match key.code {
                    KeyCode::Char('i') => {
                        self.pending_visual_inner = true;
                        return None;
                    }
                    KeyCode::Char('y') => {
                        if let Some(text) = self.text_reader.yank_visual_selection() {
                            let _ = self.text_reader.copy_to_clipboard(text);
                        }
                        self.text_reader.clear_count();
                        return None;
                    }
                    KeyCode::Char('a') => {
                        // Add annotation on visual selection
                        if self.text_reader.start_comment_input() {
                            debug!("Started comment input mode from visual selection");
                        }
                        self.text_reader.clear_count();
                        return None;
                    }
                    KeyCode::Esc => {
                        // Clear search first if active (pressing Esc again will exit visual mode)
                        if self.text_reader.is_searching() {
                            self.cancel_current_search();
                            return None;
                        }
                        self.clear_highlight_palette();
                        self.text_reader.exit_visual_mode();
                        self.text_reader.clear_count();
                        return None;
                    }
                    KeyCode::Char('v') if visual_mode == VisualMode::CharacterWise => {
                        self.clear_highlight_palette();
                        self.text_reader.exit_visual_mode();
                        self.text_reader.clear_count();
                        return None;
                    }
                    KeyCode::Char('V') if visual_mode == VisualMode::LineWise => {
                        self.clear_highlight_palette();
                        self.text_reader.exit_visual_mode();
                        self.text_reader.clear_count();
                        return None;
                    }
                    KeyCode::Char('v') if visual_mode == VisualMode::LineWise => {
                        self.text_reader
                            .enter_visual_mode(VisualMode::CharacterWise);
                        self.text_reader.clear_count();
                        return None;
                    }
                    KeyCode::Char('V') if visual_mode == VisualMode::CharacterWise => {
                        self.text_reader.enter_visual_mode(VisualMode::LineWise);
                        self.text_reader.clear_count();
                        return None;
                    }
                    _ => {
                        if self.handle_common_normal_mode_motions(&key) {
                            return None;
                        }
                        if self.handle_normal_mode_count_prefix(&key) {
                            return None;
                        }
                    }
                }
                return None;
            }

            // Highlight palette opened via H while the cursor sits inside an
            // existing highlight (no visual selection). Must intercept before
            // the keymap so color keys aren't consumed as vim motions.
            if self.handle_highlight_palette_key(&key) {
                return None;
            }

            // Handle digit input for count prefix (1-9, or 0 if count already started)
            if self.handle_normal_mode_count_prefix(&key) {
                return None;
            }

            if self.handle_common_normal_mode_motions(&key) {
                return None;
            }

            match key.code {
                KeyCode::Enter => {
                    self.text_reader.clear_count();
                    if let Some(link_info) = self.text_reader.get_link_at_cursor()
                        && let Err(e) = self.handle_link_click(&link_info)
                    {
                        error!("Failed to handle link click: {e}");
                    }
                    return None;
                }
                KeyCode::Char('v') => {
                    use crate::markdown_text_reader::VisualMode;
                    self.text_reader
                        .enter_visual_mode(VisualMode::CharacterWise);
                    self.text_reader.clear_count();
                    return None;
                }
                KeyCode::Char('V') => {
                    use crate::markdown_text_reader::VisualMode;
                    self.text_reader.enter_visual_mode(VisualMode::LineWise);
                    self.text_reader.clear_count();
                    return None;
                }
                KeyCode::Char('y') => {
                    self.text_reader.start_yank();
                    return None;
                }
                KeyCode::Char('n') => {
                    // If in search navigation mode, 'n' goes to next match
                    // Otherwise, toggle normal mode off
                    if self.text_reader.is_searching() {
                        let search_state = self.text_reader.get_search_state();
                        if search_state.mode == SearchMode::NavigationMode {
                            self.text_reader.next_match();
                            return None;
                        }
                    }
                    self.text_reader.clear_count();
                    self.text_reader.toggle_normal_mode();
                    return None;
                }
                KeyCode::Esc => {
                    // Clear search first if active (pressing Esc again will exit normal mode)
                    if self.text_reader.is_searching() {
                        self.cancel_current_search();
                        return None;
                    }
                    self.text_reader.clear_count();
                    self.text_reader.toggle_normal_mode();
                    return None;
                }
                _ => {}
            }
        }

        if self.handle_global_hotkeys(key) {
            return None;
        }

        // Search input interception: n/N during active search input are typed chars
        if self.is_in_search_mode() {
            use crossterm::event::KeyCode;
            match key.code {
                KeyCode::Char('n') => {
                    if self.navigation_panel.is_searching() {
                        let search_state = self.navigation_panel.get_search_state();
                        if search_state.mode == SearchMode::InputMode {
                            self.handle_search_input('n');
                            return None;
                        }
                    }
                    if self.text_reader.is_searching() {
                        let search_state = self.text_reader.get_search_state();
                        if search_state.mode == SearchMode::NavigationMode {
                            self.text_reader.next_match();
                        } else {
                            self.handle_search_input('n');
                        }
                        return None;
                    }
                }
                KeyCode::Char('N') => {
                    if self.navigation_panel.is_searching() {
                        let search_state = self.navigation_panel.get_search_state();
                        if search_state.mode == SearchMode::InputMode {
                            self.handle_search_input('N');
                            return None;
                        }
                    }
                    if self.text_reader.is_searching() {
                        let search_state = self.text_reader.get_search_state();
                        if search_state.mode == SearchMode::NavigationMode {
                            self.text_reader.previous_match();
                        } else {
                            self.handle_search_input('N');
                        }
                        return None;
                    }
                }
                _ => {}
            }
        }

        if self.handle_highlight_palette_key(&key) {
            return None;
        }

        // Keymap-based dispatch for EpubContent context
        {
            use crate::keybindings::context::KeyContext;
            use crate::keybindings::keymap::LookupResult;
            use crate::keybindings::notation::key_event_to_input;

            let input = key_event_to_input(&key);
            let km = crate::keybindings::keymap();

            let mut prospective: Vec<_> = self
                .key_sequence
                .keys()
                .iter()
                .map(key_event_to_input)
                .collect();
            prospective.push(input);

            match km.lookup(KeyContext::EpubContent, &prospective) {
                LookupResult::Found(action) => {
                    self.key_sequence.clear();
                    return self.dispatch_epub_content_action(action);
                }
                LookupResult::Prefix => {
                    self.key_sequence.push(key);
                    return None;
                }
                LookupResult::NoMatch => {
                    if !self.key_sequence.is_empty() {
                        self.key_sequence.clear();
                        match km.lookup(KeyContext::EpubContent, &[key_event_to_input(&key)]) {
                            LookupResult::Found(action) => {
                                return self.dispatch_epub_content_action(action);
                            }
                            LookupResult::Prefix => {
                                self.key_sequence.push(key);
                                return None;
                            }
                            LookupResult::NoMatch => {}
                        }
                    }
                }
            }
        }
        None
    }

    pub fn handle_resize(&mut self) {
        // Cell pixel size can change on font-size changes; keep pixel-mouse
        // conversion accurate using the renderer's authoritative cell size
        // (window_size() can round/include padding). No-op when disabled.
        #[cfg(feature = "pdf")]
        if crate::inputs::pixel_mouse::is_enabled() {
            crate::inputs::pixel_mouse::set_cell_size(
                self.pdf_font_size.width,
                self.pdf_font_size.height,
            );
        }
        // text reader needs to update image picker and line wraps
        self.text_reader.handle_terminal_resize();
    }

    /// Initialize search engine for PDF/DJVU documents
    /// This extracts text from all pages and indexes them for search
    #[cfg(feature = "pdf")]
    fn initialize_pdf_search_engine(&mut self) {
        let Some(ref doc_path) = self.pdf_document_path else {
            error!("Cannot initialize PDF search - no document path");
            return;
        };

        info!("Initializing PDF search engine for {doc_path:?}");

        let pages = if crate::pdf::is_djvu_path(doc_path) {
            self.extract_djvu_search_pages(doc_path)
        } else {
            self.extract_pdf_search_pages(doc_path)
        };

        info!("PDF search indexed {} pages", pages.len());

        let mut search_engine = SearchEngine::new();
        search_engine.process_pdf_pages(pages);

        self.book_search = Some(BookSearch::new(search_engine));
    }

    #[cfg(feature = "pdf")]
    fn extract_pdf_search_pages(
        &self,
        doc_path: &std::path::Path,
    ) -> Vec<(usize, Vec<SearchLine>)> {
        use mupdf::TextPageFlags;
        use mupdf::text_page::TextBlockType;

        let doc = match crate::pdf::open_document(doc_path) {
            Ok(d) => d,
            Err(e) => {
                error!("Failed to open PDF document for search: {e}");
                return Vec::new();
            }
        };

        let page_count = doc.page_count().unwrap_or(0) as usize;
        let mut pages = Vec::with_capacity(page_count);

        for page_num in 0..page_count {
            let Ok(page) = doc.load_page(page_num as i32) else {
                continue;
            };

            let Ok(text_page) = page.to_text_page(TextPageFlags::empty()) else {
                continue;
            };

            let mut lines = Vec::new();
            let mut line_idx = 0;

            for block in text_page.blocks() {
                if block.r#type() != TextBlockType::Text {
                    continue;
                }

                for line in block.lines() {
                    let bbox = line.bounds();
                    let text: String = line.chars().filter_map(|ch| ch.char()).collect();

                    if !text.trim().is_empty() {
                        lines.push(SearchLine {
                            text,
                            node_index: line_idx,
                            y_bounds: Some((bbox.y0, bbox.y1)),
                        });
                    }
                    line_idx += 1;
                }
            }

            pages.push((page_num, lines));
        }

        pages
    }

    #[cfg(feature = "pdf")]
    fn extract_djvu_search_pages(
        &self,
        doc_path: &std::path::Path,
    ) -> Vec<(usize, Vec<SearchLine>)> {
        let doc = match rdjvu::Document::open(doc_path) {
            Ok(d) => d,
            Err(e) => {
                error!("Failed to open DJVU document for search: {e}");
                return Vec::new();
            }
        };

        let page_count = doc.page_count();
        let mut pages = Vec::with_capacity(page_count);

        for page_num in 0..page_count {
            let Ok(page) = doc.page(page_num) else {
                continue;
            };

            let mut lines: Vec<SearchLine> =
                crate::pdf::extract_djvu_line_bounds(&page, page.display_height() as f32, 1.0)
                    .into_iter()
                    .enumerate()
                    .filter_map(|(line_idx, line)| {
                        let text: String = line.chars.iter().map(|ch| ch.c).collect();
                        if text.trim().is_empty() {
                            return None;
                        }
                        Some(SearchLine {
                            text,
                            node_index: line_idx,
                            y_bounds: Some((line.y0, line.y1)),
                        })
                    })
                    .collect();

            if lines.is_empty() {
                match page.text_layer() {
                    Ok(Some(text_layer)) => {
                        lines = text_layer
                            .text
                            .lines()
                            .enumerate()
                            .filter_map(|(line_idx, line)| {
                                if line.trim().is_empty() {
                                    return None;
                                }
                                Some(SearchLine {
                                    text: line.trim_end().to_string(),
                                    node_index: line_idx,
                                    y_bounds: None,
                                })
                            })
                            .collect();
                    }
                    Ok(None) => {}
                    Err(e) => {
                        warn!("Failed to extract text layer for DJVU page {page_num}: {e}");
                    }
                }
            }

            pages.push((page_num, lines));
        }

        pages
    }

    fn open_book_search(&mut self, clear_input: bool) {
        // For PDF, lazily initialize the search engine when first requested
        #[cfg(feature = "pdf")]
        if self.pdf_reader.is_some() && self.book_search.is_none() {
            self.initialize_pdf_search_engine();
        }

        if let Some(ref mut book_search) = self.book_search {
            book_search.open(clear_input);
            self.focused_panel = FocusedPanel::Popup(PopupWindow::BookSearch);
        } else {
            error!(
                "Cannot open book search - search engine not initialized. This should never happen"
            );
        }
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_current_chapter_file(&self) -> Option<String> {
        self.text_reader.get_current_chapter_file().clone()
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_rendered_lines(&self) -> &[crate::markdown_text_reader::RenderedLine] {
        self.text_reader.testing_rendered_lines()
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_comment_target_for_selection(
        &self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) -> Option<crate::comments::CommentTarget> {
        self.text_reader
            .testing_comment_target_for_selection(start_line, start_col, end_line, end_col)
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_add_comment(&mut self, comment: crate::comments::Comment) {
        let comments_arc = self.text_reader.get_comments();
        if let Ok(mut guard) = comments_arc.lock() {
            let _ = guard.add_comment(comment.clone());
        }
        self.text_reader.rebuild_chapter_comments();
        self.text_reader.invalidate_render_cache();
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_set_all_comment_timestamps(
        &mut self,
        updated_at: chrono::DateTime<chrono::Utc>,
    ) {
        let comments_arc = self.text_reader.get_comments();
        if let Ok(mut guard) = comments_arc.lock() {
            guard.testing_set_all_updated_at(updated_at);
        }
        self.text_reader.rebuild_chapter_comments();
        self.text_reader.invalidate_render_cache();
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_last_copied_text(&self) -> Option<String> {
        self.text_reader.get_last_copied_text()
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_terminal_size(&self) -> Rect {
        self.terminal_size
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn testing_expire_highlights(&mut self) {
        self.text_reader.update_highlight();
    }

    #[cfg(any(test, feature = "test-utils"))]
    fn sync_terminal_size_from_test_context(&mut self) {
        if let Some((width, height)) = crate::test_utils::current_test_terminal_size() {
            self.terminal_size = Rect::new(0, 0, width, height);
        }
    }

    /// Poll PDF render service for completed renders and update state
    /// Returns true if any renders were processed
    #[cfg(feature = "pdf")]
    pub fn poll_pdf_renders(&mut self) -> bool {
        let Some(service) = self.pdf_service.as_mut() else {
            return false;
        };

        let responses = service.poll_responses();
        let render_gen = service.render_generation();
        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            return false;
        };

        let result = crate::widget::pdf_reader::apply_render_responses(
            pdf_reader,
            responses,
            self.pdf_conversion_tx.as_ref(),
            self.pdf_conversion_rx.as_ref(),
            self.pdf_picker.as_ref(),
            &mut self.notifications,
            render_gen,
        );

        // Clear waiting flags when a frame for a page on screen arrives. Only the last such
        // frame of the poll is reported; in dual layout both pages' frames usually land in the
        // same poll, so it can be the pair partner rather than the awaited left page, and an
        // exact match would leave redraws suppressed forever.
        if let Some(frame_page) = result.converted_frame_page {
            if let Some(waiting) = self.pdf_waiting_for_page.take() {
                log::trace!(
                    "Clearing pdf_waiting_for_page {waiting}: page {frame_page} frame arrived"
                );
            }
            // Clear viewport waiting - any frame arrival means converter is responding
            if self.pdf_waiting_for_viewport {
                log::trace!("Clearing pdf_waiting_for_viewport: frame arrived");
                self.pdf_waiting_for_viewport = false;
            }
        }

        if result.reloaded {
            self.handle_pdf_reload();
        }

        let synctex_applied = self.apply_pending_synctex_forward();

        result.updated || synctex_applied
    }

    #[cfg(feature = "pdf")]
    fn clear_synctex_state(&mut self) {
        self.synctex_scanner = None;
        self.synctex_listener = None;
        self.synctex_rx = None;
        self.pending_synctex_forward = None;
        if let Some(reader) = self.pdf_reader.as_mut() {
            reader.synctex_scanner = None;
        }
    }

    #[cfg(feature = "pdf")]
    fn refresh_synctex_state(&mut self, doc_path: &Path, announce: bool) {
        self.clear_synctex_state();

        let Some(synctex_path) = crate::pdf::synctex::SyncTexScanner::find_synctex_file(doc_path)
        else {
            log::info!("No SyncTeX sidecar found for {}", doc_path.display());
            return;
        };

        match crate::pdf::synctex::SyncTexScanner::open(&synctex_path) {
            Ok(scanner) => {
                log::info!("Loaded SyncTeX data from {}", synctex_path.display());
                let scanner = std::sync::Arc::new(scanner);
                let socket_path = crate::pdf::synctex::synctex_socket_path(doc_path);
                let (tx, rx) = flume::unbounded();

                match crate::pdf::synctex::SyncTexListener::start(socket_path.clone(), tx) {
                    Ok(listener) => {
                        log::info!("SyncTeX socket: {}", socket_path.display());
                        self.synctex_listener = Some(listener);
                        self.synctex_rx = Some(rx);
                        if announce {
                            self.show_info(
                                "SyncTeX enabled (Ctrl+click, right-click, or gd to jump to source, \\lv from editor)",
                            );
                        }
                    }
                    Err(e) => {
                        log::warn!("Failed to start SyncTeX listener: {e}");
                        if announce {
                            self.show_info("SyncTeX loaded but socket listener failed");
                        }
                    }
                }

                self.synctex_scanner = Some(scanner.clone());
                if let Some(reader) = self.pdf_reader.as_mut() {
                    reader.synctex_scanner = Some(scanner);
                }
            }
            Err(e) => {
                log::warn!("Failed to load SyncTeX data: {e}");
            }
        }
    }

    #[cfg(feature = "pdf")]
    fn apply_pending_synctex_forward(&mut self) -> bool {
        let Some(target) = self.pending_synctex_forward.clone() else {
            return false;
        };
        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            self.pending_synctex_forward = None;
            return false;
        };

        if !pdf_reader.apply_synctex_forward_target(target.page, target.pdf_x_pts, target.pdf_y_pts)
        {
            return false;
        }

        if !pdf_reader.is_kitty
            && let Some(viewport) = pdf_reader.current_viewport_update()
            && let Some(cmd) = pdf_reader.viewport_command(viewport)
            && let Some(tx) = self.pdf_conversion_tx.as_ref()
        {
            let _ = tx.send(cmd);
            self.pdf_waiting_for_viewport = true;
        }

        self.pending_synctex_forward = None;
        true
    }

    #[cfg(feature = "pdf")]
    fn toggle_pdf_watching(&mut self) {
        if let Some(service) = self.pdf_service.as_ref() {
            self.set_pdf_watching(!service.is_watching());
        }
    }

    #[cfg(feature = "pdf")]
    pub fn set_pdf_watching(&mut self, watching: bool) {
        if let Some(prompt) = self.pdf_password_prompt.as_mut() {
            prompt.watch = watching;
            return;
        }
        let Some(service) = self.pdf_service.as_mut() else {
            return;
        };
        let Some(pdf_reader) = self.pdf_reader.as_mut() else {
            return;
        };

        if crate::pdf::is_djvu_path(&service.state().doc_path) {
            pdf_reader.set_error_hud("Watching is not supported for DjVu files".to_string());
            return;
        }

        if !watching {
            service.disable_watching();
            pdf_reader.watching = false;
            pdf_reader.set_hud_message(
                "Watching disabled".to_string(),
                crate::widget::hud_message::HudMode::Normal,
                std::time::Duration::from_secs(2),
            );
        } else {
            service.enable_watching();
            pdf_reader.watching = service.is_watching();
            let msg = if pdf_reader.watching {
                "Watching enabled"
            } else {
                "Failed to enable watching"
            };
            pdf_reader.set_hud_message(
                msg.to_string(),
                crate::widget::hud_message::HudMode::Normal,
                std::time::Duration::from_secs(2),
            );
        }
    }

    #[cfg(feature = "pdf")]
    fn handle_pdf_reload(&mut self) {
        let Some(service) = self.pdf_service.as_ref() else {
            return;
        };
        if self.pdf_reader.is_none() {
            return;
        }

        let doc_info = service.document_info().cloned();
        let doc_path = service.state().doc_path.clone();
        let page_count = doc_info.as_ref().map_or(0, |info| info.page_count);

        // Skip reload if the PDF appears truncated/corrupt (e.g., caught mid-write
        // during LaTeX compilation). The watcher will fire again once the write
        // completes.
        if page_count == 0 {
            log::info!("Skipping reload: PDF has 0 pages (likely mid-write)");
            return;
        }

        let doc_title = doc_info.as_ref().and_then(|info| info.title.clone());
        let doc_author = doc_info.as_ref().and_then(|info| info.author.clone());

        // Update bookmark metadata (before borrowing pdf_reader mutably)
        let path_str = doc_path.to_string_lossy();
        let abs_path = std::fs::canonicalize(&doc_path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        self.current_book_context_mut()
            .bookmarks_mut()
            .set_metadata(&path_str, doc_title.clone(), doc_author, abs_path);

        {
            let pdf_reader = self.pdf_reader.as_mut().unwrap();

            // Update title and TOC
            pdf_reader.set_doc_title(doc_title);
            if let Some(ref info) = doc_info {
                pdf_reader.toc_entries = info.toc.clone();
            }

            // Adjust rendered vec to new page count, keeping geometry metadata
            // for existing pages so scroll offset is preserved across reload
            pdf_reader.rendered.truncate(page_count);
            pdf_reader
                .rendered
                .resize_with(page_count, crate::widget::pdf_reader::RenderedInfo::default);

            // Clamp page to new page count but preserve scroll position.
            // Do NOT call set_page — it resets the vertical scroll offset,
            // which is exactly what we want to keep.
            if page_count > 0 {
                pdf_reader.page = pdf_reader.page.min(page_count - 1);
            }
            pdf_reader.last_render.rect = Rect::default();

            // Invalidate Kitty images
            pdf_reader.invalidate_kitty_images();
            pdf_reader.last_sent_viewport = None;

            // Clear text selection, search state, and cached search matches
            pdf_reader.selection.clear();
            pdf_reader.clear_pending_highlight();
            pdf_reader.page_search.matches.clear();
            pdf_reader.page_search.matches_page = usize::MAX;

            // Notify converter
            let comment_rects = pdf_reader.initial_comment_rects();
            let highlight_overlays = pdf_reader.initial_highlight_overlays();
            if let Some(tx) = self.pdf_conversion_tx.as_ref() {
                let _ = tx.send(crate::pdf::ConversionCommand::InvalidatePageCache);
                let _ = tx.send(crate::pdf::ConversionCommand::UpdateSelection(vec![]));
                let _ = tx.send(crate::pdf::ConversionCommand::SetPageCount(page_count));
                let _ = tx.send(crate::pdf::ConversionCommand::NavigateTo(pdf_reader.page));
                let _ = tx.send(crate::pdf::ConversionCommand::UpdateComments(comment_rects));
                let _ = tx.send(crate::pdf::ConversionCommand::UpdateHighlights(
                    highlight_overlays,
                ));
            }

            // Update page number tracker
            if let Some(ref info) = doc_info {
                pdf_reader.page_numbers.set_targets(page_count);
                for &(page, number) in &info.page_number_samples {
                    pdf_reader.page_numbers.observe_sample(page, number);
                }
            }

            // HUD message
            pdf_reader.set_hud_message(
                "Document reloaded".to_string(),
                crate::widget::hud_message::HudMode::Normal,
                std::time::Duration::from_secs(2),
            );
        }

        self.refresh_synctex_state(&doc_path, false);
    }

    #[cfg(not(feature = "pdf"))]
    pub fn poll_pdf_renders(&mut self) -> bool {
        false
    }

    /// Reloads the book list from the book manager, keeping the open book selected.
    fn reload_book_list(&mut self) {
        self.navigation_panel
            .book_list
            .set_books(self.book_manager.get_books());
        if let Some(ref path) = self.navigation_panel.current_book_path
            && let Some(idx) = self
                .navigation_panel
                .book_list
                .find_book_index_by_path(path)
        {
            self.navigation_panel.book_list.set_selection_to_index(idx);
        }
    }

    fn poll_library_scan(&mut self) -> bool {
        let Some(result) = self.book_manager.poll_scan() else {
            return false;
        };
        match result {
            Ok(()) => self.reload_book_list(),
            Err(e) => {
                error!("Library scan failed: {e}");
                self.show_error(format!("Failed to scan library: {e}"));
            }
        }
        true
    }

    /// Poll the synctex channel for commands from editors. Returns true if a command was processed.
    #[cfg(feature = "pdf")]
    fn poll_synctex_commands(&mut self) -> bool {
        let Some(ref rx) = self.synctex_rx else {
            return false;
        };
        // Drain all pending commands into a vec to avoid borrow conflict
        let cmds: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        if cmds.is_empty() {
            return false;
        }
        for cmd in cmds {
            self.handle_synctex_command(cmd);
        }
        true
    }

    #[cfg(feature = "pdf")]
    fn handle_synctex_command(&mut self, cmd: crate::pdf::synctex::SyncTexCommand) {
        match cmd {
            crate::pdf::synctex::SyncTexCommand::Forward { file, line, column } => {
                let Some(ref scanner) = self.synctex_scanner else {
                    self.pending_synctex_forward = None;
                    log::warn!("SyncTeX forward search but no scanner loaded");
                    self.show_info("SyncTeX: no synctex data loaded for this PDF");
                    return;
                };
                let basename = std::path::Path::new(&file)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| file.clone());
                match scanner.forward_search(&file, line, column) {
                    Some(result) => {
                        // SyncTeX pages are 1-indexed, internal pages are 0-indexed
                        let page_0 = result.page.saturating_sub(1);
                        let pdf_x_pts = result.h + (result.width * 0.5);
                        let pdf_y_pts = (result.v - (result.height * 0.5)).max(0.0);
                        log::info!(
                            "SyncTeX forward: {file}:{line} -> page {} (v={:.1})",
                            result.page,
                            result.v
                        );
                        self.pending_synctex_forward = Some(PendingSyncTexForward {
                            page: page_0,
                            pdf_x_pts,
                            pdf_y_pts,
                        });
                        self.navigate_pdf_to_page(page_0);
                        let _ = self.apply_pending_synctex_forward();
                        self.show_info(format!(
                            "SyncTeX: {basename}:{line} -> page {}",
                            result.page
                        ));
                    }
                    None => {
                        self.pending_synctex_forward = None;
                        log::warn!("SyncTeX forward search found no result for {file}:{line}");
                        self.show_info(format!("SyncTeX: no match for {basename}:{line}"));
                    }
                }
            }
        }
    }

    /// Handle SyncTeX inverse search result: launch editor at the source location.
    #[cfg(feature = "pdf")]
    fn handle_synctex_inverse(&mut self, file: &str, line: u32) {
        let editor_file = self.resolve_synctex_editor_file(file);
        let basename = std::path::Path::new(&editor_file)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| editor_file.clone());

        if let Some(editor_cmd) = self.settings.load().synctex_editor.clone() {
            let cmd = editor_cmd
                .replace("{file}", &editor_file)
                .replace("{line}", &line.to_string())
                .replace("{column}", "0");
            log::info!("SyncTeX inverse: launching editor: {cmd}");
            match std::process::Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(_) => {
                    self.show_info(format!("SyncTeX: {basename}:{line}"));
                }
                Err(e) => {
                    log::error!("Failed to launch synctex editor: {e}");
                    self.show_info(format!("SyncTeX: failed to launch editor: {e}"));
                }
            }
        } else {
            self.show_info(format!(
                "SyncTeX: {basename}:{line} (set synctex_editor in config to open editor)"
            ));
        }
    }

    #[cfg(feature = "pdf")]
    fn resolve_synctex_editor_file(&self, file: &str) -> String {
        let original = Path::new(file);
        if let Some(existing) = Self::existing_synctex_source_path(original.to_path_buf()) {
            return existing.to_string_lossy().into_owned();
        }

        let Some(pdf_dir) = self.pdf_document_path.as_ref().and_then(|p| p.parent()) else {
            return file.to_string();
        };

        if let Some(existing) = Self::resolve_synctex_source_next_to_pdf(original, pdf_dir) {
            log::info!(
                "SyncTeX inverse: rebased missing source path '{}' to '{}'",
                file,
                existing.display()
            );
            return existing.to_string_lossy().into_owned();
        }

        if let Some(existing) = self.resolve_generated_synctex_file_to_tex(original, pdf_dir) {
            log::info!(
                "SyncTeX inverse: mapped generated source path '{}' to '{}'",
                file,
                existing.display()
            );
            return existing.to_string_lossy().into_owned();
        }

        file.to_string()
    }

    #[cfg(feature = "pdf")]
    fn resolve_synctex_source_next_to_pdf(file: &Path, pdf_dir: &Path) -> Option<PathBuf> {
        let parts: Vec<_> = file
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(part) => Some(part.to_os_string()),
                _ => None,
            })
            .collect();

        for start in 0..parts.len() {
            let mut candidate = pdf_dir.to_path_buf();
            for part in &parts[start..] {
                candidate.push(part);
            }
            if let Some(existing) = Self::existing_synctex_source_path(candidate) {
                return Some(existing);
            }
        }

        None
    }

    #[cfg(feature = "pdf")]
    fn resolve_generated_synctex_file_to_tex(
        &self,
        file: &Path,
        pdf_dir: &Path,
    ) -> Option<PathBuf> {
        let extension = file.extension()?.to_string_lossy().to_ascii_lowercase();
        if !matches!(
            extension.as_str(),
            "aux" | "toc" | "out" | "lof" | "lot" | "nav" | "snm"
        ) {
            return None;
        }

        let pdf_stem = self.pdf_document_path.as_ref()?.file_stem()?;
        let candidate = pdf_dir.join(pdf_stem).with_extension("tex");
        Self::existing_synctex_source_path(candidate)
    }

    #[cfg(feature = "pdf")]
    fn existing_synctex_source_path(path: PathBuf) -> Option<PathBuf> {
        if !path.is_file() {
            return None;
        }
        Some(std::fs::canonicalize(&path).unwrap_or(path))
    }

    fn test_synctex_editor(&mut self) {
        let test_file = "/tmp/synctex_test.txt";
        if std::fs::write(test_file, "SyncTeX editor test from Bookokrat\n").is_err() {
            self.show_error("Failed to create test file");
            return;
        }

        if let Some(editor_cmd) = self.settings.load().synctex_editor.clone() {
            let cmd = editor_cmd
                .replace("{file}", test_file)
                .replace("{line}", "1")
                .replace("{column}", "0");
            log::info!("SyncTeX test: launching editor: {cmd}");
            match std::process::Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .output()
            {
                Ok(output) if output.status.success() => {
                    self.show_info("SyncTeX test: OK");
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let msg = if stderr.trim().is_empty() {
                        format!("exit code {}", output.status.code().unwrap_or(-1))
                    } else {
                        stderr.trim().to_string()
                    };
                    log::error!("SyncTeX test failed: {msg}");
                    self.show_error(format!("SyncTeX test: {msg}"));
                }
                Err(e) => {
                    log::error!("SyncTeX test failed: {e}");
                    self.show_error(format!("SyncTeX test: {e}"));
                }
            }
        } else {
            self.show_info("No synctex_editor configured");
        }
    }

    /// Navigate PDF to a specific page (from TOC navigation)
    #[cfg(feature = "pdf")]
    fn navigate_pdf_to_page(&mut self, page: usize) {
        let toc_height = self.get_navigation_panel_area().height as usize;
        let Some(mut pdf_reader) = self.pdf_reader.take() else {
            return;
        };
        let page_before = pdf_reader.page;
        crate::widget::pdf_reader::navigate_pdf_to_page(
            &mut pdf_reader,
            page,
            self.pdf_service.as_mut(),
            self.pdf_conversion_tx.as_ref(),
            &mut self.navigation_panel.table_of_contents,
            toc_height,
            self.current_context_override
                .as_mut()
                .map(LibraryContext::bookmarks_mut)
                .unwrap_or_else(|| self.home_context.bookmarks_mut()),
            &mut self.last_bookmark_save,
        );
        // For non-Kitty protocols: wait for the page to be converted before redrawing
        if !pdf_reader.is_kitty && pdf_reader.page != page_before {
            self.pdf_waiting_for_page = Some(pdf_reader.page);
            log::trace!(
                "Set pdf_waiting_for_page to {} for TOC navigation",
                pdf_reader.page
            );
        }
        self.pdf_reader = Some(pdf_reader);
    }

    /// Jump to a PDF search result, navigating to the page and selecting the matched text
    #[cfg(feature = "pdf")]
    fn jump_to_pdf_search_result(
        &mut self,
        page_index: usize,
        line_index: usize,
        line_y_bounds: (f32, f32),
        query: &str,
    ) {
        let toc_height = self.get_navigation_panel_area().height as usize;
        let Some(mut pdf_reader) = self.pdf_reader.take() else {
            return;
        };

        // Use the jump_to_search_result method which handles navigation + selection
        let action = pdf_reader.jump_to_search_result(
            page_index,
            query,
            Some(line_index),
            Some(line_y_bounds),
        );

        // Process the resulting action using apply_input_action
        let _outcome = pdf_reader.apply_input_action(
            action,
            self.pdf_service.as_mut(),
            self.pdf_conversion_tx.as_ref(),
            &mut self.notifications,
            self.current_context_override
                .as_mut()
                .map(LibraryContext::bookmarks_mut)
                .unwrap_or_else(|| self.home_context.bookmarks_mut()),
            &mut self.last_bookmark_save,
            &mut self.navigation_panel.table_of_contents,
            toc_height,
            &self.profiler,
        );

        // For non-Kitty protocols: wait for the page to be converted before redrawing
        if !pdf_reader.is_kitty {
            self.pdf_waiting_for_page = Some(page_index);
            log::trace!("Set pdf_waiting_for_page to {page_index} for search result");
        }
        self.pdf_reader = Some(pdf_reader);
    }

    /// Handle input event in PDF mode
    /// Returns Some(AppAction::Quit) if the app should quit
    #[cfg(feature = "pdf")]
    fn handle_pdf_event(&mut self, event: &crossterm::event::Event) -> PdfEventResult {
        // Pending mark state (set after `m`/`` ` ``/`'`) consumes the next
        // key as the mark name — must run before the key reaches the PDF
        // reader, otherwise the PDF keymap eats the letter (e.g. `a` →
        // AddComment). Skip when a PDF text input is active so search /
        // comment editors keep their typing.
        if let crossterm::event::Event::Key(key) = event
            && self.pending_mark_op.is_some()
            && !self.pdf_text_input_active()
            && self.handle_pending_mark_input(key)
        {
            return PdfEventResult {
                handled: true,
                action: None,
            };
        }

        let toc_height = self.get_navigation_panel_area().height as usize;
        let Some(mut pdf_reader) = self.pdf_reader.take() else {
            return PdfEventResult {
                handled: false,
                action: None,
            };
        };
        pdf_reader.zen_mode = self.zen_mode;
        let response = pdf_reader.handle_event(event);
        if !response.handled {
            self.pdf_reader = Some(pdf_reader);
            return PdfEventResult {
                handled: false,
                action: None,
            };
        }

        // Track current page before action to detect navigation
        let page_before = pdf_reader.page;
        let is_kitty = pdf_reader.is_kitty;

        // For non-Kitty protocols: set viewport waiting flag before applying action
        // Don't redraw until the converter responds
        let is_viewport_change = matches!(response.action, Some(InputAction::ViewportChanged(_)));
        if !is_kitty && is_viewport_change {
            self.pdf_waiting_for_viewport = true;
            log::trace!("Set pdf_waiting_for_viewport=true for scroll event");
        }

        let outcome = if let Some(action) = response.action {
            // Intercept SyncTeX inverse search before apply_input_action
            if let InputAction::SyncTexInverse { ref file, line } = action {
                self.handle_synctex_inverse(file, line);
                InputOutcome::None
            } else if matches!(
                action,
                InputAction::SetMarkPending | InputAction::GotoMarkPending
            ) {
                let op = match action {
                    InputAction::SetMarkPending => PendingMarkOp::Set,
                    InputAction::GotoMarkPending => PendingMarkOp::Goto,
                    _ => unreachable!(),
                };
                self.pending_mark_op = Some(op);
                InputOutcome::None
            } else {
                pdf_reader.apply_input_action(
                    action,
                    self.pdf_service.as_mut(),
                    self.pdf_conversion_tx.as_ref(),
                    &mut self.notifications,
                    self.current_context_override
                        .as_mut()
                        .map(LibraryContext::bookmarks_mut)
                        .unwrap_or_else(|| self.home_context.bookmarks_mut()),
                    &mut self.last_bookmark_save,
                    &mut self.navigation_panel.table_of_contents,
                    toc_height,
                    &self.profiler,
                )
            }
        } else {
            InputOutcome::None
        };

        // For non-Kitty protocols: if page changed, wait for the new page to be ready
        let page_after = pdf_reader.page;
        if !is_kitty && page_after != page_before {
            self.pdf_waiting_for_page = Some(page_after);
            log::trace!("Set pdf_waiting_for_page to {page_after} (was {page_before})");
        }

        self.pdf_reader = Some(pdf_reader);

        let action = match outcome {
            InputOutcome::Quit => Some(AppAction::Quit),
            InputOutcome::None => None,
        };

        PdfEventResult {
            handled: true,
            action,
        }
    }

    /// Copy pages for the selected TOC item in PDF
    #[cfg(feature = "pdf")]
    fn copy_pdf_toc_selection(&mut self) {
        use crate::navigation_panel::SelectedTocItem;

        let Some(pdf_reader) = self.pdf_reader.as_ref() else {
            return;
        };
        let Some(service) = self.pdf_service.as_mut() else {
            return;
        };

        let page_count = pdf_reader.rendered.len();
        let toc_entries = &pdf_reader.toc_entries;
        let page_numbers = &pdf_reader.page_numbers;

        // Get the selected TOC item
        let selected = self.navigation_panel.table_of_contents.get_selected_item();
        let Some(SelectedTocItem::TocItem(toc_item)) = selected else {
            self.notifications.warn("No TOC item selected");
            return;
        };

        // Extract all pages covered by this TOC item (including children for sections)
        let pages = Self::collect_toc_item_pages(toc_item, toc_entries, page_count, page_numbers);

        if pages.is_empty() {
            self.notifications.warn("No pages found for this TOC item");
            return;
        }

        // Create bounds for all pages
        let bounds: Vec<PageSelectionBounds> = pages
            .iter()
            .map(|&page| PageSelectionBounds {
                page,
                start_x: 0.0,
                end_x: f32::MAX,
                min_y: 0.0,
                max_y: f32::MAX,
            })
            .collect();

        let title = toc_item.title();
        let page_info = if pages.len() == 1 {
            format!("page {}", pages[0] + 1)
        } else {
            format!("{} pages", pages.len())
        };

        service.extract_text(bounds);
        self.notifications
            .info(format!("Extracting \"{title}\" ({page_info})..."));
    }

    /// Collect all pages covered by a TOC item (including children for sections)
    #[cfg(feature = "pdf")]
    fn collect_toc_item_pages(
        toc_item: &crate::navigation_panel::TocItem,
        toc_entries: &[crate::pdf::TocEntry],
        page_count: usize,
        page_numbers: &crate::pdf::PageNumberTracker,
    ) -> Vec<usize> {
        use crate::navigation_panel::TocItem;

        let map_toc_target_to_page = |target: &TocTarget| -> Option<usize> {
            match target {
                TocTarget::InternalPage(page) => Some(*page),
                TocTarget::PrintedPage(printed) => page_numbers
                    .map_printed_to_pdf(*printed, page_count)
                    .or_else(|| printed.checked_sub(1).filter(|&p| p < page_count)),
                TocTarget::External(_) => None,
            }
        };

        // Parse page number from href format "pdf:page:N" or "pdf:printed:N"
        // For printed pages, convert to actual PDF page index
        let parse_page_from_href = |href: Option<&str>| -> Option<usize> {
            let h = href?;
            if let Some(page_str) = h.strip_prefix("pdf:page:") {
                page_str.parse().ok()
            } else if let Some(printed_str) = h.strip_prefix("pdf:printed:") {
                let printed: usize = printed_str.parse().ok()?;
                // Try to map via page_numbers, fallback to printed-1 if not available
                page_numbers
                    .map_printed_to_pdf(printed, page_count)
                    .or_else(|| printed.checked_sub(1).filter(|&p| p < page_count))
            } else {
                None
            }
        };

        // Get the start page for this item
        let start_page = parse_page_from_href(toc_item.href());
        let entry_index = start_page.and_then(|start| {
            let title = toc_item.title().trim();
            toc_entries
                .iter()
                .position(|entry| {
                    map_toc_target_to_page(&entry.target) == Some(start)
                        && entry.title.trim() == title
                })
                .or_else(|| {
                    toc_entries
                        .iter()
                        .position(|entry| map_toc_target_to_page(&entry.target) == Some(start))
                })
        });

        let next_page_after_entry = |idx: usize, start: usize| -> Option<usize> {
            toc_entries
                .iter()
                .skip(idx + 1)
                .filter_map(|entry| map_toc_target_to_page(&entry.target))
                .find(|&page| page > start)
        };

        match toc_item {
            TocItem::Chapter { .. } => {
                // For a chapter (leaf), return just the pages from this chapter to the next
                if let Some(start) = start_page {
                    let end = entry_index
                        .and_then(|idx| next_page_after_entry(idx, start))
                        .unwrap_or(page_count);
                    (start..end).collect()
                } else {
                    vec![]
                }
            }
            TocItem::Section { children, .. } => {
                // For a section, collect pages from this section and all children
                let mut pages = Vec::new();

                // Add pages from the section itself (if it has content)
                if let Some(start) = start_page {
                    // Find the first child's page to determine this section's own content range
                    let first_child_page = children
                        .iter()
                        .find_map(|child| parse_page_from_href(child.href()));

                    let section_end = first_child_page
                        .or_else(|| entry_index.and_then(|idx| next_page_after_entry(idx, start)))
                        .unwrap_or(page_count);

                    pages.extend(start..section_end);
                }

                // Recursively collect pages from children
                for child in children {
                    pages.extend(Self::collect_toc_item_pages(
                        child,
                        toc_entries,
                        page_count,
                        page_numbers,
                    ));
                }

                pages.sort_unstable();
                pages.dedup();
                pages
            }
        }
    }

    /// Open comments viewer from PDF mode
    #[cfg(feature = "pdf")]
    fn open_comments_viewer_for_pdf(&mut self) {
        let Some(pdf_reader) = self.pdf_reader.as_ref() else {
            return;
        };
        let Some(book_comments) = pdf_reader.book_comments.clone() else {
            return;
        };

        if let FocusedPanel::Main(panel) = self.focused_panel {
            self.previous_main_panel = panel;
        }

        let doc_id = &pdf_reader.comments_doc_id;
        let toc_entries = &pdf_reader.toc_entries;
        let current_page = pdf_reader.page;
        let book_title = pdf_reader
            .doc_title
            .clone()
            .unwrap_or_else(|| pdf_reader.name.clone());
        let page_count = self
            .pdf_service
            .as_ref()
            .and_then(|s| s.document_info())
            .map(|info| info.page_count)
            .unwrap_or(0);

        let mut viewer = crate::widget::comments_viewer::CommentsViewer::new_for_pdf(
            book_comments,
            doc_id,
            toc_entries,
            page_count,
            current_page,
            book_title,
        );
        viewer.restore_position();
        self.comments_viewer = Some(viewer);
        self.focused_panel = FocusedPanel::Popup(PopupWindow::CommentsViewer);
    }

    /// Apply current global theme to PDF reader
    #[cfg(feature = "pdf")]
    fn apply_theme_to_pdf_reader(&mut self) {
        let palette = current_theme();
        let theme_index = crate::theme::current_theme_index();

        if let Some(pdf_reader) = self.pdf_reader.as_mut() {
            crate::widget::pdf_reader::apply_theme_to_pdf_reader(
                pdf_reader,
                palette,
                theme_index,
                self.pdf_service.as_mut(),
                self.pdf_conversion_tx.as_ref(),
            );
        }
    }

    #[cfg(not(feature = "pdf"))]
    fn apply_theme_to_pdf_reader(&mut self) {
        // No-op when PDF feature is disabled
    }
}

pub struct FPSCounter {
    last_measure: Instant,
    ticks: u16,
    current_fps: u16,
}

impl Default for FPSCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl FPSCounter {
    pub fn new() -> FPSCounter {
        FPSCounter {
            last_measure: Instant::now(),
            ticks: 0,
            current_fps: 0,
        }
    }

    fn tick(&mut self) {
        self.ticks = self.ticks.saturating_add(1);
        let elapsed = self.last_measure.elapsed();
        if elapsed > Duration::from_secs(1) {
            self.current_fps = self.ticks;
            self.last_measure = Instant::now();
            self.ticks = 0;
        }
    }
}

pub fn run_app_with_event_source<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    event_source: &mut dyn EventSource,
) -> Result<()>
where
    B::Error: Send + Sync + 'static,
{
    let tick_rate = Duration::from_millis(50); // Faster tick rate for smoother animation
    let mut last_tick = std::time::Instant::now();
    let mut fps_counter = FPSCounter::new();
    let mut first_render = true; // Ensure we always render at least once on startup
    if let Ok(area) = terminal.size() {
        app.terminal_size = area.into();
    }
    app.sync_terminal_title();
    loop {
        let mut events_processed = 0;
        let mut should_quit = false;
        fps_counter.tick();
        while event_source.poll(Duration::from_millis(0))? && events_processed < 50 {
            let event = event_source.read()?;
            events_processed += 1;

            // When SGR-pixel mouse mode is active (Kitty/Ghostty), mouse events
            // carry pixel coordinates; rewrite them to cells for the cell-based
            // UI while stashing the pixel position for sub-cell link hit-testing.
            let event = {
                let mut event = event;
                if let Event::Mouse(ref mut me) = event {
                    crate::inputs::pixel_mouse::normalize_mouse_event(me);
                }
                event
            };

            // On Windows, crossterm emits both Press and Release key events.
            // Ignore Release (and Repeat) to prevent double-processing.
            if matches!(&event, Event::Key(k) if k.kind != KeyEventKind::Press) {
                continue;
            }

            // Route events to PDF handler when in PDF mode AND (focused on PDF content OR popup is active)
            #[cfg(feature = "pdf")]
            if app.is_pdf_mode()
                && (app.is_main_panel(MainPanel::Content) || app.has_active_popup())
            {
                use crossterm::event::KeyCode;
                match &event {
                    Event::Key(key) => {
                        // When a popup is active, route key events through the standard handler
                        // so popups can be closed with ESC and other keys work correctly
                        if app.has_active_popup() {
                            if app.handle_key_event(*key) == Some(AppAction::Quit) {
                                should_quit = true;
                            }
                            continue;
                        }

                        // Pending mark state (after `m`/`` ` ``/`'`) consumes the next
                        // key as the mark name. Must run before global hotkeys, otherwise
                        // a Global-bound key (Ctrl+Z, ?, etc.) fires its action AND
                        // leaves the mark pending to eat the next innocent keystroke.
                        if app.pending_mark_op.is_some()
                            && !app.pdf_text_input_active()
                            && app.handle_pending_mark_input(key)
                        {
                            continue;
                        }

                        // Route through global hotkeys (keymap-based) before PDF handler.
                        // This handles Space-prefixed sequences, Ctrl+Z/Q/L, ?, <, >, etc.
                        if !app.pdf_text_input_active() && app.handle_global_hotkeys(*key) {
                            // Global owns a separate key_sequence from pdf_reader.key_seq.
                            // Reset PDF's pending prefix so a stale `g` (etc.) doesn't
                            // resolve against the next keystroke as `gg`/`gd`.
                            if let Some(ref mut pdf_reader) = app.pdf_reader {
                                pdf_reader.key_seq.clear();
                            }
                            continue;
                        }

                        let result = app.handle_pdf_event(&event);
                        if result.action == Some(AppAction::Quit) {
                            should_quit = true;
                        }
                        if result.handled {
                            continue;
                        }

                        if !app.pdf_text_input_active() && app.handle_global_hotkeys(*key) {
                            if let Some(ref mut pdf_reader) = app.pdf_reader {
                                pdf_reader.key_seq.clear();
                            }
                            continue;
                        }
                        if key.code == KeyCode::Char('/') && !app.pdf_text_input_active() {
                            if let FocusedPanel::Main(panel) = app.focused_panel {
                                app.previous_main_panel = panel;
                            }
                            app.open_book_search(false);
                            continue;
                        }
                        if key.code == KeyCode::Tab && !app.has_active_popup() && !app.zen_mode {
                            app.set_main_panel_focus(MainPanel::NavigationList);
                        }
                    }
                    Event::Resize(_, _) => {
                        app.handle_resize();
                        if let Some(pdf_reader) = app.pdf_reader.as_mut() {
                            pdf_reader.force_redraw();
                        }
                    }
                    Event::Mouse(mouse_event) => {
                        let on_border = !app.zen_mode && {
                            let border = app.nav_panel_width();
                            border > 0
                                && (mouse_event.column == border - 1
                                    || mouse_event.column == border)
                        };
                        if app.resizing_nav_panel || on_border {
                            app.handle_non_scroll_mouse_event(*mouse_event);
                        } else if app.should_route_pdf_mouse_to_ui(mouse_event) {
                            match mouse_event.kind {
                                MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {}
                                MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                                    app.handle_and_drain_mouse_events(
                                        *mouse_event,
                                        Some(event_source),
                                    );
                                }
                                _ => {
                                    app.handle_non_scroll_mouse_event(*mouse_event);
                                }
                            }
                        } else {
                            let result = match mouse_event.kind {
                                MouseEventKind::ScrollLeft
                                | MouseEventKind::ScrollRight
                                | MouseEventKind::ScrollDown
                                | MouseEventKind::ScrollUp => app
                                    .handle_and_drain_pdf_mouse_scroll_events(
                                        *mouse_event,
                                        event_source,
                                    ),
                                _ => app.handle_pdf_event(&event),
                            };
                            if result.action == Some(AppAction::Quit) {
                                should_quit = true;
                            }
                        }
                    }
                    _ => {
                        let result = app.handle_pdf_event(&event);
                        if result.action == Some(AppAction::Quit) {
                            should_quit = true;
                        }
                    }
                }
            } else {
                match event {
                    Event::Mouse(mouse_event) => {
                        match mouse_event.kind {
                            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                                // Completely ignore horizontal scroll events to prevent flooding
                            }
                            _ => {
                                app.handle_and_drain_mouse_events(mouse_event, Some(event_source));
                            }
                        }
                    }
                    Event::Key(key) => {
                        if app.handle_key_event(key) == Some(AppAction::Quit) {
                            should_quit = true;
                        }
                    }
                    Event::Resize(_cols, _rows) => {
                        app.handle_resize();
                    }
                    _ => {}
                }
            }
            #[cfg(not(feature = "pdf"))]
            match event {
                Event::Mouse(mouse_event) => {
                    match mouse_event.kind {
                        MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                            // Completely ignore horizontal scroll events to prevent flooding
                        }
                        _ => {
                            app.handle_and_drain_mouse_events(mouse_event, Some(event_source));
                        }
                    }
                }
                Event::Key(key) => {
                    if app.handle_key_event(key) == Some(AppAction::Quit) {
                        should_quit = true;
                    }
                }
                Event::Resize(_cols, _rows) => {
                    app.handle_resize();
                }
                _ => {}
            }

            if should_quit {
                break;
            }
        }

        let mut needs_redraw = events_processed > 0;

        if app.pending_force_redraw {
            app.pending_force_redraw = false;
            #[cfg(feature = "pdf")]
            {
                let _ = crate::pdf::kittyv2::delete_all_images();
                app.re_enqueue_pdf_images();
            }
            terminal.clear()?;
            app.invalidate_sixel_screen();
            needs_redraw = true;
        }

        #[cfg(feature = "pdf")]
        if let Some(reader) = app.pdf_reader.as_mut()
            && std::mem::take(&mut reader.pending_screen_refresh)
        {
            app.pending_screen_refresh = true;
        }

        if app.pending_screen_refresh {
            app.pending_screen_refresh = false;
            terminal.clear()?;
            app.invalidate_sixel_screen();
            needs_redraw = true;
        }

        #[cfg(unix)]
        if app.pending_suspend {
            app.pending_suspend = false;
            #[cfg(feature = "pdf")]
            let _ = crate::pdf::kittyv2::delete_all_images();
            crossterm::terminal::disable_raw_mode()?;
            if crate::inputs::pixel_mouse::is_enabled() {
                use std::io::Write;
                let _ = write!(
                    std::io::stdout(),
                    "{}",
                    crate::inputs::pixel_mouse::DISABLE_SEQ
                );
            }
            execute!(
                std::io::stdout(),
                crossterm::terminal::LeaveAlternateScreen,
                crossterm::event::DisableMouseCapture,
                crossterm::cursor::Show
            )?;
            // SIGTSTP suspends the process; execution resumes here after `fg`
            unsafe {
                libc::raise(libc::SIGTSTP);
            }
            execute!(
                std::io::stdout(),
                crossterm::terminal::EnterAlternateScreen,
                crossterm::event::EnableMouseCapture,
                crossterm::cursor::Hide
            )?;
            // Re-arm SGR-pixel mouse after resume (EnableMouseCapture reset it).
            // Keep the cached cell size — it came from the renderer, not stdio.
            if crate::inputs::pixel_mouse::is_enabled() {
                use std::io::Write;
                let _ = write!(
                    std::io::stdout(),
                    "{}",
                    crate::inputs::pixel_mouse::ENABLE_SEQ
                );
                let _ = std::io::stdout().flush();
            }
            crossterm::terminal::enable_raw_mode()?;
            terminal.clear()?;
            app.invalidate_sixel_screen();
            #[cfg(feature = "pdf")]
            app.re_enqueue_pdf_images();
            needs_redraw = true;
        }

        if first_render {
            needs_redraw = true;
            first_render = false;
        }

        if last_tick.elapsed() >= tick_rate {
            let highlight_changed = app.text_reader.update_highlight(); // Update highlight state
            let epub_hud_expired = app.text_reader.update_hud_message();
            let deferred_reload_started = app.text_reader.tick_deferred_image_reload();
            let image_settle_due = app.text_reader.settle_swap_imminent();
            let images_loaded = app.text_reader.check_for_loaded_images();
            let notification_expired = app.notifications.update();
            #[cfg(feature = "pdf")]
            let pdf_hud_expired = app
                .pdf_reader
                .as_mut()
                .is_some_and(|reader| reader.update_hud_message());
            #[cfg(feature = "pdf")]
            let pdf_mark_jump_expired = app.tick_pdf_mark_jump_highlight();
            let pdf_renders_ready = app.poll_pdf_renders();
            if app.poll_library_scan() {
                needs_redraw = true;
            }
            if images_loaded {
                needs_redraw = true;
                debug!("Images loaded, forcing redraw");
            }
            if deferred_reload_started {
                needs_redraw = true;
            }
            if image_settle_due {
                needs_redraw = true;
            }
            if highlight_changed {
                needs_redraw = true;
                debug!("Highlight expired, forcing redraw");
            }
            if epub_hud_expired {
                needs_redraw = true;
            }
            if notification_expired {
                needs_redraw = true;
            }
            #[cfg(feature = "pdf")]
            if pdf_hud_expired {
                needs_redraw = true;
            }
            #[cfg(feature = "pdf")]
            if pdf_mark_jump_expired {
                needs_redraw = true;
            }
            if pdf_renders_ready {
                needs_redraw = true;
            }
            #[cfg(feature = "pdf")]
            if app.poll_synctex_commands() {
                needs_redraw = true;
            }
            last_tick = std::time::Instant::now();
        }

        // Keep non-Kitty viewport commands flowing even when redraw is suppressed.
        // This prevents deadlocks where we wait for converted frames without having
        // sent the viewport update needed by the converter.
        #[cfg(feature = "pdf")]
        app.update_non_kitty_viewport();

        // For non-Kitty PDF: suppress redraw while waiting for page/viewport to be converted.
        // This prevents flicker and wasted CPU drawing incomplete state.
        #[cfg(feature = "pdf")]
        if app.pdf_waiting_for_page.is_some() || app.pdf_waiting_for_viewport {
            let hud_active = app
                .pdf_reader
                .as_ref()
                .and_then(|reader| reader.hud_message.as_ref())
                .is_some();
            if !hud_active {
                needs_redraw = false;
            }
        }

        if needs_redraw {
            let settle_swap = app.text_reader.settle_swap_imminent();
            if settle_swap {
                let _ = execute!(stdout(), BeginSynchronizedUpdate);
            }
            terminal.draw(|f| app.draw(f, &fps_counter))?;
            if settle_swap {
                terminal.draw(|f| app.draw(f, &fps_counter))?;
            }
            #[cfg(feature = "pdf")]
            {
                app.execute_pdf_display_plan();
                app.handle_kitty_eviction_responses(event_source);
            }
            let _ = execute!(stdout(), EndSynchronizedUpdate);
        }

        // If no events were processed, wait a bit to avoid busy-waiting
        if events_processed == 0 {
            let timeout = tick_rate
                .checked_sub(last_tick.elapsed())
                .unwrap_or_else(|| Duration::from_secs(0));
            let _ = event_source.poll(timeout);
        }

        if should_quit {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading_history::ReadingHistoryAction;
    use crate::simple_fake_books::{FakeBookConfig, create_fake_epub_file};

    #[test]
    fn percent_decode_decodes_multibyte_utf8() {
        assert_eq!(percent_decode("it%27s.xhtml"), "it's.xhtml");
        assert_eq!(percent_decode("caf%C3%A9.xhtml"), "café.xhtml");
        assert_eq!(
            percent_decode("%E7%AC%AC%E4%B8%80%E7%AB%A0.xhtml#n1"),
            "第一章.xhtml#n1"
        );
        assert_eq!(percent_decode("100%.xhtml"), "100%.xhtml");
        assert_eq!(percent_decode("a%zzb%2"), "a%zzb%2");
        assert_eq!(percent_decode("%%41"), "%A");
    }

    #[test]
    fn percent_decode_falls_back_to_latin1_for_invalid_utf8() {
        // Not valid UTF-8: each decoded byte maps to its own char, as before
        assert_eq!(percent_decode("caf%E9.xhtml"), "café.xhtml");
        assert_eq!(percent_decode("第%E9.xhtml"), "第é.xhtml");
    }

    /// The ToC (or an in-book link) may percent-encode a non-ASCII file name
    /// that the manifest stores as-is; both must resolve to the same chapter.
    #[test]
    fn percent_encoded_non_ascii_href_finds_spine_item() {
        use std::io::Write;
        use zip::write::FileOptions;

        let dir = tempfile::TempDir::new().unwrap();
        let book_path = dir.path().join("cjk.epub");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&book_path).unwrap());
        let stored = FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let files: [(&str, &str); 5] = [
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
            ),
            (
                "OEBPS/content.opf",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="id" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>CJK</dc:title><dc:identifier id="id">cjk</dc:identifier><dc:language>zh</dc:language>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="intro" href="intro.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="第一章.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx"><itemref idref="intro"/><itemref idref="ch1"/></spine>
</package>"#,
            ),
            (
                "OEBPS/intro.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>i</title></head><body><p>Intro</p></body></html>"#,
            ),
            (
                "OEBPS/第一章.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>c</title></head><body><p>第一章</p></body></html>"#,
            ),
        ];
        for (name, content) in files {
            zip.start_file(name, stored).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.start_file("OEBPS/toc.ncx", stored).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="cjk"/></head>
  <docTitle><text>CJK</text></docTitle>
  <navMap>
    <navPoint id="n1" playOrder="1"><navLabel><text>Intro</text></navLabel><content src="intro.xhtml"/></navPoint>
    <navPoint id="n2" playOrder="2"><navLabel><text>Chapter 1</text></navLabel><content src="%E7%AC%AC%E4%B8%80%E7%AB%A0.xhtml"/></navPoint>
  </navMap>
</ncx>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let mut app = App::new_with_config(
            Some(dir.path().to_str().unwrap()),
            Some(dir.path().join("bookmarks.json").to_str().unwrap()),
            false,
            None,
            Some(dir.path().join("img_cache")),
        );
        app.open_book_for_reading_by_path(book_path.to_str().unwrap(), None)
            .unwrap();

        assert_eq!(app.find_spine_index_by_href("intro.xhtml"), Some(0));
        assert_eq!(app.find_spine_index_by_href("第一章.xhtml"), Some(1));
        assert_eq!(
            app.find_spine_index_by_href("OEBPS/%E7%AC%AC%E4%B8%80%E7%AB%A0.xhtml"),
            Some(1)
        );
        assert_eq!(
            app.find_spine_index_by_href("%E7%AC%AC%E4%B8%80%E7%AB%A0.xhtml#n1"),
            Some(1)
        );
    }

    /// Regression test for https://github.com/bugzmanov/bookokrat/issues/104
    ///
    /// User report:
    /// 1. A PDF in the current directory opens
    /// 2. Press Space+h, open an old ebook from another library
    /// 3. Press q to quit
    /// 4. Run `bookokrat -c` → opens the PDF instead of the ebook
    #[test]
    fn continue_reading_opens_wrong_book_after_cross_library_history() {
        let dir = tempfile::TempDir::new().unwrap();

        let book_a_path = dir.path().join("book_a.epub");
        let book_b_path = dir.path().join("book_b.epub");
        create_fake_epub_file(
            &book_a_path,
            &FakeBookConfig {
                title: "Book A".into(),
                chapter_count: 3,
                words_per_chapter: 50,
            },
        )
        .unwrap();
        create_fake_epub_file(
            &book_b_path,
            &FakeBookConfig {
                title: "Book B".into(),
                chapter_count: 3,
                words_per_chapter: 50,
            },
        )
        .unwrap();
        let book_a_abs = std::fs::canonicalize(&book_a_path).unwrap();
        let book_b_abs = std::fs::canonicalize(&book_b_path).unwrap();

        let libraries_dir = dir.path().join("libraries");
        let home_lib_dir = libraries_dir.join("home_lib");
        let other_lib_dir = libraries_dir.join("other_lib");
        std::fs::create_dir_all(&home_lib_dir).unwrap();
        std::fs::create_dir_all(&other_lib_dir).unwrap();

        let home_bm_path = home_lib_dir.join("bookmarks.json");
        let other_bm_path = other_lib_dir.join("bookmarks.json");

        // Other library has book_b (previously read)
        let mut other_bm = crate::bookmarks::Bookmarks::with_file(other_bm_path.to_str().unwrap());
        other_bm.save_initial_bookmark(
            book_b_abs.to_str().unwrap(),
            "chapter_1".into(),
            Some(0),
            Some(3),
            None,
            Some("Book B".into()),
            None,
            Some(book_b_abs.to_str().unwrap().to_string()),
        );

        // --- Session 1: open book_a, Space+h → book_b, quit ---
        {
            let mut app = App::new_with_config(
                Some(dir.path().to_str().unwrap()),
                Some(home_bm_path.to_str().unwrap()),
                false,
                None,
                Some(dir.path().join("img_cache")),
            );
            app.open_book_for_reading_by_path(book_a_abs.to_str().unwrap(), None)
                .unwrap();
            app.handle_reading_history_action(ReadingHistoryAction::OpenBookAbsolute {
                path: book_b_abs.to_str().unwrap().to_string(),
                source_bookmarks: other_bm_path.to_str().unwrap().to_string(),
            });
            app.save_bookmark_with_throttle(true);
        }

        // --- Session 2: simulate `bookokrat -c` startup from main.rs ---
        {
            let auto_load_recent = should_auto_load_recent(None, false, true);
            assert!(
                !auto_load_recent,
                "`bookokrat -c` must skip the home-library auto-open path"
            );

            let mut app = App::new_with_config(
                Some(dir.path().to_str().unwrap()),
                Some(home_bm_path.to_str().unwrap()),
                auto_load_recent,
                None,
                Some(dir.path().join("img_cache2")),
            );

            let recent = crate::library::find_most_recent_book_in(&libraries_dir)
                .expect("should find book_b");

            app.open_book_for_reading_with_source_bookmarks(&recent.path, &recent.source_bookmarks)
                .unwrap();
            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                Some(book_b_abs.to_str().unwrap()),
                "`bookokrat -c` should reopen the cross-library book"
            );
            app.save_bookmark_with_throttle(true);
        }

        // book_b's bookmark must stay in other_bm, not leak into home_bm
        let home_bm =
            crate::bookmarks::Bookmarks::load_from_file(home_bm_path.to_str().unwrap()).unwrap();
        assert!(
            home_bm.get_bookmark(book_b_abs.to_str().unwrap()).is_none(),
            "cross-library book must not leak into home library bookmarks"
        );

        // book_b's bookmark in other_bm must have been updated (fresh timestamp)
        let other_bm_after =
            crate::bookmarks::Bookmarks::load_from_file(other_bm_path.to_str().unwrap()).unwrap();
        let book_b_bm = other_bm_after
            .get_bookmark(book_b_abs.to_str().unwrap())
            .expect("book_b must still exist in other_bm");
        assert!(
            book_b_bm.chapter_index.is_some(),
            "book_b's bookmark in other_bm must have been updated by the -c session"
        );
    }

    fn write_epub(path: &std::path::Path, chapters: &[String]) {
        use std::io::Write;
        use zip::write::FileOptions;

        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file(
            "mimetype",
            FileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", FileOptions::default())
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
    <rootfiles>
        <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
    </rootfiles>
</container>"#,
        )
        .unwrap();

        let mut manifest = String::new();
        let mut spine = String::new();
        let mut nav = String::new();
        for i in 1..=chapters.len() {
            manifest.push_str(&format!(
                r#"<item id="chapter{i}" href="chapter{i}.xhtml" media-type="application/xhtml+xml"/>"#
            ));
            spine.push_str(&format!(r#"<itemref idref="chapter{i}"/>"#));
            nav.push_str(&format!(
                r#"<navPoint id="np{i}" playOrder="{i}"><navLabel><text>Chapter {i}</text></navLabel><content src="chapter{i}.xhtml"/></navPoint>"#
            ));
        }
        zip.start_file("OEBPS/content.opf", FileOptions::default())
            .unwrap();
        zip.write_all(
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="BookId" version="2.0">
    <metadata>
        <dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">Dialogue</dc:title>
        <dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/" id="BookId">dialogue</dc:identifier>
        <dc:language xmlns:dc="http://purl.org/dc/elements/1.1/">es</dc:language>
    </metadata>
    <manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>{manifest}</manifest>
    <spine toc="ncx">{spine}</spine>
</package>"#
            )
            .as_bytes(),
        )
        .unwrap();
        zip.start_file("OEBPS/toc.ncx", FileOptions::default())
            .unwrap();
        zip.write_all(
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
    <head><meta name="dtb:uid" content="dialogue"/></head>
    <docTitle><text>Dialogue</text></docTitle>
    <navMap>{nav}</navMap>
</ncx>"#
            )
            .as_bytes(),
        )
        .unwrap();
        for (i, body) in chapters.iter().enumerate() {
            zip.start_file(
                format!("OEBPS/chapter{}.xhtml", i + 1),
                FileOptions::default(),
            )
            .unwrap();
            zip.write_all(
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter {}</title></head><body>{body}</body></html>"#,
                    i + 1
                )
                .as_bytes(),
            )
            .unwrap();
        }
        zip.finish().unwrap();
    }

    fn draw_app(app: &mut App) {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        for _ in 0..2 {
            terminal.draw(|f| app.draw(f, &FPSCounter::new())).unwrap();
        }
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn encrypted_pdf_asks_for_its_password_and_keeps_the_open_book() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("novel.epub");
        create_fake_epub_file(
            &epub,
            &FakeBookConfig {
                title: "Novel".to_string(),
                chapter_count: 2,
                words_per_chapter: 50,
            },
        )
        .unwrap();
        let locked = dir.path().join("locked.pdf");
        crate::test_utils::write_encrypted_pdf(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testdata/vhs_links.pdf"),
            &locked,
            "open sesame",
        );
        let bookmarks_file = dir.path().join("bookmarks.json");

        let mut app = App::new_with_config(
            Some(dir.path().to_str().unwrap()),
            Some(bookmarks_file.to_str().unwrap()),
            false,
            Some(&dir.path().join("comments")),
            Some(dir.path().join("img_cache")),
        );
        let press = |app: &mut App, code: KeyCode| {
            app.handle_key_event(KeyEvent::new(code, KeyModifiers::NONE));
        };
        let prompt_shown = |app: &App| app.pdf_password_prompt.is_some();

        assert_eq!(
            app.open_book_for_reading_by_path(epub.to_str().unwrap(), None)
                .unwrap(),
            OpenOutcome::Opened
        );

        assert_eq!(
            app.open_book_for_reading_by_path(locked.to_str().unwrap(), None)
                .unwrap(),
            OpenOutcome::PasswordRequired
        );
        assert!(prompt_shown(&app));
        assert!(app.current_book.is_some(), "the open book must stay open");
        assert!(!app.is_pdf_mode());

        // Keys that are shortcuts elsewhere are typed into the field.
        for c in "q?wrong".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert!(prompt_shown(&app), "a wrong password keeps the prompt open");
        let prompt = app.pdf_password_prompt.as_ref().unwrap();
        assert_eq!(prompt.popup.password(), "");

        press(&mut app, KeyCode::Esc);
        assert!(app.pdf_password_prompt.is_none());
        assert_eq!(app.focused_panel, FocusedPanel::Main(MainPanel::Content));
        assert!(app.current_book.is_some());
        assert_eq!(
            app.navigation_panel.current_book_path.as_deref(),
            epub.to_str()
        );

        let click = |app: &mut App, column: u16, row: u16| {
            app.handle_non_scroll_mouse_event(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        };
        app.open_book_for_reading_by_path(locked.to_str().unwrap(), None)
            .unwrap();
        draw_app(&mut app);
        click(&mut app, 40, 12);
        assert!(prompt_shown(&app), "a click on the prompt keeps it open");
        click(&mut app, 2, 2);
        assert!(app.pdf_password_prompt.is_none());
        assert!(app.current_book.is_some());
        assert_eq!(
            app.navigation_panel.current_book_path.as_deref(),
            epub.to_str(),
            "a click outside the prompt must not reach the book list under it"
        );

        // Nothing may take over from the prompt and leave it behind unanswered.
        let help_bar = app.help_bar_area;
        let help_button = (help_bar.x + help_bar.width - 4, help_bar.y + 1);
        click(&mut app, help_button.0, help_button.1);
        assert!(app.help_popup.is_some(), "the click must hit a live button");
        press(&mut app, KeyCode::Esc);

        app.open_book_for_reading_by_path(locked.to_str().unwrap(), None)
            .unwrap();
        click(&mut app, help_button.0, help_button.1);
        assert!(
            app.help_popup.is_none(),
            "a help bar button must not fire under the prompt"
        );
        assert!(
            app.pdf_password_prompt.is_none(),
            "the help bar is outside the prompt, so the click cancels it"
        );

        app.open_book_for_reading_by_path(locked.to_str().unwrap(), None)
            .unwrap();
        app.open_keybinding_errors_popup(vec![crate::keybindings::config::LoadError {
            line: Some(1),
            message: "unknown action".to_string(),
        }]);
        assert!(
            prompt_shown(&app),
            "a popup opened under it must not hide it"
        );
        press(&mut app, KeyCode::Char('x'));
        let prompt = app.pdf_password_prompt.as_ref().unwrap();
        assert_eq!(prompt.popup.password(), "x");

        press(&mut app, KeyCode::Esc);
        assert!(app.pdf_password_prompt.is_none());
        assert_eq!(
            app.focused_panel,
            FocusedPanel::Popup(PopupWindow::KeybindingErrors),
            "the popup under the prompt is next in line"
        );
    }

    fn layout_notice_shown(app: &App) -> bool {
        app.notifications
            .all()
            .iter()
            .any(|n| n.message.contains("dialogue layout"))
    }

    /// Opening a book whose comments, reading position and marks were saved
    /// by a release that merged consecutive dialog lines into one block.
    #[test]
    fn opening_a_book_moves_positions_saved_by_older_releases() {
        let d1 = "—De esa manera, ¿verdad es que hay historia mía?";
        let d2 = "—Es tan verdad, señor —dijo Sansón—, que tengo para mí que hoy están impresos más de doce mil libros.";
        let d3 = "—Una de las cosas —dijo don Quijote— que más debe de dar contento a un hombre virtuoso.";
        let d5 = "—¿Y qué dicen de mí?";
        // New blocks: 0 narration | 1-3 dialog | 4 narration | 5-6 dialog | 7.. filler
        // Old blocks: 0 narration | 1 [1-3]    | 2 narration | 3 [5-6]    | 4.. filler
        let mut dialogue = format!(
            "<p>Hízole levantar don Quijote y dijo:</p><p>{d1}</p><p>{d2}</p><p>{d3}</p>\
             <p>Calló el bachiller, y don Quijote quedó pensativo.</p><p>{d5}</p><p>—Muchas cosas.</p>"
        );
        for i in 0..60 {
            dialogue.push_str(&format!("<p>Párrafo de relleno número {i}.</p>"));
        }

        let dir = tempfile::TempDir::new().unwrap();
        let book = dir.path().join("dialogue.epub");
        write_epub(
            &book,
            &["<p>Prólogo sin diálogos.</p>".to_string(), dialogue],
        );
        let book = std::fs::canonicalize(&book).unwrap();
        let book_str = book.to_str().unwrap();
        let comments_dir = dir.path().join("comments");
        let comments_file = BookComments::new(&book, Some(&comments_dir))
            .unwrap()
            .file_path;
        let bookmarks_file = dir.path().join("bookmarks.json");
        let chapter = "OEBPS/chapter2.xhtml";

        let len = |s: &str| s.chars().count();
        let third_line = len(d1) + 1 + len(d2) + 1;
        std::fs::write(
            &comments_file,
            format!(
                r#"- id: hl
  chapter_href: {chapter}
  annotation_type: highlight
  color: yellow
  target_type: text
  node_index: 1
  subtarget_kind: paragraph
  word_range: [{}, {}]
  updated_at: 2025-06-01T12:00:00Z
- id: after
  chapter_href: {chapter}
  target_type: text
  node_index: 2
  subtarget_kind: paragraph
  content: after the dialogue
  updated_at: 2025-06-01T12:00:00Z
- id: filler
  chapter_href: {chapter}
  target_type: text
  node_index: 10
  subtarget_kind: paragraph
  word_range: [0, 7]
  content: filler
  updated_at: 2025-06-01T12:00:00Z
"#,
                third_line + 1,
                third_line + 17
            ),
        )
        .unwrap();
        std::fs::write(
            &bookmarks_file,
            serde_json::json!({
                "books": {
                    book_str: {
                        "chapter_href": chapter,
                        "node_index": 2,
                        "chapter_index": 1,
                        "total_chapters": 2,
                        "last_read": "2025-06-01T12:00:00Z",
                        "marks": {
                            "a": {
                                "kind": "epub",
                                "path": book_str,
                                "chapter": 1,
                                "node": 3,
                                "node_offset": len(d5)
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let new_app = |cache: &str| {
            App::new_with_config(
                Some(dir.path().to_str().unwrap()),
                Some(bookmarks_file.to_str().unwrap()),
                false,
                Some(&comments_dir),
                Some(dir.path().join(cache)),
            )
        };

        // --- First open after upgrading ---
        let mut app = new_app("img_cache");
        app.open_book_for_reading_by_path(book_str, None).unwrap();
        assert!(layout_notice_shown(&app));

        draw_app(&mut app);
        assert_eq!(
            app.text_reader.get_current_node_index(),
            4,
            "reading position must stay on the narration after the first dialogue"
        );

        let comments = BookComments::new(&book, Some(&comments_dir)).unwrap();
        assert!(!comments.has_legacy_layout_comments());
        assert_eq!(
            comments.get_comment_by_id("hl").unwrap().target,
            crate::comments::CommentTarget::paragraph(3, Some((1, 17)))
        );
        assert_eq!(
            comments.get_comment_by_id("after").unwrap().target,
            crate::comments::CommentTarget::paragraph(4, None)
        );
        assert_eq!(
            comments.get_comment_by_id("filler").unwrap().target,
            crate::comments::CommentTarget::paragraph(13, Some((0, 7)))
        );
        let comments_after_first_open = std::fs::read_to_string(&comments_file).unwrap();

        app.save_bookmark_with_throttle(true);
        let saved =
            crate::bookmarks::Bookmarks::load_from_file(bookmarks_file.to_str().unwrap()).unwrap();
        let bookmark = saved.get_bookmark(book_str).unwrap();
        assert_eq!(bookmark.node_index, Some(4));
        assert_eq!(
            bookmark.anchor_layout,
            Some(crate::dialog_anchor_migration::CURRENT_ANCHOR_LAYOUT)
        );

        app.goto_mark('a');
        draw_app(&mut app);
        assert_eq!(
            app.text_reader.get_current_node_index(),
            6,
            "old mark on the second line of a merged dialogue must land on that line"
        );
        app.save_bookmark_with_throttle(true);
        drop(app);

        // --- Every later open ---
        let mut app = new_app("img_cache2");
        app.open_book_for_reading_by_path(book_str, None).unwrap();
        assert!(!layout_notice_shown(&app));
        draw_app(&mut app);
        assert_eq!(app.text_reader.get_current_node_index(), 6);
        assert_eq!(
            std::fs::read_to_string(&comments_file).unwrap(),
            comments_after_first_open
        );
        app.goto_mark('a');
        draw_app(&mut app);
        assert_eq!(app.text_reader.get_current_node_index(), 6);
    }

    fn app_for_library(dir: &std::path::Path) -> App {
        App::new_with_config(
            Some(dir.to_str().unwrap()),
            Some(dir.join("bookmarks.json").to_str().unwrap()),
            false,
            None,
            Some(dir.join("img_cache")),
        )
    }

    #[test]
    fn settings_change_does_not_rescan_library() {
        let dir = tempfile::TempDir::new().unwrap();
        let existing = dir.path().join("existing.epub");
        std::fs::write(&existing, b"fake").unwrap();
        let mut app = app_for_library(dir.path());

        std::fs::write(dir.path().join("added_later.epub"), b"fake").unwrap();
        app.handle_settings_action(SettingsAction::SettingsChanged);

        let listed: Vec<String> = app
            .book_manager
            .get_books()
            .into_iter()
            .map(|book| book.path)
            .collect();
        assert_eq!(
            listed,
            vec![existing.to_str().unwrap().to_string()],
            "a settings change must not walk the library directory"
        );
    }

    #[test]
    fn settings_change_keeps_background_library_scan_running() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut app = app_for_library(dir.path());
        let scan = app.book_manager.start_controlled_scan();

        app.handle_settings_action(SettingsAction::SettingsChanged);
        assert!(
            app.book_manager.is_scanning(),
            "a settings change must not cancel the in-flight library scan"
        );

        let path = dir
            .path()
            .join("scanned.epub")
            .to_str()
            .unwrap()
            .to_string();
        scan.send(Ok(vec![crate::book_manager::BookInfo {
            path: path.clone(),
            display_name: "scanned".into(),
            format: BookFormat::Epub,
        }]))
        .unwrap();
        assert!(app.poll_library_scan());
        assert_eq!(
            app.navigation_panel
                .book_list
                .find_book_index_by_path(&path),
            Some(0)
        );
    }

    #[test]
    fn settings_change_keeps_open_book_selected_in_book_list() {
        let dir = tempfile::TempDir::new().unwrap();
        for name in ["a", "b", "c"] {
            create_fake_epub_file(
                dir.path().join(format!("{name}.epub")),
                &FakeBookConfig {
                    title: name.into(),
                    chapter_count: 1,
                    words_per_chapter: 20,
                },
            )
            .unwrap();
        }
        let mut app = app_for_library(dir.path());
        let open_path = dir.path().join("c.epub").to_str().unwrap().to_string();
        app.open_book_for_reading_by_path(&open_path, None).unwrap();
        app.navigation_panel.switch_to_book_mode();
        let open_index = app
            .navigation_panel
            .book_list
            .find_book_index_by_path(&open_path)
            .unwrap();
        assert_eq!(app.navigation_panel.book_list.selected, open_index);
        assert_ne!(open_index, 0);

        app.handle_settings_action(SettingsAction::SettingsChanged);
        assert_eq!(
            app.navigation_panel.book_list.selected, open_index,
            "a settings change must not move the book list cursor off the open book"
        );
    }

    mod auto_load_recent_subdirectory {
        use super::*;
        use crate::navigation_panel::NavigationPanelAction;
        use std::path::PathBuf;

        struct Library {
            _dir: tempfile::TempDir,
            root: PathBuf,
            lib: PathBuf,
            bookmarks: PathBuf,
        }

        impl Library {
            fn sub(&self) -> PathBuf {
                self.lib.join("sub")
            }

            fn inner(&self) -> PathBuf {
                self.sub().join("inner")
            }

            fn root_book(&self) -> PathBuf {
                self.lib.join("root_book.epub")
            }

            fn sub_book(&self) -> PathBuf {
                self.sub().join("sub_book.epub")
            }

            fn deep_book(&self) -> PathBuf {
                self.inner().join("deep_book.epub")
            }

            fn outside_book(&self) -> PathBuf {
                self.root.join("lib-other").join("outside.epub")
            }

            fn new_app(&self, auto_load_recent: bool, cache_name: &str) -> App {
                App::new_with_config_and_settings(
                    Some(self.lib.to_str().unwrap()),
                    Some(self.bookmarks.to_str().unwrap()),
                    auto_load_recent,
                    None,
                    Some(self.root.join(cache_name)),
                    settings::RuntimeSettings::in_memory(settings::Settings {
                        show_folders: true,
                        ..settings::Settings::default()
                    }),
                )
            }
        }

        fn setup_library() -> Library {
            let dir = tempfile::TempDir::new().unwrap();
            let root = dir.path().to_path_buf();
            let lib = root.join("lib");
            let library = Library {
                lib: lib.clone(),
                bookmarks: root.join("bookmarks.json"),
                root,
                _dir: dir,
            };

            std::fs::create_dir_all(library.inner()).unwrap();
            std::fs::create_dir_all(library.outside_book().parent().unwrap()).unwrap();
            for book in [
                library.root_book(),
                library.sub_book(),
                library.deep_book(),
                library.outside_book(),
            ] {
                create_fake_epub_file(
                    &book,
                    &FakeBookConfig {
                        title: book.file_stem().unwrap().to_string_lossy().into_owned(),
                        chapter_count: 2,
                        words_per_chapter: 30,
                    },
                )
                .unwrap();
            }

            library
        }

        /// Session 1: reach `book` through the book list like a user would, then quit.
        fn open_via_book_list(library: &Library, dirs: &[PathBuf], book: &Path) {
            let mut app = library.new_app(false, "img_cache_session1");
            for dir in dirs {
                app.handle_navigation_panel_action(NavigationPanelAction::NavigateToDir {
                    dir_path: dir.to_str().unwrap().to_string(),
                });
            }
            assert!(
                app.book_manager.contains_book(book.to_str().unwrap()),
                "setup: {book:?} must be listed after navigating to {dirs:?}"
            );
            app.handle_navigation_panel_action(NavigationPanelAction::SelectBook {
                book_path: book.to_str().unwrap().to_string(),
            });
            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                Some(book.to_str().unwrap()),
                "setup: {book:?} must open in session 1"
            );
            app.save_bookmark_with_throttle(true);
        }

        fn assert_opened(app: &App, book: &Path) {
            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                Some(book.to_str().unwrap()),
                "most recent book should be auto-loaded"
            );
        }

        fn assert_nothing_opened(app: &App) {
            assert_eq!(
                app.navigation_panel.current_book_path, None,
                "no book should be auto-loaded"
            );
        }

        /// Both the book manager and the book list panel show `dir`'s contents.
        fn assert_listing(app: &App, expected_back_target: Option<&Path>, listed: &Path) {
            let books = app.book_manager.get_books();
            match expected_back_target {
                Some(parent) => {
                    assert_eq!(books[0].display_name, "← Go Back");
                    assert_eq!(books[0].path, parent.to_str().unwrap());
                    assert_eq!(
                        app.navigation_panel
                            .book_list
                            .find_book_index_by_path(parent.to_str().unwrap()),
                        Some(0),
                        "book list panel should show the Go Back entry"
                    );
                }
                None => assert!(
                    books.iter().all(|b| b.display_name != "← Go Back"),
                    "library root should not have a Go Back entry"
                ),
            }
            assert!(
                app.navigation_panel
                    .book_list
                    .find_book_index_by_path(listed.to_str().unwrap())
                    .is_some(),
                "book list panel should contain {listed:?}"
            );
        }

        fn assert_at_library_root(app: &App, library: &Library) {
            assert_listing(app, None, &library.root_book());
        }

        #[test]
        fn opens_book_in_subdirectory() {
            let library = setup_library();
            open_via_book_list(&library, &[library.sub()], &library.sub_book());

            let app = library.new_app(true, "img_cache_session2");

            assert_opened(&app, &library.sub_book());
            assert_listing(&app, Some(&library.lib), &library.sub_book());
            assert!(
                app.navigation_panel
                    .book_list
                    .find_book_index_by_path(library.root_book().to_str().unwrap())
                    .is_none(),
                "book list panel should no longer show the library root"
            );
        }

        #[test]
        fn opens_book_in_nested_subdirectory() {
            let library = setup_library();
            open_via_book_list(
                &library,
                &[library.sub(), library.inner()],
                &library.deep_book(),
            );

            let app = library.new_app(true, "img_cache_session2");

            assert_opened(&app, &library.deep_book());
            assert_listing(&app, Some(&library.sub()), &library.deep_book());
        }

        #[test]
        fn root_book_still_opens_at_library_root() {
            let library = setup_library();
            open_via_book_list(&library, &[], &library.root_book());

            let app = library.new_app(true, "img_cache_session2");

            assert_opened(&app, &library.root_book());
            assert_at_library_root(&app, &library);
        }

        #[test]
        fn missing_book_in_subdirectory_stays_at_root() {
            let library = setup_library();
            open_via_book_list(&library, &[library.sub()], &library.sub_book());
            std::fs::remove_file(library.sub_book()).unwrap();

            let app = library.new_app(true, "img_cache_session2");

            assert_nothing_opened(&app);
            assert_at_library_root(&app, &library);
        }

        #[test]
        fn missing_subdirectory_stays_at_root() {
            let library = setup_library();
            open_via_book_list(&library, &[library.sub()], &library.sub_book());
            std::fs::remove_dir_all(library.sub()).unwrap();

            let app = library.new_app(true, "img_cache_session2");

            assert_nothing_opened(&app);
            assert_at_library_root(&app, &library);
        }

        #[test]
        fn ignores_book_outside_library() {
            let library = setup_library();
            {
                let mut app = library.new_app(false, "img_cache_session1");
                app.open_book_for_reading_by_path(library.outside_book().to_str().unwrap(), None)
                    .unwrap();
                app.save_bookmark_with_throttle(true);
            }

            let app = library.new_app(true, "img_cache_session2");

            assert_nothing_opened(&app);
            assert_at_library_root(&app, &library);
        }

        #[test]
        fn disabled_auto_load_does_not_navigate() {
            let library = setup_library();
            open_via_book_list(&library, &[library.sub()], &library.sub_book());

            let app = library.new_app(false, "img_cache_session2");

            assert_nothing_opened(&app);
            assert_at_library_root(&app, &library);
        }
    }

    mod folder_libraries {
        use super::*;
        use crate::library::{LibraryPaths, LibraryStore};
        use crate::navigation_panel::NavigationPanelAction;
        use std::path::PathBuf;

        struct Shelf {
            _dir: tempfile::TempDir,
            lib: PathBuf,
            store: LibraryStore,
        }

        impl Shelf {
            fn new() -> Self {
                let dir = tempfile::TempDir::new().unwrap();
                let root = dir.path().canonicalize().unwrap();
                let shelf = Self {
                    lib: root.join("lib"),
                    store: LibraryStore::rooted_at(&root.join("store")),
                    _dir: dir,
                };
                for book in [
                    shelf.root_book(),
                    shelf.sci_fi_book(),
                    shelf.classics_book(),
                ] {
                    std::fs::create_dir_all(book.parent().unwrap()).unwrap();
                    create_fake_epub_file(
                        &book,
                        &FakeBookConfig {
                            title: book.file_stem().unwrap().to_string_lossy().into_owned(),
                            chapter_count: 3,
                            words_per_chapter: 30,
                        },
                    )
                    .unwrap();
                }
                shelf
            }

            fn sci_fi(&self) -> PathBuf {
                self.lib.join("sci-fi")
            }

            fn classics(&self) -> PathBuf {
                self.lib.join("classics")
            }

            fn root_book(&self) -> PathBuf {
                self.lib.join("root_book.epub")
            }

            fn sci_fi_book(&self) -> PathBuf {
                self.sci_fi().join("same_name.epub")
            }

            fn classics_book(&self) -> PathBuf {
                self.classics().join("same_name.epub")
            }

            fn paths(&self, folder: &Path) -> LibraryPaths {
                self.store.paths_for(folder).unwrap()
            }

            fn bookmarks(&self, folder: &Path) -> Bookmarks {
                Bookmarks::load_from_file(self.paths(folder).bookmarks_file.to_str().unwrap())
                    .unwrap()
            }

            /// Starts the app the way `main` does for a launch on `folder`,
            /// with folders shown.
            fn launch(&self, folder: &Path, auto_load_recent: bool) -> App {
                self.launch_spelled(folder.to_str().unwrap(), folder, auto_load_recent)
            }

            /// Like `launch`, with `folder` passed to the app as `spelling`.
            fn launch_spelled(&self, spelling: &str, folder: &Path, auto_load_recent: bool) -> App {
                self.launch_with(spelling, folder, auto_load_recent, true)
            }

            fn launch_with(
                &self,
                spelling: &str,
                folder: &Path,
                auto_load_recent: bool,
                show_folders: bool,
            ) -> App {
                let paths = self.paths(folder);
                let settings = settings::RuntimeSettings::in_memory(settings::Settings {
                    show_folders,
                    ..settings::Settings::default()
                });
                App::new_with_config_and_executor(
                    BookManager::new_with_directory(spelling, settings.clone()),
                    paths.bookmarks_file.to_str(),
                    auto_load_recent,
                    Box::new(RealSystemCommandExecutor),
                    Some(&paths.comments_dir),
                    Some(paths.image_cache_dir.clone()),
                    settings,
                    Some(self.store.clone()),
                )
            }
        }

        fn enter(app: &mut App, folder: &Path) {
            app.handle_navigation_panel_action(NavigationPanelAction::NavigateToDir {
                dir_path: folder.to_str().unwrap().to_string(),
            });
        }

        fn open(app: &mut App, book: &Path) {
            app.handle_navigation_panel_action(NavigationPanelAction::SelectBook {
                book_path: book.to_str().unwrap().to_string(),
            });
            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                book.to_str(),
                "setup: {book:?} must open"
            );
        }

        fn read_to_chapter(app: &mut App, chapter: usize) {
            app.navigate_to_chapter(chapter).unwrap();
            app.save_bookmark_with_throttle(true);
        }

        fn saved_chapter(bookmarks: &Bookmarks, book: &Path) -> Option<usize> {
            bookmarks
                .get_bookmark(book.to_str().unwrap())
                .and_then(|bookmark| bookmark.chapter_index)
        }

        #[test]
        fn folder_book_is_recorded_in_the_folders_library() {
            let shelf = Shelf::new();
            let mut app = shelf.launch(&shelf.lib, false);

            enter(&mut app, &shelf.sci_fi());
            open(&mut app, &shelf.sci_fi_book());
            read_to_chapter(&mut app, 1);

            assert_eq!(
                saved_chapter(&shelf.bookmarks(&shelf.sci_fi()), &shelf.sci_fi_book()),
                Some(1),
                "the folder's own library must hold the bookmark"
            );
            assert!(
                shelf.bookmarks(&shelf.lib).get_most_recent().is_none(),
                "the library the app was started in must stay untouched"
            );
        }

        #[test]
        fn same_named_books_in_sibling_folders_share_no_comments_or_images() {
            let shelf = Shelf::new();
            let mut app = shelf.launch(&shelf.lib, false);

            enter(&mut app, &shelf.sci_fi());
            open(&mut app, &shelf.sci_fi_book());
            let sci_fi = shelf.paths(&shelf.sci_fi());
            assert_eq!(
                app.current_book_comments_dir(),
                Some(sci_fi.comments_dir.as_path())
            );
            assert_eq!(app.image_cache_dir, sci_fi.image_cache_dir);

            enter(&mut app, &shelf.lib);
            enter(&mut app, &shelf.classics());
            open(&mut app, &shelf.classics_book());
            let classics = shelf.paths(&shelf.classics());
            assert_eq!(
                app.current_book_comments_dir(),
                Some(classics.comments_dir.as_path())
            );
            assert_eq!(app.image_cache_dir, classics.image_cache_dir);
            assert_ne!(sci_fi.comments_dir, classics.comments_dir);
        }

        #[test]
        fn position_saved_through_navigation_is_restored_by_a_launch_inside_the_folder() {
            let shelf = Shelf::new();
            {
                let mut app = shelf.launch(&shelf.lib, false);
                enter(&mut app, &shelf.sci_fi());
                open(&mut app, &shelf.sci_fi_book());
                read_to_chapter(&mut app, 2);
            }

            let spelling = format!("{}/.", shelf.sci_fi().display());
            let mut app = shelf.launch_spelled(&spelling, &shelf.sci_fi(), false);
            let listed = app.book_manager.get_books()[0].path.clone();
            assert_ne!(listed, shelf.sci_fi_book().to_str().unwrap());
            open(&mut app, Path::new(&listed));

            assert_eq!(app.current_chapter(), Some(2));
        }

        #[test]
        fn position_saved_by_a_launch_inside_the_folder_is_restored_through_navigation() {
            let shelf = Shelf::new();
            {
                let spelling = format!("{}/.", shelf.sci_fi().display());
                let mut app = shelf.launch_spelled(&spelling, &shelf.sci_fi(), false);
                let listed = app.book_manager.get_books()[0].path.clone();
                open(&mut app, Path::new(&listed));
                read_to_chapter(&mut app, 2);
            }

            let mut app = shelf.launch(&shelf.lib, false);
            enter(&mut app, &shelf.sci_fi());
            open(&mut app, &shelf.sci_fi_book());

            assert_eq!(app.current_chapter(), Some(2));
        }

        #[test]
        fn open_book_stays_in_its_library_while_other_folders_are_browsed() {
            let shelf = Shelf::new();
            let mut app = shelf.launch(&shelf.lib, false);
            open(&mut app, &shelf.root_book());

            enter(&mut app, &shelf.sci_fi());
            read_to_chapter(&mut app, 1);

            assert_eq!(
                app.home_bookmarks().file_path(),
                shelf.paths(&shelf.sci_fi()).bookmarks_file.to_str(),
                "the folder shown in the list is the home library"
            );
            assert_eq!(
                saved_chapter(&shelf.bookmarks(&shelf.lib), &shelf.root_book()),
                Some(1),
                "the open book keeps writing to the library it was opened in"
            );
            assert!(
                shelf.bookmarks(&shelf.sci_fi()).get_most_recent().is_none(),
                "browsing a folder must not record the open book there"
            );

            enter(&mut app, &shelf.lib);
            read_to_chapter(&mut app, 2);

            assert!(
                app.current_context_override.is_none(),
                "back in its own library the open book needs no override"
            );
            assert_eq!(
                saved_chapter(&shelf.bookmarks(&shelf.lib), &shelf.root_book()),
                Some(2)
            );
        }

        #[test]
        fn history_entry_recorded_under_another_spelling_still_opens() {
            let shelf = Shelf::new();
            let recorded_as = {
                let spelling = format!("{}/.", shelf.sci_fi().display());
                let mut app = shelf.launch_spelled(&spelling, &shelf.sci_fi(), false);
                let listed = app.book_manager.get_books()[0].path.clone();
                open(&mut app, Path::new(&listed));
                app.save_bookmark_with_throttle(true);
                listed
            };
            assert_ne!(recorded_as, shelf.sci_fi_book().to_str().unwrap());

            let mut app = shelf.launch(&shelf.lib, false);
            enter(&mut app, &shelf.sci_fi());
            app.handle_reading_history_action(ReadingHistoryAction::OpenBook { path: recorded_as });

            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                shelf.sci_fi_book().to_str()
            );
        }

        #[test]
        fn startup_resumes_the_latest_book_from_a_folder_library() {
            let shelf = Shelf::new();
            {
                let mut app = shelf.launch(&shelf.lib, false);
                open(&mut app, &shelf.root_book());
                enter(&mut app, &shelf.sci_fi());
                open(&mut app, &shelf.sci_fi_book());
                app.save_bookmark_with_throttle(true);
            }

            let app = shelf.launch(&shelf.lib, true);

            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                shelf.sci_fi_book().to_str()
            );
            assert_eq!(
                app.book_manager.get_books()[0].path,
                shelf.lib.to_str().unwrap(),
                "the folder is shown, with the way back to the root on top"
            );
            assert_eq!(
                app.home_bookmarks().file_path(),
                shelf.paths(&shelf.sci_fi()).bookmarks_file.to_str()
            );
        }

        #[test]
        fn startup_resumes_the_root_book_when_it_was_read_last() {
            let shelf = Shelf::new();
            {
                let mut app = shelf.launch(&shelf.lib, false);
                enter(&mut app, &shelf.sci_fi());
                open(&mut app, &shelf.sci_fi_book());
                enter(&mut app, &shelf.lib);
                open(&mut app, &shelf.root_book());
                app.save_bookmark_with_throttle(true);
            }

            let app = shelf.launch(&shelf.lib, true);

            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                shelf.root_book().to_str()
            );
            assert_eq!(
                app.book_manager.current_directory(),
                shelf.lib.to_str().unwrap()
            );
        }

        #[test]
        fn library_read_only_inside_folders_is_not_a_first_launch() {
            let shelf = Shelf::new();
            {
                let mut app = shelf.launch(&shelf.lib, false);
                enter(&mut app, &shelf.sci_fi());
                open(&mut app, &shelf.sci_fi_book());
                app.save_bookmark_with_throttle(true);
            }

            let app = shelf.launch(&shelf.lib, true);

            assert!(
                app.help_popup.is_none(),
                "the first-launch help must not greet a returning reader"
            );
            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                shelf.sci_fi_book().to_str()
            );
        }

        fn selected_row(app: &App) -> String {
            let selected = app.navigation_panel.book_list.selected;
            app.book_manager.get_books()[selected].display_name.clone()
        }

        fn enter_row(app: &mut App, display_name: &str) {
            let row = app
                .book_manager
                .get_books()
                .into_iter()
                .find(|entry| entry.display_name == display_name)
                .unwrap_or_else(|| panic!("setup: no row {display_name}"));
            app.handle_navigation_panel_action(NavigationPanelAction::NavigateToDir {
                dir_path: row.path,
            });
        }

        #[test]
        fn going_back_puts_the_cursor_on_the_folder_just_left() {
            let shelf = Shelf::new();
            std::fs::create_dir_all(shelf.sci_fi().join("space-opera")).unwrap();
            let spelling = format!("{}/.", shelf.lib.display());
            let mut app = shelf.launch_spelled(&spelling, &shelf.lib, false);

            enter_row(&mut app, "sci-fi/");
            assert_eq!(selected_row(&app), "← Go Back");
            enter_row(&mut app, "space-opera/");

            enter_row(&mut app, "← Go Back");
            assert_eq!(selected_row(&app), "space-opera/");

            enter_row(&mut app, "← Go Back");
            assert_eq!(selected_row(&app), "sci-fi/");
        }

        fn lists_folders(app: &App) -> bool {
            app.book_manager
                .get_books()
                .iter()
                .any(|entry| entry.format == BookFormat::Dir)
        }

        #[test]
        fn folders_stay_hidden_until_the_setting_is_on() {
            let shelf = Shelf::new();
            {
                let mut app = shelf.launch(&shelf.lib, false);
                assert!(lists_folders(&app));
                enter(&mut app, &shelf.sci_fi());
                open(&mut app, &shelf.sci_fi_book());
                app.save_bookmark_with_throttle(true);
            }

            let lib = shelf.lib.to_str().unwrap();
            let app = shelf.launch_with(lib, &shelf.lib, true, false);

            assert!(!lists_folders(&app));
            assert_eq!(
                app.navigation_panel.current_book_path, None,
                "a book inside a hidden folder must not be resumed"
            );
            assert_eq!(app.book_manager.current_directory(), lib);
        }

        #[test]
        fn hiding_folders_returns_the_list_to_the_root() {
            let shelf = Shelf::new();
            let mut app = shelf.launch(&shelf.lib, false);
            enter(&mut app, &shelf.sci_fi());

            app.settings
                .update(|settings| settings.show_folders = false);
            app.handle_settings_action(SettingsAction::FoldersChanged);

            assert_eq!(
                app.book_manager.current_directory(),
                shelf.lib.to_str().unwrap()
            );
            assert!(
                app.navigation_panel
                    .book_list
                    .find_book_index_by_path(shelf.root_book().to_str().unwrap())
                    .is_some(),
                "the book list shows the root again"
            );
            assert!(!lists_folders(&app));
            assert_eq!(
                app.home_bookmarks().file_path(),
                shelf.paths(&shelf.lib).bookmarks_file.to_str()
            );
        }
    }

    mod epub_bundles {
        use super::*;
        use crate::navigation_panel::NavigationPanelAction;

        /// An EPUB unpacked into a directory named `*.epub`, the way Apple
        /// Books exports one.
        fn unpacked_epub(parent: &Path, name: &str) -> PathBuf {
            let packed = parent.join("packed.tmp");
            create_fake_epub_file(
                &packed,
                &FakeBookConfig {
                    title: "Bundle".to_string(),
                    chapter_count: 2,
                    words_per_chapter: 30,
                },
            )
            .unwrap();
            let bundle = parent.join(name);
            zip::ZipArchive::new(std::fs::File::open(&packed).unwrap())
                .unwrap()
                .extract(&bundle)
                .unwrap();
            std::fs::remove_file(packed).unwrap();
            bundle
        }

        fn app_on(dir: &tempfile::TempDir, lib: &Path) -> App {
            App::new_with_config(
                Some(lib.to_str().unwrap()),
                Some("/dev/null"),
                false,
                Some(&dir.path().join("comments")),
                Some(dir.path().join("images")),
            )
        }

        #[test]
        fn bundle_opens_from_the_book_list() {
            let dir = tempfile::TempDir::new().unwrap();
            let lib = dir.path().join("lib");
            std::fs::create_dir_all(lib.join("plain-folder")).unwrap();
            let bundle = unpacked_epub(&lib, "Exported From Books.epub");
            let mut app = app_on(&dir, &lib);

            let rows = app.book_manager.get_books();
            assert_eq!(
                rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(),
                [bundle.to_str().unwrap()],
                "with folders hidden the bundle is the only row"
            );
            app.handle_navigation_panel_action(NavigationPanelAction::SelectBook {
                book_path: rows[0].path.clone(),
            });

            assert_eq!(
                app.navigation_panel.current_book_path.as_deref(),
                bundle.to_str()
            );
            assert!(
                app.current_book.is_some(),
                "the bundle is loaded as an EPUB"
            );
        }

        #[test]
        fn plain_folder_is_not_opened_as_a_book() {
            let dir = tempfile::TempDir::new().unwrap();
            let lib = dir.path().join("lib");
            let folder = lib.join("plain-folder");
            std::fs::create_dir_all(&folder).unwrap();
            let mut app = app_on(&dir, &lib);

            let opened = app.open_book_for_reading_by_path(folder.to_str().unwrap(), None);

            assert!(opened.is_err());
            assert_eq!(app.navigation_panel.current_book_path, None);
        }
    }
}
