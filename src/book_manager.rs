use crate::parsing::html_to_markdown::{HtmlTitlePreference, extract_html_title};
use crate::settings::{BookSortOrder, RuntimeSettings};
use epub::doc::EpubDoc;
use log::{error, info};
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use walkdir::WalkDir;

/// Calibre structure is always: Author/Book Title (id)/file.epub.
const CALIBRE_MAX_DEPTH: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LibraryMode {
    Standard,
    Calibre,
}

pub struct BookManager {
    root_directory: String,
    root_canonical: Option<PathBuf>,
    scan_directory: String,
    /// Folders entered below the root, outermost first; the last is `scan_directory`.
    trail: Vec<String>,
    pub(crate) settings: RuntimeSettings,
    #[cfg(feature = "pdf")]
    pub supports_graphics: bool,
    states: HashMap<String, DirectoryState>,
}

struct DirectoryState {
    scan_directory: String,
    books: Vec<BookInfo>,
    pending_scan: Option<Receiver<io::Result<Vec<BookInfo>>>>,
    library_mode: LibraryMode,
}

/// Format of a book file
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookFormat {
    Epub,
    Html,
    #[cfg(feature = "pdf")]
    Pdf,
    #[cfg(feature = "pdf")]
    Djvu,
    Dir,
}

#[derive(Clone)]
pub struct BookInfo {
    pub path: String,
    pub display_name: String,
    pub format: BookFormat,
}

impl BookManager {
    pub fn new_with_directory(directory: &str, settings: RuntimeSettings) -> Self {
        let state = DirectoryState::new_with_directory(directory);
        let scan_directory = directory.to_string();

        let mut states = HashMap::new();
        states.insert(scan_directory.clone(), state);

        Self {
            scan_directory: scan_directory.clone(),
            root_canonical: std::fs::canonicalize(&scan_directory).ok(),
            root_directory: scan_directory,
            trail: Vec::new(),
            settings,
            #[cfg(feature = "pdf")]
            supports_graphics: false,
            states,
        }
    }

    pub fn new_with_directory_in_background(directory: &str, settings: RuntimeSettings) -> Self {
        let state = DirectoryState::new_with_directory_in_background(directory);
        let scan_directory = directory.to_string();

        let mut states = HashMap::new();
        states.insert(scan_directory.clone(), state);

        Self {
            scan_directory: scan_directory.clone(),
            root_canonical: std::fs::canonicalize(&scan_directory).ok(),
            root_directory: scan_directory,
            trail: Vec::new(),
            settings,
            #[cfg(feature = "pdf")]
            supports_graphics: false,
            states,
        }
    }

    pub fn set_books(&mut self, books: Vec<BookInfo>) {
        self.current_state_mut().books = books;
    }

    fn current_state(&self) -> &DirectoryState {
        self.states.get(&self.scan_directory).unwrap()
    }

    fn current_state_mut(&mut self) -> &mut DirectoryState {
        self.states.get_mut(&self.scan_directory).unwrap()
    }

    pub fn is_calibre_mode(&self) -> bool {
        self.current_state().is_calibre_mode()
    }

    pub fn root_directory(&self) -> &str {
        &self.root_directory
    }

    pub fn current_directory(&self) -> &str {
        &self.scan_directory
    }

    /// Names of the folders entered below the root, outermost first.
    pub fn folder_trail(&self) -> Vec<String> {
        self.trail
            .iter()
            .map(|folder| match Path::new(folder).file_name() {
                Some(name) => name.to_string_lossy().into_owned(),
                None => folder.clone(),
            })
            .collect()
    }

    /// Whether `directory` is the library root, however it is spelled.
    pub fn is_root(&self, directory: &str) -> bool {
        directory == self.root_directory
            || self.root_canonical.as_ref().is_some_and(|root| {
                std::fs::canonicalize(directory).is_ok_and(|directory| directory == *root)
            })
    }

    pub fn navigate_to(&mut self, destination: &str) {
        if self.is_root(destination) {
            self.trail.clear();
            self.scan_directory = self.root_directory.clone();
            return;
        }
        if let Some(depth) = self.trail.iter().position(|dir| dir == destination) {
            self.trail.truncate(depth + 1);
        } else if let Some(trail) = self.trail_from_root(destination) {
            self.trail = trail;
        } else {
            // Reached through a link that leaves the root: go back to where we came from.
            self.trail.push(destination.to_string());
        }
        self.states
            .entry(destination.to_string())
            .or_insert_with(|| DirectoryState::new_with_directory(destination));
        self.scan_directory = destination.to_string();
    }

    /// The folders from the root down to `destination`, when it lies below the root.
    fn trail_from_root(&self, destination: &str) -> Option<Vec<String>> {
        let mut trail = vec![destination.to_string()];
        for dir in Path::new(destination).ancestors().skip(1) {
            let dir = dir.to_str()?;
            if self.is_root(dir) {
                trail.reverse();
                return Some(trail);
            }
            trail.push(dir.to_string());
        }
        None
    }

    /// The path the current folder lists a book under, given a path it was
    /// opened with before and, when known, its absolute path.
    pub fn listed_path(&self, path: &str, absolute_path: Option<&str>) -> Option<String> {
        if self.contains_book(path) {
            return Some(path.to_string());
        }
        let directory = std::fs::canonicalize(&self.scan_directory).ok()?;
        let relative = Path::new(absolute_path?).strip_prefix(directory).ok()?;
        let listed = Path::new(&self.scan_directory).join(relative);
        let listed = listed.to_str()?;
        self.contains_book(listed).then(|| listed.to_string())
    }

    /// The folder row of the current listing that leads to `folder`, however
    /// either of them is spelled.
    pub fn row_leading_to(&self, folder: &str) -> Option<String> {
        let folder = std::fs::canonicalize(folder).ok()?;
        if let Some(row) = self.listed_path(folder.to_str()?, folder.to_str()) {
            return Some(row);
        }
        // Not below the current folder by name: it was entered through a link.
        self.current_state()
            .books
            .iter()
            .filter(|entry| entry.format == BookFormat::Dir)
            .find(|entry| std::fs::canonicalize(&entry.path).is_ok_and(|path| path == folder))
            .map(|entry| entry.path.clone())
    }

    #[cfg(test)]
    pub(crate) fn start_controlled_scan(&mut self) -> mpsc::Sender<io::Result<Vec<BookInfo>>> {
        self.current_state_mut().start_controlled_scan()
    }

    pub fn poll_scan(&mut self) -> Option<io::Result<()>> {
        self.current_state_mut().poll_scan()
    }

