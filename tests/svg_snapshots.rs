use bookokrat::annotations::HighlightColor;
use bookokrat::comments::{AnnotationBody, Comment, CommentTarget};
use bookokrat::main_app::{ChapterDirection, FPSCounter, OpenPosition};
use bookokrat::settings::{RuntimeSettings, Settings};
use bookokrat::simple_fake_books::FakeBookConfig;
use bookokrat::test_utils::test_helpers::{
    create_test_app_with_custom_fake_books, create_test_terminal,
};
use bookokrat::theme::set_theme_by_index;
// SVG snapshot tests using snapbox
use bookokrat::{App, FocusedPanel, MainPanel};
use chrono::{TimeZone, Utc};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::style::Modifier;
use serial_test::{parallel, serial};
use std::sync::Once;
use tempfile::TempDir;

mod snapshot_assertions;
mod svg_generation;
mod test_report;
use snapshot_assertions::assert_svg_snapshot;
use svg_generation::terminal_to_svg;

static INIT: Once = Once::new();

type AnnotationTerminal = ratatui::Terminal<ratatui::backend::TestBackend>;
type AnnotationReader = bookokrat::markdown_text_reader::MarkdownTextReader;

const GLOSS_HTML: &str = "<p>Learning a language means meeting many unfamiliar words, and a book quickly fills up with glosses written between the lines.</p><p>Hidden notes keep the page readable while an underline still marks every annotated word.</p>";

fn annotation_reader_fixture(
    html: &str,
    inline: bool,
    width: u16,
    height: u16,
) -> (AnnotationReader, AnnotationTerminal, TempDir) {
    use bookokrat::comments::BookComments;
    use std::sync::{Arc, Mutex};
    let dir = TempDir::new().unwrap();
    let comments =
        BookComments::new(&dir.path().join("annotations.epub"), Some(dir.path())).unwrap();
    let settings = RuntimeSettings::in_memory(Settings {
        show_inline_annotations: inline,
        ..Settings::default()
    });
    let mut reader = AnnotationReader::new_without_image_support(settings);
    reader.set_book_comments(Arc::new(Mutex::new(comments)));
    reader.set_content_from_string(html, None);
    reader.set_current_chapter_file(Some("chapter.xhtml".into()));
    let mut terminal = create_test_terminal(width, height);
    draw_annotation_reader(&mut reader, &mut terminal, false);
    (reader, terminal, dir)
}

fn draw_annotation_reader(
    reader: &mut AnnotationReader,
    terminal: &mut AnnotationTerminal,
    zen: bool,
) -> String {
    terminal
        .draw(|f| {
            // App::draw paints the theme background before the reader.
            f.render_widget(
                ratatui::widgets::Block::default().style(
                    ratatui::style::Style::default()
                        .bg(bookokrat::theme::theme_background_for(false)),
                ),
                f.area(),
            );
            reader.render(
                f,
                f.area(),
                0,
                1,
                bookokrat::theme::current_theme(),
                true,
                zen,
                false,
            );
        })
        .unwrap();
    terminal_to_svg(terminal)
}

fn add_reader_annotation(reader: &mut AnnotationReader, needle: &str, body: &str) -> Comment {
    let (sl, sc, el, ec) = selection_for_text(
        reader.testing_rendered_lines(),
        needle,
        needle.chars().count(),
    );
    let target = reader
        .testing_comment_target_for_selection(sl, sc, el, ec)
        .unwrap();
    let comment = Comment::new(
        "chapter.xhtml".into(),
        target,
        body.into(),
        Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap(),
    );
    reader
        .get_comments()
        .lock()
        .unwrap()
        .add_comment(comment.clone())
        .unwrap();
    reader.rebuild_chapter_comments();
    reader.invalidate_render_cache();
    comment
}

fn cursor_on(reader: &mut AnnotationReader, needle: &str) {
    let (line, column, _, _) = selection_for_text(reader.testing_rendered_lines(), needle, 1);
    reader.update_normal_mode_cursor(line, column);
}

fn assert_annotation_svg(svg: String, name: &str) {
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(format!("tests/snapshots/debug_{name}.svg"), &svg).unwrap();
    let test_name = format!("test_{name}_svg");
    assert_svg_snapshot(
        svg,
        std::path::Path::new(&format!("tests/snapshots/{name}.svg")),
        &test_name,
        create_test_failure_handler(&test_name),
    );
}

fn screen_text(terminal: &AnnotationTerminal) -> String {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer.cell((x, y)).unwrap().symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
#[parallel]
fn test_annotations_hidden_svg() {
    ensure_test_report_initialized();
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(GLOSS_HTML, false, 80, 14);
    add_reader_annotation(&mut reader, "unfamiliar", "незнакомый: not known before");
    add_reader_annotation(&mut reader, "glosses", "short translations next to a word");
    let svg = draw_annotation_reader(&mut reader, &mut terminal, false);
    assert!(!screen_text(&terminal).contains("незнакомый"));
    assert_eq!(
        count_underlined_chars_in_needle(reader.testing_rendered_lines(), "unfamiliar"),
        "unfamiliar".len()
    );
    assert_annotation_svg(svg, "annotations_hidden");
}

#[test]
#[parallel]
fn test_annotation_peek_svg() {
    ensure_test_report_initialized();
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(GLOSS_HTML, false, 80, 14);
    add_reader_annotation(&mut reader, "unfamiliar", "незнакомый: not known before");
    add_reader_annotation(&mut reader, "glosses", "short translations next to a word");
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    cursor_on(&mut reader, "unfamiliar");
    assert!(reader.open_annotation_peek());
    let svg = draw_annotation_reader(&mut reader, &mut terminal, false);
    assert_annotation_svg(svg, "annotation_peek");
}

#[test]
#[parallel]
fn test_annotation_peek_above_truncated_svg() {
    ensure_test_report_initialized();
    let html = (0..6)
        .map(|n| format!("<p>Paragraph {n} keeps the reader busy with ordinary prose.</p>"))
        .collect::<String>()
        + "<p>The last line holds a rocky word.</p>";
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(&html, false, 70, 20);
    let note = (1..=20)
        .map(|n| format!("line {n} of a long note"))
        .collect::<Vec<_>>()
        .join("\n");
    add_reader_annotation(&mut reader, "rocky", &note);
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    cursor_on(&mut reader, "rocky");
    assert!(reader.open_annotation_peek());
    let svg = draw_annotation_reader(&mut reader, &mut terminal, false);
    let screen = screen_text(&terminal);
    assert!(screen.contains("line 1 of a long note"), "{screen}");
    assert!(screen.contains("lines · Space+a"), "{screen}");
    let (_, word_y) = screen_position_of(&terminal, "rocky word");
    let (_, note_y) = screen_position_of(&terminal, "line 1 of a long note");
    assert!(note_y < word_y, "the roomier side is above:\n{screen}");
    assert_annotation_svg(svg, "annotation_peek_above_truncated");
}

#[test]
#[parallel]
fn test_annotation_peek_overlapping_notes_svg() {
    ensure_test_report_initialized();
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(GLOSS_HTML, false, 80, 16);
    add_reader_annotation(&mut reader, "many unfamiliar words", "a phrase-level note");
    add_reader_annotation(&mut reader, "unfamiliar", "a word-level note");
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    cursor_on(&mut reader, "unfamiliar");
    assert!(reader.open_annotation_peek());
    let svg = draw_annotation_reader(&mut reader, &mut terminal, false);
    let screen = screen_text(&terminal);
    assert!(screen.contains("a phrase-level note") && screen.contains("a word-level note"));
    assert_annotation_svg(svg, "annotation_peek_overlapping_notes");
}

#[test]
#[parallel]
fn test_annotation_peek_dual_column_svg() {
    ensure_test_report_initialized();
    let mut html = (0..8)
        .map(|n| format!("<p>Paragraph {n} with some words.</p>"))
        .collect::<String>();
    html.push_str("<p>alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.</p>");
    let (mut reader, _, _dir) = annotation_reader_fixture(&html, false, 100, 32);
    add_reader_annotation(&mut reader, "beta", "Translation");
    reader.set_dual_columns(true);
    reader.set_justify_text(true);
    reader.set_margin(1);
    let mut terminal = create_test_terminal(150, 18);
    draw_annotation_reader(&mut reader, &mut terminal, true);
    assert!(reader.is_dual_active());
    let (x, y) = screen_position_of(&terminal, "beta");
    assert!(x > 75, "beta should land in the right column");
    reader.handle_mouse_down(x, y);
    reader.handle_mouse_drag(x + 3, y);
    reader.handle_mouse_up(x + 3, y);
    assert!(reader.open_annotation_peek());
    let svg = draw_annotation_reader(&mut reader, &mut terminal, true);
    assert!(screen_text(&terminal).contains("Translation"));
    assert_annotation_svg(svg, "annotation_peek_dual_column");
}

#[test]
#[parallel]
fn test_annotation_peek_multiline_passage_svg() {
    ensure_test_report_initialized();
    let html = "<p>Volkswagen promised a return with their new version of the old Beetle in 1998: if you sold your soul in the eighties, here is your chance to buy it back.</p><p>The slogan landed with a generation that had started to question its choices.</p>";
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(html, false, 60, 18);
    let lines = reader.testing_rendered_lines();
    let (start_line, start_col, _, _) = selection_for_text(lines, "if you sold", 1);
    let next_word = lines[start_line + 1]
        .raw_text
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    let (end_line, end_col, _, _) = selection_for_text(lines, &next_word, 1);
    assert_eq!(end_line, start_line + 1, "the passage must wrap");
    let target = reader
        .testing_comment_target_for_selection(
            start_line,
            start_col,
            end_line,
            end_col + next_word.chars().count(),
        )
        .unwrap();
    reader
        .get_comments()
        .lock()
        .unwrap()
        .add_comment(Comment::new(
            "chapter.xhtml".into(),
            target,
            "a note across a line break".into(),
            Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap(),
        ))
        .unwrap();
    reader.rebuild_chapter_comments();
    reader.invalidate_render_cache();
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    cursor_on(&mut reader, "sold");
    assert!(reader.open_annotation_peek());
    let svg = draw_annotation_reader(&mut reader, &mut terminal, false);
    let (sold_x, sold_y) = screen_position_of(&terminal, "if you sold");
    let (_, next_y) = screen_position_of(&terminal, &next_word);
    let (note_x, note_y) = screen_position_of(&terminal, "a note across");
    assert_eq!(
        next_y,
        sold_y + 1,
        "the passage's second line stays visible"
    );
    assert!(note_y > next_y, "the card goes below the whole passage");
    assert_eq!(note_x, sold_x, "card text lines up with the passage start");
    assert_annotation_svg(svg, "annotation_peek_multiline_passage");
}

#[test]
#[parallel]
fn test_annotation_peek_avoids_image_svg() {
    ensure_test_report_initialized();
    let html = (0..4)
        .map(|n| format!("<p>Paragraph {n} sets the scene before the figure.</p>"))
        .collect::<String>()
        + "<p>The figure below shows the pyramid.</p><p><img src=\"pyramid.png\" alt=\"Population pyramid\" width=\"400\" height=\"300\"/></p><p>Text after the figure.</p>";
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(&html, false, 70, 24);
    add_reader_annotation(&mut reader, "pyramid", "a chart of ages by sex");
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    cursor_on(&mut reader, "pyramid");
    assert!(reader.open_annotation_peek());
    let svg = draw_annotation_reader(&mut reader, &mut terminal, false);
    let (_, word_y) = screen_position_of(&terminal, "shows the pyramid");
    let (_, note_y) = screen_position_of(&terminal, "a chart of ages");
    assert!(
        note_y < word_y,
        "with an image right below, the card goes above"
    );
    assert_annotation_svg(svg, "annotation_peek_avoids_image");
}

#[test]
#[parallel]
fn test_annotation_peek_follows_cursor() {
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(GLOSS_HTML, false, 80, 14);
    add_reader_annotation(&mut reader, "unfamiliar", "note");
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();

    cursor_on(&mut reader, "many");
    assert!(!reader.toggle_annotation_peek(), "plain text has no note");

    cursor_on(&mut reader, "unfamiliar");
    assert!(reader.toggle_annotation_peek());
    reader.normal_mode_right();
    draw_annotation_reader(&mut reader, &mut terminal, false);
    assert!(reader.is_annotation_peek_open(), "still inside the word");

    let (line, column, _, end) =
        selection_for_text(reader.testing_rendered_lines(), "unfamiliar", 10);
    reader.update_normal_mode_cursor(line, end);
    draw_annotation_reader(&mut reader, &mut terminal, false);
    assert!(!reader.is_annotation_peek_open(), "range end is exclusive");

    reader.update_normal_mode_cursor(line, column);
    assert!(reader.toggle_annotation_peek());
    assert!(reader.toggle_annotation_peek(), "second press closes");
    assert!(!reader.is_annotation_peek_open());

    assert!(reader.open_annotation_peek());
    reader.set_current_chapter_file(Some("other.xhtml".into()));
    assert!(!reader.is_annotation_peek_open());
}

#[test]
#[parallel]
fn test_annotation_peek_block_scopes() {
    let html = "<p>кейіпкерімен шығарма оқиға</p><section><p>nested words</p></section><ul><li>outer<ul><li>inner words</li></ul></li></ul><blockquote><p>quoted words</p></blockquote><dl><dt>term</dt><dd>definition words</dd></dl><pre>let value = 1;\nlet other = 2;</pre>";
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(html, false, 100, 32);
    let needles = [
        "кейіпкерімен",
        "шығарма",
        "nested",
        "inner",
        "quoted",
        "definition",
        "let value",
    ];
    for needle in needles {
        add_reader_annotation(&mut reader, needle, &format!("note for {needle}"));
    }
    let storage = reader.get_comments().lock().unwrap().file_path.clone();
    let stored = std::fs::read(&storage).unwrap();
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    for needle in needles {
        cursor_on(&mut reader, needle);
        assert!(reader.open_annotation_peek(), "{needle}");
        draw_annotation_reader(&mut reader, &mut terminal, false);
        assert!(
            screen_text(&terminal).contains(&format!("note for {needle}")),
            "{needle}"
        );
        reader.close_annotation_peek();
    }
    cursor_on(&mut reader, "outer");
    assert!(
        !reader.open_annotation_peek(),
        "a nested list note must not match its parent item"
    );
    assert_eq!(stored, std::fs::read(storage).unwrap());
}

#[test]
#[parallel]
fn test_annotation_peek_on_click() {
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(GLOSS_HTML, false, 80, 14);
    add_reader_annotation(&mut reader, "unfamiliar", "note");
    draw_annotation_reader(&mut reader, &mut terminal, false);
    let (x, y) = screen_position_of(&terminal, "unfamiliar");
    reader.handle_mouse_down(x + 2, y);
    reader.handle_mouse_up(x + 2, y);
    assert!(reader.is_annotation_peek_open());
    draw_annotation_reader(&mut reader, &mut terminal, false);
    assert!(reader.is_annotation_peek_open(), "a click peek stays open");

    let (x_plain, y_plain) = screen_position_of(&terminal, "Learning");
    reader.handle_mouse_down(x_plain, y_plain);
    reader.handle_mouse_up(x_plain, y_plain);
    assert!(!reader.is_annotation_peek_open());

    reader.set_show_inline_annotations(true);
    draw_annotation_reader(&mut reader, &mut terminal, false);
    let (x, y) = screen_position_of(&terminal, "unfamiliar");
    reader.handle_mouse_down(x, y);
    reader.handle_mouse_up(x, y);
    assert!(
        !reader.is_annotation_peek_open(),
        "inline bodies are already visible"
    );
}

#[test]
#[parallel]
fn test_inline_annotations_toggle_keeps_cursor_and_storage() {
    let (mut reader, mut terminal, _dir) = annotation_reader_fixture(
        "<p>first words</p><p>second paragraph with more words</p><p>last paragraph</p>",
        true,
        100,
        32,
    );
    add_reader_annotation(&mut reader, "first", "on the first paragraph");
    reader
        .get_comments()
        .lock()
        .unwrap()
        .add_comment(Comment::new(
            "chapter.xhtml".into(),
            CommentTarget::paragraph(2, None),
            "legacy whole-paragraph note".into(),
            Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap(),
        ))
        .unwrap();
    reader.rebuild_chapter_comments();
    reader.invalidate_render_cache();
    let shown = draw_annotation_reader(&mut reader, &mut terminal, false);
    let storage = reader.get_comments().lock().unwrap().file_path.clone();
    let stored = std::fs::read(&storage).unwrap();
    let lines_shown = reader.testing_rendered_lines().len();

    reader.toggle_normal_mode();
    cursor_on(&mut reader, "more words");
    reader.enter_visual_mode(bookokrat::markdown_text_reader::VisualMode::CharacterWise);
    for _ in 0..3 {
        reader.normal_mode_right();
    }
    assert!(!reader.toggle_inline_annotations());
    draw_annotation_reader(&mut reader, &mut terminal, false);
    assert!(reader.testing_rendered_lines().len() < lines_shown);
    assert!(!screen_text(&terminal).contains("on the first paragraph"));
    assert_eq!(
        reader.get_visual_selection_range(),
        Some(selection_for_text(
            reader.testing_rendered_lines(),
            "more words",
            4
        )),
        "the selection follows its text through the reflow"
    );
    reader.exit_visual_mode();
    assert!(
        count_underlined_chars_in_needle(reader.testing_rendered_lines(), "last paragraph") > 0,
        "a hidden legacy note underlines its whole paragraph"
    );

    reader.toggle_normal_mode();
    assert!(reader.toggle_inline_annotations());
    assert_eq!(
        shown,
        draw_annotation_reader(&mut reader, &mut terminal, false)
    );
    assert_eq!(stored, std::fs::read(storage).unwrap());
}

#[test]
#[parallel]
fn test_annotation_peek_keyboard_flow() {
    use crossterm::event::KeyCode;
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("peek.html"),
        "<p>alpha beta gamma delta</p>",
    )
    .unwrap();
    let comments_dir = TempDir::new().unwrap();
    let mut app = App::new_with_config_and_settings(
        Some(dir.path().to_str().unwrap()),
        Some("/dev/null"),
        false,
        Some(comments_dir.path()),
        None,
        RuntimeSettings::in_memory(Settings {
            show_inline_annotations: false,
            ..Settings::default()
        }),
    );
    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);
    let mut terminal = create_test_terminal(100, 30);
    let mut draw = |app: &mut App| {
        terminal
            .draw(|f| app.draw(f, &create_test_fps_counter()))
            .unwrap();
    };
    draw(&mut app);
    let chapter = app.testing_current_chapter_file().unwrap();
    for (needle, body) in [("alpha", "first note"), ("gamma", "second note")] {
        let (sl, sc, el, ec) =
            selection_for_text(app.testing_rendered_lines(), needle, needle.chars().count());
        let target = app
            .testing_comment_target_for_selection(sl, sc, el, ec)
            .unwrap();
        app.testing_add_comment(Comment::new(
            chapter.clone(),
            target,
            body.into(),
            Utc::now(),
        ));
    }
    draw(&mut app);

    for ch in "ngg0K".chars() {
        app.press_key(KeyCode::Char(ch));
    }
    assert!(app.text_reader().is_annotation_peek_open());
    app.press_key(KeyCode::Esc);
    assert!(!app.text_reader().is_annotation_peek_open());
    assert!(
        app.text_reader().is_normal_mode_active(),
        "Esc only closes the peek"
    );

    for ch in " k".chars() {
        app.press_key(KeyCode::Char(ch));
    }
    assert!(app.text_reader().is_annotation_peek_open());
    app.press_key(KeyCode::Char('w'));
    draw(&mut app);
    assert!(!app.text_reader().is_annotation_peek_open());
    app.press_key(KeyCode::Char('K'));
    assert_eq!(
        app.text_reader().testing_hud_message(),
        Some("No annotation under the cursor")
    );

    for ch in "wvea".chars() {
        app.press_key(KeyCode::Char(ch));
    }
    assert!(app.text_reader().is_comment_input_active());
    for ch in " edited".chars() {
        app.press_key(KeyCode::Char(ch));
    }
    app.press_key(KeyCode::Esc);
    let comments = app.text_reader().get_comments();
    let all = comments.lock().unwrap().get_all_comments().to_vec();
    assert_eq!(all.len(), 2, "editing a hidden note must not add a new one");
    assert!(all.iter().any(|c| c.content == "second note edited"));

    for ch in " i".chars() {
        app.press_key(KeyCode::Char(ch));
    }
    assert!(app.settings_snapshot().show_inline_annotations);
    draw(&mut app);
    assert!(svg_text_contains(
        &terminal_to_svg(&terminal),
        "second note edited"
    ));
}

#[test]
#[parallel]
fn test_annotation_peek_tiny_viewports() {
    let (mut reader, mut terminal, _dir) =
        annotation_reader_fixture("<p>alpha beta</p>", false, 80, 14);
    add_reader_annotation(
        &mut reader,
        "alpha",
        &"a long line of note text ".repeat(40),
    );
    draw_annotation_reader(&mut reader, &mut terminal, false);
    reader.toggle_normal_mode();
    cursor_on(&mut reader, "alpha");
    for (width, height) in [(32, 8), (8, 4), (3, 3)] {
        let mut small = create_test_terminal(width, height);
        reader.open_annotation_peek();
        draw_annotation_reader(&mut reader, &mut small, true);
    }
}

fn svg_text_contains(svg: &str, needle: &str) -> bool {
    roxmltree::Document::parse(svg)
        .unwrap()
        .descendants()
        .filter(|node| node.is_text() && node.parent().is_some_and(|p| p.has_tag_name("tspan")))
        .filter_map(|node| node.text())
        .collect::<String>()
        .contains(needle)
}

fn ensure_test_report_initialized() {
    INIT.call_once(|| {
        test_report::init_test_report();
    });
}

fn create_test_app_isolated() -> (App, TempDir) {
    set_theme_by_index(0);
    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config_and_settings(
        Some("tests/testdata"),
        Some("/dev/null"),
        false,
        Some(comments_dir.path()),
        None,
        RuntimeSettings::in_memory(Settings::default()),
    );
    // Force graphics support so PDFs show up regardless of sandbox env vars.
    app.book_manager.supports_graphics = true;
    app.navigation_panel
        .book_list
        .set_books(app.book_manager.get_books());
    (app, comments_dir)
}

// Helper function to create FPSCounter for tests
fn create_test_fps_counter() -> FPSCounter {
    FPSCounter::new()
}

fn selection_for_text(
    lines: &[bookokrat::markdown_text_reader::RenderedLine],
    needle: &str,
    selection_len: usize,
) -> (usize, usize, usize, usize) {
    for (line_idx, line) in lines.iter().enumerate() {
        if let Some(byte_idx) = line.raw_text.find(needle) {
            let start_col = line.raw_text[..byte_idx].chars().count();
            let end_col = start_col + selection_len.min(needle.chars().count());
            return (line_idx, start_col, line_idx, end_col);
        }
    }

    panic!("could not find selection text: {needle}");
}

