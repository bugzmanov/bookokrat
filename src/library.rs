use anyhow::{Context, Result};
use log::warn;
use std::fs;
use std::path::{Path, PathBuf};

pub struct LibraryPaths {
    pub bookmarks_file: PathBuf,
    pub comments_dir: PathBuf,
    pub image_cache_dir: PathBuf,
}

#[derive(Clone)]
struct BaseDirs {
    data_dir: PathBuf,
    cache_dir: PathBuf,
    state_dir: Option<PathBuf>,
}

/// Where every library keeps its data. Lets a running app reach the library
/// of a folder other than the one it was started in.
#[derive(Clone)]
pub struct LibraryStore {
    base_dirs: BaseDirs,
}

pub struct NestedRecentBook {
    pub path: String,
    pub library_dir: PathBuf,
    pub last_read: chrono::DateTime<chrono::Utc>,
}

impl LibraryStore {
    pub fn system() -> Result<Self> {
        Ok(Self {
            base_dirs: BaseDirs::from_system()?,
        })
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn rooted_at(root: &Path) -> Self {
        Self {
            base_dirs: BaseDirs::for_tests(root),
        }
    }

    /// Paths of the library of `library_dir`. Creates nothing: browsing a
    /// folder leaves no trace until something is saved for it.
    pub fn paths_for(&self, library_dir: &Path) -> Result<LibraryPaths> {
        library_paths(&plain_spelling(library_dir), &self.base_dirs)
    }

    /// The most recently read book among the libraries of folders below `root`.
    pub fn most_recent_nested_book(&self, root: &Path) -> Option<NestedRecentBook> {
        let libraries_dir = self.base_dirs.libraries_dir();
        let recent = find_most_recent_book_where(&libraries_dir, |book, bookmarks| {
            self.nested_library_dir(root, Path::new(book), bookmarks)
                .is_some()
        })?;
        let library_dir = self.nested_library_dir(
            root,
            Path::new(&recent.path),
            Path::new(&recent.source_bookmarks),
        )?;
        Some(NestedRecentBook {
            path: recent.path,
            library_dir,
            last_read: recent.last_read,
        })
    }

    /// The folder between `root` and `book` whose library is stored in `bookmarks_file`.
    fn nested_library_dir(
        &self,
        root: &Path,
        book: &Path,
        bookmarks_file: &Path,
    ) -> Option<PathBuf> {
        book.ancestors()
            .skip(1)
            .take_while(|dir| *dir != root && dir.starts_with(root))
            .find(|dir| {
                self.paths_for(dir)
                    .is_ok_and(|paths| paths.bookmarks_file == bookmarks_file)
            })
            .map(Path::to_path_buf)
    }
}

const BOOKMARKS_FILE_NAME: &str = "bookmarks.json";

/// Windows spells canonical paths `\\?\C:\…`. A folder's library is keyed by
/// the plain spelling, the one a launch inside the folder uses.
fn plain_spelling(path: &Path) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with(r"UNC\") => PathBuf::from(plain),
        _ => path.to_path_buf(),
    }
}

impl BaseDirs {
    fn from_system() -> Result<Self> {
        Ok(Self {
            data_dir: dirs::data_dir().context("Could not determine data directory")?,
            cache_dir: dirs::cache_dir().context("Could not determine cache directory")?,
            state_dir: dirs::state_dir(),
        })
    }

    fn library_data_dir(&self, slug: &str) -> PathBuf {
        self.data_dir.join("bookokrat").join("libraries").join(slug)
    }

    fn library_cache_dir(&self, slug: &str) -> PathBuf {
        self.cache_dir
            .join("bookokrat")
            .join("libraries")
            .join(slug)
    }

    fn libraries_dir(&self) -> PathBuf {
        self.data_dir.join("bookokrat").join("libraries")
    }

    fn app_state_or_cache_dir(&self) -> &Path {
        self.state_dir.as_deref().unwrap_or(&self.cache_dir)
    }

    #[cfg(any(test, feature = "test-utils"))]
    fn for_tests(root: &Path) -> Self {
        Self {
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            state_dir: Some(root.join("state")),
        }
    }
}

/// Compute a slug that uniquely identifies a library directory.
/// Format: `<md5_first_12>_<slugified_last_2_path_components>`
pub fn library_slug(abs_path: &Path) -> String {
    let path_str = abs_path.to_string_lossy();
    let digest = md5::compute(path_str.as_bytes());
    let hash_prefix = &format!("{digest:x}")[..12];

    let components: Vec<&str> = abs_path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();

    let slug_parts: Vec<&str> = if components.len() >= 2 {
        components[components.len() - 2..].to_vec()
    } else if components.len() == 1 {
        vec![components[0]]
    } else {
        vec!["root"]
    };

    let slugified: Vec<String> = slug_parts
        .iter()
        .map(|s| {
            s.chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
                .to_lowercase()
        })
        .collect();

    format!("{hash_prefix}_{}", slugified.join("_"))
}

