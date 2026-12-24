use std::cell::Cell;

pub mod simple_fake_books;

thread_local! {
    static NEXT_TEST_TERMINAL_SIZE: Cell<Option<(u16, u16)>> = const { Cell::new(None) };
    static CURRENT_TEST_TERMINAL_SIZE: Cell<Option<(u16, u16)>> = const { Cell::new(None) };
}

pub fn set_next_test_terminal_size(width: u16, height: u16) {
    NEXT_TEST_TERMINAL_SIZE.with(|size| size.set(Some((width, height))));
    CURRENT_TEST_TERMINAL_SIZE.with(|size| size.set(Some((width, height))));
}

pub fn take_next_test_terminal_size() -> Option<(u16, u16)> {
    NEXT_TEST_TERMINAL_SIZE.with(|size| size.take())
}

pub fn current_test_terminal_size() -> Option<(u16, u16)> {
    CURRENT_TEST_TERMINAL_SIZE.with(|size| size.get())
}

pub fn clear_current_test_terminal_size() {
    CURRENT_TEST_TERMINAL_SIZE.with(|size| size.set(None));
}

/// Writes a copy of the PDF at `source` that only `password` opens.
#[cfg(feature = "pdf")]
pub fn write_encrypted_pdf(source: &std::path::Path, target: &std::path::Path, password: &str) {
    use mupdf::pdf::{Encryption, PdfDocument, PdfWriteOptions};

    let doc = PdfDocument::open(&source.to_string_lossy().into_owned())
        .expect("failed to open the source PDF");
    let mut options = PdfWriteOptions::default();
    options
        .set_encryption(Encryption::Aes256)
        .set_user_password(password)
        .set_owner_password("owner");
    doc.save_with_options(&target.to_string_lossy(), options)
        .expect("failed to write the encrypted PDF");
}

pub mod test_helpers {
    use super::set_next_test_terminal_size;
    use super::simple_fake_books::create_test_books_in_dir;
    use crate::event_source::{Event, KeyCode, KeyEvent, KeyModifiers, SimulatedEventSource};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// Builder for creating test scenarios with simulated user input
    pub struct TestScenarioBuilder {
        events: Vec<Event>,
    }

    impl Default for TestScenarioBuilder {
        fn default() -> Self {
            Self::new()
        }
    }

    impl TestScenarioBuilder {
        pub fn new() -> Self {
            Self { events: Vec::new() }
        }

        /// Add a character key press
        pub fn press_char(mut self, c: char) -> Self {
            self.events.push(SimulatedEventSource::char_key(c));
            self
        }

        /// Press Enter
        pub fn press_enter(mut self) -> Self {
            self.events.push(Event::Key(KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: crossterm::event::KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            }));
            self
        }

        /// Press Ctrl+O (Open with system viewer)
        pub fn press_ctrl_o(mut self) -> Self {
            self.events.push(Event::Key(KeyEvent {
                code: KeyCode::Char('o'),
                modifiers: KeyModifiers::CONTROL,
                kind: crossterm::event::KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            }));
            self
        }

        /// Press Tab
        pub fn press_tab(mut self) -> Self {
            self.events.push(Event::Key(KeyEvent {
                code: KeyCode::Tab,
                modifiers: KeyModifiers::empty(),
                kind: crossterm::event::KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            }));
            self
        }

        /// Navigate down n times (press 'j' n times)
        pub fn navigate_down(mut self, times: usize) -> Self {
            for _ in 0..times {
                self.events.push(SimulatedEventSource::char_key('j'));
            }
            self
        }

        /// Navigate up n times (press 'k' n times)
        pub fn navigate_up(mut self, times: usize) -> Self {
            for _ in 0..times {
                self.events.push(SimulatedEventSource::char_key('k'));
            }
            self
        }

        /// Quit the application (press 'q')
        pub fn quit(mut self) -> Self {
            self.events.push(SimulatedEventSource::char_key('q'));
            self
        }