fn screen_position_of(
    terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
    needle: &str,
) -> (u16, u16) {
    let buffer = terminal.backend().buffer();
    for y in 0..buffer.area.height {
        let mut row = String::new();
        for x in 0..buffer.area.width {
            row.push_str(buffer.cell((x, y)).unwrap().symbol());
        }
        if let Some(byte_idx) = row.find(needle) {
            let col = row[..byte_idx].chars().count() as u16;
            return (col, y);
        }
    }

    panic!("could not find text on screen: {needle}");
}

/// Helper trait for simpler key event handling in tests
trait TestKeyEventHandler {
    fn press_key(&mut self, key: crossterm::event::KeyCode);
    fn press_key_with_modifiers(
        &mut self,
        key: crossterm::event::KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    );
    fn press_char_times(&mut self, ch: char, times: usize);
}

impl TestKeyEventHandler for App {
    fn press_key(&mut self, key: crossterm::event::KeyCode) {
        self.handle_key_event(crossterm::event::KeyEvent {
            code: key,
            modifiers: crossterm::event::KeyModifiers::empty(),
            kind: crossterm::event::KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        });
    }

    fn press_key_with_modifiers(
        &mut self,
        key: crossterm::event::KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    ) {
        self.handle_key_event(crossterm::event::KeyEvent {
            code: key,
            modifiers,
            kind: crossterm::event::KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        });
    }

    fn press_char_times(&mut self, ch: char, times: usize) {
        for _ in 0..times {
            self.press_key(crossterm::event::KeyCode::Char(ch));
        }
    }
}

/// Helper function to create standard test failure handler
fn create_test_failure_handler(
    test_name: &str,
) -> impl FnOnce(String, String, String, usize, usize, usize, Option<usize>) + '_ {
    move |expected,
          actual,
          _snapshot_path,
          expected_lines,
          actual_lines,
          diff_count,
          first_diff_line| {
        test_report::TestReport::add_failure(test_report::TestFailure {
            test_name: test_name.to_string(),
            expected,
            actual,
            line_stats: test_report::LineStats {
                expected_lines,
                actual_lines,
                diff_count,
                first_diff_line,
            },
        });
    }
}

fn open_test_book(app: &mut App, filename: &str) {
    let path = app
        .book_manager
        .get_books()
        .iter()
        .find(|b| b.path.ends_with(filename))
        .unwrap_or_else(|| panic!("test book {filename} not found in testdata"))
        .path
        .clone();
    let _ = app.open_book_for_reading_by_path(&path, None);
}

fn open_first_book(app: &mut App) {
    let path = app
        .book_manager
        .get_books()
        .first()
        .expect("no books found in test directory")
        .path
        .clone();
    let _ = app.open_book_for_reading_by_path(&path, None);
}

fn open_first_test_book(app: &mut App) {
    open_test_book(app, "digital_frontier.epub");
}

fn seed_sample_comments(app: &mut App) {
    let base_time = Utc.with_ymd_and_hms(2024, 1, 1, 12, 0, 0).unwrap();
    let chapter_a = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "chapter1.xhtml".to_string());

    app.testing_add_comment(Comment {
        id: "seed-comment-1".to_string(),
        chapter_href: chapter_a.clone(),
        target: CommentTarget::paragraph(0, None),
        content: "Launch plan looks solid.".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.testing_add_comment(Comment {
        id: "seed-comment-2".to_string(),
        chapter_href: chapter_a.clone(),
        target: CommentTarget::paragraph(3, None),
        content: "Need to revisit risk section.".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time + chrono::Duration::minutes(5),
        quoted_text: None,
    });

    if app
        .navigate_chapter_relative(ChapterDirection::Next)
        .is_ok()
    {
        if let Some(chapter_b) = app.testing_current_chapter_file() {
            app.testing_add_comment(Comment {
                id: "seed-comment-3".to_string(),
                chapter_href: chapter_b.clone(),
                target: CommentTarget::paragraph(2, None),
                content: "Great anecdote here.".to_string(),
                body: AnnotationBody::Comment,
                updated_at: base_time + chrono::Duration::minutes(10),
                quoted_text: None,
            });
        }
        let _ = app.navigate_chapter_relative(ChapterDirection::Previous);
    }
}

fn open_comments_viewer(app: &mut App) {
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('a'));
}

#[test]
#[parallel]
fn test_fake_books_file_list_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);

    // Test setup constants - make the test parameters visible
    const DIGITAL_FRONTIER_CHAPTERS: usize = 33;

    // Create test books with explicit configuration
    let book_configs = vec![
        FakeBookConfig {
            title: "Digital Frontier".to_string(),
            chapter_count: DIGITAL_FRONTIER_CHAPTERS,
            words_per_chapter: 150,
        },
        FakeBookConfig {
            title: "Seven Chapter Book".to_string(),
            chapter_count: 7,
            words_per_chapter: 200,
        },
    ];

    let (mut app, _temp_manager) = create_test_app_with_custom_fake_books(&book_configs);

    app.press_key(crossterm::event::KeyCode::Enter); // Select first book (Digital Frontier)
    app.press_key(crossterm::event::KeyCode::Tab); // Switch to content view

    app.press_char_times('j', DIGITAL_FRONTIER_CHAPTERS + 1);

    app.press_key(crossterm::event::KeyCode::Enter); // Select first book (Digital Frontier)

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    // Write to debug file
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_fake_books_file_list.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/fake_books_file_list.svg"),
        "test_fake_books_file_list_svg",
        create_test_failure_handler("test_fake_books_file_list_svg"),
    );
}

#[test]
#[parallel]
fn test_comments_viewer_chapter_mode_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 36);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    seed_sample_comments(&mut app);
    open_comments_viewer(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_comments_viewer_chapter_mode.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/comments_viewer_chapter_mode.svg"),
        "test_comments_viewer_chapter_mode_svg",
        create_test_failure_handler("test_comments_viewer_chapter_mode_svg"),
    );
}

#[test]
#[parallel]
fn test_comments_viewer_global_mode_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 36);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    seed_sample_comments(&mut app);
    open_comments_viewer(&mut app);
    app.press_key(crossterm::event::KeyCode::Char('?')); // toggle global search

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_comments_viewer_global_mode.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/comments_viewer_global_mode.svg"),
        "test_comments_viewer_global_mode_svg",
        create_test_failure_handler("test_comments_viewer_global_mode_svg"),
    );
}

#[test]
#[parallel]
fn test_inline_comment_rendering_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);

    let html_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Comment Test</title></head>
<body>
    <h1>My Title</h1>
    <p>First paragraph content here that is long enough to wrap across multiple lines so we can verify that the underline styling works correctly when text spans more than one line in the terminal display.</p>
    <p>Second paragraph without comment.</p>
</body>
</html>"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("comment_test.html");
    std::fs::write(&temp_html_path, html_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    let base_time = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "comment_test.html".to_string());

    // Comment on heading (node 0) - underline "My" (chars 0-2)
    app.testing_add_comment(Comment {
        id: "inline-comment-1".to_string(),
        chapter_href: chapter_href.clone(),
        target: CommentTarget::paragraph(0, Some((0, 2))),
        content: "Title comment here".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    // Comment on first paragraph (node 1) - underline "First paragraph content here that is long" (chars 0-40)
    app.testing_add_comment(Comment {
        id: "inline-comment-2".to_string(),
        chapter_href: chapter_href.clone(),
        target: CommentTarget::paragraph(1, Some((0, 40))),
        content: "Paragraph comment here".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    // Switch to content panel to see the rendered text with comments
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_inline_comment_rendering.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/inline_comment_rendering.svg"),
        "test_inline_comment_rendering_svg",
        create_test_failure_handler("test_inline_comment_rendering_svg"),
    );
}

#[test]
#[parallel]
fn test_section_nested_paragraph_comment_svg() {
    use bookokrat::comments::{BlockAddress, BlockSubtarget, TextSlice};

    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);

    // A `<section>` with a rendered epub:type becomes an EpubBlock that wraps
    // its child paragraphs, so each paragraph is addressed by a nested
    // BlockAddress (node_index of the section + child_path into its content).
    let html_content = r##"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Section Comment Test</title></head>
<body>
    <section epub:type="example">
        <p>First paragraph of the section that simply introduces the topic before the annotated one.</p>
        <p>Second paragraph that is deliberately long so it wraps across more than one line in the terminal, letting us anchor a comment to just the first visual line of this middle paragraph.</p>
        <p>Third and final paragraph that closes out the section after the annotated paragraph.</p>
    </section>
</body>
</html>"##;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("section_comment_test.html");
    std::fs::write(&temp_html_path, html_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    let base_time = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "section_comment_test.html".to_string());

    // Comment on the second paragraph (child index 1) of the section at
    // block 0, underlining the first ~40 chars (its first wrapped line).
    app.testing_add_comment(Comment {
        id: "section-nested-comment".to_string(),
        chapter_href: chapter_href.clone(),
        target: CommentTarget::from_slices(vec![TextSlice::new_at(
            BlockAddress {
                node_index: 0,
                child_path: vec![1],
            },
            BlockSubtarget::Paragraph {
                word_range: Some((0, 40)),
            },
        )]),
        content: "Note on the middle paragraph".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_section_nested_paragraph_comment.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/section_nested_paragraph_comment.svg"),
        "test_section_nested_paragraph_comment_svg",
        create_test_failure_handler("test_section_nested_paragraph_comment_svg"),
    );
}

#[test]
#[parallel]
fn test_list_comment_rendering_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 30);

    let html_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>List Comment Test</title></head>
<body>
    <ul>
        <li>First unordered item</li>
        <li>Second unordered item with comment</li>
    </ul>
    <ol>
        <li>First ordered item</li>
        <li>Second ordered item with comment</li>
    </ol>
    <dl>
        <dt>Term One</dt>
        <dd>Definition for term one</dd>
        <dt>Term Two</dt>
        <dd>Definition for term two with comment</dd>
    </dl>
</body>
</html>"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("list_comment_test.html");
    std::fs::write(&temp_html_path, html_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    let base_time = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "list_comment_test.html".to_string());

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let (ul_start_line, ul_start_col, ul_end_line, ul_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Second unordered item with comment", 15)
    };
    let (ol_start_line, ol_start_col, ol_end_line, ol_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Second ordered item with comment", 12)
    };
    let (def_start_line, def_start_col, def_end_line, def_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Definition for term two with comment", 10)
    };

    // Comment on second item of unordered list (node 0, item_index 1)
    app.testing_add_comment(Comment {
        id: "list-comment-1".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                ul_start_line,
                ul_start_col,
                ul_end_line,
                ul_end_col,
            )
            .expect("missing unordered list comment target"),
        content: "Unordered list comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    // Comment on second item of ordered list (node 1, item_index 1)
    app.testing_add_comment(Comment {
        id: "list-comment-2".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                ol_start_line,
                ol_start_col,
                ol_end_line,
                ol_end_col,
            )
            .expect("missing ordered list comment target"),
        content: "Ordered list comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    // Comment on second definition (node 2, item_index 1, is_term=false)
    app.testing_add_comment(Comment {
        id: "list-comment-3".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                def_start_line,
                def_start_col,
                def_end_line,
                def_end_col,
            )
            .expect("missing definition list comment target"),
        content: "Definition list comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_list_comment_rendering.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/list_comment_rendering.svg"),
        "test_list_comment_rendering_svg",
        create_test_failure_handler("test_list_comment_rendering_svg"),
    );
}

#[test]
#[parallel]
fn test_code_syntax_highlighting_svg() {
    ensure_test_report_initialized();
    let books = TempDir::new().unwrap();
    let html = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Code highlighting</title></head><body>
<p>Python</p>
<pre><code class="language-python">def double(n):
    return n * 2</code></pre>
<p>Rust</p>
<pre data-language="rust">/* This comment
   spans two lines. */
let name = "Rust";</pre>
<p>No language</p>
<pre><code>def double(n):
    return n * 2</code></pre>
<p>Unknown language</p>
<pre><code class="language-madeup">def double(n):
    return n * 2</code></pre>
</body></html>"#;
    std::fs::write(books.path().join("code.html"), html).unwrap();
    bookokrat::simple_fake_books::create_single_chapter_epub(books.path().join("code.epub"), html)
        .unwrap();

    // The same markup should produce identical colors through both book loaders.
    for filename in ["code.html", "code.epub"] {
        let mut terminal = create_test_terminal(44, 24);
        let comments = TempDir::new().unwrap();
        let mut app = App::new_with_config_and_settings(
            Some(books.path().to_str().unwrap()),
            Some("/dev/null"),
            false,
            Some(comments.path()),
            None,
            RuntimeSettings::in_memory(Settings::default()),
        );
        open_test_book(&mut app, filename);
        app.set_zen_mode(true);

        draw_and_snapshot(
            &mut terminal,
            &mut app,
            "code_syntax_highlighting",
            "test_code_syntax_highlighting_svg",
        );
    }
}

#[test]
#[parallel]
fn test_quote_and_code_comment_rendering_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 35);

    let html_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Quote and Code Comment Test</title></head>
<body>
    <blockquote>
        <p>First line of quote</p>
        <p>Second line of quote with comment</p>
        <p>Third line of quote</p>
    </blockquote>
    <pre><code>fn main() {
    println!("Hello");
    let x = 42;
    let y = x + 1;
    println!("{}", y);
}</code></pre>
</body>
</html>"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("quote_code_test.html");
    std::fs::write(&temp_html_path, html_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    let base_time = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "quote_code_test.html".to_string());

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let (quote_start_line, quote_start_col, quote_end_line, quote_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Second line of quote with comment", 10)
    };

    // Comment on second paragraph of quote block (node 0, paragraph_index 1)
    app.testing_add_comment(Comment {
        id: "quote-code-comment-1".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                quote_start_line,
                quote_start_col,
                quote_end_line,
                quote_end_col,
            )
            .expect("missing quote comment target"),
        content: "Quote comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    // Comment on single line in code block (node 1, line 2 only - "let x = 42;")
    app.testing_add_comment(Comment {
        id: "quote-code-comment-2".to_string(),
        chapter_href: chapter_href.clone(),
        target: CommentTarget::code_block(1, (2, 2)),
        content: "Single line code comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    // Comment on multiple lines in code block (node 1, lines 3-4 - "let y" and "println")
    app.testing_add_comment(Comment {
        id: "quote-code-comment-3".to_string(),
        chapter_href: chapter_href.clone(),
        target: CommentTarget::code_block(1, (3, 4)),
        content: "Multi-line code comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_quote_code_comment_rendering.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/quote_code_comment_rendering.svg"),
        "test_quote_and_code_comment_rendering_svg",
        create_test_failure_handler("test_quote_and_code_comment_rendering_svg"),
    );
}

#[test]
#[parallel]
fn test_list_comment_rendering_complex_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 36);

    let html_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>List Comment Test</title></head>
<body>
    <ul>
        <li>Top item one</li>
        <li>Top item two
            <ul>
                <li>Nested item A</li>
                <li>Nested item B with comment</li>
            </ul>
        </li>
        <li>Top item three</li>
    </ul>
    <ul>
        <li>
            <p>First paragraph in list item</p>
            <p>Second paragraph with comment</p>
            <p>Third paragraph plain</p>
        </li>
        <li>
            <p>First paragraph in second item</p>
            <p>Second paragraph spanning comment</p>
            <p>Third paragraph spanning comment</p>
        </li>
    </ul>
</body>
</html>"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("list_comment_complex_test.html");
    std::fs::write(&temp_html_path, html_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    let base_time = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "list_comment_complex_test.html".to_string());

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let (nested_start_line, nested_start_col, nested_end_line, nested_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Nested item B with comment", 10)
    };
    let (second_start_line, second_start_col, second_end_line, second_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Second paragraph with comment", 10)
    };
    let (span_start_line, span_start_col, _span_end_line, _span_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Second paragraph spanning comment", 10)
    };
    let (_span_tail_line, _span_tail_col, span_tail_end_line, span_tail_end_col) = {
        let rendered_lines = app.testing_rendered_lines();
        selection_for_text(rendered_lines, "Third paragraph spanning comment", 10)
    };

    app.testing_add_comment(Comment {
        id: "nested-list-comment-1".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                nested_start_line,
                nested_start_col,
                nested_end_line,
                nested_end_col,
            )
            .expect("missing nested list comment target"),
        content: "Nested list comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.testing_add_comment(Comment {
        id: "nested-list-comment-2".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                second_start_line,
                second_start_col,
                second_end_line,
                second_end_col,
            )
            .expect("missing multiline list item comment target"),
        content: "Second paragraph comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.testing_add_comment(Comment {
        id: "nested-list-comment-3".to_string(),
        chapter_href: chapter_href.clone(),
        target: app
            .testing_comment_target_for_selection(
                span_start_line,
                span_start_col,
                span_tail_end_line,
                span_tail_end_col,
            )
            .expect("missing multiline range comment target"),
        content: "Second and third paragraph comment".to_string(),
        body: AnnotationBody::Comment,
        updated_at: base_time,
        quoted_text: None,
    });

    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_list_comment_rendering_complex.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/list_comment_rendering_complex.svg"),
        "test_list_comment_rendering_complex_svg",
        create_test_failure_handler("test_list_comment_rendering_complex_svg"),
    );
}

#[test]
#[parallel]
fn test_content_view_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Switch to content view

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    // Write to debug file
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_content_view.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/content_view.svg"),
        "test_content_view_svg",
        create_test_failure_handler("test_content_view_svg"),
    );
}

#[test]
#[parallel]
fn test_open_at_chapter_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    let path = app
        .book_manager
        .get_books()
        .iter()
        .find(|b| b.path.ends_with("digital_frontier.epub"))
        .expect("digital_frontier.epub not found")
        .path
        .clone();

    // Open at chapter 3 (0-indexed = 2)
    let _ = app.open_book_for_reading_by_path(&path, Some(OpenPosition::Chapter(2)));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_open_at_chapter.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/open_at_chapter.svg"),
        "test_open_at_chapter_svg",
        create_test_failure_handler("test_open_at_chapter_svg"),
    );
}

#[test]
#[parallel]
fn test_content_scrolling_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book
    open_test_book(&mut app, "digital_frontier.epub");

    // Perform scrolling - 5 lines down
    for _ in 0..5 {
        app.scroll_down();
    }

    // Then half-screen scroll
    let visible_height = terminal.size().unwrap().height.saturating_sub(5) as usize;
    app.scroll_half_screen_down(visible_height);

    // Draw the final state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    // Write to debug file
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_content_scrolling.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/content_scrolling.svg"),
        "test_content_scrolling_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            // Add to test report
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_content_scrolling_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

/// Snapshot of the initial dual-column page grid. Pages are laid out two-up
/// (left = even pages, right = odd pages) within the fixed reader size, so the
/// first row shows the first line of page 0 beside the first line of page 1.
/// The numbered-lines book makes the page split easy to read.
///
/// Serial because it flips the process-wide EPUB column-mode setting.
#[test]
#[serial]
fn test_dual_column_page_grid_svg() {
    ensure_test_report_initialized();

    // Enable the dual-column page grid in this app's isolated runtime settings.
    set_theme_by_index(0);
    let settings = Settings {
        epub_column_mode: bookokrat::settings::EpubColumnMode::Dual,
        ..Settings::default()
    };

    // A single chapter of contiguous, numbered, non-wrapping lines so the
    // two-up layout and the separator are easy to read at a glance.
    let book_dir = TempDir::new().expect("temp book dir");
    let epub_path = book_dir.path().join("numbered.epub");
    bookokrat::simple_fake_books::create_numbered_lines_epub(&epub_path, 200)
        .expect("create numbered epub");

    let comments_dir = TempDir::new().expect("temp comments dir");
    let mut app = App::new_with_config_and_settings(
        Some(book_dir.path().to_str().unwrap()),
        Some("/dev/null"),
        false,
        Some(comments_dir.path()),
        None,
        RuntimeSettings::in_memory(settings),
    );
    app.book_manager.supports_graphics = true;
    app.navigation_panel
        .book_list
        .set_books(app.book_manager.get_books());

    open_test_book(&mut app, "numbered.epub");
    // Zen mode gives the reader the full terminal width, so the two columns
    // definitely activate (the layout needs >= 67 columns of inner width).
    app.set_zen_mode(true);

    let mut terminal = create_test_terminal(100, 30);

    // First draw: the reader latches dual-mode geometry (page height, max vtop)
    // during render, which the line-by-line scroll below depends on.
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_dual_column_page_grid.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/dual_column_page_grid.svg"),
        "test_dual_column_page_grid_svg",
        create_test_failure_handler("test_dual_column_page_grid_svg"),
    );
}