/// Compute XDG-compliant paths for a library directory.
/// Creates the directories if they don't exist.
pub fn resolve_library_paths(library_dir: &Path) -> Result<LibraryPaths> {
    let base_dirs = BaseDirs::from_system()?;
    resolve_library_paths_with_base_dirs(library_dir, &base_dirs)
}

fn resolve_library_paths_with_base_dirs(
    library_dir: &Path,
    base_dirs: &BaseDirs,
) -> Result<LibraryPaths> {
    let paths = library_paths(library_dir, base_dirs)?;
    let LibraryPaths {
        comments_dir,
        image_cache_dir,
        ..
    } = &paths;

    fs::create_dir_all(comments_dir)
        .with_context(|| format!("Failed to create comments directory: {comments_dir:?}"))?;
    fs::create_dir_all(image_cache_dir)
        .with_context(|| format!("Failed to create image cache directory: {image_cache_dir:?}"))?;

    Ok(paths)
}

fn library_paths(library_dir: &Path, base_dirs: &BaseDirs) -> Result<LibraryPaths> {
    let abs_path = if library_dir.is_absolute() {
        library_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .context("Failed to get current directory")?
            .join(library_dir)
    };

    let slug = library_slug(&abs_path);

    let data_dir = base_dirs.library_data_dir(&slug);
    let cache_dir = base_dirs.library_cache_dir(&slug);

    Ok(LibraryPaths {
        bookmarks_file: data_dir.join(BOOKMARKS_FILE_NAME),
        comments_dir: data_dir.join("comments"),
        image_cache_dir: cache_dir.join("temp_images"),
    })
}

/// Return the path to the `libraries/` directory under the data dir.
/// Does not create any directories.
pub fn libraries_data_dir() -> Result<PathBuf> {
    Ok(BaseDirs::from_system()?.libraries_dir())
}

/// Return the cache directory holding copies of documents read from stdin.
/// It is also their library, so their bookmarks and comments live together.
/// Creates the directory if it doesn't exist.
pub fn piped_documents_dir() -> Result<PathBuf> {
    let base_dirs = BaseDirs::from_system()?;
    let dir = base_dirs.cache_dir.join("bookokrat").join("stdin");
    fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create piped documents directory: {dir:?}"))?;
    Ok(dir)
}

/// Return the path to the global marks file (cross-library, uppercase A-Z marks).
/// Creates the parent directory if it doesn't exist.
pub fn global_marks_file() -> Result<PathBuf> {
    let base_dirs = BaseDirs::from_system()?;
    let dir = base_dirs.data_dir.join("bookokrat");
    fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create app data directory: {dir:?}"))?;
    Ok(dir.join("marks_global.json"))
}

pub struct MostRecentBook {
    pub path: String,
    pub source_bookmarks: String,
    pub last_read: chrono::DateTime<chrono::Utc>,
}

/// Scan all library bookmarks under `libraries_dir` and return the most recently
/// read book along with its source bookmarks file.
pub fn find_most_recent_book_in(libraries_dir: &Path) -> Option<MostRecentBook> {
    find_most_recent_book_where(libraries_dir, |_, _| true)
}

/// Like `find_most_recent_book_in`, considering only libraries whose latest
/// book and bookmarks file pass `accept`.
fn find_most_recent_book_where(
    libraries_dir: &Path,
    accept: impl Fn(&str, &Path) -> bool,
) -> Option<MostRecentBook> {
    if !libraries_dir.exists() {
        return None;
    }

    let mut most_recent: Option<(chrono::DateTime<chrono::Utc>, String, String)> = None;

    for entry in std::fs::read_dir(libraries_dir).ok()?.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let bookmarks_file = entry.path().join(BOOKMARKS_FILE_NAME);
        let bookmarks_path = bookmarks_file.to_string_lossy().to_string();
        let bookmarks = match crate::bookmarks::Bookmarks::load_from_file(&bookmarks_path) {
            Ok(b) => b,
            Err(_) => continue,
        };

        if let Some((_, bookmark)) = bookmarks.get_most_recent() {
            let path = bookmark
                .absolute_path
                .clone()
                .filter(|p| Path::new(p).exists() && accept(p, &bookmarks_file));

            if let Some(abs_path) = path {
                let dominated = most_recent
                    .as_ref()
                    .is_some_and(|(t, _, _)| *t >= bookmark.last_read);
                if !dominated {
                    most_recent = Some((bookmark.last_read, abs_path, bookmarks_path));
                }
            }
        }
    }

    most_recent.map(|(last_read, path, source_bookmarks)| MostRecentBook {
        path,
        source_bookmarks,
        last_read,
    })
}

