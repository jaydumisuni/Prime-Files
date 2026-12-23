//! Top-level page views for the Prime Files application, including the explorer,
//! git, S3, and settings pages, along with the root view that
//! hosts them.

use gpui::AnyElement;

/// Making Prime Files the folder handler of the Windows user.
pub mod default_explorer;
/// The file explorer page and its supporting state and views.
pub mod explorer;
/// The git page.
pub mod git;
/// Picking files for a browser's "Open" dialog from Prime Files.
pub mod file_dialog;
pub mod picking_bar;
/// The "Save as" dialog of other programs, read and answered.
pub mod save_dialog;
/// The picture another program is about to save.
pub mod save_preview;
pub mod quick_keys;
pub mod quick_search;
/// The local channel other programs (a second `prime-files.exe`, the Listary
/// plugin) reach the running instance through.
pub mod ipc;
pub mod listary;
/// Which language "auto" means on this machine.
pub mod locale;
/// A reusable 2-way split/tab container shared across pages.
pub mod compact;
/// Panels docked to any side: the shared gestures and drawing.
pub(crate) mod dock;
pub mod pane_group;
/// Automatic updates from the project's GitHub releases.
pub mod updater;
/// Other programs' "show in folder", answered by Prime Files.
pub mod reveal;
pub mod shell_window;
mod jump_list;
/// The application root view that hosts the sidebar and active page.
pub mod root;
/// The S3 page.
pub mod s3;
// removed search
/// The settings page.
pub mod settings;
pub mod startup;
mod settings_home;
/// The right-click menu: the Windows context menu with Prime Files's entries.
pub(crate) mod shell_menu;
/// The terminal panel under the explorer, one shell per tab.
pub mod terminal;
/// The welcome screen of the first run.
pub mod welcome;
/// Several explorer windows; the one other programs open folders in.
pub mod windows;
/// The chip that follows a dragged tab, over every window and monitor.
pub(crate) mod drag_chip;

pub use root::RootView;

/// Identifies which top-level page is currently selected.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageKind {
    /// The file explorer page.
    Explorer,

    /// The git page.
    Git,
    /// The S3 page.
    S3,
    /// The settings page.
    Settings,
}

impl PageKind {
    /// Returns the human-readable label for this page.
    pub fn label(&self) -> &'static str {
        match self {
            PageKind::Explorer => "Explorer",
            PageKind::Git => "Git",
            PageKind::S3 => "S3",
            PageKind::Settings => "Settings",
        }
    }

    /// Returns the asset path of the icon representing this page.
    pub fn icon_path(&self) -> &'static str {
        match self {
            PageKind::Explorer => "icons/folder.svg",

            PageKind::Git => "icons/github.svg",
            PageKind::S3 => "icons/database.svg",
            PageKind::Settings => "icons/settings.svg",
        }
    }

    /// Returns all page kinds in display order.
    pub fn all() -> Vec<PageKind> {
        vec![
            PageKind::Explorer,
            PageKind::Git,
            PageKind::S3,
            PageKind::Settings,
        ]
    }
}

/// Trait for page rendering
pub trait Page {
    /// Renders the page into an element tree.
    fn render(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> AnyElement
    where
        Self: Sized;
}

/// Live heap bytes, for the tests that measure what a listing keeps
/// (`explorer::entries`, `docs/PERFORMANCE.md` pass 18). Counted for every
/// thread, so a measurement runs alone (`--test-threads=1`).
#[cfg(test)]
pub(crate) mod heap_count {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicIsize, Ordering};

    static LIVE: AtomicIsize = AtomicIsize::new(0);

    struct Counting;

    // Hands every call to the system allocator unchanged; only counts.
    #[allow(unsafe_code)]
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            LIVE.fetch_add(new_size as isize - layout.size() as isize, Ordering::Relaxed);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    pub(crate) fn live() -> isize {
        LIVE.load(Ordering::Relaxed)
    }
}

/// Prime Drop popup and session queue.
pub mod prime_drop;
