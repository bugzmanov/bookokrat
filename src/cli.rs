use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "bookokrat", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// EPUB or PDF file to open, or - to read it from stdin
    pub file: Option<String>,

    /// Directory to use as the library (defaults to current directory)
    #[arg(long, short = 'd', conflicts_with = "file")]
    pub directory: Option<String>,

    /// Open at a given chapter
    #[arg(long, requires = "file", conflicts_with = "page")]
    pub chapter: Option<usize>,

    /// Open at a given page
    #[arg(long, requires = "file", conflicts_with = "chapter")]
    pub page: Option<usize>,

    /// Hide sidebar, show content only
    #[arg(long)]
    pub zen_mode: bool,

    /// Don't display images (text only); PDF and DjVu files can't be opened
    #[arg(long)]
    pub no_images: bool,

    /// Don't write to bookokrat.log
    #[arg(long)]
    pub no_log: bool,

    /// Open the most recently read book across all libraries
    #[arg(long, short = 'c')]
    pub continue_reading: bool,

    /// Disable persistence and auto-loading
    #[arg(long)]
    pub test_mode: bool,

    /// Watch the opened PDF and reload it when it changes
    #[cfg(feature = "pdf")]
    #[arg(long, requires = "file", conflicts_with_all = [
        "no_images", "continue_reading", "synctex_forward",
        "print_default_keybindings", "print_default_keybindings_grouped"
    ])]
    pub watch: bool,

    /// SyncTeX forward search: send LINE:COLUMN:FILE to a running instance
    #[cfg(feature = "pdf")]
    #[arg(long)]
    pub synctex_forward: Option<String>,

    /// Print the default keybindings as flat TOML (one binding per line) and exit.
    #[arg(long)]
    pub print_default_keybindings: bool,

    /// Print the default keybindings as grouped TOML ([context] sections) and exit.
    #[arg(long)]
    pub print_default_keybindings_grouped: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// Print book content, TOC, or metadata to stdout
    Print {
        /// EPUB or PDF file, or - to read it from stdin
        file: String,

        /// Print table of contents
        #[arg(long)]
        toc: bool,

        /// Print book metadata
        #[arg(long)]
        info: bool,

        /// Chapter number to print, 1-indexed
        #[arg(long, conflicts_with = "pages")]
        chapter: Option<usize>,

        /// Page number to print, 1-indexed
        #[arg(long, conflicts_with = "chapter")]
        pages: Option<usize>,
    },

    /// Extract an EPUB into a canonical directory of markdown chapters,
    /// images, ToC, and metadata for use by downstream tools.
    Extract {
        /// EPUB file, or - to read it from stdin
        file: String,

        /// Output directory (created if missing)
        #[arg(long, short = 'o')]
        output: String,
    },
}