#[test]
#[parallel]
fn test_chapter_title_normal_length_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the 7-chapter test book to get chapter with title
    open_test_book(&mut app, "test_book_7_chapters.epub");
    app.focused_panel = bookokrat::FocusedPanel::Main(bookokrat::MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    // Write to debug file
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_chapter_title_normal.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/chapter_title_normal_length.svg"),
        "test_chapter_title_normal_length_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            // Add to test report
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_chapter_title_normal_length_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_chapter_title_narrow_terminal_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(50, 24); // Narrow terminal
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the 7-chapter test book to get chapter with title
    open_test_book(&mut app, "test_book_7_chapters.epub");

    app.press_key(crossterm::event::KeyCode::Tab); // Switch to content view

    app.press_char_times('j', 1);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    // Write to debug file
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_chapter_title_narrow.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/chapter_title_narrow_terminal.svg"),
        "test_chapter_title_narrow_terminal_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            // Add to test report
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_chapter_title_narrow_terminal_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
#[ignore]
fn test_mouse_scroll_file_list_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Ensure we're in file list mode

    // Simulate mouse scroll down in file list - should move selection down
    let mouse_event = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply mouse scroll event in file list
    app.handle_and_drain_mouse_events(mouse_event, None);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_mouse_scroll_file_list.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/mouse_scroll_file_list.svg"),
        "test_mouse_scroll_file_list_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_mouse_scroll_file_list_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_mouse_scroll_bounds_checking_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // Scroll to the bottom first using keyboard
    for _ in 0..50 {
        app.scroll_down();
    }

    // Now try excessive mouse scrolling at the bottom - this used to cause CPU spike
    let mouse_event = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 50,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply many scroll down events to test bounds checking
    for _ in 0..20 {
        app.handle_and_drain_mouse_events(mouse_event, None);
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_mouse_bounds_check.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/mouse_scroll_bounds_checking.svg"),
        "test_mouse_scroll_bounds_checking_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_mouse_scroll_bounds_checking_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_mouse_event_batching_svg() {
    use bookokrat::event_source::{EventSource, SimulatedEventSource};

    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // Create a simulated event source with many rapid scroll events
    let events = vec![
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
    ];

    let mut event_source = SimulatedEventSource::new(events);

    // Test batching - read first event and let it batch the rest
    if event_source
        .poll(std::time::Duration::from_millis(0))
        .unwrap()
    {
        let first_event = event_source.read().unwrap();
        if let crossterm::event::Event::Mouse(mouse_event) = first_event {
            app.handle_and_drain_mouse_events(mouse_event, Some(&mut event_source));
        }
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_mouse_batching.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/mouse_event_batching.svg"),
        "test_mouse_event_batching_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_mouse_event_batching_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_horizontal_scroll_handling_svg() {
    use bookokrat::event_source::{EventSource, SimulatedEventSource};

    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // Create a simulated event source with many rapid horizontal scroll events
    // This simulates the "5 log scrolls" that cause freezing
    let events = vec![
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
    ];

    let mut event_source = SimulatedEventSource::new(events);

    // Test horizontal scroll handling - should not cause freezing
    while event_source
        .poll(std::time::Duration::from_millis(0))
        .unwrap()
    {
        let event = event_source.read().unwrap();
        if let crossterm::event::Event::Mouse(mouse_event) = event {
            app.handle_and_drain_mouse_events(mouse_event, Some(&mut event_source));
        }
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_horizontal_scroll.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/horizontal_scroll_handling.svg"),
        "test_horizontal_scroll_handling_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_horizontal_scroll_handling_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_edge_case_mouse_coordinates_svg() {
    use bookokrat::event_source::{EventSource, SimulatedEventSource};

    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // Create a simulated event source with edge case coordinates that would trigger crossterm overflow bug
    let events = vec![
        // Edge case coordinates that trigger the crossterm overflow bug
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 0, // This causes the overflow in crossterm
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 0, // This also causes the overflow in crossterm
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollLeft,
            column: 65535, // Max u16 value
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
        // Valid coordinates that should work
        crossterm::event::Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: 50,
            row: 15,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
    ];

    let mut event_source = SimulatedEventSource::new(events);

    // Test edge case coordinate handling - should not panic or freeze
    while event_source
        .poll(std::time::Duration::from_millis(0))
        .unwrap()
    {
        let event = event_source.read().unwrap();
        if let crossterm::event::Event::Mouse(mouse_event) = event {
            app.handle_and_drain_mouse_events(mouse_event, Some(&mut event_source));
        }
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_edge_case_coordinates.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/edge_case_mouse_coordinates.svg"),
        "test_edge_case_mouse_coordinates_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_edge_case_mouse_coordinates_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_text_selection_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Simulate text selection: mouse down, drag, mouse up
    // Use coordinates starting from the left margin to test margin selection
    let mouse_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 31, // Click just inside content area (col 30 is the border)
        row: 10,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 70, // Drag to select text
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 70,
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply the mouse events
    app.handle_and_drain_mouse_events(mouse_down, None);
    app.handle_and_drain_mouse_events(mouse_drag, None);
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Redraw to show the selection
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_text_selection.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/text_selection.svg"),
        "test_text_selection_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_text_selection_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_text_selection_with_auto_scroll_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Start selection in the middle of the screen
    let mouse_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Drag beyond the bottom of the content area to trigger auto-scroll
    let mouse_drag_beyond_bottom = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 60,
        row: 35, // Beyond the content area height
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 60,
        row: 35,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply the mouse events to test auto-scroll
    app.handle_and_drain_mouse_events(mouse_down, None);
    app.handle_and_drain_mouse_events(mouse_drag_beyond_bottom, None);
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Redraw to show the selection and scroll state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_text_selection_auto_scroll.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/text_selection_auto_scroll.svg"),
        "test_text_selection_with_auto_scroll_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_text_selection_with_auto_scroll_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_continuous_auto_scroll_down_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let initial_scroll_offset = app.get_scroll_offset();

    // Start selection in the middle of the screen
    let mouse_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_down, None);

    // Simulate continuous dragging beyond bottom - should keep scrolling
    let mouse_drag_beyond_bottom = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 60,
        row: 35, // Beyond the content area height
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply multiple drag events to simulate continuous scrolling
    let mut scroll_offsets = Vec::new();
    for i in 0..10 {
        app.handle_and_drain_mouse_events(mouse_drag_beyond_bottom, None);
        scroll_offsets.push(app.get_scroll_offset());
        // Each drag should continue scrolling until we hit the bottom
        if i > 0 {
            // Verify that scrolling continues (offset increases or stays at max)
            assert!(
                scroll_offsets[i] >= scroll_offsets[i - 1],
                "Auto-scroll stopped prematurely at iteration {}: offset {} -> {}",
                i,
                scroll_offsets[i - 1],
                scroll_offsets[i]
            );
        }
    }

    // The scroll offset should have increased significantly from initial
    assert!(
        app.get_scroll_offset() > initial_scroll_offset,
        "Auto-scroll should have moved from initial offset {} to {}",
        initial_scroll_offset,
        app.get_scroll_offset()
    );

    // End selection
    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 60,
        row: 35,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Redraw to show final state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_continuous_auto_scroll_down.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/continuous_auto_scroll_down.svg"),
        "test_continuous_auto_scroll_down_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_continuous_auto_scroll_down_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_continuous_auto_scroll_up_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Scroll down first to create room for upward auto-scroll
    // Only scroll a small amount to ensure we don't hit max
    for _ in 0..3 {
        app.scroll_down();
    }
    let initial_scroll_offset = app.get_scroll_offset();

    // Start selection in the middle of the screen
    let mouse_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_down, None);

    // Simulate continuous dragging above top - should keep scrolling up
    let mouse_drag_above_top = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 60,
        row: 0, // Definitely above the content area (top of terminal)
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply multiple drag events to simulate continuous scrolling
    let mut scroll_offsets = Vec::new();
    for i in 0..10 {
        app.handle_and_drain_mouse_events(mouse_drag_above_top, None);
        scroll_offsets.push(app.get_scroll_offset());
        // Each drag should continue scrolling until we hit the top
        if i > 0 {
            // Verify that scrolling continues (offset decreases or stays at 0)
            assert!(
                scroll_offsets[i] <= scroll_offsets[i - 1],
                "Auto-scroll up stopped prematurely at iteration {}: offset {} -> {}",
                i,
                scroll_offsets[i - 1],
                scroll_offsets[i]
            );
        }
    }

    // The scroll offset should have decreased significantly from initial
    assert!(
        app.get_scroll_offset() < initial_scroll_offset,
        "Auto-scroll up should have moved from initial offset {} to {}",
        initial_scroll_offset,
        app.get_scroll_offset()
    );

    // End selection
    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 60,
        row: 2,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Redraw to show final state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_continuous_auto_scroll_up.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/continuous_auto_scroll_up.svg"),
        "test_continuous_auto_scroll_up_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_continuous_auto_scroll_up_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_timer_based_auto_scroll_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let initial_scroll_offset = app.get_scroll_offset();

    // Start selection in the middle of the screen
    let mouse_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_down, None);

    // Drag beyond bottom ONCE (simulating user holding mouse in position)
    let mouse_drag_beyond_bottom = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 60,
        row: 35, // Beyond the content area height
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_drag_beyond_bottom, None);

    // Now simulate multiple draw calls (which trigger auto-scroll updates)
    // This simulates the real-world scenario where the user holds the mouse
    // outside the content area and the auto-scroll timer continues scrolling
    let mut scroll_offsets = Vec::new();
    for _i in 0..10 {
        // Simulate a redraw happening (which calls update_auto_scroll)
        terminal
            .draw(|f| {
                let fps = create_test_fps_counter();
                app.draw(f, &fps)
            })
            .unwrap();
        scroll_offsets.push(app.get_scroll_offset());

        // Add a small delay to ensure the timer can trigger
        std::thread::sleep(std::time::Duration::from_millis(110));
    }

    // Verify that scrolling continued automatically without additional mouse events
    let final_scroll_offset = app.get_scroll_offset();
    assert!(
        final_scroll_offset > initial_scroll_offset,
        "Timer-based auto-scroll should have moved from initial offset {initial_scroll_offset} to {final_scroll_offset}"
    );

    // Verify progressive scrolling occurred
    for i in 1..scroll_offsets.len() {
        assert!(
            scroll_offsets[i] >= scroll_offsets[i - 1],
            "Auto-scroll should continue progressing: iteration {} went from {} to {}",
            i,
            scroll_offsets[i - 1],
            scroll_offsets[i]
        );
    }

    // End selection
    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 60,
        row: 35,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Final redraw
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_timer_based_auto_scroll.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/timer_based_auto_scroll.svg"),
        "test_timer_based_auto_scroll_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_timer_based_auto_scroll_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_auto_scroll_stops_when_cursor_returns_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Start selection in the middle of the screen
    let mouse_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_down, None);

    // Drag beyond bottom to trigger auto-scroll
    let mouse_drag_beyond_bottom = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 60,
        row: 35, // Beyond the content area height
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_drag_beyond_bottom, None);
    let scroll_after_auto = app.get_scroll_offset();

    // Move cursor back to within content area - auto-scroll should stop
    let mouse_drag_back_in_area = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 70,
        row: 20, // Back within content area
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_drag_back_in_area, None);
    let scroll_after_return = app.get_scroll_offset();

    // Scroll should stop when cursor returns to content area
    assert_eq!(
        scroll_after_auto, scroll_after_return,
        "Auto-scroll should stop when cursor returns to content area"
    );

    // Another drag within area should not cause more scrolling
    let mouse_drag_within_area = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 80,
        row: 25, // Still within content area
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_drag_within_area, None);

    // End selection
    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 80,
        row: 25,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Redraw to show final state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_auto_scroll_cursor_return.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/auto_scroll_stops_when_cursor_returns.svg"),
        "test_auto_scroll_stops_when_cursor_returns_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_auto_scroll_stops_when_cursor_returns_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_double_click_word_selection_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Simulate double-click to select a word
    // Click on a word in the middle of the content
    let mouse_click1 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45, // Click on a word
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up1 = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 45,
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_click2 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 45, // Second click on same position
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up2 = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 45,
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply the double-click sequence
    app.handle_and_drain_mouse_events(mouse_click1, None);
    app.handle_and_drain_mouse_events(mouse_up1, None);
    app.handle_and_drain_mouse_events(mouse_click2, None);
    app.handle_and_drain_mouse_events(mouse_up2, None);

    // Redraw to show the word selection
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_double_click_word_selection.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/double_click_word_selection.svg"),
        "test_double_click_word_selection_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_double_click_word_selection_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_triple_click_paragraph_selection_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and switch to content view
    open_test_book(&mut app, "digital_frontier.epub");

    // First draw to initialize the content area
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Simulate triple-click to select a paragraph
    // Click on a paragraph in the middle of the content
    let mouse_click1 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50, // Click on a paragraph
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up1 = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 50,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_click2 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50, // Second click on same position
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up2 = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 50,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_click3 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50, // Third click on same position
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    let mouse_up3 = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 50,
        row: 15,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };

    // Apply the triple-click sequence
    app.handle_and_drain_mouse_events(mouse_click1, None);
    app.handle_and_drain_mouse_events(mouse_up1, None);
    app.handle_and_drain_mouse_events(mouse_click2, None);
    app.handle_and_drain_mouse_events(mouse_up2, None);
    app.handle_and_drain_mouse_events(mouse_click3, None);
    app.handle_and_drain_mouse_events(mouse_up3, None);

    // Redraw to show the paragraph selection
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_triple_click_paragraph_selection.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/triple_click_paragraph_selection.svg"),
        "test_triple_click_paragraph_selection_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_triple_click_paragraph_selection_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_text_selection_click_on_book_text_bug_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load the first book and ensure we're in content view
    open_test_book(&mut app, "digital_frontier.epub");

    // Ensure content panel has focus
    app.focused_panel = bookokrat::FocusedPanel::Main(bookokrat::MainPanel::Content);

    // Draw initial state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Now simulate clicking on book text in the content area
    // According to the bug report: "when i click on a book text: nothing got selected,
    // but the status bar shows as if we are in text selection mode"
    let mouse_click_on_text = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50, // Click on book text in content area
        row: 12,    // Where book text should be displayed
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_click_on_text, None);

    // Complete the click with mouse up
    let mouse_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 50,
        row: 12,
        modifiers: crossterm::event::KeyModifiers::empty(),
    };
    app.handle_and_drain_mouse_events(mouse_up, None);

    // Draw to see the current state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_text_selection_click_on_book_text_bug.svg",
        &svg_output,
    )
    .unwrap();

    // This test should capture the bug: if the status bar shows text selection mode
    // but no actual text is selected, we'll see it in the snapshot
    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/text_selection_click_on_book_text_bug.svg"),
        "test_text_selection_click_on_book_text_bug_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_text_selection_click_on_book_text_bug_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_toc_navigation_bug_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load a book that has hierarchical TOC structure
    open_test_book(&mut app, "test_book_7_chapters.epub");

    // Start with file list panel focused to show the TOC
    app.focused_panel = bookokrat::FocusedPanel::Main(bookokrat::MainPanel::NavigationList);

    // Draw initial state - should show book with expanded TOC
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Simulate pressing 'j' key 4 times to navigate down through TOC items
    app.press_char_times('j', 4);

    // Draw the state after navigation
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_toc_navigation_bug.svg", &svg_output).unwrap();

    // This test captures the TOC navigation bug:
    // When a book is loaded with TOC visible in the left panel,
    // the user should be able to navigate through the TOC items with j/k keys
    // and select specific chapters with Enter key.
    // Currently, only book selection works, not individual chapter selection.
    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/toc_navigation_bug.svg"),
        "test_toc_navigation_bug_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_toc_navigation_bug_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_toc_back_to_books_list_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load a deterministic book to enter TOC mode
    open_test_book(&mut app, "digital_frontier.epub");
    app.focused_panel = bookokrat::FocusedPanel::Main(bookokrat::MainPanel::NavigationList);

    // Navigate to "<< Books List" (first item)
    // Since we're already at the top, just press Enter
    app.press_key(crossterm::event::KeyCode::Enter);

    // Draw the state - should be back to book list with the open book highlighted in red
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_toc_back_to_books_list.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/toc_back_to_books_list.svg"),
        "test_toc_back_to_books_list_svg",
        create_test_failure_handler("test_toc_back_to_books_list_svg"),
    );
}

#[test]
#[parallel]
fn test_toc_chapter_navigation_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Load a deterministic book to enter TOC mode
    open_test_book(&mut app, "digital_frontier.epub");
    app.focused_panel = bookokrat::FocusedPanel::Main(bookokrat::MainPanel::NavigationList);

    // Navigate down to a chapter (skip "<< Books List")
    app.press_char_times('j', 3); // Move to 3rd chapter

    // Select the chapter
    app.press_key(crossterm::event::KeyCode::Enter);

    // Draw the state - should show content view with the selected chapter
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_toc_chapter_navigation.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/toc_chapter_navigation.svg"),
        "test_toc_chapter_navigation_svg",
        create_test_failure_handler("test_toc_chapter_navigation_svg"),
    );
}

#[test]
#[parallel]
fn test_mathml_content_rendering_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40);

    let mathml_content = r#"<!DOCTYPE html>
<html xml:lang="en" lang="en" xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
    <title>AI Engineering - How to Use a Language Model to Compute a Text's Perplexity</title>
    <link rel="stylesheet" type="text/css" href="override_v1.css"/>
    <link rel="stylesheet" type="text/css" href="epub.css"/>
</head>
<body>
    <div id="book-content">
            <div class="sidebar" id="id902">
                <h1>How to Use a Language Model to Compute a Text's Perplexity</h1>

        <p><a contenteditable="false" data-primary="evaluation methodology" data-secondary="language model for computing text perplexity" data-type="indexterm" id="id903"></a><a contenteditable="false" data-primary="language models" data-type="indexterm" id="id904"></a>A model’s perplexity with respect to a text measures how difficult it is for the model to predict that text. Given a language model <em>X</em>, and a sequence of tokens <math xmlns="http://www.w3.org/1998/Math/MathML" alttext="left-bracket x 1 comma x 2 comma period period period comma x Subscript n Baseline right-bracket">
          <mrow>
            <mo>[</mo>
            <msub><mi>x</mi> <mn>1</mn> </msub>
            <mo>,</mo>
            <msub><mi>x</mi> <mn>2</mn> </msub>
            <mo>,</mo>
            <mo>.</mo>
            <mo>.</mo>
            <mo>.</mo>
            <mo>,</mo>
            <msub><mi>x</mi> <mi>n</mi> </msub>
            <mo>]</mo>
          </mrow>
        </math>, <em>X</em>’s perplexity for this sequence is:</p>
        <div data-type="equation">
                    <math xmlns="http://www.w3.org/1998/Math/MathML" alttext="upper P left-parenthesis x 1 comma x 2 comma period period period comma x Subscript n Baseline right-parenthesis Superscript minus StartFraction 1 Over n EndFraction Baseline equals left-parenthesis StartFraction 1 Over upper P left-parenthesis x 1 comma x 2 comma ellipsis comma x Subscript n Baseline right-parenthesis EndFraction right-parenthesis Superscript StartFraction 1 Over n EndFraction Baseline equals left-parenthesis product Underscript i equals 1 Overscript n Endscripts StartFraction 1 Over upper P left-parenthesis x Subscript i Baseline vertical-bar x 1 comma period period period comma x Subscript i minus 1 Baseline right-parenthesis EndFraction right-parenthesis Superscript StartFraction 1 Over n EndFraction">
          <mrow>
            <mi>P</mi>
            <msup><mrow><mo>(</mo><msub><mi>x</mi> <mn>1</mn> </msub><mo>,</mo><msub><mi>x</mi> <mn>2</mn> </msub><mo>,</mo><mo>.</mo><mo>.</mo><mo>.</mo><mo>,</mo><msub><mi>x</mi> <mi>n</mi> </msub><mo>)</mo></mrow> <mrow><mo>-</mo><mfrac><mn>1</mn> <mi>n</mi></mfrac></mrow> </msup>
            <mo>=</mo>
            <msup><mrow><mo>(</mo><mfrac><mn>1</mn> <mrow><mi>P</mi><mo>(</mo><msub><mi>x</mi> <mn>1</mn> </msub><mo>,</mo><msub><mi>x</mi> <mn>2</mn> </msub><mo>,</mo><mi>â</mi><mi></mi><mi>¦</mi><mo>,</mo><msub><mi>x</mi> <mi>n</mi> </msub><mo>)</mo></mrow></mfrac><mo>)</mo></mrow> <mfrac><mn>1</mn> <mi>n</mi></mfrac> </msup>
            <mo>=</mo>
            <msup><mrow><mo>(</mo><msubsup><mo>∏</mo> <mrow><mi>i</mi><mo>=</mo><mn>1</mn></mrow> <mi>n</mi> </msubsup><mfrac><mn>1</mn> <mrow><mi>P</mi><mo>(</mo><msub><mi>x</mi> <mi>i</mi> </msub><mo>|</mo><msub><mi>x</mi> <mn>1</mn> </msub><mo>,</mo><mo>.</mo><mo>.</mo><mo>.</mo><mo>,</mo><msub><mi>x</mi> <mrow><mi>i</mi><mo>-</mo><mn>1</mn></mrow> </msub><mo>)</mo></mrow></mfrac><mo>)</mo></mrow> <mfrac><mn>1</mn> <mi>n</mi></mfrac> </msup>
          </mrow>
        </math>
        </div>
        <p>where <math xmlns="http://www.w3.org/1998/Math/MathML" alttext="upper P left-parenthesis x Subscript i Baseline vertical-bar x 1 comma period period period comma x Subscript i minus 1 Baseline right-parenthesis">
          <mrow>
            <mi>P</mi>
            <mo>(</mo>
            <msub><mi>x</mi> <mi>i</mi> </msub>
            <mo>|</mo>
            <msub><mi>x</mi> <mn>1</mn> </msub>
            <mo>,</mo>
            <mo>.</mo>
            <mo>.</mo>
            <mo>.</mo>
            <mo>,</mo>
            <msub><mi>x</mi> <mrow><mi>i</mi><mo>-</mo><mn>1</mn></mrow> </msub>
            <mo>)</mo>
          </mrow>
        </math> denotes the probability that <em>X</em> assigns to the token <math xmlns="http://www.w3.org/1998/Math/MathML" alttext="x Subscript i">
          <msub><mi>x</mi> <mi>i</mi> </msub>
        </math> given the previous tokens <math xmlns="http://www.w3.org/1998/Math/MathML" alttext="x 1 comma period period period comma x Subscript i minus 1 Baseline">
          <mrow>
            <msub><mi>x</mi> <mn>1</mn> </msub>
            <mo>,</mo>
            <mo>.</mo>
            <mo>.</mo>
            <mo>.</mo>
            <mo>,</mo>
            <msub><mi>x</mi> <mrow><mi>i</mi><mo>-</mo><mn>1</mn></mrow> </msub>
          </mrow>
        </math>.</p>

        <p>To compute perplexity, you need access to the probabilities (or logprobs) the language model assigns to each next token. Unfortunately, not all commercial models expose their models’ logprobs, as discussed in <a data-type="xref" href="ch02.html#ch02_understanding_foundation_models_1730147895571359">Chapter 2</a>.</p>
                  </div>
        </body>
        </html>

        "#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("mathml_test.html");
    std::fs::write(&temp_html_path, mathml_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_mathml_content_rendering.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/mathml_content_rendering.svg"),
        "test_mathml_content_rendering_svg",
        create_test_failure_handler("test_mathml_content_rendering_svg"),
    );
}