/// Compute the XDG-compliant log file path (not per-library).
/// Uses `state_dir` on platforms that have it, falls back to `cache_dir`.
pub fn resolve_log_path() -> Result<PathBuf> {
    let base_dirs = BaseDirs::from_system()?;
    resolve_log_path_with_base_dirs(&base_dirs)
}

fn resolve_log_path_with_base_dirs(base_dirs: &BaseDirs) -> Result<PathBuf> {
    let base = base_dirs.app_state_or_cache_dir();

    let log_dir = base.join("bookokrat");
    fs::create_dir_all(&log_dir)
        .with_context(|| format!("Failed to create log directory: {log_dir:?}"))?;

    Ok(log_dir.join("bookokrat.log"))
}

/// Migrate old CWD-local files to XDG locations.
/// Non-fatal: prints progress to stdout, returns Ok even on partial failure.
pub fn migrate_if_needed(library_dir: &Path, paths: &LibraryPaths) -> Result<()> {
    let old_bookmarks = library_dir.join("bookmarks.json");
    let old_comments = library_dir.join(".bookokrat_comments");
    let old_images = library_dir.join("temp_images");
    let old_log = library_dir.join("bookokrat.log");

    if old_bookmarks.exists() && !paths.bookmarks_file.exists() {
        println!(
            "Migrating bookmarks.json → {}",
            paths.bookmarks_file.display()
        );
        if let Err(e) = move_path(&old_bookmarks, &paths.bookmarks_file) {
            warn!("Failed to migrate bookmarks: {e}");
        }
    }

    if old_comments.is_dir() {
        println!(
            "Migrating .bookokrat_comments/ → {}",
            paths.comments_dir.display()
        );
        if let Err(e) = merge_directory(&old_comments, &paths.comments_dir) {
            warn!("Failed to migrate comments: {e}");
        } else if let Err(e) = fs::remove_dir_all(&old_comments) {
            warn!("Failed to remove old comments directory: {e}");
        }
    }

    if old_images.is_dir() {
        println!(
            "Migrating temp_images/ → {}",
            paths.image_cache_dir.display()
        );
        if let Err(e) = merge_directory(&old_images, &paths.image_cache_dir) {
            warn!("Failed to migrate images: {e}");
        } else if let Err(e) = fs::remove_dir_all(&old_images) {
            warn!("Failed to remove old images directory: {e}");
        }
    }

    if old_log.exists()
        && let Err(e) = fs::remove_file(&old_log)
    {
        warn!("Failed to remove old log file: {e}");
    }

    Ok(())
}

/// Move a single file, falling back to copy+delete for cross-device moves.
fn move_path(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(from, to)?;
            fs::remove_file(from)?;
            Ok(())
        }
    }
}