    pub fn is_scanning(&self) -> bool {
        self.current_state().is_scanning()
    }

    fn back_entry(&self) -> Option<BookInfo> {
        let parent = match self.trail.len().checked_sub(1)? {
            0 => &self.root_directory,
            depth => &self.trail[depth - 1],
        };
        Some(BookInfo {
            path: parent.clone(),
            display_name: "← Go Back".to_string(),
            format: BookFormat::Dir,
        })
    }

    pub fn get_book_info(&self, index: usize) -> Option<&BookInfo> {
        self.current_state().books.get(index)
    }

    pub fn get_book_by_path(&self, path: &str) -> Option<&BookInfo> {
        self.current_state()
            .books
            .iter()
            .find(|book| book.path == path)
    }

    pub fn load_epub(&self, path: &str) -> Result<EpubDoc<BufReader<std::fs::File>>, String> {
        info!("Loading document from path: {path}");

        if self.is_html_file(path) {
            // For HTML files, create a fake EPUB
            self.create_fake_epub_from_html(path)
        } else if Self::is_epub_directory(Path::new(path)) {
            self.create_epub_from_directory(Path::new(path))
        } else {
            info!("Attempting to load EPUB file: {path}");
            match EpubDoc::new(path) {
                Ok(mut doc) => {
                    info!("Successfully created EpubDoc for: {path}");

                    let num_pages = doc.get_num_chapters();
                    let current_page = doc.get_current_chapter();
                    info!(
                        "EPUB spine details: {num_pages} pages, current position: {current_page}"
                    );

                    if let Some(title) = doc.mdata("title") {
                        info!("EPUB title: {value}", value = title.value);
                    }
                    if let Some(author) = doc.mdata("creator") {
                        info!("EPUB author: {value}", value = author.value);
                    }

                    match doc.get_current_str() {
                        Some((content, mime)) => {
                            info!(
                                "Initial content available at position 0, mime: {}, size: {} bytes",
                                mime,
                                content.len()
                            );
                        }
                        None => {
                            error!("WARNING: No content available at initial position 0");
                            info!("Attempting to get spine information...");
                            let spine = &doc.spine;
                            info!("Spine has {} items", spine.len());
                            for (i, spine_item) in spine.iter().take(5).enumerate() {
                                info!(
                                    "  Spine[{}]: idref={}, linear={}",
                                    i, spine_item.idref, spine_item.linear
                                );
                                // Check if this spine item exists in resources
                                if let Some(resource) = doc.resources.get(&spine_item.idref) {
                                    info!(
                                        "    -> Resource exists: {path:?} ({mime})",
                                        path = resource.path,
                                        mime = resource.mime
                                    );
                                } else {
                                    error!(
                                        "    -> Resource NOT FOUND in resources map for idref: {}",
                                        spine_item.idref
                                    );
                                }
                            }
                        }
                    }

                    Ok(doc)
                }
                Err(e) => {
                    error!("Failed to create EpubDoc for {path}: {e}");
                    Err(format!("Failed to load EPUB: {e}"))
                }
            }
        }
    }

    fn is_epub_directory(path: &Path) -> bool {
        if !path.is_dir() {
            return false;
        }

        match path.extension().and_then(|ext| ext.to_str()) {
            Some(ext) => ext == "epub",
            None => false,
        }
    }

    fn create_epub_from_directory(
        &self,
        dir: &Path,
    ) -> Result<EpubDoc<BufReader<std::fs::File>>, String> {
        use std::io::Write;
        use tempfile::NamedTempFile;
        use walkdir::WalkDir;
        use zip::write::FileOptions;

        info!("Creating temporary EPUB from directory: {dir:?}");

        let temp_file =
            NamedTempFile::new().map_err(|e| format!("Failed to create temp file: {e}"))?;
        let temp_path = temp_file.path().to_path_buf();

        {
            let file = std::fs::File::create(&temp_path)
                .map_err(|e| format!("Failed to create temp EPUB file: {e}"))?;
            let mut zip = zip::ZipWriter::new(file);

            let stored = FileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let deflated =
                FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

            let mimetype_path = dir.join("mimetype");
            if mimetype_path.is_file() {
                let data = std::fs::read(&mimetype_path)
                    .map_err(|e| format!("Failed to read mimetype: {e}"))?;
                zip.start_file("mimetype", stored)
                    .map_err(|e| format!("Failed to add mimetype: {e}"))?;
                zip.write_all(&data)
                    .map_err(|e| format!("Failed to write mimetype: {e}"))?;
            } else {
                info!("Exploded EPUB missing mimetype file: {mimetype_path:?}");
            }

            let mut files = Vec::new();
            for entry in WalkDir::new(dir).into_iter().filter_map(Result::ok) {
                if entry.file_type().is_file() {
                    if entry.file_name() == ".DS_Store" {
                        continue;
                    }

                    let rel = entry
                        .path()
                        .strip_prefix(dir)
                        .map_err(|e| format!("Failed to strip prefix: {e}"))?;
                    if rel == Path::new("mimetype") {
                        continue;
                    }
                    files.push(rel.to_path_buf());
                }
            }

            files.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
            for rel in files {
                let full_path = dir.join(&rel);
                let zip_path = rel.to_string_lossy().replace('\\', "/");
                zip.start_file(zip_path, deflated)
                    .map_err(|e| format!("Failed to add file to EPUB: {e}"))?;
                let data = std::fs::read(&full_path)
                    .map_err(|e| format!("Failed to read file {full_path:?}: {e}"))?;
                zip.write_all(&data)
                    .map_err(|e| format!("Failed to write file {full_path:?}: {e}"))?;
            }

            zip.finish()
                .map_err(|e| format!("Failed to finish EPUB ZIP: {e}"))?;
        }

        match EpubDoc::new(&temp_path) {
            Ok(mut doc) => {
                info!("Successfully created EPUB from directory: {dir:?}");
                let _ = doc.set_current_chapter(0);
                Ok(doc)
            }
            Err(e) => {
                error!("Failed to open created EPUB from directory: {e}");
                Err(format!("Failed to open created EPUB: {e}"))
            }
        }
    }

    fn create_fake_epub_from_html(
        &self,
        path: &str,
    ) -> Result<EpubDoc<BufReader<std::fs::File>>, String> {
        let html_content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(e) => {
                error!("Failed to read HTML file {path}: {e}");
                return Err(format!("Failed to read HTML file: {e}"));
            }
        };