#[test]
#[parallel]
fn test_book_reading_history_with_many_entries_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40); // Larger terminal for better visibility

    // Create app with custom fake books - 120 books for reading history
    let mut book_configs = Vec::new();
    for i in 0..120 {
        book_configs.push(FakeBookConfig {
            title: format!(
                "Book {} - {}",
                i + 1,
                match i % 10 {
                    0 => "Science Fiction Classic",
                    1 => "Mystery Thriller",
                    2 => "Fantasy Epic",
                    3 => "Historical Fiction",
                    4 => "Biography",
                    5 => "Technical Manual",
                    6 => "Romance Novel",
                    7 => "Horror Story",
                    8 => "Philosophy Text",
                    _ => "Adventure Tale",
                }
            ),
            chapter_count: 10 + (i % 20), // Varying chapter counts
            words_per_chapter: 1000,
        });
    }

    // Create a temporary bookmark file for this test
    let temp_dir = tempfile::tempdir().unwrap();
    let bookmark_path = temp_dir.path().join("test_bookmarks.json");

    // Create app with real bookmark file
    let temp_manager =
        bookokrat::test_utils::test_helpers::TempBookManager::new_with_configs(&book_configs)
            .expect("Failed to create temp books");

    // Create bookmarks using the production format by manually crafting valid JSON
    // This is the only way to create deterministic test data with specific timestamps
    use chrono::{Duration, TimeZone, Utc};
    use std::collections::HashMap;

    // Use a fixed date for deterministic test output
    let now = Utc.with_ymd_and_hms(2024, 3, 15, 10, 0, 0).unwrap();

    let mut books_map = HashMap::new();

    // Add books read today (most recent - should appear at top)
    for i in 0..10 {
        let book_path = format!("{}/Test Book {}.epub", temp_manager.get_directory(), i);
        let bookmark = bookokrat::bookmarks::Bookmark {
            chapter_href: format!("chapter_{}.html", i * 2),
            node_index: None,
            last_read: now - Duration::hours(i as i64),
            chapter_index: Some(i * 2),
            total_chapters: Some(10 + (i % 20)),
            pdf_page: None,
            pdf_zoom: None,
            pdf_pan: None,
            pdf_invert_images: None,
            pdf_themed_rendering: None,
            book_progress: None,
            total_nodes: None,
            book_title: None,
            book_author: None,
            absolute_path: None,
            toc_expansion_state: None,
            marks: None,
            anchor_layout: None,
        };
        books_map.insert(book_path, bookmark);
    }

    // Add books read yesterday
    for i in 10..20 {
        let book_path = format!("{}/Test Book {}.epub", temp_manager.get_directory(), i);
        let bookmark = bookokrat::bookmarks::Bookmark {
            chapter_href: format!("chapter_{}.html", (i - 10) * 3),
            node_index: None,
            last_read: now - Duration::days(1) - Duration::hours((i - 10) as i64),
            chapter_index: Some((i - 10) * 3),
            total_chapters: Some(10 + (i % 20)),
            pdf_page: None,
            pdf_zoom: None,
            pdf_pan: None,
            pdf_invert_images: None,
            pdf_themed_rendering: None,
            book_progress: None,
            total_nodes: None,
            book_title: None,
            book_author: None,
            absolute_path: None,
            toc_expansion_state: None,
            marks: None,
            anchor_layout: None,
        };
        books_map.insert(book_path, bookmark);
    }

    // Save using the production Bookmarks struct
    let mut prod_bookmarks =
        bookokrat::bookmarks::Bookmarks::with_file(&bookmark_path.to_string_lossy());

    // Add all the bookmarks using the production method
    for (path, bookmark) in books_map {
        prod_bookmarks.update_bookmark(
            &path,
            bookmark.chapter_href,
            bookmark.node_index,
            bookmark.chapter_index,
            bookmark.total_chapters,
            bookmark.pdf_page,
            None,
            None,
            bookmark.book_progress,
            bookmark.total_nodes,
        );
    }

    // Save using production code
    prod_bookmarks.save().unwrap();

    // Debug: print number of bookmarks created
    println!("Created {} bookmarks using production code", 100);

    // Now reload the app to pick up the bookmarks
    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = bookokrat::App::new_with_config(
        Some(&temp_manager.get_directory()),
        Some(&bookmark_path.to_string_lossy()),
        false,
        Some(comments_dir.path()),
        None,
    );

    // Now show the reading history popup with capital H
    app.press_key(crossterm::event::KeyCode::Char('H'));

    // Draw the state with the reading history popup visible
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_book_reading_history_many_entries.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/book_reading_history_many_entries.svg"),
        "test_book_reading_history_with_many_entries_svg",
        |expected,
         actual,
         _snapshot_path,
         expected_lines,
         actual_lines,
         diff_count,
         first_diff_line| {
            test_report::TestReport::add_failure(test_report::TestFailure {
                test_name: "test_book_reading_history_with_many_entries_svg".to_string(),
                expected,
                actual,
                line_stats: test_report::LineStats {
                    expected_lines,
                    actual_lines,
                    diff_count,
                    first_diff_line,
                },
            });
        },
    );
}

#[test]
#[parallel]
fn test_headings_h1_to_h6_rendering_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40);

    let headings_content = r#"<!DOCTYPE html>
<html xml:lang="en" lang="en" xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
    <title>H1-H6 Headings Test</title>
    <link rel="stylesheet" type="text/css" href="override_v1.css"/>
    <link rel="stylesheet" type="text/css" href="epub.css"/>
</head>
<body>
    <div id="book-content">
        <h1>Level 1: Main Chapter Title</h1>
        <p>This is content under the main heading.</p>

        <h2>Level 2: Major Section</h2>
        <p>This is content under the major section.</p>

        <h3>Level 3: Subsection</h3>
        <p>This is content under the subsection.</p>

        <h4>Level 4: Minor Heading</h4>
        <p>This is content under the minor heading.</p>

        <h5>Level 5: Sub-minor Heading</h5>
        <p>This is content under the sub-minor heading.</p>

        <h6>Level 6: Smallest Heading</h6>
        <p>This is content under the smallest heading level. This test demonstrates the complete hierarchy of all heading levels from H1 through H6 and how they are visually distinguished in the terminal interface.</p>
    </div>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("headings_test.html");
    std::fs::write(&temp_html_path, headings_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_headings_h1_to_h6_rendering.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/headings_h1_to_h6_rendering.svg"),
        "test_headings_h1_to_h6_rendering_svg",
        create_test_failure_handler("test_headings_h1_to_h6_rendering_svg"),
    );
}

#[test]
#[parallel]
fn test_table_with_links_and_linebreaks_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(140, 50);

    let table_content = r#"<!DOCTYPE html>
<html xml:lang="en" lang="en" xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
    <title>Table with Links and Line Breaks Test</title>
    <link rel="stylesheet" type="text/css" href="override_v1.css"/>
    <link rel="stylesheet" type="text/css" href="epub.css"/>
</head>
<body>
    <div id="book-content">
        <p class="pagebreak-before">When analyzing the use cases, I looked at both enterprise and consumer applications. To understand enterprise use cases, I interviewed 50 companies on their AI strategies and read over 100 case studies. To understand consumer applications, I examined 205 open source AI applications with at least 500 stars on GitHub.<sup><a data-type="noteref" id="id567-marker" href="ch01.html#id567">11</a></sup> I categorized applications into eight groups, as shown in <a data-type="xref" href="ch01_table_3_1730130814941550">Table 1-3</a>. The limited list here serves best as a reference. As you learn more about how to build foundation models in <a data-type="xref" href="ch02.html#ch02_understanding_foundation_models_1730147895571359">Chapter 2</a> and how to evaluate them in <a data-type="xref" href="ch03.html#ch03a_evaluation_methodology_1730150757064067">Chapter 3</a>, you'll also be able to form a better picture of what use cases foundation models can and should be used for.</p> <table id="ch01_table_3_1730130814941550"> <caption><span class="label">Table 1-3. </span>Common generative AI use cases across consumer and enterprise applications.</caption> <thead>
            <tr>
              <th>Category</th>
              <th>Examples of consumer use cases</th>
              <th>Examples of enterprise use cases</th>
            </tr>
          </thead>
          <tr>
            <td><strong>Coding</strong></td>
            <td>Coding on [localhost](http://localhost)</td>
            <td>Coding <i>again!</i></td>
          </tr>
          <tr>
            <td>Image and video <b>production</b></td>
            <td>Photo and video editing<br/> Design</td>
            <td>Presentation <br/> Ad generation</td>
          </tr>
          <tr>
            <td>Writing</td>
            <td>Email<br/> Social media and blog posts</td>
            <td>Copywriting, search engine optimization (SEO)<br/> Reports, memos, design docs</td>
          </tr>
          <tr>
            <td>Education</td>
            <td>Tutoring<br/> Essay grading</td>
            <td>Employee onboarding<br/> Employee upskill training</td>
          </tr>
          <tr>
            <td>Conversational bots</td>
            <td>General chatbot<br/> AI companion</td>
            <td>Customer support<br/> Product copilots</td>
          </tr>
          <tr>
            <td>Information aggregation</td>
            <td>Summarization<br/> Talk-to-your-docs</td>
            <td>Summarization<br/> Market research</td>
          </tr>
          <tr>
            <td>Data organization</td>
            <td>Image search<br/> <a class="orm:hideurl" href="https://en.wikipedia.org/wiki/Memex">Memex</a></td>
            <td>Knowledge management<br/> Document processing</td>
          </tr>
          <tr>
            <td>Workflow automation</td>
            <td>Travel planning<br/> Event planning</td>
            <td>Data extraction, entry, and annotation<br/> Lead generation</td>
          </tr>
        </table>

        <p>Because foundation models are general, applications built on top of them can solve many problems. This means that an application can belong to more than one category. For example, a bot can provide companionship and aggregate information. An application can help you extract structured data from a PDF and answer questions about that PDF.</p>
    </div>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("table_with_links_test.html");
    std::fs::write(&temp_html_path, table_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_table_with_links_and_linebreaks.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/table_with_links_and_linebreaks.svg"),
        "test_table_with_links_and_linebreaks_svg",
        create_test_failure_handler("test_table_with_links_and_linebreaks_svg"),
    );
}

#[test]
#[parallel]
fn test_basic_markdown_elements_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 80);

    let basic_elements_content = r##"<!DOCTYPE html>
<html xml:lang="en" lang="en" xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
    <title>Basic Markdown Elements Test</title>
    <link rel="stylesheet" type="text/css" href="override_v1.css"/>
    <link rel="stylesheet" type="text/css" href="epub.css"/>
</head>
<body>
    <div id="book-content">
        <h1>Supported Markdown Elements</h1>
        <p>This test demonstrates the basic markdown elements supported by BookRat.</p>

        <h2>Lists</h2>

        <h3>Unordered List</h3>
        <ul>
            <li>First item in unordered list</li>
            <li>Second item with <strong>bold text</strong></li>
            <li>Third item with <em>italic text</em>
                <ul>
                    <li>Nested list item one</li>
                    <li>Nested list item two with <code>inline code</code></li>
                    <li>Nested list item three
                        <ul>
                            <li>Deep nested item</li>
                            <li>Another deep nested item</li>
                        </ul>
                    </li>
                </ul>
            </li>
            <li>Fourth item with a <a href="https://example.com">link</a></li>
        </ul>

        <h3>Ordered List</h3>
        <ol>
            <li>First numbered item</li>
            <li>Second numbered item with formatting
                <ol>
                    <li><p>Nested numbered item</p></li>
                    <li><p>Another nested numbered item</p></li>
                </ol>
            </li>
            <li>Third numbered item</li>
        </ol>

        <h2>Definition Lists</h2>
        <dl>
            <dt>Term One</dt>
            <dd>Definition of term one with detailed explanation.</dd>

            <dt>Term Two</dt>
            <dd>Definition of term two with <strong>bold formatting</strong>.</dd>

            <dt>Technical Term</dt>
            <dd>A technical definition that includes <code>code snippets</code> and references to other concepts.</dd>
        </dl>

        <h2>Links</h2>
        <p>Various types of links are supported:</p>
        <ul>
            <li>External link: <a href="https://www.example.com">Visit Example.com</a></li>
            <li><strong>Internal reference</strong>: <a href="#section1">Go to Section 1</a></li>
            <li><i>Email link</i>: <a href="mailto:user@example.org">Contact Us</a></li>
            <li>Link with title: <a href="https://github.com" title="GitHub Homepage">GitHub</a></li>
        </ul>

        <!--
        <h2>Code Blocks</h2>
        <p>Code blocks with syntax highlighting:</p>

        <h3>Python Code</h3>
        <pre><code class="language-python">
def calculate_fibonacci(n):
    """Calculate the nth Fibonacci number."""
    if n <= 1:
        return n
    return calculate_fibonacci(n-1) + calculate_fibonacci(n-2)

# Example usage
result = calculate_fibonacci(10)
print("The 10th Fibonacci number is:", result)
        </code></pre>

        <h3>Rust Code</h3>
        <pre><code class="language-rust">
fn main() {
    let numbers = vec![1, 2, 3, 4, 5];

    let sum: i32 = numbers
        .iter()
        .filter(|&x| x % 2 == 0)
        .sum();

    println!("Sum of even numbers: {}", sum);
}
        </code></pre>

        <h3>JavaScript Code</h3>
        <pre><code class="language-javascript">
const fetchData = async (url) => {
    try {
        const response = await fetch(url);
        const data = await response.json();
        return data;
    } catch (error) {
        console.error("Error fetching data:", error);
        throw error;
    }
};

// Usage example
fetchData('https://api.example.com/data')
    .then(data => console.log(data))
    .catch(err => console.error(err));
        </code></pre>

        <p>This demonstrates BookRat's comprehensive markdown support including nested lists, definition lists, various link types, and syntax-highlighted code blocks.</p>
       -->
        </div>
</body>
</html>
"##;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("basic_markdown_test.html");
    std::fs::write(&temp_html_path, basic_elements_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_basic_markdown_elements.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/basic_markdown_elements.svg"),
        "test_basic_markdown_elements_svg",
        create_test_failure_handler("test_basic_markdown_elements_svg"),
    );
}

#[test]
#[parallel]
fn test_epub_type_attributes_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let epub_content = r##"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
    <title>EPUB Type Attributes Test</title>
</head>
<body>
    <section epub:type="chapter">
        <h1>Chapter 1: Introduction</h1>

        <p>This is a regular paragraph in the chapter.</p>

        <pre data-type="programlisting">p(I love food) = p(I) × p(I | love) × p(food | I, love)</pre>

        <aside epub:type="sidebar">
            <h2>Important Note</h2>
            <p>This is a sidebar with additional information that supplements the main content.</p>
        </aside>

        <section epub:type="bibliography">
            <h2>References</h2>
            <ol>
                <li>Smith, J. (2023). <cite>Digital Publishing Standards</cite>. Tech Press.</li>
                <li>Doe, A. (2022). "EPUB Structure Guidelines". <cite>Journal of Digital Media</cite>, 15(3), 45-62.</li>
            </ol>
        </section>

    </section>
</body>
</html>"##;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("epub_types_test.html");
    std::fs::write(&temp_html_path, epub_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_type_attributes.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_type_attributes.svg"),
        "test_epub_type_attributes_svg",
        create_test_failure_handler("test_epub_type_attributes_svg"),
    );
}

#[test]
#[parallel]
fn test_complex_table_with_code_and_linebreaks_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(140, 50);

    let table_content = r#"<!DOCTYPE html>
<html xml:lang="en" lang="en" xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
    <title>Complex Table with Code and Line Breaks Test</title>
    <link rel="stylesheet" type="text/css" href="override_v1.css"/>
    <link rel="stylesheet" type="text/css" href="epub.css"/>
</head>
<body>
    <div id="book-content">
        <table id="ch02_table_6_1730147895537582">
            <caption><span class="label">Table 2-6. </span>Examples of demonstration data used for <a href="https://arxiv.org/abs/2203.02155">InstructGPT</a>.</caption>
            <thead>
                <tr>
                    <th>Prompt</th>
                    <th>Labeler's response</th>
                </tr>
            </thead>
            <tbody>
                <tr>
                    <td><code>Serendipity means the occurrence and development of events by chance in a happy or beneficial way. Use the word in a sentence.</code></td>
                    <td><code>Running into Margaret and being introduced to Tom was a fortunate stroke of</code><br/><code>serendipity.</code></td>
                </tr>
                <tr>
                    <td><code>Read the following text and answer the three questions at the end.</code><br/>
                    <br/>
                    <code>[OMITTED FOR LENGTH - Article about Justice Ruth Bader Ginsburg,</code><br/><code>Champion Of Gender Equality, Dies At 87]</code><br/>
                    <br/>
                    <code>1. …</code><br/>
                    <code>2. …</code><br/>
                    <code>3. Why will Ginsburg's death have</code><br/><code>profound consequences for the court and the country?</code></td>
                    <td><code>1. …</code><br/>
                    <code>2. …</code><br/>
                    <code>3. Ruth Bader Ginsburg was the leader of the liberal wing, and because the court is about to open a new term, the chief</code><br/><code>justice no longer holds the controlling vote in contested cases.</code></td>
                </tr>
                <tr>
                    <td><code>ELI5: What's the cause of the</code><br/><code>"anxiety lump" in our chest during stressful or disheartening</code><br/><code>experiences?</code></td>
                    <td><code>The anxiety lump in your throat is caused by muscular tension keeping your glottis dilated to maximize airflow. The clenched chest or heartache feeling is caused by the vagus nerve which tells the organs to pump blood faster, stop digesting, and</code><br/><code>produce adrenaline and cortisol.</code></td>
                </tr>
            </tbody>
        </table>
    </div>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("complex_table_test.html");
    std::fs::write(&temp_html_path, table_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_complex_table_with_code_and_linebreaks.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/complex_table_with_code_and_linebreaks.svg"),
        "test_complex_table_with_code_and_linebreaks_svg",
        create_test_failure_handler("test_complex_table_with_code_and_linebreaks_svg"),
    );
}

#[test]
#[ignore]
#[parallel]
fn test_html_subscript_rendering_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40);

    let subscript_content = r#"<!DOCTYPE html>
<html xml:lang="en" lang="en" xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Subscript Rendering Test</title>
</head>
<body>
    <div id="book-content">
        <h1>Attention Function Mathematics</h1>

        <p>Let's look into how the attention function works. Given an input <code>x</code>, the key, value, and query vectors are computed by applying key, value, and query matrices to the input. Let <code>W</code><sub>K</sub><code>, W</code><sub>V</sub><code>, and W</code><sub>Q</sub> be the key, value, and query matrices. The key, value, and query vectors are computed as follows:</p>

        <pre data-type="programlisting">
K = xW<sub>K</sub>
V = xW<sub>V</sub>
Q = xW<sub>Q</sub></pre>

        <p>The query, key, and value matrices have dimensions corresponding to the model's hidden dimension. <a contenteditable="false" data-type="indexterm" data-primary="Llama" data-secondary="attention function" id="id726"></a>For example, in Llama 2-7B (<a href="https://arxiv.org/abs/2307.09288">Touvron et al., 2023</a>), the model's hidden dimension size is 4096, meaning that each of these matrices has a <code>4096 </code>×<code> 4096</code> dimension. Each resulting <code>K</code>, <code>V</code>, <code>Q</code> vector has the dimension of <code>4096</code>.<sup><a data-type="noteref" id="id727-marker" href="ch02.html#id727">8</a></sup></p>

        <p>Additional subscript examples: H<sub>2</sub>O, CO<sub>2</sub>, x<sub>i</sub>, x<sub>i-1</sub>, W<sub>key</sub></p>
    </div>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("subscript_test.html");
    std::fs::write(&temp_html_path, subscript_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_html_subscript_rendering.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/html_subscript_rendering.svg"),
        "test_html_subscript_rendering_svg",
        create_test_failure_handler("test_html_subscript_rendering_svg"),
    );
}

#[test]
#[parallel]
fn test_definition_list_with_complex_content_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40);

    // Create HTML content with definition list containing lists and images
    let dl_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Complex Definition List Test</title>
</head>
<body>
    <h1>Definition List with Complex Content</h1>
    <p>This tests definition lists with nested content like lists and images.</p>

    <dl>
        <dt><strong>Programming Languages</strong></dt>
        <dd>
            <p>Popular programming languages include:</p>
            <ul>
                <li><em>Python</em> - High-level, interpreted language</li>
                <li><strong>Rust</strong> - Systems programming language</li>
                <li>JavaScript - Web development language</li>
            </ul>
            <ol>
                <li>First learn the basics</li>
                <li>Then practice with projects</li>
                <li>Finally, contribute to open source</li>
            </ol>
        </dd>

        <dt>Data Structures</dt>
        <dd>
            Fundamental computer science concepts with visual representations:
            <img src="datastructures.png" alt="Data structures diagram" width="400" height="300"/>
            <p>Including arrays, linked lists, trees, and graphs.</p>
        </dd>

        <dt><em>Algorithms</em></dt>
        <dd>
            <p>Step-by-step procedures for calculations:</p>
            <ol>
                <li><strong>Sorting algorithms</strong>
                    <ul>
                        <li>Quick sort</li>
                        <li>Merge sort</li>
                        <li>Heap sort</li>
                    </ul>
                </li>
                <li><em>Search algorithms</em>
                    <ul>
                        <li>Binary search</li>
                        <li>Linear search</li>
                    </ul>
                </li>
            </ol>
        </dd>

        <dt>Machine Learning</dt>
        <dd>
            <p>A subset of artificial intelligence that includes:</p>
            <ul>
                <li>Supervised learning with labeled data</li>
                <li>Unsupervised learning for pattern discovery</li>
                <li>Reinforcement learning through rewards</li>
            </ul>
            <img src="ml-workflow.jpg" alt="Machine learning workflow" width="500" height="350"/>
        </dd>
    </dl>

    <p>Definition lists are useful for glossaries and documentation.</p>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("dl_complex_test.html");
    std::fs::write(&temp_html_path, dl_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_definition_list_complex.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/definition_list_complex_content.svg"),
        "test_definition_list_with_complex_content_svg",
        create_test_failure_handler("test_definition_list_with_complex_content_svg"),
    );
}

#[test]
#[parallel]
fn test_lists_with_tables_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(140, 50);

    // Create HTML content with lists containing tables
    let list_table_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Lists with Tables Test</title>
</head>
<body>
    <h1>Lists Containing Tables</h1>
    <p>This tests lists that contain tables as their content.</p>

    <h2>Unordered List with Tables</h2>
    <ul>
        <li>
            <p>Programming Language Comparison:</p>
            <table>
                <thead>
                    <tr>
                        <th>Language</th>
                        <th>Type</th>
                        <th>Performance</th>
                        <th>Use Cases</th>
                    </tr>
                </thead>
                <tbody>
                    <tr>
                        <td>Python</td>
                        <td>Interpreted</td>
                        <td>Moderate</td>
                        <td>Data Science, Web</td>
                    </tr>
                    <tr>
                        <td>Rust</td>
                        <td>Compiled</td>
                        <td>High</td>
                        <td>Systems, WebAssembly</td>
                    </tr>
                    <tr>
                        <td>JavaScript</td>
                        <td>JIT Compiled</td>
                        <td>Good</td>
                        <td>Web, Node.js</td>
                    </tr>
                </tbody>
            </table>
        </li>
        <li>
            <p>Database Systems:</p>
            <table>
                <thead>
                    <tr>
                        <th>Database</th>
                        <th>Type</th>
                        <th>License</th>
                    </tr>
                </thead>
                <tbody>
                    <tr>
                        <td>PostgreSQL</td>
                        <td>Relational</td>
                        <td>Open Source</td>
                    </tr>
                    <tr>
                        <td>MongoDB</td>
                        <td>NoSQL</td>
                        <td>SSPL</td>
                    </tr>
                </tbody>
            </table>
        </li>
    </ul>

    <h2>Ordered List with Mixed Content</h2>
    <ol>
        <li>
            <p>First, review the framework comparison:</p>
            <table>
                <thead>
                    <tr>
                        <th>Framework</th>
                        <th>Language</th>
                        <th>Learning Curve</th>
                    </tr>
                </thead>
                <tbody>
                    <tr>
                        <td><strong>React</strong></td>
                        <td>JavaScript</td>
                        <td>Moderate</td>
                    </tr>
                    <tr>
                        <td><em>Vue</em></td>
                        <td>JavaScript</td>
                        <td>Easy</td>
                    </tr>
                    <tr>
                        <td>Angular</td>
                        <td>TypeScript</td>
                        <td>Steep</td>
                    </tr>
                </tbody>
            </table>
            <p>Note the differences in learning curves.</p>
        </li>
        <li>
            <p>Next, consider the performance metrics:</p>
            <ul>
                <li>Bundle size comparison:
                    <table>
                        <thead>
                            <tr>
                                <th>Framework</th>
                                <th>Min Size (KB)</th>
                            </tr>
                        </thead>
                        <tbody>
                            <tr>
                                <td>React</td>
                                <td>42.2</td>
                            </tr>
                            <tr>
                                <td>Vue</td>
                                <td>34.0</td>
                            </tr>
                        </tbody>
                    </table>
                </li>
                <li>Runtime performance varies by use case</li>
            </ul>
        </li>
        <li>
            <p>Finally, deployment options:</p>
            <table>
                <thead>
                    <tr>
                        <th>Platform</th>
                        <th>Free Tier</th>
                        <th>Auto-scaling</th>
                    </tr>
                </thead>
                <tbody>
                    <tr>
                        <td>Vercel</td>
                        <td>Yes</td>
                        <td>Yes</td>
                    </tr>
                    <tr>
                        <td>Netlify</td>
                        <td>Yes</td>
                        <td>Limited</td>
                    </tr>
                    <tr>
                        <td>AWS</td>
                        <td>Limited</td>
                        <td>Yes</td>
                    </tr>
                </tbody>
            </table>
        </li>
    </ol>

    <h2>Nested Lists with Tables</h2>
    <ul>
        <li>Development Tools
            <ul>
                <li>IDEs and Editors:
                    <table>
                        <thead>
                            <tr>
                                <th>Editor</th>
                                <th>Price</th>
                                <th>Platform</th>
                            </tr>
                        </thead>
                        <tbody>
                            <tr>
                                <td>VS Code</td>
                                <td>Free</td>
                                <td>Cross-platform</td>
                            </tr>
                            <tr>
                                <td>IntelliJ</td>
                                <td>Paid</td>
                                <td>Cross-platform</td>
                            </tr>
                        </tbody>
                    </table>
                </li>
                <li>Version Control Systems</li>
            </ul>
        </li>
    </ul>

    <p>Tables within lists provide structured data presentation.</p>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("list_tables_test.html");
    std::fs::write(&temp_html_path, list_table_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_lists_with_tables.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/lists_with_tables.svg"),
        "test_lists_with_tables_svg",
        create_test_failure_handler("test_lists_with_tables_svg"),
    );
}