/// Merge source directory contents into target, moving individual files.
/// Skips files that already exist in target.
fn merge_directory(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let file_name = entry.file_name();
        let dst_path = dst.join(&file_name);

        if src_path.is_dir() {
            merge_directory(&src_path, &dst_path)?;
        } else if !dst_path.exists() {
            move_path(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_library_slug_format() {
        let slug = library_slug(Path::new("/Users/rafael/books/fiction"));
        assert!(slug.starts_with(&slug[..12]));
        assert!(slug.contains("books_fiction"));
    }

    #[test]
    fn test_library_slug_single_component() {
        let slug = library_slug(Path::new("/books"));
        assert!(slug.contains("books"));
    }

    #[test]
    fn test_library_slug_deterministic() {
        let a = library_slug(Path::new("/a/b/c"));
        let b = library_slug(Path::new("/a/b/c"));
        assert_eq!(a, b);
    }

    #[test]
    fn test_library_slug_different_paths() {
        let a = library_slug(Path::new("/a/b/c"));
        let b = library_slug(Path::new("/x/y/z"));
        assert_ne!(a, b);
    }

    #[test]
    fn test_resolve_library_paths_creates_dirs() {
        let tmp = TempDir::new().unwrap();
        let base_dirs = BaseDirs::for_tests(tmp.path());
        let library_dir = TempDir::new().unwrap();
        let paths = resolve_library_paths_with_base_dirs(library_dir.path(), &base_dirs).unwrap();
        assert!(paths.bookmarks_file.parent().unwrap().exists());
        assert!(paths.comments_dir.exists());
        assert!(paths.image_cache_dir.exists());
    }

    #[test]
    fn test_resolve_log_path() {
        let tmp = TempDir::new().unwrap();
        let base_dirs = BaseDirs::for_tests(tmp.path());
        let log_path = resolve_log_path_with_base_dirs(&base_dirs).unwrap();
        assert!(log_path.ends_with("bookokrat.log"));
        assert!(log_path.parent().unwrap().exists());
    }

    #[test]
    fn test_migrate_bookmarks() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        let old_bm = src.path().join("bookmarks.json");
        fs::write(&old_bm, r#"{"books":{}}"#).unwrap();

        let paths = LibraryPaths {
            bookmarks_file: dst.path().join("bookmarks.json"),
            comments_dir: dst.path().join("comments"),
            image_cache_dir: dst.path().join("temp_images"),
        };
        fs::create_dir_all(&paths.comments_dir).unwrap();
        fs::create_dir_all(&paths.image_cache_dir).unwrap();

        migrate_if_needed(src.path(), &paths).unwrap();

        assert!(!old_bm.exists());
        assert!(paths.bookmarks_file.exists());
    }

    #[test]
    fn test_migrate_comments_merge() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        let old_comments = src.path().join(".bookokrat_comments");
        fs::create_dir_all(&old_comments).unwrap();
        fs::write(old_comments.join("book_abc.yaml"), "comments").unwrap();

        let comments_dir = dst.path().join("comments");
        fs::create_dir_all(&comments_dir).unwrap();
        fs::write(comments_dir.join("book_existing.yaml"), "existing").unwrap();

        let paths = LibraryPaths {
            bookmarks_file: dst.path().join("bookmarks.json"),
            comments_dir: comments_dir.clone(),
            image_cache_dir: dst.path().join("temp_images"),
        };
        fs::create_dir_all(&paths.image_cache_dir).unwrap();

        migrate_if_needed(src.path(), &paths).unwrap();

        assert!(!old_comments.exists());
        assert!(comments_dir.join("book_abc.yaml").exists());
        assert!(comments_dir.join("book_existing.yaml").exists());
    }

    #[test]
    fn test_migrate_skips_existing_target() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        let old_bm = src.path().join("bookmarks.json");
        fs::write(&old_bm, r#"{"old": true}"#).unwrap();

        let paths = LibraryPaths {
            bookmarks_file: dst.path().join("bookmarks.json"),
            comments_dir: dst.path().join("comments"),
            image_cache_dir: dst.path().join("temp_images"),
        };
        fs::create_dir_all(&paths.comments_dir).unwrap();
        fs::create_dir_all(&paths.image_cache_dir).unwrap();
        fs::write(&paths.bookmarks_file, r#"{"new": true}"#).unwrap();

        migrate_if_needed(src.path(), &paths).unwrap();

        // Old file should remain (target already exists)
        assert!(old_bm.exists());
        let content = fs::read_to_string(&paths.bookmarks_file).unwrap();
        assert!(content.contains("new"));
    }

    #[test]
    fn folder_library_ignores_the_windows_verbatim_prefix() {
        let store = LibraryStore::rooted_at(Path::new("/store"));
        let plain = store.paths_for(Path::new(r"C:\books\sci-fi")).unwrap();
        let verbatim = store.paths_for(Path::new(r"\\?\C:\books\sci-fi")).unwrap();
        assert_eq!(plain.bookmarks_file, verbatim.bookmarks_file);

        let share = Path::new(r"\\?\UNC\server\books");
        assert_eq!(plain_spelling(share), share);
    }

    #[test]
    fn browsing_a_folder_library_creates_nothing() {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::rooted_at(tmp.path());

        store.paths_for(Path::new("/books/sci-fi")).unwrap();

        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn most_recent_nested_book_comes_from_a_folder_below_the_root() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let store = LibraryStore::rooted_at(&root.join("store"));
        let lib = root.join("lib");
        let read = |folder: &Path, name: &str| {
            fs::create_dir_all(folder).unwrap();
            let book = folder.join(name);
            fs::write(&book, b"fake").unwrap();
            let book = book.to_str().unwrap();
            let bookmarks_file = store.paths_for(folder).unwrap().bookmarks_file;
            let mut bookmarks =
                crate::bookmarks::Bookmarks::load_from_file(bookmarks_file.to_str().unwrap())
                    .unwrap();
            bookmarks.save_initial_bookmark(
                book,
                "chapter".to_string(),
                None,
                None,
                None,
                None,
                None,
                Some(book.to_string()),
            );
        };
        read(&lib.join("folder"), "nested.epub");
        read(&root.join("elsewhere"), "outside.epub");
        read(&lib, "root.epub");

        let recent = store.most_recent_nested_book(&lib).unwrap();

        assert_eq!(
            recent.path,
            lib.join("folder/nested.epub").to_str().unwrap()
        );
        assert_eq!(recent.library_dir, lib.join("folder"));
    }
}