        self.create_minimal_epub_from_html(&html_content, path)
    }

    fn create_minimal_epub_from_html(
        &self,
        html_content: &str,
        original_path: &str,
    ) -> Result<EpubDoc<BufReader<std::fs::File>>, String> {
        use std::io::Write;
        use tempfile::NamedTempFile;
        use zip::{ZipWriter, write::FileOptions};

        let filename = Path::new(original_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("HTML Document");

        let title = extract_html_title(html_content, HtmlTitlePreference::TitleThenH1)
            .unwrap_or_else(|| filename.to_string());

        let temp_file =
            NamedTempFile::new().map_err(|e| format!("Failed to create temp file: {e}"))?;

        let temp_path = temp_file.path().to_path_buf();

        {
            let file = std::fs::File::create(&temp_path)
                .map_err(|e| format!("Failed to create temp EPUB file: {e}"))?;

            let mut zip = ZipWriter::new(file);
            let options = FileOptions::default().compression_method(zip::CompressionMethod::Stored);

            zip.start_file("mimetype", options)
                .map_err(|e| format!("Failed to add mimetype: {e}"))?;
            zip.write_all(b"application/epub+zip")
                .map_err(|e| format!("Failed to write mimetype: {e}"))?;

            zip.start_file("META-INF/container.xml", options)
                .map_err(|e| format!("Failed to add container.xml: {e}"))?;
            let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
    <rootfiles>
        <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
    </rootfiles>
</container>"#;
            zip.write_all(container_xml.as_bytes())
                .map_err(|e| format!("Failed to write container.xml: {e}"))?;

            zip.start_file("OEBPS/content.opf", options)
                .map_err(|e| format!("Failed to add content.opf: {e}"))?;
            let content_opf = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="bookid" version="2.0">
    <metadata>
        <dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">{}</dc:title>
        <dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/" id="bookid">html-{}</dc:identifier>
        <dc:language xmlns:dc="http://purl.org/dc/elements/1.1/">en</dc:language>
    </metadata>
    <manifest>
        <item id="chapter1" href="chapter1.xhtml" media-type="application/xhtml+xml"/>
        <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    </manifest>
    <spine toc="ncx">
        <itemref idref="chapter1"/>
    </spine>
</package>"#,
                title,
                original_path.replace('/', "_")
            );
            zip.write_all(content_opf.as_bytes())
                .map_err(|e| format!("Failed to write content.opf: {e}"))?;

            zip.start_file("OEBPS/toc.ncx", options)
                .map_err(|e| format!("Failed to add toc.ncx: {e}"))?;
            let toc_ncx = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
    <head>
        <meta name="dtb:uid" content="html-{}"/>
        <meta name="dtb:depth" content="1"/>
        <meta name="dtb:totalPageCount" content="0"/>
        <meta name="dtb:maxPageNumber" content="0"/>
    </head>
    <docTitle>
        <text>{}</text>
    </docTitle>
    <navMap>
        <navPoint id="chapter1" playOrder="1">
            <navLabel>
                <text>{}</text>
            </navLabel>
            <content src="chapter1.xhtml"/>
        </navPoint>
    </navMap>
</ncx>"#,
                original_path.replace('/', "_"),
                title,
                filename
            );
            zip.write_all(toc_ncx.as_bytes())
                .map_err(|e| format!("Failed to write toc.ncx: {e}"))?;

            zip.start_file("OEBPS/chapter1.xhtml", options)
                .map_err(|e| format!("Failed to add chapter1.xhtml: {e}"))?;

            let xhtml_content = if html_content.contains("<!DOCTYPE") {
                html_content.to_string()
            } else {
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>{title}</title>
</head>
<body>
{html_content}
</body>
</html>"#
                )
            };

            zip.write_all(xhtml_content.as_bytes())
                .map_err(|e| format!("Failed to write chapter1.xhtml: {e}"))?;

            zip.finish()
                .map_err(|e| format!("Failed to finish ZIP: {e}"))?;
        }

        match EpubDoc::new(&temp_path) {
            Ok(mut doc) => {
                info!("Successfully created fake EPUB from HTML: {original_path}");
                let _ = doc.set_current_chapter(0);
                Ok(doc)
            }
            Err(e) => {
                error!("Failed to open created EPUB: {e}");
                Err(format!("Failed to open created EPUB: {e}"))
            }
        }
    }

    pub fn refresh_books(&mut self) {
        self.current_state_mut().refresh_books();
    }

    /// Refresh and get filtered books list
    pub fn refresh(&mut self) {
        self.refresh_books();
    }

    /// Get books filtered by current settings (e.g., PDF enabled/disabled)
    pub fn get_books(&self) -> Vec<BookInfo> {
        let settings = self.settings.load();
        let mut books: Vec<BookInfo>;
        #[cfg(feature = "pdf")]
        {
            if !settings.pdf_enabled || !self.supports_graphics {
                books = self
                    .current_state()
                    .books
                    .iter()
                    .filter(|book| {
                        book.format != BookFormat::Pdf && book.format != BookFormat::Djvu
                    })
                    .cloned()
                    .collect();
            } else {
                books = self.current_state().books.clone();
            }
        }
        #[cfg(not(feature = "pdf"))]
        {
            books = self.current_state().books.clone();
        }

        if !settings.show_folders {
            books.retain(|book| book.format != BookFormat::Dir);
        }

        if settings.book_sort_order == BookSortOrder::ByType {
            books.sort_by(|a, b| {
                let type_order = |f: &BookFormat| -> u8 {
                    match f {
                        #[cfg(feature = "pdf")]
                        BookFormat::Pdf => 0,
                        #[cfg(feature = "pdf")]
                        BookFormat::Djvu => 0,
                        BookFormat::Epub => 1,
                        BookFormat::Html => 2,
                        BookFormat::Dir => 3,
                    }
                };
                type_order(&a.format)
                    .cmp(&type_order(&b.format))
                    .then_with(|| {
                        a.display_name
                            .to_lowercase()
                            .cmp(&b.display_name.to_lowercase())
                    })
            });
        }

        // Stable, so files keep the order chosen above.
        books.sort_by(Self::folders_first);

        if let Some(back_entry) = self.back_entry() {
            books.insert(0, back_entry);
        }

        books
    }

    /// Orders folders before files, and folders among themselves by name.
    fn folders_first(a: &BookInfo, b: &BookInfo) -> std::cmp::Ordering {
        let is_folder = |entry: &BookInfo| entry.format == BookFormat::Dir;
        // The trailing '/' is decoration: with it "sci-fi/" would sort before "sci/".
        let name = |entry: &BookInfo| entry.display_name.trim_end_matches('/').to_lowercase();
        match (is_folder(a), is_folder(b)) {
            (true, true) => name(a).cmp(&name(b)),
            (a_is_folder, b_is_folder) => b_is_folder.cmp(&a_is_folder),
        }
    }

    pub fn find_book_index_by_path(&self, path: &str) -> Option<usize> {
        self.current_state()
            .books
            .iter()
            .position(|book| book.path == path)
    }

    /// Whether the library lists `path`. While a background scan is running,
    /// the scan's own rules are applied to `path` instead of waiting for it.
    pub fn contains_book(&self, path: &str) -> bool {
        self.current_state().contains_book(path)
    }

    pub fn is_within_current_library(&self, path: &str) -> bool {
        let lib_path = Path::new(self.root_directory.as_str());
        let path = Path::new(path);

        match (std::path::absolute(lib_path), std::path::absolute(path)) {
            (Ok(lib_path), Ok(path)) => path.exists() && path.starts_with(lib_path),
            _ => false,
        }
    }

    /// Detect format from file extension (for files not in the managed list)
    pub fn detect_format(path: &str) -> Option<BookFormat> {
        let path = Path::new(path);
        let ext = path.extension()?.to_str()?.to_lowercase();
        match ext.as_str() {
            "epub" => Some(BookFormat::Epub),
            "html" | "htm" => Some(BookFormat::Html),
            #[cfg(feature = "pdf")]
            "pdf" => Some(BookFormat::Pdf),
            #[cfg(feature = "pdf")]
            "djvu" | "djv" => Some(BookFormat::Djvu),
            _ => None,
        }
    }

    fn calibre_book_format(path: &str) -> Option<BookFormat> {
        Self::detect_format(path).filter(|format| *format != BookFormat::Html)
    }

    /// Detect format from leading bytes, for input without a file name (stdin, pipes)
    pub fn sniff_format(head: &[u8]) -> Option<BookFormat> {
        // PDF allows junk before the header; readers accept it within the first 1024 bytes.
        let is_pdf = head[..head.len().min(1024)]
            .windows(5)
            .any(|w| w == b"%PDF-");
        let is_djvu = head.starts_with(b"AT&TFORM");
        if is_pdf || is_djvu {
            #[cfg(feature = "pdf")]
            return Some(if is_pdf {
                BookFormat::Pdf
            } else {
                BookFormat::Djvu
            });
            #[cfg(not(feature = "pdf"))]
            return None;
        }
        if head.starts_with(b"PK\x03\x04") {
            return Some(BookFormat::Epub);
        }
        let text = String::from_utf8_lossy(head).to_ascii_lowercase();
        if text.contains("<html") || text.contains("<!doctype html") {
            return Some(BookFormat::Html);
        }
        None
    }

    pub fn is_html_file(&self, path: &str) -> bool {
        Self::detect_format(path) == Some(BookFormat::Html)
    }
}

