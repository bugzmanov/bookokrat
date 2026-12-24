//! PDF rendering infrastructure
//!
//! This module provides PDF rendering capabilities using MuPDF,
//! with worker pools for background rendering and caching.

mod cache;
mod converter;
pub mod kittyv2;
mod normal_mode;
mod parsing;
mod request;
mod selection;
mod service;
mod state;
pub mod synctex;
mod types;
mod worker;
mod zoom;

pub use cache::{CacheKey, PageCache};
pub use converter::{
    CellSize, ConversionCommand, ConvertedImage, ImageState, RenderedFrame, TiledProtocol,
    run_conversion_loop,
};
pub use normal_mode::{
    CursorPosition, CursorRect, MoveResult, NormalModeState, PendingMotion, VisualMode, VisualRect,
    visual_rects_for_range,
};
pub use parsing::page_numbers::{PageNumberTracker, detect_page_number, sample_targets};
pub use parsing::toc::{
    HeuristicsInfo, HierarchyInferenceInfo, LineScanInfo, OutlineInfo, PageExtractionInfo,
    PageScanInfo, TocDiagnostics, TocEntry, TocSource, TocTarget, ValidationInfo, extract_toc,
    extract_toc_with_diagnostics,
};
pub use request::{
    PageSelectionBounds, RenderParams, RenderRequest, RenderResponse, RequestId, WorkerFault,
};
pub use selection::{
    ExtractionRequest, HighlightOverlay, SelectionPoint, SelectionRect, TextSelection,
};
pub use service::{DocumentInfo, RenderService};
pub use state::{Command, Effect, RenderState};
pub(crate) use types::link_visual_boxes;
pub use types::{
    CharInfo, ImageData, LineBounds, LinkRect, LinkTarget, PageData, VecExt, ViewportUpdate,
};
pub use worker::{DocumentOpenError, open_document, unlock_document};
pub(crate) use worker::{extract_djvu_line_bounds, is_djvu_path};
pub use zoom::{ScrollDirection, Zoom};

/// Default number of render workers
pub const DEFAULT_WORKERS: usize = 2;

/// Default page cache size (each page can be 5-15MB of pixel data)
pub const DEFAULT_CACHE_SIZE: usize = 15;
/// Cache size for Kitty (same as default now that memory leak is fixed)
pub const DEFAULT_CACHE_SIZE_KITTY: usize = 15;

/// Default prefetch radius (pages before/after current)
pub const DEFAULT_PREFETCH_RADIUS: usize = 10;

/// Maximum width/height for Kitty protocol images
pub const KITTY_MAX_DIMENSION: f32 = 10_000.0;