        /// Build the simulated event source
        pub fn build(self) -> SimulatedEventSource {
            SimulatedEventSource::new(self.events)
        }
    }

    /// Create a test terminal for snapshot testing
    pub fn create_test_terminal(width: u16, height: u16) -> Terminal<TestBackend> {
        // Force truecolor for deterministic SVG snapshots
        static ENV_INIT: std::sync::Once = std::sync::Once::new();
        ENV_INIT.call_once(|| {
            // SAFETY: Tests run in a controlled process; we set a stable value once.
            unsafe {
                std::env::set_var("COLORTERM", "truecolor");
            }
        });

        set_next_test_terminal_size(width, height);

        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        // Hide cursor for test terminals to prevent it from appearing in SVG snapshots
        terminal.hide_cursor().unwrap();
        terminal
    }

    /// Creates temporary fake EPUB files for testing
    pub struct TempBookManager {
        temp_dir: tempfile::TempDir,
        book_paths: Vec<String>,
    }

    impl TempBookManager {
        pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let temp_dir = tempfile::TempDir::new()?;
            let book_paths = create_test_books_in_dir(temp_dir.path())?;

            Ok(Self {
                temp_dir,
                book_paths,
            })
        }

        pub fn new_with_configs(
            configs: &[crate::simple_fake_books::FakeBookConfig],
        ) -> Result<Self, Box<dyn std::error::Error>> {
            let temp_dir = tempfile::TempDir::new()?;
            let book_paths = crate::simple_fake_books::create_custom_test_books_in_dir(
                temp_dir.path(),
                configs,
            )?;

            Ok(Self {
                temp_dir,
                book_paths,
            })
        }

        /// Get the temporary directory path
        pub fn get_directory(&self) -> String {
            self.temp_dir.path().to_string_lossy().to_string()
        }

        /// Get book paths that were created
        pub fn get_book_paths(&self) -> &[String] {
            &self.book_paths
        }
    }

    impl Default for TempBookManager {
        fn default() -> Self {
            Self::new().expect("Failed to create temporary directory")
        }
    }

    /// Create a test App instance with custom fake books
    /// - Uses temporary directory with specified fake EPUB files
    /// - No bookmark file (starts with empty bookmarks)
    /// - No auto-loading of recent books
    pub fn create_test_app_with_custom_fake_books(
        configs: &[crate::simple_fake_books::FakeBookConfig],
    ) -> (crate::App, TempBookManager) {
        let temp_manager =
            TempBookManager::new_with_configs(configs).expect("Failed to create temp books");

        let app = crate::App::new_with_config(
            Some(&temp_manager.get_directory()), // Use temporary directory with fake books
            Some("/dev/null"),                   // Non-existent bookmark file = empty bookmarks
            false,                               // Don't auto-load recent books
            None,                                // Use default comments directory
            None,                                // Use temp dir for image cache
        );

        (app, temp_manager)
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use crate::App;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

    #[test]
    fn test_scenario_builder() {
        let scenario = TestScenarioBuilder::new()
            .navigate_down(2)
            .press_enter()
            .press_tab()
            .navigate_up(1)
            .quit()
            .build();

        // Verify the events were created correctly
        let events = scenario.events;
        assert_eq!(events.len(), 6);
    }

    #[test]
    fn test_app_uses_test_terminal_size_before_first_draw() {
        let _terminal = create_test_terminal(123, 45);
        let app =
            App::new_with_config(Some("tests/testdata"), Some("/dev/null"), false, None, None);

        assert_eq!(app.testing_terminal_size().width, 123);
        assert_eq!(app.testing_terminal_size().height, 45);
    }

    #[test]
    fn test_app_syncs_test_terminal_size_when_input_arrives_before_first_draw() {
        let mut app =
            App::new_with_config(Some("tests/testdata"), Some("/dev/null"), false, None, None);
        let _terminal = create_test_terminal(77, 31);

        app.handle_key_event(KeyEvent {
            code: KeyCode::Char('x'),
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        });

        assert_eq!(app.testing_terminal_size().width, 77);
        assert_eq!(app.testing_terminal_size().height, 31);
    }
}