impl BookFormat {
    pub fn extension(self) -> &'static str {
        match self {
            BookFormat::Epub => "epub",
            BookFormat::Html => "html",
            #[cfg(feature = "pdf")]
            BookFormat::Pdf => "pdf",
            #[cfg(feature = "pdf")]
            BookFormat::Djvu => "djvu",
            BookFormat::Dir => "",
        }
    }
}

impl DirectoryState {
    pub fn new_with_directory(directory: &str) -> Self {
        let mut state = Self::without_books(directory);
        state.books = Self::scan(&state.scan_directory, state.library_mode).unwrap_or_default();
        state
    }

    /// Like `new_with_directory`, but scans on a background thread so a large
    /// library doesn't delay startup. `poll_scan` applies the result.
    pub fn new_with_directory_in_background(directory: &str) -> Self {
        let mut state = Self::without_books(directory);
        let (tx, rx) = mpsc::channel();
        let scan_directory = state.scan_directory.clone();
        let library_mode = state.library_mode;
        let spawned = std::thread::Builder::new()
            .name("library-scan".to_string())
            .spawn(move || {
                let _ = tx.send(Self::scan(&scan_directory, library_mode));
            });
        match spawned {
            Ok(_) => state.pending_scan = Some(rx),
            Err(e) => {
                error!("Failed to spawn library scan thread, scanning synchronously: {e}");
                state.books =
                    Self::scan(&state.scan_directory, state.library_mode).unwrap_or_default();
            }
        }
        state
    }

    /// Whether the library lists `path`. While a background scan is running,
    /// the scan's own rules are applied to `path` instead of waiting for it.
    fn contains_book(&self, path: &str) -> bool {
        if !self.is_scanning() {
            return self.books.iter().any(|book| book.path == path);
        }
        let scan_dir = Path::new(&self.scan_directory);
        let candidate = Path::new(path);
        match self.library_mode {
            LibraryMode::Standard => {
                Self::entry_format(path, candidate.is_dir()).is_some()
                    && candidate
                        .file_name()
                        .is_some_and(|name| scan_dir.join(name).to_str() == Some(path))
                    && candidate.symlink_metadata().is_ok()
            }
            // WalkDir doesn't follow symlinks, so every directory below the
            // library root must be a real one.
            LibraryMode::Calibre => {
                BookManager::calibre_book_format(path).is_some()
                    && candidate.strip_prefix(scan_dir).is_ok_and(|relative| {
                        (1..=CALIBRE_MAX_DEPTH).contains(&relative.components().count())
                            && relative
                                .components()
                                .all(|component| matches!(component, Component::Normal(_)))
                            && scan_dir.join(relative).to_str() == Some(path)
                    })
                    && candidate
                        .ancestors()
                        .skip(1)
                        .take_while(|dir| *dir != scan_dir)
                        .all(|dir| {
                            dir.symlink_metadata()
                                .is_ok_and(|metadata| metadata.is_dir())
                        })
                    && candidate
                        .symlink_metadata()
                        .is_ok_and(|metadata| metadata.is_file())
            }
        }
    }

    fn without_books(directory: &str) -> Self {
        let scan_directory = directory.to_string();
        let library_mode = if Self::is_calibre_library(&scan_directory) {
            info!("Detected Calibre library at {scan_directory}");
            LibraryMode::Calibre
        } else {
            LibraryMode::Standard
        };
        Self {
            books: Vec::new(),
            scan_directory,
            library_mode,
            pending_scan: None,
        }
    }