#[test]
#[parallel]
fn test_content_search_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 35);

    // Create HTML content with searchable text - word "programming" appears multiple times
    let search_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Search Test Document</title>
</head>
<body>
    <h1>Introduction to Programming</h1>

    <p>Programming is the process of creating a set of instructions that tell a computer how to perform a task.
    Programming can be done using a variety of computer programming languages, such as JavaScript, Python, and C++.</p>

    <h2>Popular Programming Languages</h2>

    <p>There are many programming languages available today. Some of the most popular programming languages include:</p>

    <ul>
        <li><strong>Python</strong>: Known for its simplicity and readability. Python is widely used in data science,
        machine learning, and web development.</li>
        <li><strong>JavaScript</strong>: The language of the web. JavaScript runs in browsers and enables interactive web pages.</li>
        <li><strong>Java</strong>: A robust, object-oriented language used for enterprise applications.</li>
        <li><strong>C++</strong>: A powerful systems programming language with fine control over hardware.</li>
        <li><strong>Rust</strong>: A modern systems programming language focused on safety and performance.</li>
    </ul>

    <h2>Getting Started with Programming</h2>

    <p>If you're new to programming, Python is often recommended as a first language. Python's syntax is clear and
    intuitive, making it an excellent choice for beginners. Here's a simple Python example:</p>

    <pre><code>def hello_world():
    print("Hello, World!")

hello_world()</code></pre>

    <p>This simple program demonstrates a function definition in Python. The function hello_world prints a greeting
    message when called.</p>

    <h2>Programming Paradigms</h2>

    <p>Different programming languages support different programming paradigms:</p>

    <ol>
        <li><em>Procedural Programming</em>: Programs are organized as procedures or functions.</li>
        <li><em>Object-Oriented Programming</em>: Programs are organized around objects and classes.</li>
        <li><em>Functional Programming</em>: Computation is treated as evaluation of mathematical functions.</li>
        <li><em>Declarative Programming</em>: Programs describe what should be done, not how.</li>
    </ol>

    <p>Understanding these paradigms helps in choosing the right approach for your programming projects.</p>

    <h2>The Future of Programming</h2>

    <p>As technology evolves, so does programming. New languages emerge, existing languages evolve, and programming
    practices continue to improve. Whether you're interested in web development, mobile apps, data science, or systems
    programming, there's a programming language and tools suited for your needs.</p>

    <p>Remember: the best programming language is the one that helps you solve your specific problem effectively.</p>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("search_test.html");
    std::fs::write(&temp_html_path, search_content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    // Load the test document
    open_first_book(&mut app);

    // Initial draw to establish content
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Enter search mode with '/'
    app.press_key(crossterm::event::KeyCode::Char('/'));

    // Type search term "programming"
    for ch in "programming".chars() {
        app.press_key(crossterm::event::KeyCode::Char(ch));
    }

    // Press Enter to confirm search
    app.press_key(crossterm::event::KeyCode::Enter);

    // Draw to show search results with highlighting
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_content_search.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/content_search.svg"),
        "test_content_search_svg",
        create_test_failure_handler("test_content_search_svg"),
    );
}

#[test]
#[parallel]
fn test_toc_search_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 35);

    // Create test books with fake book helper - this creates proper EPUB structure with TOC
    let book_configs = vec![FakeBookConfig {
        title: "Digital Frontier".to_string(),
        chapter_count: 10,
        words_per_chapter: 50,
    }];

    let (mut app, _temp_manager) = create_test_app_with_custom_fake_books(&book_configs);

    // Select and open the book to show TOC
    app.press_key(crossterm::event::KeyCode::Enter);

    // Make sure we're focused on the TOC panel, not the content
    // After opening a book, focus typically goes to content, so we need to switch back
    app.focused_panel = bookokrat::FocusedPanel::Main(bookokrat::MainPanel::NavigationList);

    // Initial draw to show the TOC
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Enter search mode with '/' - this should search in the TOC
    app.press_key(crossterm::event::KeyCode::Char('/'));

    // Search for "chapter" which appears in TOC items
    for ch in "chapter".chars() {
        app.press_key(crossterm::event::KeyCode::Char(ch));
    }

    // Press Enter to confirm search
    app.press_key(crossterm::event::KeyCode::Enter);

    // Draw to show TOC with search results highlighted
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_toc_search.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/toc_search.svg"),
        "test_toc_search_svg",
        create_test_failure_handler("test_toc_search_svg"),
    );
}

#[test]
#[serial]
fn test_theme_selector_modal_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Open first book
    open_first_test_book(&mut app);

    // Initial draw to establish content
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Open theme selector with Space+t
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('t'));

    // Navigate down a couple of times to show navigation works
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('j'));

    // Draw to show theme selector modal with navigation
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_theme_selector_modal.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/theme_selector_modal.svg"),
        "test_theme_selector_modal_svg",
        create_test_failure_handler("test_theme_selector_modal_svg"),
    );
}

#[test]
#[serial]
fn test_theme_catppuccin_mocha_applied_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Open first book
    open_first_test_book(&mut app);

    // Initial draw to establish content
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Open theme selector with Space+t
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('t'));

    // Navigate to Catppuccin Mocha (it's at index 1, after Oceanic Next at index 0)
    app.press_key(crossterm::event::KeyCode::Char('j'));

    // Select the theme with Enter
    app.press_key(crossterm::event::KeyCode::Enter);

    // Draw to show the book with Catppuccin Mocha colors applied
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_theme_catppuccin_mocha_applied.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/theme_catppuccin_mocha_applied.svg"),
        "test_theme_catppuccin_mocha_applied_svg",
        create_test_failure_handler("test_theme_catppuccin_mocha_applied_svg"),
    );

    // Reset theme back to default to prevent leaking into other tests
    set_theme_by_index(0);
}

#[test]
#[parallel]
fn test_zen_mode_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Open first book
    open_first_test_book(&mut app);

    // Scroll down a bit to show we're in the middle of content
    for _ in 0..5 {
        app.press_key(crossterm::event::KeyCode::Char('j'));
    }

    // Draw normal mode first
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.set_zen_mode(true);

    // Draw zen mode - should show full screen content, no navigation panel
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_zen_mode.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/zen_mode.svg"),
        "test_zen_mode_svg",
        create_test_failure_handler("test_zen_mode_svg"),
    );
}

/// Two-column "book spread" layout for EPUB in zen mode (`Space+D`). Text
/// flows continuously from the left column into the right within a single
/// bordered frame.
#[test]
#[serial]
fn test_epub_dual_column_zen_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    app.set_zen_mode(true);

    // Toggle the two-column spread via <Space>D.
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key_with_modifiers(
        crossterm::event::KeyCode::Char('D'),
        crossterm::event::KeyModifiers::SHIFT,
    );

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_dual_column_zen.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_dual_column_zen.svg"),
        "test_epub_dual_column_zen_svg",
        create_test_failure_handler("test_epub_dual_column_zen_svg"),
    );
}

/// Regression: in EPUB two-column (dual) mode, opening the comment input
/// textarea must fully paint over the cells it covers. Previously the overlay
/// left the underlying spread text showing through behind the input area.
#[test]
#[serial]
fn test_epub_dual_column_comment_input_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 40);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    app.set_zen_mode(true);

    // Toggle the two-column spread via <Space>D.
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key_with_modifiers(
        crossterm::event::KeyCode::Char('D'),
        crossterm::event::KeyModifiers::SHIFT,
    );

    // Draw once so the dual layout is realized before we select text.
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Enter normal mode, jump to the top, visually select a word, then open
    // the comment input textarea over the spread.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('v'));
    app.press_key(crossterm::event::KeyCode::Char('e'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_dual_column_comment_input.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_dual_column_comment_input.svg"),
        "test_epub_dual_column_comment_input_svg",
        create_test_failure_handler("test_epub_dual_column_comment_input_svg"),
    );
}

#[test]
#[parallel]
fn test_margin_change_no_position_jump_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    // Open first book
    open_first_test_book(&mut app);

    // Enter zen mode for full-screen view
    app.set_zen_mode(true);

    // Scroll down significantly to be in the middle of the chapter
    app.press_key(crossterm::event::KeyCode::Tab); // Switch to content view
    for _ in 0..10 {
        app.press_key(crossterm::event::KeyCode::Char('j'));
    }

    // Draw to establish position
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Increase margin 5 times with '='
    for _ in 0..5 {
        app.press_key(crossterm::event::KeyCode::Char('='));
    }

    // Draw after margin increase - should show visible margins and same content position
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_margin_change_no_position_jump.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/margin_change_no_position_jump.svg"),
        "test_margin_change_no_position_jump_svg",
        create_test_failure_handler("test_margin_change_no_position_jump_svg"),
    );
}

#[test]
#[parallel]
fn test_normal_mode_visual_selection_yank_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("visual_selection_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Visual Selection Test</title>
</head>
<body>
    <p>magna beta gamma delta</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('v'));
    app.press_key(crossterm::event::KeyCode::Char('e'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_normal_mode_visual_selection.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/normal_mode_visual_selection.svg"),
        "test_normal_mode_visual_selection_yank_svg",
        create_test_failure_handler("test_normal_mode_visual_selection_yank_svg"),
    );

    app.press_key(crossterm::event::KeyCode::Char('y'));
    let copied = app.testing_last_copied_text().unwrap_or_default();
    assert_eq!(copied, "magna");
}

#[test]
#[parallel]
fn test_epub_highlight_palette_modal_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("highlight_palette_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Highlight Palette Test</title>
</head>
<body>
    <p>alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron.</p>
    <p>Second paragraph keeps the modal over real reading content.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('v'));
    app.press_key(crossterm::event::KeyCode::Char('e'));
    app.press_key(crossterm::event::KeyCode::Char('H'));

    assert!(app.is_highlight_palette_active());

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_highlight_palette_modal.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_highlight_palette_modal.svg"),
        "test_epub_highlight_palette_modal_svg",
        create_test_failure_handler("test_epub_highlight_palette_modal_svg"),
    );
}

#[test]
#[parallel]
fn test_epub_highlight_palette_from_mouse_selection_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("highlight_mouse_selection_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Highlight Mouse Selection Test</title>
</head>
<body>
    <p>alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron.</p>
    <p>Second paragraph keeps the modal over real reading content.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Mouse-select "beta gamma" by dragging across it on the first paragraph.
    let (start_col, row) = screen_position_of(&terminal, "beta gamma");
    let end_col = start_col + "beta gamma".chars().count() as u16 - 1;
    let modifiers = crossterm::event::KeyModifiers::empty();
    app.handle_and_drain_mouse_events(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: start_col,
            row,
            modifiers,
        },
        None,
    );
    app.handle_and_drain_mouse_events(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: end_col,
            row,
            modifiers,
        },
        None,
    );
    app.handle_and_drain_mouse_events(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: end_col,
            row,
            modifiers,
        },
        None,
    );

    assert!(
        app.text_reader().has_text_selection(),
        "mouse drag should produce a text selection"
    );

    // H must open the highlight palette for a mouse selection, just like it
    // does for a visual-mode selection in normal mode.
    app.press_key(crossterm::event::KeyCode::Char('H'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_highlight_palette_from_mouse_selection.svg",
        &svg_output,
    )
    .unwrap();

    assert!(
        app.is_highlight_palette_active(),
        "pressing H with a mouse text selection should open the highlight palette"
    );

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_highlight_palette_from_mouse_selection.svg"),
        "test_epub_highlight_palette_from_mouse_selection_svg",
        create_test_failure_handler("test_epub_highlight_palette_from_mouse_selection_svg"),
    );
}

#[test]
#[parallel]
fn test_epub_highlights_all_colors_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("highlight_all_colors_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Highlight Colors Test</title>
</head>
<body>
    <p>Red highlight sample marks the first category.</p>
    <p>Green highlight sample marks the second category.</p>
    <p>Blue highlight sample marks the third category.</p>
    <p>Yellow highlight sample marks the fourth category.</p>
    <p>Purple highlight sample marks the fifth category.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let base_time = Utc.with_ymd_and_hms(2024, 2, 1, 9, 0, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "highlight_all_colors_test.html".to_string());
    let specs = [
        ("Red highlight", HighlightColor::Red),
        ("Green highlight", HighlightColor::Green),
        ("Blue highlight", HighlightColor::Blue),
        ("Yellow highlight", HighlightColor::Yellow),
        ("Purple highlight", HighlightColor::Purple),
    ];

    for (idx, (needle, color)) in specs.iter().enumerate() {
        let (start_line, start_col, end_line, end_col) =
            selection_for_text(app.testing_rendered_lines(), needle, needle.chars().count());
        let target = app
            .testing_comment_target_for_selection(start_line, start_col, end_line, end_col)
            .unwrap_or_else(|| panic!("missing highlight target for {needle}"));
        app.testing_add_comment(Comment::new_highlight(
            chapter_href.clone(),
            target,
            *color,
            base_time + chrono::Duration::minutes(idx as i64),
            Some((*needle).to_string()),
        ));
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_highlights_all_colors.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_highlights_all_colors.svg"),
        "test_epub_highlights_all_colors_svg",
        create_test_failure_handler("test_epub_highlights_all_colors_svg"),
    );
}

/// Highlights made on text after a `<br>` must cover exactly the selected
/// words. Line starts after a line break used to be computed as if the break
/// took no space, and every wrapped line after it drifted one more character.
#[test]
#[parallel]
fn test_epub_highlight_after_line_break_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("highlight_line_break_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Highlight After Line Break Test</title>
</head>
<body>
    <p>The woods are lovely, dark and deep,<br/>But I have promises to keep,<br/>And miles to go before I sleep,<br/>And miles to go before I sleep.</p>
    <p>A short opening line.<br/>Then a long line that keeps going well past the edge of the reading column, so that it has to wrap onto several more lines, and the words picked out near its end are where the highlight should land.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let base_time = Utc.with_ymd_and_hms(2024, 2, 1, 9, 0, 0).unwrap();
    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "highlight_line_break_test.html".to_string());
    let specs = [
        ("promises", HighlightColor::Yellow),
        ("before I sleep.", HighlightColor::Green),
        ("land.", HighlightColor::Blue),
    ];

    for (idx, (needle, color)) in specs.iter().enumerate() {
        let (start_line, start_col, end_line, end_col) =
            selection_for_text(app.testing_rendered_lines(), needle, needle.chars().count());
        let target = app
            .testing_comment_target_for_selection(start_line, start_col, end_line, end_col)
            .unwrap_or_else(|| panic!("missing highlight target for {needle}"));
        app.testing_add_comment(Comment::new_highlight(
            chapter_href.clone(),
            target,
            *color,
            base_time + chrono::Duration::minutes(idx as i64),
            Some((*needle).to_string()),
        ));
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_highlight_after_line_break.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_highlight_after_line_break.svg"),
        "test_epub_highlight_after_line_break_svg",
        create_test_failure_handler("test_epub_highlight_after_line_break_svg"),
    );
}

/// Regression: selecting an entire paragraph (V → H → color) used to drop
/// the highlight silently. `compute_canonical_word_range` collapsed
/// `s == 0 && e >= total_len` to `None`, which made `highlight_range_of`
/// return `None`, which made the renderer skip the highlight. The YAML
/// recorded the highlight; the screen did not.
///
/// The earlier all-colors test never caught this because its selections only
/// covered a 14-char prefix of a 47-char paragraph, so the boundary
/// condition never fired. This test drives the same code path as the user
/// (real key presses through the keymap) and selects a single-line paragraph
/// in full via line-wise visual mode.
#[test]
#[parallel]
fn test_epub_highlight_whole_paragraph_via_visual_line_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("highlight_whole_paragraph.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Whole Paragraph Highlight Test</title>
</head>
<body>
    <p>Whole paragraph highlight test sample.</p>
    <p>Second paragraph keeps the renderer honest.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // n -> normal mode, gg + 0 -> first paragraph, col 0,
    // V -> linewise visual select (the whole line, which is also the whole
    // paragraph for this single-line paragraph), H y -> Yellow highlight.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('y'));

    // Targeted data-layer check: the highlight must be stored with a concrete
    // `word_range`. The earlier bug returned `None` for whole-block
    // selections, which `highlight_range_of` then silently dropped. We assert
    // this BEFORE the snapshot so a regression here points straight at
    // `compute_canonical_word_range` rather than at a colour mismatch.
    {
        let comments_arc = app.text_reader().get_comments();
        let comments = comments_arc.lock().expect("lock comments");
        let all: Vec<_> = comments
            .get_all_comments()
            .iter()
            .filter(|c| c.is_highlight())
            .collect();
        assert_eq!(all.len(), 1, "expected exactly one highlight to be stored");
        let range = all[0].target.word_range();
        assert!(
            matches!(range, Some((s, e)) if s < e),
            "whole-paragraph highlight must store a concrete word_range, got {range:?}"
        );
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_highlight_whole_paragraph.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_highlight_whole_paragraph.svg"),
        "test_epub_highlight_whole_paragraph_via_visual_line_svg",
        create_test_failure_handler("test_epub_highlight_whole_paragraph_via_visual_line_svg"),
    );
}

/// Snapshot the new multi-slice overview shape:
///   > first paragraph wrapped...
///   > [...]
///   > last paragraph wrapped...
/// The `[...]` separator is what telegraphs "this highlight skipped
/// intermediate blocks" — without it the overview row looked like a single
/// continuous quote.
#[test]
#[parallel]
fn test_multi_slice_highlight_overview_shape_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("multi_slice_overview_shape.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Multi Slice Overview Shape</title>
</head>
<body>
    <p>First paragraph holds the anchor end of the multi paragraph selection.</p>
    <p>Middle paragraph that the highlight crosses but should NOT appear in the overview row.</p>
    <p>Last paragraph holds the focus end of the multi paragraph selection.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );
    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // V-highlight across all three paragraphs. The middle paragraph is part
    // of the highlight in the reader, but the overview row should show
    // only first + [...] + last.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    for _ in 0..6 {
        app.press_key(crossterm::event::KeyCode::Char('j'));
    }
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('y'));
    app.testing_set_all_comment_timestamps(Utc.with_ymd_and_hms(2024, 2, 1, 9, 0, 0).unwrap());

    open_comments_viewer(&mut app);
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    // Quick text-level sanity check before the SVG diff: the middle
    // paragraph's body must not appear in the rendered overview, and
    // both `[...]` separator + first/last contents must be present.
    let rendered_text: String = svg_output
        .lines()
        .filter(|l| l.contains("<tspan"))
        .map(|l| {
            let mut s = l.to_string();
            while let (Some(lt), Some(gt)) = (s.find('<'), s.find('>')) {
                if lt < gt {
                    s.replace_range(lt..=gt, "");
                } else {
                    break;
                }
            }
            s
        })
        .collect::<Vec<_>>()
        .join("");
    let normalized: String = rendered_text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        normalized.contains("[...]"),
        "overview must show the [...] separator for multi-slice quotes"
    );
    assert!(
        normalized.contains("Firstparagraphholds"),
        "overview must render the first slice's text"
    );
    assert!(
        normalized.contains("Lastparagraphholds"),
        "overview must render the last slice's text"
    );
    assert!(
        !normalized.contains("Middleparagraphthat"),
        "overview must NOT include the middle slice's text — that's the whole point of first/[...]/last"
    );

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_multi_slice_highlight_overview_shape.svg",
        &svg_output,
    )
    .unwrap();
    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/multi_slice_highlight_overview_shape.svg"),
        "test_multi_slice_highlight_overview_shape_svg",
        create_test_failure_handler("test_multi_slice_highlight_overview_shape_svg"),
    );
}

/// Multi-slice highlight spanning a list item AND a following paragraph.
/// Exercises the non-paragraph capture path: the first slice is a
/// `BlockSubtarget::ListItem` and the second is `BlockSubtarget::Paragraph`,
/// produced by the same `compute_selection_target` call. Confirms the
/// slice-level scope match (`slice_matches_scope`) finds the right slice
/// inside each block's own render path (list rendering vs. paragraph
/// rendering use different highlight-collection entry points).
#[test]
#[parallel]
fn test_multi_slice_across_list_item_and_paragraph_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("multi_slice_list_paragraph.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>List Item Plus Paragraph</title>
</head>
<body>
    <ul>
        <li>First list item content for the multi-slice highlight.</li>
    </ul>
    <p>Following paragraph after the list ends here.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );
    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // n -> normal, gg -> top, 0 -> col 0. V starts line-wise visual at the
    // list item line, then enough j's to cross into the paragraph. The
    // capture must produce ONE multi-slice highlight with two slices of
    // DIFFERENT subtarget shapes.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    // Walk down past the list item, the implicit blank, and onto the paragraph.
    // Linewise V "sticks" cursor to end-of-line so extra j's are harmless.
    for _ in 0..6 {
        app.press_key(crossterm::event::KeyCode::Char('j'));
    }
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('y'));

    use bookokrat::comments::BlockSubtarget;
    {
        let comments_arc = app.text_reader().get_comments();
        let comments = comments_arc.lock().expect("lock comments");
        let highlights: Vec<_> = comments
            .get_all_comments()
            .iter()
            .filter(|c| c.is_highlight())
            .cloned()
            .collect();
        assert_eq!(
            highlights.len(),
            1,
            "expected one multi-slice highlight, got {}",
            highlights.len()
        );
        let slices = highlights[0].target.slices();
        assert_eq!(
            slices.len(),
            2,
            "expected slices for the list item AND the paragraph, got {}",
            slices.len()
        );

        // Subtarget kinds must mirror the structurally different blocks the
        // user crossed: one ListItem, one Paragraph. The order depends on
        // document layout but the SET should match.
        let mut kinds: Vec<&'static str> = slices
            .iter()
            .map(|s| match s.subtarget {
                BlockSubtarget::ListItem { .. } => "list_item",
                BlockSubtarget::Paragraph { .. } => "paragraph",
                BlockSubtarget::QuoteParagraph { .. } => "quote_paragraph",
                BlockSubtarget::DefinitionItem { .. } => "definition_item",
                BlockSubtarget::CodeLines { .. } => "code_lines",
            })
            .collect();
        kinds.sort_unstable();
        assert_eq!(
            kinds,
            vec!["list_item", "paragraph"],
            "expected exactly one ListItem + one Paragraph slice, got {kinds:?}"
        );

        let mut nodes: Vec<_> = slices.iter().map(|s| s.block.node_index).collect();
        nodes.sort_unstable();
        nodes.dedup();
        assert_eq!(
            nodes.len(),
            2,
            "slices must target distinct AST nodes (the list block + the paragraph), got {nodes:?}"
        );
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_multi_slice_list_paragraph.svg",
        &svg_output,
    )
    .unwrap();
    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/multi_slice_list_paragraph.svg"),
        "test_multi_slice_across_list_item_and_paragraph_svg",
        create_test_failure_handler("test_multi_slice_across_list_item_and_paragraph_svg"),
    );
}

/// Partial overlap across multi-slice: existing single-slice highlight on
/// paragraph 1, user then V-selects across paragraphs 1+2 and picks a
/// different colour. The palette's range overlap detection
/// (`find_overlapping_highlight`, slice-aware) catches the existing
/// highlight, so the dispatcher takes the visual-mode REPLACE path:
/// delete-the-old then add-the-new-from-selection. Final state: ONE
/// yellow multi-slice highlight covering both paragraphs; the original
/// green single-slice is gone. This exercises:
///   - per-slice overlap detection against an incoming multi-slice target;
///   - the palette's choice of "replace" rather than "reject" when overlap
///     is found in visual mode;
///   - `delete_comment_by_id` + `add_highlight_from_visual_selection` as
///     a clean atomic pair (no leaked stale comment, no double-write).
#[test]
#[parallel]
fn test_multi_slice_overlap_in_visual_mode_replaces_existing_highlight_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("multi_slice_overlap.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Multi Slice Overlap Test</title>
</head>
<body>
    <p>First paragraph that will hold the existing highlight.</p>
    <p>Second paragraph that the multi-slice attempt would also touch.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );
    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Step 1: place a SINGLE-slice green highlight on paragraph 1.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('g'));

    let original_id = {
        let comments_arc = app.text_reader().get_comments();
        let guard = comments_arc.lock().expect("lock comments");
        let h = guard
            .get_all_comments()
            .iter()
            .find(|c| c.is_highlight())
            .cloned()
            .expect("first highlight saved");
        assert_eq!(h.target.slices().len(), 1, "step 1 must be single-slice");
        assert_eq!(h.highlight_color(), Some(crate::HighlightColor::Green));
        h.id.clone()
    };

    // Step 2: V across BOTH paragraphs and pick a DIFFERENT colour. The
    // selection overlaps the existing green highlight, so the palette
    // takes the visual-mode replace path.
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('y'));

    {
        let comments_arc = app.text_reader().get_comments();
        let guard = comments_arc.lock().expect("lock comments");
        let highlights: Vec<_> = guard
            .get_all_comments()
            .iter()
            .filter(|c| c.is_highlight())
            .cloned()
            .collect();
        assert_eq!(
            highlights.len(),
            1,
            "replace must keep total count at 1, got {} highlights — a leaked stale comment or a double-write",
            highlights.len()
        );
        assert_ne!(
            highlights[0].id, original_id,
            "the surviving highlight must be the NEW one (delete-then-add), not the original"
        );
        assert_eq!(
            highlights[0].highlight_color(),
            Some(crate::HighlightColor::Yellow),
            "color must be the freshly-picked one"
        );
        assert_eq!(
            highlights[0].target.slices().len(),
            2,
            "the replacement must be a multi-slice covering both paragraphs"
        );
        let mut nodes: Vec<_> = highlights[0]
            .target
            .slices()
            .iter()
            .map(|s| s.block.node_index)
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        assert_eq!(
            nodes.len(),
            2,
            "the two slices must target distinct paragraph nodes, got {nodes:?}"
        );
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_multi_slice_overlap_replace.svg",
        &svg_output,
    )
    .unwrap();
    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/multi_slice_overlap_replace.svg"),
        "test_multi_slice_overlap_in_visual_mode_replaces_existing_highlight_svg",
        create_test_failure_handler(
            "test_multi_slice_overlap_in_visual_mode_replaces_existing_highlight_svg",
        ),
    );
}

/// Regression: when the cursor lands inside the SECOND slice of a multi-
/// paragraph highlight, the highlight palette must still recognise it.
/// `highlight_hits_in_range` previously did `comment.target.word_range()`
/// which always returned the *first* slice's range, so a cursor positioned
/// PAST the first slice's range (i.e. inside the second paragraph but at a
/// column the first paragraph doesn't reach) silently missed the
/// highlight.
///
/// Construction: paragraph 1 is short (~25 chars), paragraph 2 is long
/// (~120 chars). After V-highlighting both, slice 1's word_range is
/// (0, ~25) and slice 2's is (0, ~120). With cursor at the END of
/// paragraph 2 (column ~119), pre-fix code checks 119 against slice 1's
/// (0, 25) — fails — and reports no hit. Post-fix it checks against
/// slice 2's (0, 120) and finds the highlight.
#[test]
#[parallel]
fn test_highlight_palette_finds_multi_slice_under_cursor_past_first_slice_length() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(160, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("palette_mismatched_slices.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Palette Mismatched Slices Test</title>
</head>
<body>
    <p>Short first paragraph.</p>
    <p>Long second paragraph with lots of words to push the column position well past the first paragraph's length boundary today.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // V-highlight both paragraphs → one multi-slice yellow highlight.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('y'));

    // G $ → last line, end of line. Cursor lands at the end of paragraph 2,
    // which is past paragraph 1's length. With the bug this position would
    // be outside slice 1's range and the highlight is not detected.
    app.press_key(crossterm::event::KeyCode::Char('G'));
    app.press_key(crossterm::event::KeyCode::Char('$'));
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let hit = app.text_reader().highlight_for_palette();
    assert!(
        hit.is_some(),
        "highlight_for_palette must find the multi-slice highlight when the cursor is past slice 1's range — pre-fix used target.word_range() which only returned slice 1, missing cursors in slice 2's domain"
    );
    let (_, color) = hit.unwrap();
    assert_eq!(color, crate::HighlightColor::Yellow);
}

/// Multi-paragraph highlight via line-wise visual mode produces a group of
/// per-paragraph highlights sharing a `group_id`. Drives the real key path
/// (n / gg / 0 / V / j / j / H / y) so the entire capture pipeline is
/// exercised — selection target computation, multi-segment split, group_id
/// assignment, and persistence.
#[test]
#[parallel]
fn test_epub_highlight_across_two_paragraphs_via_visual_line_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("highlight_two_paragraphs.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Multi Paragraph Highlight Test</title>
</head>
<body>
    <p>First paragraph holds the anchor end of the selection.</p>
    <p>Second paragraph holds the focus end of the selection.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // n -> normal mode, gg + 0 -> first paragraph col 0,
    // V -> linewise visual, j j -> extend through the blank line into the
    // second paragraph, H y -> Yellow highlight.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('H'));
    app.press_key(crossterm::event::KeyCode::Char('y'));

    // Data-layer asserts: ONE multi-slice highlight (was N grouped Comments
    // pre-refactor). Two slices targeting distinct paragraph node indices.
    {
        let comments_arc = app.text_reader().get_comments();
        let comments = comments_arc.lock().expect("lock comments");
        let all: Vec<_> = comments
            .get_all_comments()
            .iter()
            .filter(|c| c.is_highlight())
            .cloned()
            .collect();
        assert_eq!(
            all.len(),
            1,
            "expected exactly one multi-slice highlight, got {}",
            all.len()
        );
        let slices = all[0].target.slices();
        assert_eq!(
            slices.len(),
            2,
            "expected two slices for a two-paragraph selection, got {}",
            slices.len()
        );
        let mut nodes: Vec<_> = slices.iter().map(|s| s.block.node_index).collect();
        nodes.sort_unstable();
        nodes.dedup();
        assert_eq!(
            nodes.len(),
            2,
            "expected two distinct node indices, got {nodes:?}"
        );
    }

    // Open the comments overview: the single multi-slice highlight must
    // render as ONE row. The viewer no longer needs special group_map
    // collapse logic — one Comment = one entry by construction.
    open_comments_viewer(&mut app);
    let entry_count_before = app.comments_viewer().expect("viewer opened").entry_count();
    assert_eq!(
        entry_count_before, 1,
        "multi-slice highlight must render as a single overview row, got {entry_count_before}"
    );

    // Delete-by-id removes the whole multi-slice Comment in one shot.
    // No fan-out needed — there's only one Comment to delete.
    {
        let comments_arc = app.text_reader().get_comments();
        let first_id = {
            let guard = comments_arc.lock().expect("lock comments");
            guard
                .get_all_comments()
                .iter()
                .find(|c| c.is_highlight())
                .map(|c| c.id.clone())
                .expect("highlight present")
        };
        {
            let mut guard = comments_arc.lock().expect("lock comments");
            guard
                .delete_comment_by_id(&first_id)
                .expect("delete succeeds");
        }
        let guard = comments_arc.lock().expect("lock comments");
        let surviving: Vec<_> = guard
            .get_all_comments()
            .iter()
            .filter(|c| c.is_highlight())
            .collect();
        assert!(
            surviving.is_empty(),
            "delete must remove the multi-slice highlight, surviving={}",
            surviving.len()
        );
    }
}

/// Selecting two paragraphs in visual-line mode and pressing `a` produces
/// exactly ONE multi-slice Comment (not two). Drives the real key path
/// through capture so this guards both the unified `compute_selection_target`
/// and `save_comment` paths against regressing to per-block N-Comments.
#[test]
#[parallel]
fn test_epub_comment_across_two_paragraphs_via_visual_line_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("comment_two_paragraphs.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Multi Paragraph Comment Test</title>
</head>
<body>
    <p>First paragraph holds the anchor end of the comment selection.</p>
    <p>Second paragraph holds the focus end of the comment selection.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // n -> normal mode, gg + 0 -> first paragraph col 0,
    // V -> linewise visual, j j -> through the blank line into the
    // second paragraph, a -> open comment textarea.
    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('V'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    // Type the comment body. tui-textarea consumes each char in turn.
    for ch in "spans two paragraphs".chars() {
        app.press_key(crossterm::event::KeyCode::Char(ch));
    }
    // Esc saves and exits comment input mode.
    app.press_key(crossterm::event::KeyCode::Esc);
    app.testing_set_all_comment_timestamps(Utc.with_ymd_and_hms(2024, 2, 1, 9, 0, 0).unwrap());

    // Data-layer asserts: ONE multi-slice Comment carrying the typed body,
    // two slices targeting distinct paragraph node indices. If the capture
    // ever regresses to N single-slice Comments (one per paragraph) this
    // count flips to 2 and the assertion fires before the SVG diff.
    {
        let comments_arc = app.text_reader().get_comments();
        let comments = comments_arc.lock().expect("lock comments");
        let all: Vec<_> = comments
            .get_all_comments()
            .iter()
            .filter(|c| c.is_comment())
            .cloned()
            .collect();
        assert_eq!(
            all.len(),
            1,
            "expected exactly one multi-slice comment, got {}",
            all.len()
        );
        assert_eq!(all[0].content, "spans two paragraphs");
        let slices = all[0].target.slices();
        assert_eq!(
            slices.len(),
            2,
            "expected two slices for a two-paragraph comment, got {}",
            slices.len()
        );
        let mut nodes: Vec<_> = slices.iter().map(|s| s.block.node_index).collect();
        nodes.sort_unstable();
        nodes.dedup();
        assert_eq!(
            nodes.len(),
            2,
            "expected two distinct node indices, got {nodes:?}"
        );
    }

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_epub_comment_across_two_paragraphs.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/epub_comment_across_two_paragraphs.svg"),
        "test_epub_comment_across_two_paragraphs_via_visual_line_svg",
        create_test_failure_handler("test_epub_comment_across_two_paragraphs_via_visual_line_svg"),
    );
}

#[test]
#[parallel]
fn test_comment_input_placement_from_visual_selection_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(90, 16);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("comment_input_placement_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Comment Input Placement Test</title>
</head>
<body>
    <p>alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega.</p>
    <p>Second paragraph to ensure there is enough content below the selection for textarea placement.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('v'));
    app.press_key(crossterm::event::KeyCode::Char('e'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_comment_input_placement_from_visual_selection.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/comment_input_placement_from_visual_selection.svg"),
        "test_comment_input_placement_from_visual_selection_svg",
        create_test_failure_handler("test_comment_input_placement_from_visual_selection_svg"),
    );
}

#[test]
#[parallel]
fn test_normal_mode_jump_to_bottom_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let mut paragraphs = String::new();
    for idx in 0..80 {
        paragraphs.push_str(&format!(
            "    <p>Paragraph {idx}: lorem ipsum dolor sit amet.</p>\n"
        ));
    }
    paragraphs.push_str("    <p>THE END</p>\n");

    let content = format!(
        r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Jump Test</title>
</head>
<body>
    <h1>Jump Test Document</h1>
{paragraphs}
</body>
</html>
"#
    );

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("jump_test.html");
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('G'));
    app.press_key(crossterm::event::KeyCode::Char('V'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_normal_mode_jump_to_bottom.svg",
        &svg_output,
    )
    .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('y'));
    let copied = app.testing_last_copied_text().unwrap_or_default();
    assert_eq!(copied, "THE END");

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/normal_mode_jump_to_bottom.svg"),
        "test_normal_mode_jump_to_bottom_svg",
        create_test_failure_handler("test_normal_mode_jump_to_bottom_svg"),
    );
}

#[test]
#[parallel]
fn test_normal_mode_counted_motion_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let mut paragraphs = String::new();
    for idx in 1..=20 {
        paragraphs.push_str(&format!("    <p>Line {idx:02}</p>\n"));
    }

    let content = format!(
        r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Count Motion Test</title>
</head>
<body>
{paragraphs}
</body>
</html>
"#
    );

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("count_motion_test.html");
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('1'));
    app.press_key(crossterm::event::KeyCode::Char('2'));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('V'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_normal_mode_counted_motion.svg",
        &svg_output,
    )
    .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('y'));
    let copied = app.testing_last_copied_text().unwrap_or_default();
    assert_eq!(copied, "Line 15");

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/normal_mode_counted_motion.svg"),
        "test_normal_mode_counted_motion_svg",
        create_test_failure_handler("test_normal_mode_counted_motion_svg"),
    );
}

#[test]
#[parallel]
fn test_image_inside_anchor_link_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let temp_dir = tempfile::tempdir().unwrap();

    // Create a simple 10x10 red PNG image
    let image_path = temp_dir.path().join("test_image.png");
    let img = image::RgbImage::from_fn(10, 10, |_, _| image::Rgb([255u8, 0u8, 0u8]));
    img.save(&image_path).unwrap();

    // Create a second chapter file that the link will point to (named to come after main file alphabetically)
    let chapter2_path = temp_dir.path().join("z_chapter2.html");
    let chapter2_content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Chapter 2</title></head>
<body>
    <h1>Chapter 2</h1>
    <p>This is the target chapter.</p>
</body>
</html>"#;
    std::fs::write(&chapter2_path, chapter2_content).unwrap();

    // Create main HTML with image inside anchor tag (similar to the real-world case)
    // Named to come first alphabetically so it's loaded as the first chapter
    let temp_html_path = temp_dir.path().join("a_image_link_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Image Link Test</title>
</head>
<body>
    <p>Text before the linked image.</p>
    <p><a href="z_chapter2.html#section1"><img src="test_image.png" alt="Cover Image" /></a></p>
    <p>Text after the linked image.</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_image_inside_anchor_link.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/image_inside_anchor_link.svg"),
        "test_image_inside_anchor_link_svg",
        create_test_failure_handler("test_image_inside_anchor_link_svg"),
    );
}

#[test]
#[parallel]
fn test_image_adaptive_viewport_height_svg() {
    ensure_test_report_initialized();
    set_theme_by_index(0);

    let temp_dir = tempfile::tempdir().unwrap();

    // Portrait image with "regular" classification (>=64px sides, aspect <= 3.0,
    // height >= 150) so its placeholder height adapts to the viewport instead of
    // using the compact small/wide sizing. Same aspect ratio as the issue #181 cover.
    // Image metadata only resolves for EPUB books (ImageStorage registers extracted
    // book dirs), so build a minimal EPUB with the PNG embedded.
    let mut png_bytes: Vec<u8> = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(270, 384, |_, _| {
        image::Rgb([0u8, 128u8, 255u8])
    }))
    .write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .unwrap();

    let epub_path = temp_dir.path().join("adaptive_image_test.epub");
    {
        use std::io::Write;
        use zip::write::FileOptions;

        let file = std::fs::File::create(&epub_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);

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

        zip.start_file("OEBPS/content.opf", FileOptions::default())
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="BookId" version="2.0">
    <metadata>
        <dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">Adaptive Image Test</dc:title>
        <dc:creator xmlns:dc="http://purl.org/dc/elements/1.1/">Test Author</dc:creator>
        <dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/" id="BookId">adaptive-image-test</dc:identifier>
        <dc:language xmlns:dc="http://purl.org/dc/elements/1.1/">en</dc:language>
    </metadata>
    <manifest>
        <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
        <item id="chapter1" href="chapters/chapter1.xhtml" media-type="application/xhtml+xml"/>
        <item id="cover-image" href="images/portrait_cover.png" media-type="image/png"/>
    </manifest>
    <spine toc="ncx">
        <itemref idref="chapter1"/>
    </spine>
</package>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/toc.ncx", FileOptions::default())
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
    <head>
        <meta name="dtb:uid" content="adaptive-image-test"/>
        <meta name="dtb:depth" content="1"/>
    </head>
    <docTitle><text>Adaptive Image Test</text></docTitle>
    <navMap>
        <navPoint id="navpoint1" playOrder="1">
            <navLabel><text>Chapter 1</text></navLabel>
            <content src="chapters/chapter1.xhtml"/>
        </navPoint>
    </navMap>
</ncx>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/chapters/chapter1.xhtml", FileOptions::default())
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Chapter 1</title></head>
<body>
    <p>Text before the portrait image.</p>
    <p><img src="../images/portrait_cover.png" alt="Portrait Cover"/></p>
    <p>Text after the portrait image.</p>
</body>
</html>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/images/portrait_cover.png", FileOptions::default())
            .unwrap();
        zip.write_all(&png_bytes).unwrap();

        zip.finish().unwrap();
    }

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let image_cache_dir = TempDir::new().expect("Failed to create temp image cache dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        Some("/dev/null"),
        false,
        Some(comments_dir.path()),
        Some(image_cache_dir.path().to_path_buf()),
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    // Before/after a viewport resize with the same App instance: the initial
    // tall render sizes the placeholder to fill the viewport, and the second
    // draw at a shorter terminal exercises prepare_images_for_viewport's
    // height invalidation, shrinking the placeholder to the new viewport.
    // (On main both draws show the fixed 15-row placeholder.)
    let mut tall_terminal = create_test_terminal(100, 40);
    tall_terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let tall_svg = terminal_to_svg(&tall_terminal);

    let mut short_terminal = create_test_terminal(100, 22);
    short_terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let short_svg = terminal_to_svg(&short_terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_image_adaptive_height_tall_initial.svg",
        &tall_svg,
    )
    .unwrap();
    std::fs::write(
        "tests/snapshots/debug_image_adaptive_height_short_after_resize.svg",
        &short_svg,
    )
    .unwrap();

    assert_svg_snapshot(
        tall_svg.clone(),
        std::path::Path::new("tests/snapshots/image_adaptive_height_tall_initial.svg"),
        "test_image_adaptive_viewport_height_svg",
        create_test_failure_handler("test_image_adaptive_viewport_height_svg"),
    );

    assert_svg_snapshot(
        short_svg.clone(),
        std::path::Path::new("tests/snapshots/image_adaptive_height_short_after_resize.svg"),
        "test_image_adaptive_viewport_height_svg",
        create_test_failure_handler("test_image_adaptive_viewport_height_svg"),
    );
}

fn count_underlined_chars_in_needle(
    lines: &[bookokrat::markdown_text_reader::RenderedLine],
    needle: &str,
) -> usize {
    for line in lines {
        if let Some(byte_idx) = line.raw_text.find(needle) {
            let needle_start = line.raw_text[..byte_idx].chars().count();
            let needle_end = needle_start + needle.chars().count();

            let mut current_col = 0usize;
            let mut underlined = 0usize;
            for span in &line.spans {
                let span_len = span.content.chars().count();
                let span_start = current_col;
                let span_end = span_start + span_len;
                let overlap_start = span_start.max(needle_start);
                let overlap_end = span_end.min(needle_end);
                if overlap_start < overlap_end
                    && span.style.add_modifier.contains(Modifier::UNDERLINED)
                {
                    underlined += overlap_end - overlap_start;
                }
                current_col = span_end;
            }

            return underlined;
        }
    }

    panic!("could not find needle in rendered lines: {needle}");
}

#[test]
#[parallel]
fn test_visual_mode_comment_selection_includes_cursor_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(90, 18);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir
        .path()
        .join("visual_comment_cursor_inclusive_test.html");
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Visual Comment Cursor Inclusive Test</title>
</head>
<body>
    <p>alpha beta gamma</p>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char('n'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('g'));
    app.press_key(crossterm::event::KeyCode::Char('0'));
    app.press_key(crossterm::event::KeyCode::Char('v'));
    for _ in 0..4 {
        app.press_key(crossterm::event::KeyCode::Char('l'));
    }
    app.press_key(crossterm::event::KeyCode::Char('a'));
    app.press_key(crossterm::event::KeyCode::Char('x'));
    app.press_key(crossterm::event::KeyCode::Esc);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    let underlined_alpha = count_underlined_chars_in_needle(app.testing_rendered_lines(), "alpha");
    assert_eq!(
        underlined_alpha, 5,
        "visual mode comment selection should include cursor character"
    );

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_visual_mode_comment_selection_includes_cursor.svg",
        &svg_output,
    )
    .unwrap();
    assert!(
        svg_output.contains("underline-rgb-C594C5") || svg_output.contains("underline"),
        "expected underline styling to be present in SVG output"
    );
}