    fn scan(dir: &str, library_mode: LibraryMode) -> io::Result<Vec<BookInfo>> {
        let mut books = match library_mode {
            LibraryMode::Calibre => Self::discover_books_in_calibre_library(dir),
            LibraryMode::Standard => Self::discover_books_in_dir(dir)?,
        };
        books.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });
        Ok(books)
    }

    pub fn is_scanning(&self) -> bool {
        self.pending_scan.is_some()
    }

    /// Applies a finished background scan. Returns `None` while no result is available.
    pub fn poll_scan(&mut self) -> Option<io::Result<()>> {
        let result = match self.pending_scan.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(io::Error::other(
                "library scan thread exited without a result",
            )),
        };
        self.pending_scan = None;
        Some(result.map(|books| self.books = books))
    }

    /// Enters the scanning state with a scan the caller finishes by sending its result.
    #[cfg(test)]
    pub(crate) fn start_controlled_scan(&mut self) -> mpsc::Sender<io::Result<Vec<BookInfo>>> {
        let (tx, rx) = mpsc::channel();
        self.pending_scan = Some(rx);
        tx
    }

    fn discover_books_in_calibre_library(dir: &str) -> Vec<BookInfo> {
        let start = std::time::Instant::now();
        let mut books = Vec::new();
        let mut files_visited: u64 = 0;

        // Without a limit, WalkDir would descend into temp_images/, .git/, cloud-synced
        // dirs, etc., which can stall or take minutes on large filesystems.
        let mut last_log_time = start;
        for entry in WalkDir::new(dir)
            .max_depth(CALIBRE_MAX_DEPTH)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
        {
            files_visited += 1;
            let now = std::time::Instant::now();
            if now.duration_since(last_log_time).as_secs() >= 5 {
                info!(
                    "Calibre scan in progress: {} books found so far, {} files visited ({:.1}s elapsed)",
                    books.len(),
                    files_visited,
                    now.duration_since(start).as_secs_f64()
                );
                last_log_time = now;
            }

            let path = entry.path();
            let path_str = match path.to_str() {
                Some(s) => s.to_string(),
                None => continue,
            };

            let Some(format) = BookManager::calibre_book_format(&path_str) else {
                continue;
            };

            let display_name = path
                .parent()
                .and_then(Self::parse_calibre_opf)
                .unwrap_or_else(|| Self::extract_display_name(&path_str, false));

            books.push(BookInfo {
                path: path_str,
                display_name,
                format,
            });
        }

        info!(
            "Calibre library scan: {} books found, {} files visited in {:.2}s",
            books.len(),
            files_visited,
            start.elapsed().as_secs_f64()
        );

        books
    }

    fn discover_books_in_dir(dir: &str) -> io::Result<Vec<BookInfo>> {
        let entries = std::fs::read_dir(dir).inspect_err(|e| {
            error!("Failed to read directory {dir}: {e}");
        })?;
        Ok(entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let path = entry.path();
                let path_str = path.to_str()?.to_string();
                let is_dir = match entry.file_type().ok()? {
                    file_type if file_type.is_symlink() => path.is_dir(),
                    file_type => file_type.is_dir(),
                };
                let format = Self::entry_format(&path_str, is_dir)?;
                let display_name = Self::extract_display_name(&path_str, format == BookFormat::Dir);

                Some(BookInfo {
                    path: path_str,
                    display_name,
                    format,
                })
            })
            .collect())
    }

    /// What a library entry is: a book by its extension, or a folder. A
    /// directory named `*.epub` is an EPUB bundle, a book like any other.
    fn entry_format(path: &str, is_dir: bool) -> Option<BookFormat> {
        match BookManager::detect_format(path) {
            Some(BookFormat::Epub) => Some(BookFormat::Epub),
            _ if is_dir => Some(BookFormat::Dir),
            format => format,
        }
    }

    fn is_calibre_library(dir: &str) -> bool {
        Path::new(dir).join("metadata.db").exists()
    }

    fn is_calibre_mode(&self) -> bool {
        self.library_mode == LibraryMode::Calibre
    }

    fn extract_display_name(file_path: &str, is_dir: bool) -> String {
        let path = Path::new(file_path);

        // For HTML files, preserve the full filename with extension
        if let Some(extension) = path.extension()
            && (extension == "html" || extension == "htm")
        {
            return path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
        }

        // Keep the original file name for dirs adding a visual indicator `/`
        // and for other files (like EPUB), remove the extension
        if is_dir {
            let mut name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            name.push('/');
            name
        } else {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        }
    }

    fn parse_calibre_opf(book_dir: &Path) -> Option<String> {
        let opf_path = book_dir.join("metadata.opf");
        let content = std::fs::read_to_string(&opf_path).ok()?;
        let doc = roxmltree::Document::parse(&content).ok()?;

        let mut title: Option<String> = None;
        let mut author: Option<String> = None;

        for node in doc.descendants() {
            if node.tag_name().name() == "title" && title.is_none() {
                title = node.text().map(|s| s.trim().to_string());
            }
            if node.tag_name().name() == "creator" && author.is_none() {
                author = node.text().map(|s| s.trim().to_string());
            }
            if title.is_some() && author.is_some() {
                break;
            }
        }

        let title = title?;
        Some(match author {
            Some(a) if !a.is_empty() => format!("{title} - {a}"),
            _ => title,
        })
    }

    fn refresh_books(&mut self) {
        // A synchronous rescan supersedes a background scan still in flight.
        self.pending_scan = None;
        if let Ok(books) = Self::scan(&self.scan_directory, self.library_mode) {
            self.books = books;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents.as_bytes()).unwrap();
    }

    #[test]
    fn sniff_format_detects_epub_and_html() {
        assert_eq!(
            BookManager::sniff_format(b"PK\x03\x04\x14\x00\x00\x00mimetypeapplication/epub+zip"),
            Some(BookFormat::Epub)
        );
        assert_eq!(
            BookManager::sniff_format(b"\xEF\xBB\xBF<!DOCTYPE html>\n<p>hi</p>"),
            Some(BookFormat::Html)
        );
        assert_eq!(
            BookManager::sniff_format(b"<?xml version=\"1.0\"?>\n<HTML><body/></HTML>"),
            Some(BookFormat::Html)
        );
        assert_eq!(BookManager::sniff_format(b"just some text"), None);
        assert_eq!(BookManager::sniff_format(b""), None);
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn sniff_format_detects_pdf_and_djvu() {
        assert_eq!(
            BookManager::sniff_format(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3"),
            Some(BookFormat::Pdf)
        );
        let mut leading_junk = vec![b' '; 500];
        leading_junk.extend_from_slice(b"%PDF-1.4");
        assert_eq!(
            BookManager::sniff_format(&leading_junk),
            Some(BookFormat::Pdf)
        );
        let mut too_late = vec![b' '; 1024];
        too_late.extend_from_slice(b"%PDF-1.4");
        assert_eq!(BookManager::sniff_format(&too_late), None);
        assert_eq!(
            BookManager::sniff_format(b"AT&TFORM\x00\x00\x00\x00DJVU"),
            Some(BookFormat::Djvu)
        );
    }

    #[test]
    fn extension_round_trips_through_detect_format() {
        let mut formats = vec![BookFormat::Epub, BookFormat::Html];
        #[cfg(feature = "pdf")]
        formats.extend([BookFormat::Pdf, BookFormat::Djvu]);
        for format in formats {
            let name = format!("stdin.{}", format.extension());
            assert_eq!(BookManager::detect_format(&name), Some(format));
        }
    }

    #[test]
    fn sniff_format_matches_extension_for_every_test_document() {
        use std::io::Read;

        // Only the tracked real documents; elsewhere under tests/ may be local placeholders.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testdata");
        let mut checked = Vec::new();
        for entry in WalkDir::new(&root).into_iter().filter_map(Result::ok) {
            let path = entry.path().to_string_lossy().into_owned();
            let Some(expected) = BookManager::detect_format(&path) else {
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let mut head = Vec::new();
            fs::File::open(entry.path())
                .unwrap()
                .take(4096)
                .read_to_end(&mut head)
                .unwrap();
            assert_eq!(BookManager::sniff_format(&head), Some(expected), "{path}");
            checked.push(expected);
        }
        assert!(
            checked.contains(&BookFormat::Epub),
            "no EPUB fixtures found"
        );
        #[cfg(feature = "pdf")]
        assert!(checked.contains(&BookFormat::Pdf), "no PDF fixtures found");
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn sniff_format_finds_pdf_marker_only_in_first_kilobyte() {
        use rand::rngs::StdRng;
        use rand::{Rng, SeedableRng};

        let mut rng = StdRng::seed_from_u64(42);
        for _ in 0..2000 {
            // Lowercase filler can't form any other signature.
            let mut head: Vec<u8> = (0..rng.gen_range(5..3000))
                .map(|_| rng.gen_range(b'a'..=b'z'))
                .collect();
            let at = rng.gen_range(0..=head.len() - 5);
            head[at..at + 5].copy_from_slice(b"%PDF-");
            let expected = (at + 5 <= 1024).then_some(BookFormat::Pdf);
            assert_eq!(
                BookManager::sniff_format(&head),
                expected,
                "marker at {at} of {} bytes",
                head.len()
            );
        }
    }

    #[test]
    fn sniff_format_ignores_truncated_signatures() {
        let signatures: [&[u8]; 5] = [
            b"%PDF-",
            b"PK\x03\x04",
            b"AT&TFORM",
            b"<!doctype html",
            b"<html",
        ];
        for signature in signatures {
            for len in 0..signature.len() {
                let head = &signature[..len];
                assert_eq!(
                    BookManager::sniff_format(head),
                    None,
                    "{}",
                    String::from_utf8_lossy(head)
                );
            }
        }
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn get_books_filters_pdf_and_djvu_when_pdf_disabled() {
        let temp_dir = TempDir::new().unwrap();
        // Create dummy files so discover_books_in_dir picks them up
        fs::write(temp_dir.path().join("novel.epub"), b"fake").unwrap();
        fs::write(temp_dir.path().join("paper.pdf"), b"fake").unwrap();
        fs::write(temp_dir.path().join("scan.djvu"), b"fake").unwrap();

        let settings = RuntimeSettings::in_memory(crate::settings::Settings {
            pdf_enabled: false,
            ..crate::settings::Settings::default()
        });
        let manager = BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings);
        assert_eq!(
            manager.current_state().books.len(),
            3,
            "all 3 files should be discovered"
        );

        let filtered = manager.get_books();
        let formats: Vec<_> = filtered.iter().map(|b| b.format).collect();

        assert!(
            !formats.contains(&BookFormat::Pdf),
            "PDF books should be filtered out when pdf is disabled"
        );
        assert!(
            !formats.contains(&BookFormat::Djvu),
            "DJVU books should be filtered out when pdf is disabled"
        );
        assert_eq!(filtered.len(), 1, "only the epub should remain");
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn get_books_filters_pdf_and_djvu_when_no_graphics_support() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("novel.epub"), b"fake").unwrap();
        fs::write(temp_dir.path().join("paper.pdf"), b"fake").unwrap();
        fs::write(temp_dir.path().join("scan.djvu"), b"fake").unwrap();

        let settings = RuntimeSettings::in_memory(crate::settings::Settings::default());
        let manager = BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings);
        assert_eq!(
            manager.current_state().books.len(),
            3,
            "all 3 files should be discovered"
        );

        // pdf_enabled is true (default) — simulating a user who has never toggled the setting.
        // But the terminal doesn't support graphics, so PDFs/DJVUs should still be hidden.
        let filtered = manager.get_books();
        let formats: Vec<_> = filtered.iter().map(|b| b.format).collect();

        // This must hold regardless of the pdf_enabled setting:
        // a terminal without graphics cannot render PDFs/DJVUs.
        assert!(
            !formats.contains(&BookFormat::Pdf),
            "PDF books should be filtered out when terminal has no graphics support"
        );
        assert!(
            !formats.contains(&BookFormat::Djvu),
            "DJVU books should be filtered out when terminal has no graphics support"
        );
        assert_eq!(filtered.len(), 1, "only the epub should remain");
    }

    #[test]
    fn load_exploded_epub_directory() {
        let temp_dir = TempDir::new().unwrap();
        let book_dir = temp_dir.path().join("book.epub");

        fs::create_dir_all(&book_dir).unwrap();

        write_file(book_dir.join("mimetype").as_path(), "application/epub+zip");

        write_file(
            book_dir.join("META-INF/container.xml").as_path(),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
    <rootfiles>
        <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
    </rootfiles>
</container>"#,
        );

        write_file(
            book_dir.join("OEBPS/content.opf").as_path(),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="bookid" version="2.0">
    <metadata>
        <dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">Exploded</dc:title>
        <dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/" id="bookid">exploded-1</dc:identifier>
        <dc:language xmlns:dc="http://purl.org/dc/elements/1.1/">en</dc:language>
    </metadata>
    <manifest>
        <item id="chapter1" href="chapter1.xhtml" media-type="application/xhtml+xml"/>
        <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    </manifest>
    <spine toc="ncx">
        <itemref idref="chapter1"/>
    </spine>
</package>"#,
        );

        write_file(
            book_dir.join("OEBPS/toc.ncx").as_path(),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
    <head>
        <meta name="dtb:uid" content="exploded-1"/>
        <meta name="dtb:depth" content="1"/>
        <meta name="dtb:totalPageCount" content="0"/>
        <meta name="dtb:maxPageNumber" content="0"/>
    </head>
    <docTitle>
        <text>Exploded</text>
    </docTitle>
    <navMap>
        <navPoint id="chapter1" playOrder="1">
            <navLabel>
                <text>Chapter 1</text>
            </navLabel>
            <content src="chapter1.xhtml"/>
        </navPoint>
    </navMap>
</ncx>"#,
        );

        write_file(
            book_dir.join("OEBPS/chapter1.xhtml").as_path(),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
    <title>Exploded</title>
</head>
<body>
    <p>Hello</p>
</body>
</html>"#,
        );

        let manager = BookManager::new_with_directory(
            temp_dir.path().to_str().unwrap(),
            RuntimeSettings::in_memory(crate::settings::Settings::default()),
        );
        let book_path = book_dir.to_str().unwrap();
        let mut doc = manager.load_epub(book_path).unwrap();

        assert!(doc.get_num_chapters() >= 1);
        assert!(doc.get_current_str().is_some());
    }

    /// Paths where `contains_book` answers differently while a scan is running
    /// than after the scan of `dir` has finished.
    fn scan_prediction_mismatches(dir: &Path, candidates: &[PathBuf]) -> Vec<String> {
        let dir = dir.to_str().unwrap();
        let scanned = DirectoryState::new_with_directory(dir);
        let mut scanning = DirectoryState::without_books(dir);
        let _scan = scanning.start_controlled_scan();

        let mut paths: Vec<String> = scanned.books.iter().map(|b| b.path.clone()).collect();
        paths.extend(candidates.iter().map(|p| p.to_str().unwrap().to_string()));
        paths
            .into_iter()
            .filter(|path| scanning.contains_book(path) != scanned.contains_book(path))
            .collect()
    }

    #[test]
    fn contains_book_while_scanning_matches_standard_scan() {
        let temp_dir = TempDir::new().unwrap();
        let dir = temp_dir.path();
        write_file(&dir.join("novel.epub"), "fake");
        write_file(&dir.join(".hidden.epub"), "fake");
        write_file(&dir.join("notes.txt"), "fake");
        write_file(&dir.join("nested/deep.epub"), "fake");
        fs::create_dir_all(dir.join("exploded.epub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("gone.epub"), dir.join("dangling.epub")).unwrap();

        let candidates = [
            dir.join("notes.txt"),
            dir.join("nested/deep.epub"),
            dir.join("nested/../novel.epub"),
            dir.join("missing.epub"),
        ];
        assert_eq!(
            scan_prediction_mismatches(dir, &candidates),
            Vec::<String>::new()
        );
    }

    #[test]
    fn contains_book_while_scanning_matches_calibre_scan() {
        let temp_dir = TempDir::new().unwrap();
        let lib = temp_dir.path().join("library");
        write_file(&lib.join("metadata.db"), "");
        write_file(&lib.join("loose.epub"), "fake");
        write_file(&lib.join("Author/Title (1)/book.epub"), "fake");
        write_file(&lib.join("Author/Title (1)/book.html"), "fake");
        write_file(&lib.join("Author/Title (1)/extra/too_deep.epub"), "fake");
        #[cfg(unix)]
        {
            let outside = temp_dir.path().join("outside");
            write_file(&outside.join("Title (2)/linked.epub"), "fake");
            std::os::unix::fs::symlink(&outside, lib.join("Linked Author")).unwrap();
            std::os::unix::fs::symlink(lib.join("loose.epub"), lib.join("Author/alias.epub"))
                .unwrap();
        }

        let candidates = [
            lib.join("Author/Title (1)/book.html"),
            lib.join("Author/Title (1)/extra/too_deep.epub"),
            lib.join("Author/../loose.epub"),
            lib.join("Linked Author/Title (2)/linked.epub"),
            lib.join("Author/alias.epub"),
            lib.join("Author/missing.epub"),
        ];
        assert_eq!(
            scan_prediction_mismatches(&lib, &candidates),
            Vec::<String>::new()
        );
    }

    #[test]
    fn can_navigate_directories() {
        let temp_dir = TempDir::new().unwrap();
        let child_dir = temp_dir.path().join("subdir");
        fs::create_dir_all(&child_dir).unwrap();
        // Create a dummy file so discover_books_in_dir picks it up
        fs::write(child_dir.join("novel.epub"), b"fake").unwrap();

        let settings = RuntimeSettings::in_memory(crate::settings::Settings {
            pdf_enabled: false,
            ..crate::settings::Settings::default()
        });
        let mut manager =
            BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings);
        manager.navigate_to(child_dir.to_str().unwrap());

        let books = manager.get_books();
        assert_eq!(books.len(), 2, "the go-back entry plus the discovered epub",);
        assert_eq!(
            books[0].path,
            temp_dir.path().to_str().unwrap().to_string(),
            "Parent path is the first item in the list of books",
        );
        assert_eq!(books[0].format, BookFormat::Dir);
    }

    #[test]
    fn back_entry_survives_refresh() {
        let temp_dir = TempDir::new().unwrap();
        let child_dir = temp_dir.path().join("subdir");
        fs::create_dir_all(&child_dir).unwrap();

        let settings = RuntimeSettings::in_memory(crate::settings::Settings {
            pdf_enabled: false,
            ..crate::settings::Settings::default()
        });
        let mut manager =
            BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings);
        manager.navigate_to(child_dir.to_str().unwrap());
        manager.refresh_books();

        let books = manager.get_books();
        assert_eq!(
            books.first().map(|b| b.path.as_str()),
            Some(temp_dir.path().to_str().unwrap()),
            "go-back entry must still be present after refresh_books()"
        );
    }

    fn manager_for(directory: &str) -> BookManager {
        BookManager::new_with_directory(
            directory,
            RuntimeSettings::in_memory(crate::settings::Settings::default()),
        )
    }

    fn has_back_entry(manager: &BookManager) -> bool {
        manager
            .get_books()
            .first()
            .is_some_and(|entry| entry.display_name == "← Go Back")
    }

    #[test]
    fn detect_format_goes_by_extension_alone() {
        let temp_dir = TempDir::new().unwrap();
        let bundle = temp_dir.path().join("Exported From Books.epub");
        let folder = temp_dir.path().join("plain-folder");
        fs::create_dir_all(&bundle).unwrap();
        fs::create_dir_all(&folder).unwrap();

        assert_eq!(
            BookManager::detect_format(bundle.to_str().unwrap()),
            Some(BookFormat::Epub)
        );
        assert_eq!(BookManager::detect_format(folder.to_str().unwrap()), None);
    }

    #[test]
    fn epub_bundle_directory_is_listed_as_a_book() {
        let temp_dir = TempDir::new().unwrap();
        fs::create_dir_all(temp_dir.path().join("Exported From Books.epub/META-INF")).unwrap();
        fs::create_dir_all(temp_dir.path().join("plain-folder")).unwrap();
        fs::write(temp_dir.path().join("novel.epub"), b"fake").unwrap();
        let listed = |show_folders: bool| -> Vec<(String, BookFormat)> {
            let settings = RuntimeSettings::in_memory(crate::settings::Settings {
                show_folders,
                ..crate::settings::Settings::default()
            });
            BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings)
                .get_books()
                .into_iter()
                .map(|entry| (entry.display_name, entry.format))
                .collect()
        };
        let bundle = ("Exported From Books".to_string(), BookFormat::Epub);
        let novel = ("novel".to_string(), BookFormat::Epub);

        assert_eq!(listed(false), [bundle.clone(), novel.clone()]);
        assert_eq!(
            listed(true),
            [
                ("plain-folder/".to_string(), BookFormat::Dir),
                bundle,
                novel
            ]
        );
    }

    #[test]
    fn folders_are_listed_only_when_the_setting_is_on() {
        let temp_dir = TempDir::new().unwrap();
        fs::create_dir_all(temp_dir.path().join("subdir")).unwrap();
        fs::write(temp_dir.path().join("novel.epub"), b"fake").unwrap();
        let listed = |show_folders: bool| -> Vec<String> {
            let settings = RuntimeSettings::in_memory(crate::settings::Settings {
                show_folders,
                ..crate::settings::Settings::default()
            });
            BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings)
                .get_books()
                .into_iter()
                .map(|entry| entry.display_name)
                .collect()
        };

        assert_eq!(listed(false), ["novel"]);
        assert_eq!(listed(true), ["subdir/", "novel"]);
    }

    #[test]
    fn folders_come_first_in_name_order_then_files() {
        let temp_dir = TempDir::new().unwrap();
        for folder in ["sci-fi", "Sci", "zebra", "apple"] {
            fs::create_dir_all(temp_dir.path().join(folder)).unwrap();
        }
        for book in ["Zen.epub", "middle.html", "Aardvark.epub"] {
            fs::write(temp_dir.path().join(book), b"fake").unwrap();
        }
        let listed = |book_sort_order: BookSortOrder| -> Vec<String> {
            let settings = RuntimeSettings::in_memory(crate::settings::Settings {
                show_folders: true,
                book_sort_order,
                ..crate::settings::Settings::default()
            });
            BookManager::new_with_directory(temp_dir.path().to_str().unwrap(), settings)
                .get_books()
                .into_iter()
                .map(|entry| entry.display_name)
                .collect()
        };

        assert_eq!(
            listed(BookSortOrder::ByName),
            [
                "apple/",
                "Sci/",
                "sci-fi/",
                "zebra/",
                "Aardvark",
                "middle.html",
                "Zen"
            ]
        );
        assert_eq!(
            listed(BookSortOrder::ByType),
            [
                "apple/",
                "Sci/",
                "sci-fi/",
                "zebra/",
                "Aardvark",
                "Zen",
                "middle.html"
            ]
        );
    }

    #[test]
    fn root_is_recognised_however_it_is_spelled() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_str().unwrap();
        fs::create_dir_all(temp_dir.path().join("subdir")).unwrap();

        let mut manager = manager_for(&format!("{root}/"));
        manager.navigate_to(&format!("{root}/subdir"));
        assert!(has_back_entry(&manager));

        manager.navigate_to(&format!("{root}/subdir/.."));

        assert_eq!(manager.current_directory(), format!("{root}/"));
        assert!(
            !has_back_entry(&manager),
            "the root has nowhere to go back to"
        );
    }

    #[test]
    fn go_back_walks_up_one_folder_at_a_time_after_a_deep_jump() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_str().unwrap();
        fs::create_dir_all(temp_dir.path().join("outer/inner")).unwrap();

        let mut manager = manager_for(root);
        manager.navigate_to(&format!("{root}/outer/inner"));
        assert_eq!(manager.get_books()[0].path, format!("{root}/outer"));

        manager.navigate_to(&format!("{root}/outer"));
        assert_eq!(manager.get_books()[0].path, root);
    }

    #[cfg(unix)]
    #[test]
    fn go_back_from_a_linked_folder_returns_to_where_it_was_entered() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().join("lib");
        let outside = temp_dir.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        let mut manager = manager_for(root.to_str().unwrap());
        let linked = fs::canonicalize(root.join("link")).unwrap();
        manager.navigate_to(linked.to_str().unwrap());

        assert_eq!(manager.get_books()[0].path, root.to_str().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn row_leading_to_a_folder_is_found_through_a_link() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().join("lib");
        let outside = temp_dir.path().join("outside");
        fs::create_dir_all(root.join("plain")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let manager = manager_for(&format!("{}/.", root.display()));

        let plain = fs::canonicalize(root.join("plain")).unwrap();
        assert_eq!(
            manager.row_leading_to(plain.to_str().unwrap()),
            Some(format!("{}/./plain", root.display()))
        );
        let linked = fs::canonicalize(&outside).unwrap();
        assert_eq!(
            manager.row_leading_to(linked.to_str().unwrap()),
            Some(format!("{}/./link", root.display()))
        );
        assert_eq!(
            manager.row_leading_to(temp_dir.path().to_str().unwrap()),
            None
        );
    }

    #[test]
    fn listed_path_finds_a_book_by_its_absolute_path() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("novel.epub"), b"fake").unwrap();
        let spelling = format!("{}/.", temp_dir.path().display());
        let manager = manager_for(&spelling);
        let absolute = fs::canonicalize(temp_dir.path().join("novel.epub")).unwrap();

        assert_eq!(
            manager.listed_path("elsewhere/novel.epub", absolute.to_str()),
            Some(format!("{spelling}/novel.epub"))
        );
        assert_eq!(manager.listed_path("elsewhere/novel.epub", None), None);
    }
}