#[test]
#[parallel]
fn test_list_comment_target_stable_in_zen_margin_svg() {
    ensure_test_report_initialized();
    // 80-col terminal → content area ~50 cols with sidebar → text wraps 4-6 times.
    //
    // The bug: word_range is computed from post-wrap cumulative line lengths,
    // but annotation underlines are applied to pre-wrap spans (at offset 0).
    // Each wrap point consumes one space that the post-wrap path doesn't count,
    // so the underline drifts LEFT by (number of wrap points before the anchor).
    //
    // With ~5 wraps before each anchor the underline shifts ~5 chars left,
    // clearly underlining the WRONG characters in the snapshot.
    let mut terminal = create_test_terminal(80, 55);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("target_stability_test.html");
    // Each block is ~250-300 chars with the anchor word near the END,
    // maximizing accumulated drift from wrap-consumed whitespace.
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Target Stability</title></head>
<body>
    <p>The rendering engine processes text wrapping across varying terminal widths and viewport settings and when annotations are applied to selected word ranges within paragraph content the underline decorations must track the correct characters accurately through many line wrapping points to correctly highlight anchorpara at the end.</p>
    <ul>
        <li>Short first item</li>
        <li>This second bullet item has enough body text flowing across several wrapped lines in the terminal display requiring accurate cumulative offset tracking through every wrap boundary to properly position annotation underlines on the intended characters reaching anchorbullet near the very end.</li>
    </ul>
    <blockquote>
        <p>Short intro.</p>
        <p>This longer quoted passage runs across many wrapped lines in the terminal output with the quote prefix reducing available text width and forcing earlier line breaks through the body text before finally reaching the target word anchorquote placed near the very end.</p>
    </blockquote>
    <dl>
        <dt>Term Alpha</dt>
        <dd>This definition body spans several wrapped lines with the indentation prefix reducing available text width and causing additional line breaks through the content body before finally arriving at the annotation target anchordef placed near the end of this definition text.</dd>
    </dl>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    // Initial render to get line positions
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    let needles = [
        ("anchorpara", "paragraph"),
        ("anchorbullet", "unordered list"),
        ("anchorquote", "blockquote"),
        ("anchordef", "definition list"),
    ];

    let chapter_href = app
        .testing_current_chapter_file()
        .unwrap_or_else(|| "target_stability_test.html".to_string());
    let base_time = Utc.with_ymd_and_hms(2024, 2, 13, 10, 40, 0).unwrap();

    // Select each anchor word and create a comment from the selection.
    // With old code the word_range drifts by the number of wrap points;
    // with new canonical offsets the word_range is exact.
    for (i, (needle, label)) in needles.iter().enumerate() {
        let (sl, sc, el, ec) = {
            let rendered_lines = app.testing_rendered_lines();
            selection_for_text(rendered_lines, needle, needle.chars().count())
        };
        let target = app
            .testing_comment_target_for_selection(sl, sc, el, ec)
            .unwrap_or_else(|| panic!("missing {label} target"));

        app.testing_add_comment(Comment {
            id: format!("stability-{i}"),
            chapter_href: chapter_href.clone(),
            target,
            content: format!("Comment on {needle}"),
            body: AnnotationBody::Comment,
            updated_at: base_time,
            quoted_text: None,
        });
    }

    // Re-render with comments visible.
    // With old code the underlines are shifted left by ~5 chars (wrong text underlined).
    // With fixed code the underlines land exactly on the anchor words.
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_list_comment_target_stable_in_zen_margin.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/list_comment_target_stable_in_zen_margin.svg"),
        "test_list_comment_target_stable_in_zen_margin_svg",
        create_test_failure_handler("test_list_comment_target_stable_in_zen_margin_svg"),
    );
}

/// Test that Ctrl+l (force redraw) recovers a clean screen after corruption
/// and does NOT navigate to the next chapter (regression test for Ctrl+l
/// leaking as plain 'l' into chapter navigation).
#[test]
#[parallel]
fn test_help_popup_search_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);

    // Open help popup with '?'
    app.press_key(crossterm::event::KeyCode::Char('?'));

    // Start search with '/'
    app.press_key(crossterm::event::KeyCode::Char('/'));

    // Type "toggle"
    for ch in "toggle".chars() {
        app.press_key(crossterm::event::KeyCode::Char(ch));
    }

    // Confirm search with Enter
    app.press_key(crossterm::event::KeyCode::Enter);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps);
        })
        .unwrap();

    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_help_popup_search.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output,
        std::path::Path::new("tests/snapshots/help_popup_search.svg"),
        "test_help_popup_search_svg",
        create_test_failure_handler("test_help_popup_search_svg"),
    );
}

#[test]
#[parallel]
fn test_ctrl_l_force_redraw_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    app.focused_panel = FocusedPanel::Main(MainPanel::Content);

    // Navigate to chapter 2 so we can verify Ctrl+l doesn't advance to chapter 3
    app.press_key(crossterm::event::KeyCode::Char('l'));

    // Draw the clean state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps);
        })
        .unwrap();

    // Corrupt the display by rendering garbage over it
    terminal
        .draw(|f| {
            let area = f.area();
            let garbage_lines: Vec<ratatui::text::Line> = (0..area.height)
                .map(|_| ratatui::text::Line::from("XXXXXXXXX CORRUPTED GARBAGE DISPLAY XXXXXXXXX"))
                .collect();
            let garbage = ratatui::widgets::Paragraph::new(garbage_lines);
            f.render_widget(garbage, area);
        })
        .unwrap();

    // Snapshot the corrupted state to prove corruption happened
    let corrupted_svg = terminal_to_svg(&terminal);
    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_ctrl_l_force_redraw_corrupted.svg",
        &corrupted_svg,
    )
    .unwrap();
    assert_svg_snapshot(
        corrupted_svg,
        std::path::Path::new("tests/snapshots/ctrl_l_force_redraw_corrupted.svg"),
        "test_ctrl_l_force_redraw_svg_corrupted",
        create_test_failure_handler("test_ctrl_l_force_redraw_svg_corrupted"),
    );

    // Press Ctrl+l — should set pending_force_redraw, NOT navigate chapters
    app.press_key_with_modifiers(
        crossterm::event::KeyCode::Char('l'),
        crossterm::event::KeyModifiers::CONTROL,
    );
    assert!(
        app.pending_force_redraw,
        "Ctrl+l should set pending_force_redraw"
    );

    // Simulate what the event loop does: clear terminal then redraw
    app.pending_force_redraw = false;
    terminal.clear().unwrap();

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps);
        })
        .unwrap();
    let recovered_svg = terminal_to_svg(&terminal);

    std::fs::write(
        "tests/snapshots/debug_ctrl_l_force_redraw_recovered.svg",
        &recovered_svg,
    )
    .unwrap();

    // The recovered state should show clean chapter 2 content,
    // NOT chapter 3 (which would mean Ctrl+l leaked as plain 'l').
    assert_svg_snapshot(
        recovered_svg,
        std::path::Path::new("tests/snapshots/ctrl_l_force_redraw_recovered.svg"),
        "test_ctrl_l_force_redraw_svg_recovered",
        create_test_failure_handler("test_ctrl_l_force_redraw_svg_recovered"),
    );
}

#[test]
#[serial]
fn test_justify_text_on_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);

    // Zen mode for full-width text
    app.set_zen_mode(true);
    app.press_key(crossterm::event::KeyCode::Tab);

    // Enable justify via Space+j
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('j'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_justify_text_on.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output,
        std::path::Path::new("tests/snapshots/justify_text_on.svg"),
        "test_justify_text_on_svg",
        create_test_failure_handler("test_justify_text_on_svg"),
    );
}

#[test]
#[serial]
fn test_justify_text_off_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);

    // Zen mode for full-width text
    app.set_zen_mode(true);
    app.press_key(crossterm::event::KeyCode::Tab);

    // Enable justify then disable — toggle twice
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('j'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_justify_text_off.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output,
        std::path::Path::new("tests/snapshots/justify_text_off.svg"),
        "test_justify_text_off_svg",
        create_test_failure_handler("test_justify_text_off_svg"),
    );
}

#[test]
#[serial]
fn test_search_with_justified_text_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 30);

    // Content with paragraphs long enough to trigger justification.
    // The phrase "the quick brown fox" must appear in a line that gets justified
    // (i.e. not the last wrapped line of a paragraph).
    let content = r#"<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Justify Search Test</title></head>
<body>
<h1>Animals</h1>
<p>Once upon a time the quick brown fox jumped over the lazy dog while the sun was setting behind the hills and the birds were singing their evening songs in the distance quietly.</p>
<p>In the meadow below the quick brown fox found a stream where the water sparkled under the fading light and the frogs began their nightly chorus among the reeds and stones.</p>
</body>
</html>
"#;

    let temp_dir = tempfile::tempdir().unwrap();
    std::fs::write(temp_dir.path().join("justify_search.html"), content).unwrap();

    set_theme_by_index(0);

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        None,
        false,
        Some(comments_dir.path()),
        None,
    );

    open_first_book(&mut app);

    // Zen mode for full-width text, then focus content panel
    app.set_zen_mode(true);
    app.press_key(crossterm::event::KeyCode::Tab);

    // Enable justify via Space+j
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('j'));

    // Initial draw to establish justified content
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Search for a multi-word phrase that spans a justified gap
    app.press_key(crossterm::event::KeyCode::Char('/'));
    for ch in "quick brown fox".chars() {
        app.press_key(crossterm::event::KeyCode::Char(ch));
    }
    app.press_key(crossterm::event::KeyCode::Enter);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_search_justified_text.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output,
        std::path::Path::new("tests/snapshots/search_justified_text.svg"),
        "test_search_with_justified_text_svg",
        create_test_failure_handler("test_search_with_justified_text_svg"),
    );
}

#[test]
#[parallel]
fn test_div_with_inline_content_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 30);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_html_path = temp_dir.path().join("div_inline_test.html");
    let content = r#"<?xml version='1.0' encoding='utf-8'?>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">
<head><title>Inline Content Test</title></head>
<body>
<div class="title"><span class="first-letter">S</span>teve Jobs had difficulty figuring out how to position the machine he was building.</div>
<div class="separator">_____________</div>
<span class="body-text">This is a top-level span acting as a paragraph with <em>emphasis</em> inside.</span>
<em>This entire paragraph is emphasized at block level.</em>
<strong>Bold text at block level should also render.</strong>
<div class="body-text">Foremost among the workstation manufacturers was a company called <span class="italic">Sun Microsystems</span>, based in Mountain View, California.</div>
</body>
</html>
"#;
    std::fs::write(&temp_html_path, content).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(temp_dir.path().to_str().unwrap()),
        Some("/dev/null"),
        false,
        Some(comments_dir.path()),
        None,
    );

    app.press_key(crossterm::event::KeyCode::Enter);
    app.press_key(crossterm::event::KeyCode::Tab);

    // Zen mode for clean view
    app.set_zen_mode(true);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_div_with_inline_content.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output,
        std::path::Path::new("tests/snapshots/div_with_inline_content.svg"),
        "test_div_with_inline_content_svg",
        create_test_failure_handler("test_div_with_inline_content_svg"),
    );
}

/// Helper: open book in zen mode, draw once, Ctrl+F, draw, Ctrl+B, draw.
/// Returns (svg_start, svg_after_ctrl_f, svg_after_ctrl_b).
fn full_screen_scroll_roundtrip(
    terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
    app: &mut App,
    zen: bool,
) -> (String, String, String) {
    open_first_test_book(app);

    if zen {
        app.set_zen_mode(true);
    }

    // Draw once to initialize visible_height
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // In non-zen mode, scroll past the empty first lines
    if !zen {
        for _ in 0..2 {
            app.press_key(crossterm::event::KeyCode::Char('j'));
        }
    }

    // Draw start state
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_start = terminal_to_svg(terminal);

    // Ctrl+F
    app.press_key_with_modifiers(
        crossterm::event::KeyCode::Char('f'),
        crossterm::event::KeyModifiers::CONTROL,
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    app.testing_expire_highlights();
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_after_ctrl_f = terminal_to_svg(terminal);

    // Ctrl+B
    app.press_key_with_modifiers(
        crossterm::event::KeyCode::Char('b'),
        crossterm::event::KeyModifiers::CONTROL,
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    app.testing_expire_highlights();
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_after_ctrl_b = terminal_to_svg(terminal);

    (svg_start, svg_after_ctrl_f, svg_after_ctrl_b)
}

#[test]
#[parallel]
fn test_zen_ctrl_f_page_down_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();
    let (_, svg_after_ctrl_f, _) = full_screen_scroll_roundtrip(&mut terminal, &mut app, true);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_zen_ctrl_f_page_down.svg",
        &svg_after_ctrl_f,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_after_ctrl_f,
        std::path::Path::new("tests/snapshots/zen_ctrl_f_page_down.svg"),
        "test_zen_ctrl_f_page_down_svg",
        create_test_failure_handler("test_zen_ctrl_f_page_down_svg"),
    );
}

#[test]
#[parallel]
fn test_zen_ctrl_b_returns_to_start_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();
    let (svg_start, _, svg_after_ctrl_b) =
        full_screen_scroll_roundtrip(&mut terminal, &mut app, true);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_zen_ctrl_b_returns_to_start.svg",
        &svg_after_ctrl_b,
    )
    .unwrap();

    assert_eq!(
        svg_start, svg_after_ctrl_b,
        "Ctrl+F then Ctrl+B in zen mode must return to the exact same view"
    );

    assert_svg_snapshot(
        svg_after_ctrl_b,
        std::path::Path::new("tests/snapshots/zen_ctrl_b_returns_to_start.svg"),
        "test_zen_ctrl_b_returns_to_start_svg",
        create_test_failure_handler("test_zen_ctrl_b_returns_to_start_svg"),
    );
}

#[test]
#[parallel]
fn test_non_zen_ctrl_f_page_down_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();
    let (_, svg_after_ctrl_f, _) = full_screen_scroll_roundtrip(&mut terminal, &mut app, false);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_non_zen_ctrl_f_page_down.svg",
        &svg_after_ctrl_f,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_after_ctrl_f,
        std::path::Path::new("tests/snapshots/non_zen_ctrl_f_page_down.svg"),
        "test_non_zen_ctrl_f_page_down_svg",
        create_test_failure_handler("test_non_zen_ctrl_f_page_down_svg"),
    );
}

#[test]
#[parallel]
fn test_non_zen_ctrl_b_returns_to_start_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();
    let (svg_start, _, svg_after_ctrl_b) =
        full_screen_scroll_roundtrip(&mut terminal, &mut app, false);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_non_zen_ctrl_b_returns_to_start.svg",
        &svg_after_ctrl_b,
    )
    .unwrap();

    assert_eq!(
        svg_start, svg_after_ctrl_b,
        "Ctrl+F then Ctrl+B in non-zen mode must return to the exact same view"
    );

    assert_svg_snapshot(
        svg_after_ctrl_b,
        std::path::Path::new("tests/snapshots/non_zen_ctrl_b_returns_to_start.svg"),
        "test_non_zen_ctrl_b_returns_to_start_svg",
        create_test_failure_handler("test_non_zen_ctrl_b_returns_to_start_svg"),
    );
}

#[test]
#[parallel]
fn test_nav_panel_resize_shrink_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);

    // Press < twice to shrink the nav panel (3 cols each = 6 cols smaller)
    app.press_key(crossterm::event::KeyCode::Char('<'));
    app.press_key(crossterm::event::KeyCode::Char('<'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_nav_panel_resize_shrink.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/nav_panel_resize_shrink.svg"),
        "test_nav_panel_resize_shrink_svg",
        create_test_failure_handler("test_nav_panel_resize_shrink_svg"),
    );
}

#[test]
#[parallel]
fn test_nav_panel_resize_grow_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);

    // Press > twice to grow the nav panel (3 cols each = 6 cols larger)
    app.press_key(crossterm::event::KeyCode::Char('>'));
    app.press_key(crossterm::event::KeyCode::Char('>'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_nav_panel_resize_grow.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/nav_panel_resize_grow.svg"),
        "test_nav_panel_resize_grow_svg",
        create_test_failure_handler("test_nav_panel_resize_grow_svg"),
    );
}

#[test]
#[parallel]
fn test_nav_panel_resize_from_toc_focus_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(80, 24);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);

    // Focus is on nav panel (book list) by default after opening.
    // Switch to TOC mode and stay focused on nav panel.
    app.press_key(crossterm::event::KeyCode::Char('b'));

    // Resize should work from nav panel focus too
    app.press_key(crossterm::event::KeyCode::Char('>'));
    app.press_key(crossterm::event::KeyCode::Char('>'));
    app.press_key(crossterm::event::KeyCode::Char('>'));

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_nav_panel_resize_from_toc.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/nav_panel_resize_from_toc.svg"),
        "test_nav_panel_resize_from_toc_focus_svg",
        create_test_failure_handler("test_nav_panel_resize_from_toc_focus_svg"),
    );
}

// ──────────────────────────────────────────────────────────────────────────
// Marks (vim-style m/`/' + marks-list popup)
// ──────────────────────────────────────────────────────────────────────────

/// Set two local marks at different chapters, then open the marks-list popup
/// via the doubled apostrophe trigger. Snapshot covers popup layout, the
/// L scope marker, mark letter column, and the help bar.
#[test]
#[parallel]
fn test_marks_popup_populated_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_test_book(&mut app, "digital_frontier.epub");

    // Set mark 'a' on the chapter we land on after open.
    app.press_key(crossterm::event::KeyCode::Char('m'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    // Move to chapter index 2 and set mark 'b'.
    app.navigate_to_chapter(2).expect("navigate to chapter 2");
    app.press_key(crossterm::event::KeyCode::Char('m'));
    app.press_key(crossterm::event::KeyCode::Char('b'));

    // Confirm we're in EpubContent scroll mode (no `n` was pressed) — this
    // is the regression we want to guard: doubled-trigger must work outside
    // normal mode.
    assert!(
        matches!(app.focused_panel, FocusedPanel::Main(MainPanel::Content)),
        "should be in Content panel before triggering popup"
    );

    // Doubled apostrophe opens the popup.
    app.press_key(crossterm::event::KeyCode::Char('\''));
    app.press_key(crossterm::event::KeyCode::Char('\''));

    assert!(
        matches!(
            app.focused_panel,
            FocusedPanel::Popup(bookokrat::PopupWindow::MarksList)
        ),
        "marks popup must be focused after `'' in scroll mode"
    );

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_marks_popup_populated.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/marks_popup_populated.svg"),
        "test_marks_popup_populated_svg",
        create_test_failure_handler("test_marks_popup_populated_svg"),
    );
}

/// Set a mark at chapter index 3, navigate away to chapter 0, then jump back
/// via `` `a ``. Snapshot is the post-jump state — must show chapter 3 again,
/// proving direct goto restored the chapter.
#[test]
#[parallel]
fn test_mark_jump_via_backtick_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_test_book(&mut app, "digital_frontier.epub");

    // Land on chapter index 3, set mark 'a'.
    app.navigate_to_chapter(3).expect("navigate to chapter 3");
    app.press_key(crossterm::event::KeyCode::Char('m'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    // Wander away.
    app.navigate_to_chapter(0).expect("navigate to chapter 0");
    assert_eq!(app.current_chapter(), Some(0), "precondition: at ch 0");

    // Jump back via `` `a ``.
    app.press_key(crossterm::event::KeyCode::Char('`'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    assert_eq!(
        app.current_chapter(),
        Some(3),
        "after `a we must be back at chapter 3"
    );

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_mark_jump_via_backtick.svg",
        &svg_output,
    )
    .unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/mark_jump_via_backtick.svg"),
        "test_mark_jump_via_backtick_svg",
        create_test_failure_handler("test_mark_jump_via_backtick_svg"),
    );
}

/// Set a mark at chapter index 2, navigate to chapter 0, open the popup via
/// `''`, press Enter on the (only) entry. Snapshot is the post-jump state —
/// must show chapter 2, proving the popup-Enter path restores the chapter.
#[test]
#[parallel]
fn test_mark_jump_via_popup_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_test_book(&mut app, "digital_frontier.epub");

    app.navigate_to_chapter(2).expect("navigate to chapter 2");
    app.press_key(crossterm::event::KeyCode::Char('m'));
    app.press_key(crossterm::event::KeyCode::Char('a'));

    app.navigate_to_chapter(0).expect("navigate to chapter 0");
    assert_eq!(app.current_chapter(), Some(0), "precondition: at ch 0");

    // Open marks popup with doubled apostrophe.
    app.press_key(crossterm::event::KeyCode::Char('\''));
    app.press_key(crossterm::event::KeyCode::Char('\''));
    assert!(
        matches!(
            app.focused_panel,
            FocusedPanel::Popup(bookokrat::PopupWindow::MarksList)
        ),
        "marks popup must be focused"
    );

    // Enter on the selected (and only) entry should jump and close popup.
    app.press_key(crossterm::event::KeyCode::Enter);

    assert_eq!(
        app.current_chapter(),
        Some(2),
        "after Enter from popup we must be back at chapter 2"
    );
    assert!(
        matches!(app.focused_panel, FocusedPanel::Main(MainPanel::Content)),
        "popup must close back to content view after jump"
    );

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write("tests/snapshots/debug_mark_jump_via_popup.svg", &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/mark_jump_via_popup.svg"),
        "test_mark_jump_via_popup_svg",
        create_test_failure_handler("test_mark_jump_via_popup_svg"),
    );
}

/// Asks the app to open a PDF that is encrypted with a user password.
#[cfg(feature = "pdf")]
fn open_locked_pdf(app: &mut App) -> TempDir {
    let dir = TempDir::new().expect("Failed to create temp dir");
    let locked = dir.path().join("quarterly-report.pdf");
    bookokrat::test_utils::write_encrypted_pdf(
        std::path::Path::new("tests/testdata/vhs_links.pdf"),
        &locked,
        "open sesame",
    );
    let _ = app.open_book_for_reading_by_path(locked.to_str().unwrap(), None);
    dir
}

#[cfg(feature = "pdf")]
#[test]
#[parallel]
fn test_pdf_password_prompt_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();
    let _pdf_dir = open_locked_pdf(&mut app);

    app.press_char_times('x', 6);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    assert_annotation_svg(terminal_to_svg(&terminal), "pdf_password_prompt");
}

#[cfg(feature = "pdf")]
#[test]
#[parallel]
fn test_pdf_password_prompt_wrong_password_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();
    let _pdf_dir = open_locked_pdf(&mut app);

    app.press_char_times('x', 6);
    app.press_key(crossterm::event::KeyCode::Enter);

    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    assert_annotation_svg(
        terminal_to_svg(&terminal),
        "pdf_password_prompt_wrong_password",
    );
}

/// Enhance (`e`) above the worker's KITTY_MAX_DIMENSION clamp: the frame comes
/// back rendered at a lower achieved scale than requested, and the user must
/// see HUD feedback that the enhancement was capped, with the actual
/// resolution percentage.
#[cfg(feature = "pdf")]
#[test]
#[parallel]
fn test_pdf_enhance_capped_hud_svg() {
    use bookokrat::pdf::CellSize;
    use bookokrat::table_of_contents::TableOfContents;
    use bookokrat::widget::pdf_reader::state::PendingEnhance;
    use bookokrat::widget::pdf_reader::{PdfReaderState, RenderedInfo};

    ensure_test_report_initialized();
    set_theme_by_index(0);
    let mut terminal = create_test_terminal(100, 30);

    let palette = bookokrat::theme::current_theme().clone();
    let mut state = PdfReaderState::new(
        "clamped.pdf".to_string(),
        true,  // is_kitty
        false, // is_iterm
        0,
        6.785, // effective zoom well above the render cap
        0,
        0,
        palette.clone(),
        0,
        false,
        false,
        None,
        "test-doc".to_string(),
        RuntimeSettings::in_memory(Settings::default()),
    );

    // Enhanced frame as the worker returns it for a 612x792pt page in a
    // ~3000x1650px viewport: requested 6.785 but clamped to achieved 2.579
    // (raster capped at KITTY_MAX_DIMENSION = 10000px on the long edge).
    state.rendered.push(RenderedInfo {
        image_requested_scale: Some(6.785),
        image_achieved_scale: Some(2.579),
        requested_scale: Some(6.785),
        achieved_scale: Some(2.579),
        scale_factor: Some(12.6046),
        full_cell_size: Some(CellSize::new(551, 399)),
        pixel_w: Some(7714),
        pixel_h: Some(9975),
        page_px_height: Some(9975.0),
        ..Default::default()
    });

    // State captured by enhance_zoom() before the re-render: the old frame was
    // at fit scale 1.0, display-upscaled to 678%.
    state.pending_enhance = Some(PendingEnhance {
        target_page: 0,
        effective_zoom: 6.785,
        old_display_factor: 6.785,
        old_rendered_scale: 1.0,
        old_scroll_offset: 0,
        old_viewport_start: 0,
        old_pan_from_left: 0,
        old_cell_size: Some(CellSize::new(213, 155)),
        old_pixel_w: Some(2982),
        old_pixel_h: Some(3875),
        old_right_cell_w: None,
    });

    state.apply_enhance_adjustment(0);

    terminal
        .draw(|f| {
            let area = f.area();
            let mut pending_display = None;
            let mut bookmarks = bookokrat::bookmarks::Bookmarks::load_or_ephemeral(None);
            let mut last_save = std::time::Instant::now();
            let mut toc = TableOfContents::new(RuntimeSettings::in_memory(Settings::default()));
            state.render_in_area(
                f,
                area,
                true,
                (14, 25),
                palette.base_05,
                palette.base_03,
                palette.base_00,
                None,
                None,
                &mut pending_display,
                &mut bookmarks,
                &mut last_save,
                &mut toc,
                0,
            );
        })
        .unwrap();
    let svg_output = terminal_to_svg(&terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(
        "tests/snapshots/debug_pdf_enhance_capped_hud.svg",
        &svg_output,
    )
    .unwrap();

    // The SVG wraps every character in its own tspan, so strip tags before
    // checking the visible text.
    let plain_text: String = {
        let mut text = String::new();
        let mut in_tag = false;
        for ch in svg_output.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        text
    };
    assert!(
        plain_text.contains("Enhanced to max render resolution (258%)"),
        "capped-enhance HUD message must be visible in the rendered output"
    );

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new("tests/snapshots/pdf_enhance_capped_hud.svg"),
        "test_pdf_enhance_capped_hud_svg",
        create_test_failure_handler("test_pdf_enhance_capped_hud_svg"),
    );
}

// ---------------------------------------------------------------------------
// Book-wide search (Space+F / Space+f), popup rendering coverage:
// book stats, reading history entries, comments viewer actions,
// keybinding errors popup, lookup popup.
// ---------------------------------------------------------------------------

fn create_book_search_test_app() -> (App, bookokrat::test_utils::test_helpers::TempBookManager) {
    let book_configs = vec![FakeBookConfig {
        title: "Search Target Book".to_string(),
        chapter_count: 12,
        words_per_chapter: 120,
    }];
    let (mut app, temp_manager) = create_test_app_with_custom_fake_books(&book_configs);
    app.press_key(crossterm::event::KeyCode::Enter); // open the only book
    (app, temp_manager)
}

fn type_chars(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.press_key(crossterm::event::KeyCode::Char(ch));
    }
}

fn draw_and_snapshot(
    terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
    app: &mut App,
    name: &str,
    test_name: &'static str,
) {
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();
    let svg_output = terminal_to_svg(terminal);

    std::fs::create_dir_all("tests/snapshots").unwrap();
    std::fs::write(format!("tests/snapshots/debug_{name}.svg"), &svg_output).unwrap();

    assert_svg_snapshot(
        svg_output.clone(),
        std::path::Path::new(&format!("tests/snapshots/{name}.svg")),
        test_name,
        create_test_failure_handler(test_name),
    );
}

#[test]
#[parallel]
fn test_book_search_input_empty_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _books) = create_book_search_test_app();

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('F'));

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "book_search_input_empty",
        "test_book_search_input_empty_svg",
    );
}

#[test]
#[parallel]
fn test_book_search_results_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _books) = create_book_search_test_app();

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('F'));
    type_chars(&mut app, "tempor");
    // Enter executes the search synchronously (bypasses the 200ms debounce)
    app.press_key(crossterm::event::KeyCode::Enter);

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "book_search_results",
        "test_book_search_results_svg",
    );
}

#[test]
#[parallel]
fn test_book_search_result_jump_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _books) = create_book_search_test_app();

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('F'));
    type_chars(&mut app, "tempor");
    app.press_key(crossterm::event::KeyCode::Enter); // execute search, focus results
    app.press_key(crossterm::event::KeyCode::Char('j')); // select second result
    app.press_key(crossterm::event::KeyCode::Enter); // jump to it

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "book_search_result_jump",
        "test_book_search_result_jump_svg",
    );
}

#[test]
#[parallel]
fn test_book_search_reopen_cached_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _books) = create_book_search_test_app();

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('F'));
    type_chars(&mut app, "tempor");
    app.press_key(crossterm::event::KeyCode::Enter);
    app.press_key(crossterm::event::KeyCode::Enter); // jump to first result, popup closes

    // Space+f reopens the search with cached results
    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('f'));

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "book_search_reopen_cached",
        "test_book_search_reopen_cached_svg",
    );
}

#[test]
#[parallel]
fn test_book_stats_popup_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 36);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    // Draw once so the app knows the terminal size before computing stats
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('d'));

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "book_stats_popup",
        "test_book_stats_popup_svg",
    );
}

#[test]
#[parallel]
fn test_reading_history_navigation_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);

    let book_configs: Vec<FakeBookConfig> = (0..6)
        .map(|i| FakeBookConfig {
            title: format!("History Book {}", i + 1),
            chapter_count: 5,
            words_per_chapter: 80,
        })
        .collect();
    let temp_manager =
        bookokrat::test_utils::test_helpers::TempBookManager::new_with_configs(&book_configs)
            .expect("Failed to create temp books");

    // Craft a bookmarks file with fixed timestamps so the history rows are
    // deterministic (update_bookmark() would stamp the current time).
    // The popup shows local time, so each timestamp is fixed as a local wall
    // clock time: 8:00am for the newest book, 7:00am for the others.
    let bookmarks_dir = tempfile::tempdir().unwrap();
    let bookmark_path = bookmarks_dir.path().join("bookmarks.json");
    let mut books = serde_json::Map::new();
    for (i, path) in temp_manager.get_book_paths().iter().enumerate() {
        let hour = if i == 0 { 8 } else { 7 };
        let last_read = chrono::Local
            .with_ymd_and_hms(2024, 3, 10 - i as u32, hour, 0, 0)
            .earliest()
            .expect("no timezone skips these morning hours")
            .with_timezone(&Utc);
        books.insert(
            path.clone(),
            serde_json::json!({
                "chapter_href": "chapter1.xhtml",
                "last_read": last_read.to_rfc3339(),
                "chapter_index": 1,
                "total_chapters": 5,
                "book_progress": 0.15 * (i as f32 + 1.0),
                "book_title": format!("History Book {}", i + 1),
            }),
        );
    }
    let root = serde_json::json!({ "books": books });
    std::fs::write(&bookmark_path, serde_json::to_string_pretty(&root).unwrap()).unwrap();

    let comments_dir = TempDir::new().expect("Failed to create temp comments dir");
    let mut app = App::new_with_config(
        Some(&temp_manager.get_directory()),
        Some(&bookmark_path.to_string_lossy()),
        false,
        Some(comments_dir.path()),
        None,
    );

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('h'));
    // Move the selection to the third entry
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Char('j'));

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "reading_history_navigation",
        "test_reading_history_navigation_svg",
    );
}

#[test]
#[parallel]
fn test_comments_viewer_jump_to_comment_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 36);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    seed_sample_comments(&mut app);
    open_comments_viewer(&mut app);

    // Select the second comment and jump to it in the reader
    app.press_key(crossterm::event::KeyCode::Char('j'));
    app.press_key(crossterm::event::KeyCode::Enter);

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "comments_viewer_jump_to_comment",
        "test_comments_viewer_jump_to_comment_svg",
    );
}

#[test]
#[parallel]
fn test_comments_viewer_delete_comment_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(120, 36);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    seed_sample_comments(&mut app);
    open_comments_viewer(&mut app);

    // Delete the first comment with dd; the viewer stays open with the rest
    app.press_key(crossterm::event::KeyCode::Char('d'));
    app.press_key(crossterm::event::KeyCode::Char('d'));

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "comments_viewer_delete_comment",
        "test_comments_viewer_delete_comment_svg",
    );
}

#[test]
#[parallel]
fn test_keybinding_errors_popup_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    app.open_keybinding_errors_popup(vec![
        bookokrat::keybindings::config::LoadError {
            line: Some(3),
            message: "unknown action 'scroll_dwn' for key 'j'".to_string(),
        },
        bookokrat::keybindings::config::LoadError {
            line: Some(17),
            message: "invalid key notation '<Ctl-x>'".to_string(),
        },
        bookokrat::keybindings::config::LoadError {
            line: None,
            message: "unknown context 'pddf'".to_string(),
        },
    ]);

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "keybinding_errors_popup",
        "test_keybinding_errors_popup_svg",
    );
}

#[cfg(unix)]
#[test]
#[serial]
fn test_lookup_popup_svg() {
    ensure_test_report_initialized();
    let mut terminal = create_test_terminal(100, 30);
    let (mut app, _comments_dir) = create_test_app_isolated();

    open_first_test_book(&mut app);
    terminal
        .draw(|f| {
            let fps = create_test_fps_counter();
            app.draw(f, &fps)
        })
        .unwrap();

    // Select a single line of text with the mouse
    app.handle_and_drain_mouse_events(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 31,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::empty(),
        },
        None,
    );
    app.handle_and_drain_mouse_events(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 60,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::empty(),
        },
        None,
    );
    app.handle_and_drain_mouse_events(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 60,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::empty(),
        },
        None,
    );

    // The selected text lands inside single quotes of a no-op, so the popup
    // body only ever shows the fixed printf output.
    app.update_settings(|settings| {
        settings.lookup_command = Some(
            "true '{}' ; printf 'noun: classical placeholder text, in use since the 1500s'"
                .to_string(),
        );
    });

    app.press_key(crossterm::event::KeyCode::Char(' '));
    app.press_key(crossterm::event::KeyCode::Char('l'));

    app.update_settings(|settings| settings.lookup_command = None);

    draw_and_snapshot(
        &mut terminal,
        &mut app,
        "lookup_popup",
        "test_lookup_popup_svg",
    );
}

/// Two-column reader over a book of numbered lines, optionally with an image
/// whose placeholder starts at rendered line `image_at`.
struct DualPaging {
    app: App,
    terminal: AnnotationTerminal,
    page_height: usize,
    _dirs: (TempDir, TempDir),
}

const DUAL_IMAGE_HEIGHT: usize = 15;

impl DualPaging {
    /// Body rows per column in a 100x30 zen-mode terminal.
    const PAGE_HEIGHT: usize = 27;
    /// Screen row of the first body line.
    const BODY_TOP: usize = 2;

    fn new(image_at: Option<usize>) -> Self {
        Self::with_page_height(image_at, Self::PAGE_HEIGHT)
    }

    fn with_page_height(image_at: Option<usize>, page_height: usize) -> Self {
        let numbered = |range: std::ops::Range<usize>| {
            let lines: Vec<_> = range.map(|n| format!("L{n:04}")).collect();
            format!("<pre>{}</pre>", lines.join("\n"))
        };
        let body = match image_at {
            // The heading takes two lines, and two blank ones precede the image.
            Some(line) => format!(
                "{}<p><img src=\"figure.png\"/></p>{}",
                numbered(0..line - 4),
                numbered(1000..1300)
            ),
            None => numbered(0..400),
        };
        let books = TempDir::new().unwrap();
        let comments = TempDir::new().unwrap();
        std::fs::write(
            books.path().join("paging.html"),
            format!("<html><head><title>Paging</title></head><body>{body}</body></html>"),
        )
        .unwrap();
        let mut app = App::new_with_config_and_settings(
            Some(books.path().to_str().unwrap()),
            Some("/dev/null"),
            false,
            Some(comments.path()),
            None,
            RuntimeSettings::in_memory(Settings {
                epub_column_mode: bookokrat::settings::EpubColumnMode::Dual,
                ..Settings::default()
            }),
        );
        open_test_book(&mut app, "paging.html");
        app.set_zen_mode(true);

        let mut paging = Self {
            app,
            terminal: create_test_terminal(100, page_height as u16 + 3),
            page_height,
            _dirs: (books, comments),
        };
        paging.draw();
        paging.draw();
        if let Some(line) = image_at {
            let image_lines: Vec<_> = paging
                .app
                .testing_rendered_lines()
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    matches!(
                        l.line_type,
                        bookokrat::markdown_text_reader::LineType::ImagePlaceholder { .. }
                    )
                })
                .map(|(i, _)| i)
                .collect();
            assert_eq!(
                image_lines,
                (line..line + DUAL_IMAGE_HEIGHT).collect::<Vec<_>>(),
                "image must sit exactly where the scenario needs it"
            );
        }
        paging.assert_whole_spread(0, "setup");
        paging
    }

    fn draw(&mut self) {
        let app = &mut self.app;
        self.terminal
            .draw(|f| app.draw(f, &create_test_fps_counter()))
            .unwrap();
    }

    fn keys(&mut self, key: char, times: usize) {
        for _ in 0..times {
            self.app.press_key(crossterm::event::KeyCode::Char(key));
            self.draw();
        }
    }

    fn page(&mut self, key: crossterm::event::KeyCode) {
        self.app.press_key(key);
        self.draw();
    }

    fn save(&self, name: &str) {
        std::fs::create_dir_all("tests/snapshots").unwrap();
        std::fs::write(
            format!("tests/snapshots/debug_{name}.svg"),
            terminal_to_svg(&self.terminal),
        )
        .unwrap();
    }

    fn rows(&self) -> Vec<String> {
        screen_text(&self.terminal)
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn line_text(&self, line: usize) -> String {
        self.app
            .testing_rendered_lines()
            .get(line)
            .map(|l| l.raw_text.trim().to_string())
            .unwrap_or_default()
    }

    /// Every body row must show the matching line of `spread` in both columns,
    /// which also rules out a visible separator.
    fn assert_whole_spread(&self, spread: usize, what: &str) {
        let rows = self.rows();
        let first = spread * 2 * self.page_height;
        for y in 0..self.page_height {
            let row = &rows[Self::BODY_TOP + y];
            let left = self.line_text(first + y);
            let right = self.line_text(first + self.page_height + y);
            assert!(
                !row.contains("····") && row.contains(&left) && row.contains(&right),
                "{what}: expected spread {spread} aligned to the top of the screen, but body row \
                 {y} should show {left:?} | {right:?}\n{}",
                rows.join("\n")
            );
        }
    }

    fn assert_cursor_on(&self, text: &str, what: &str) {
        let cursor_bg = bookokrat::theme::current_theme().base_05;
        let buffer = self.terminal.backend().buffer();
        let found = buffer
            .area
            .positions()
            .find(|pos| buffer.cell(*pos).unwrap().bg == cursor_bg);
        let row = found.map(|pos| {
            (pos.x..buffer.area.width)
                .map(|x| buffer.cell((x, pos.y)).unwrap().symbol())
                .collect::<String>()
        });
        assert!(
            row.as_deref().is_some_and(|r| r.starts_with(text)),
            "{what}: expected the cursor on {text:?}, got {row:?}\n{}",
            self.rows().join("\n")
        );
    }
}

/// Issue #214: from an aligned page, PageDown/PageUp turn exactly one spread.
#[test]
#[parallel]
fn test_dual_page_down_up_turns_whole_spread() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(None);
    p.page(KeyCode::PageDown);
    p.save("dual_page_aligned");
    p.assert_whole_spread(1, "PageDown");
    p.page(KeyCode::PageDown);
    p.assert_whole_spread(2, "second PageDown");
    p.page(KeyCode::PageUp);
    p.assert_whole_spread(1, "PageUp");
}

/// The cursor lands on an image that ends the target spread. Skipping past the
/// image must not pull the view into the following spread.
#[test]
#[parallel]
fn test_dual_normal_page_down_onto_image_at_spread_end() {
    use crossterm::event::KeyCode;
    let height = DualPaging::PAGE_HEIGHT;
    let mut p = DualPaging::new(Some(4 * height - DUAL_IMAGE_HEIGHT));
    p.keys('n', 1);
    // Normal mode starts on row 3; walk to row `height - 6` of the right column.
    p.keys('j', 2 * height - 6 - 3);
    p.save("dual_image_end_before");
    p.assert_whole_spread(0, "before PageDown");
    p.page(KeyCode::PageDown);
    p.save("dual_image_end_after");
    p.assert_whole_spread(1, "PageDown onto an image ending the spread");
}

/// The cursor lands on an image that starts the target spread. Skipping back
/// over the image must not pull the view into the preceding spread.
#[test]
#[parallel]
fn test_dual_normal_page_up_onto_image_at_spread_start() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(Some(2 * DualPaging::PAGE_HEIGHT));
    p.keys('n', 1);
    p.page(KeyCode::PageDown);
    p.assert_whole_spread(1, "first PageDown");
    p.page(KeyCode::PageDown);
    p.keys('k', 10);
    p.save("dual_image_start_before");
    p.assert_whole_spread(2, "before PageUp");
    p.page(KeyCode::PageUp);
    p.save("dual_image_start_after");
    p.assert_whole_spread(1, "PageUp onto an image starting the spread");
}

/// PageDown after a line scroll turns to the next spread instead of carrying
/// the partial offset, and the separator, along.
#[test]
#[parallel]
fn test_dual_page_down_after_line_scroll_realigns() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(None);
    p.keys('j', 5);
    p.save("dual_offset_down_before");
    p.page(KeyCode::PageDown);
    p.save("dual_offset_down_after");
    p.assert_whole_spread(1, "PageDown after scrolling with j");
}

/// PageUp from partway through a spread returns to the start of that spread.
#[test]
#[parallel]
fn test_dual_page_up_after_line_scroll_realigns() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(None);
    p.page(KeyCode::PageDown);
    p.keys('j', 5);
    p.save("dual_offset_up_before");
    p.page(KeyCode::PageUp);
    p.save("dual_offset_up_after");
    p.assert_whole_spread(1, "PageUp after scrolling with j");
}

/// In normal mode, `scrolloff` shifts the view as the cursor nears the bottom
/// of a column. PageDown must still land on a whole spread.
#[test]
#[parallel]
fn test_dual_normal_page_down_after_scrolloff_realigns() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(None);
    p.keys('n', 1);
    p.keys('j', DualPaging::PAGE_HEIGHT - 2 - 3);
    p.save("dual_scrolloff_before");
    p.page(KeyCode::PageDown);
    p.save("dual_scrolloff_after");
    p.assert_whole_spread(1, "PageDown after the cursor shifted the view");
}

/// Paging keeps the cursor on the same row of the same column.
#[test]
#[parallel]
fn test_dual_normal_paging_keeps_cursor_place() {
    use crossterm::event::KeyCode;
    // Row 10 of the left and right columns; normal mode starts on row 3.
    for (moves, start, next) in [
        (7, "L0008", "L0062"),
        (7 + DualPaging::PAGE_HEIGHT, "L0035", "L0089"),
    ] {
        let mut p = DualPaging::new(None);
        p.keys('n', 1);
        p.keys('j', moves);
        p.assert_cursor_on(start, "start");
        p.page(KeyCode::PageDown);
        p.assert_whole_spread(1, "PageDown");
        p.assert_cursor_on(next, "PageDown");
        p.page(KeyCode::PageUp);
        p.assert_whole_spread(0, "PageUp");
        p.assert_cursor_on(start, "PageUp");
    }
}

/// With no page left to turn, the cursor moves to the first or last line.
#[test]
#[parallel]
fn test_dual_normal_paging_at_chapter_ends() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(None);
    p.keys('n', 1);
    p.page(KeyCode::PageUp);
    p.assert_cursor_on("Paging", "PageUp on the first page");
    for _ in 0..9 {
        p.page(KeyCode::PageDown);
    }
    p.assert_whole_spread(7, "PageDown on the last page");
    p.assert_cursor_on("L0399", "PageDown on the last page");
}

/// Shrinking the window can leave the cursor off screen. Paging starts from the
/// visible page and brings the cursor back.
#[test]
#[parallel]
fn test_dual_normal_page_down_after_shrinking_window() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::new(None);
    p.keys('n', 1);
    p.keys('j', 20);
    p.page_height = 7;
    p.terminal = create_test_terminal(100, 10);
    p.draw();
    p.assert_whole_spread(0, "after shrinking");
    p.page(KeyCode::PageDown);
    p.assert_whole_spread(1, "PageDown after shrinking");
    p.assert_cursor_on("L", "PageDown after shrinking");
}

/// In a short window an image can fill a whole spread. Paging must neither skip
/// that spread nor get stuck on it.
#[test]
#[parallel]
fn test_dual_normal_paging_across_image_filling_spread() {
    use crossterm::event::KeyCode;
    let mut p = DualPaging::with_page_height(Some(20), 5);
    p.keys('n', 1);
    for spread in 1..=5 {
        p.page(KeyCode::PageDown);
        p.assert_whole_spread(spread, "PageDown");
    }
    for spread in (0..5).rev() {
        p.page(KeyCode::PageUp);
        p.assert_whole_spread(spread, "PageUp");
    }
}
