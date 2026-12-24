//! `TestAppContext`-based behavior tests for the explorer page: navigation and
//! history, search lifecycle, preview loading, sorting/filtering, column resize,
//! and status reporting. They also serve as the reference patterns documented in
//! `docs/testing.md` / `CONTRIBUTING.md`: build the view inside a test window,
//! mutate it through `window.update`, drive async work with the GPUI executor
//! timer + `run_until_parked`, and assert state with `window.read_with` — never
//! `smol::Timer` / `tokio` sleeps, which the GPUI scheduler does not track.

// Test fixtures write files directly; the synchronous-fs ban targets app code.
#![allow(clippy::disallowed_methods)]

use std::sync::Arc;
use std::time::Duration;

use gpui::{AppContext, ClipboardItem, Entity, TestAppContext, WindowHandle, point, px};
use gpui_component::Root;
use gpui_component::input::InputState;
use gpui_component::resizable::ResizableState;
use prime_files_core::config;
use prime_files_services::fs::listing::FileEntryDto;
use prime_files_services::fs::ops::ConflictResolution;
use prime_files_services::fs::trash::Ledger as TrashLedger;
use prime_files_store::{KvStore, RedbKvStore, StoreLogConfig};

use prime_files_core::config::SplitDirection;
use prime_files_ui::components::file_list::{
    COLUMN_PADDING, GLYPH_WIDTH, compact_modified_width, format_date,
};

use super::types::{SortKey, StatusLevel, ViewMode};
use super::{ExplorerPage, ExplorerPane};

/// Build a real `ExplorerPane` inside a test window. The sub-entities
/// (`ResizableState`, `InputState`) are window-bound, so the page is
/// constructed in the `add_window` build closure — the canonical pattern for
/// views whose dependencies need a `Window`.
fn new_explorer(cx: &mut TestAppContext) -> WindowHandle<ExplorerPane> {
    // gpui-component installs the `Theme` global and input/list subsystems its
    // widgets rely on; initialize it once before building any window.
    cx.update(gpui_component::init);
    cx.add_window(|window, cx| {
        let resizable = cx.new(|_| ResizableState::default());
        let search_input = cx.new(|cx| InputState::new(window, cx));
        ExplorerPane::new(
            resizable,
            search_input,
            None,
            TrashLedger::KeptByOs,
            cx.focus_handle(),
        )
    })
}

/// Build the split-view container (`ExplorerPage`), which owns its panes. No KV
/// store, so session save/restore is inert.
fn new_explorer_page(cx: &mut TestAppContext) -> WindowHandle<ExplorerPage> {
    cx.update(gpui_component::init);
    cx.add_window(|window, cx| {
        let resizable = cx.new(|_| ResizableState::default());
        ExplorerPage::new(
            resizable,
            None,
            None,
            TrashLedger::KeptByOs,
            false,
            window,
            cx,
        )
    })
}

/// Build the container backed by a `store`, optionally restoring its session,
/// for the persistence round-trip tests.
fn new_explorer_page_with_store(
    cx: &mut TestAppContext,
    store: Arc<dyn KvStore>,
    restore_tabs: bool,
) -> WindowHandle<ExplorerPage> {
    cx.update(gpui_component::init);
    cx.add_window(|window, cx| {
        let resizable = cx.new(|_| ResizableState::default());
        ExplorerPage::new(
            resizable,
            None,
            Some(store),
            TrashLedger::KeptByOs,
            restore_tabs,
            window,
            cx,
        )
    })
}

fn file(name: &str, kind: &str, size: u64) -> FileEntryDto {
    FileEntryDto {
        name: name.to_string(),
        path: format!("/tmp/{name}"),
        kind: kind.to_string(),
        size,
        modified: 0,
        created: 0,
        attributes: 0,
    }
}

#[gpui::test]
async fn explorer_starts_with_default_view_state(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .read_with(cx, |page, _cx| {
            assert!(page.sort_key == SortKey::Name);
            assert!(page.sort_asc);
            assert!(!page.show_hidden);
            assert!(page.view_mode == ViewMode::List);
        })
        .unwrap();
}

#[gpui::test]
async fn set_sort_key_toggles_direction_then_resets(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            // Re-selecting the active key flips the direction...
            page.set_sort_key(SortKey::Name, cx);
            assert!(page.sort_key == SortKey::Name);
            assert!(!page.sort_asc);
            // ...and a new key resets to ascending.
            page.set_sort_key(SortKey::Size, cx);
            assert!(page.sort_key == SortKey::Size);
            assert!(page.sort_asc);
        })
        .unwrap();
}

#[gpui::test]
async fn apply_config_ui_reflects_ui_section(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            let ui = config::Ui {
                language: "auto".to_string(),
                default_sort: config::SortOrder::Size,
                default_sort_descending: false,
                date_format: config::DateFormat::Date,
                show_hidden: true,
                show_extensions: config::Ui::default().show_extensions,
                icon_pack: "default".to_string(),
                name_lines: 0,
                scroll_smoothness: 50,
                infinite_scroll: true,
                tab_icons: false,
                type_to_select: false,
                info_tips: true,
                folder_previews: false,
                command_bar: false,
                audio_waveforms: false,
                preview_autoplay: false,
                welcome_done: false,
                hover_audio: false,
                hover_audio_delay_ms: 400,
                new_tab_path: String::new(),
                new_tab_mode: config::NewTabMode::Folder,
            };
            page.apply_config_ui(&ui, cx);
            assert!(page.show_hidden);
            assert!(page.sort_key == SortKey::Size);
        })
        .unwrap();
}

#[gpui::test]
async fn apply_config_ui_sets_the_date_format(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            let ui = config::Ui {
                date_format: config::DateFormat::DateTime,
                ..config::Ui::default()
            };
            page.apply_config_ui(&ui, cx);
            assert_eq!(page.date_format, config::DateFormat::DateTime);
        })
        .unwrap();
}

#[gpui::test]
async fn the_modified_column_refits_when_the_format_gains_the_time(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.filtered_entries = vec![file("a", "file", 1)]
                .into_iter()
                .map(std::sync::Arc::new)
                .collect();
            page.fit_column(3);
            let date_only = page.col_modified_width;
            let ui = config::Ui {
                date_format: config::DateFormat::DateTime,
                ..config::Ui::default()
            };
            page.apply_config_ui(&ui, cx);
            // The column has to fit what the format actually renders.
            let needed = format_date(&0u64, config::DateFormat::DateTime).chars().count() as f32
                * GLYPH_WIDTH
                + COLUMN_PADDING;
            assert!(
                page.col_modified_width > date_only && page.col_modified_width >= needed,
                "{date_only} -> {} (needs {needed})",
                page.col_modified_width
            );
        })
        .unwrap();
}

#[gpui::test]
async fn a_hidden_modified_column_keeps_room_for_the_time(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.filtered_entries = vec![file("a", "file", 1)]
                .into_iter()
                .map(std::sync::Arc::new)
                .collect();
            page.fit_column(3);
            page.toggle_column(3);
            let ui = config::Ui {
                date_format: config::DateFormat::DateTime,
                ..config::Ui::default()
            };
            page.apply_config_ui(&ui, cx);
            assert!(!page.column_visible(3), "a hidden column stays hidden");
            page.toggle_column(3);
            let needed = format_date(&0u64, config::DateFormat::DateTime).chars().count() as f32
                * GLYPH_WIDTH
                + COLUMN_PADDING;
            assert!(
                page.col_modified_width >= needed,
                "showing it back restored the date-only width: {}",
                page.col_modified_width
            );
        })
        .unwrap();
}

#[gpui::test]
async fn an_empty_listing_still_fits_the_selected_date_format(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            // Nothing to measure: only the heading is left.
            page.filtered_entries.clear();
            page.toggle_column(3);
            let ui = config::Ui {
                date_format: config::DateFormat::DateTime,
                ..config::Ui::default()
            };
            page.apply_config_ui(&ui, cx);
            assert!(
                page.hidden_column_widths[3]
                    >= compact_modified_width(config::DateFormat::DateTime),
                "the empty listing stored only {}",
                page.hidden_column_widths[3]
            );
        })
        .unwrap();
}

#[gpui::test]
async fn grouping_counts_headers_when_scrolling_to_an_entry(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.entries = vec![
                file("b.png", "file", 1),
                file("docs", "dir", 0),
                file("a.png", "file", 1),
            ].into_iter().map(std::sync::Arc::new).collect();
            page.set_group_by(super::grouping::GroupBy::Kind, cx);
            let names: Vec<&str> = page.filtered_entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["docs", "a.png", "b.png"]);
            assert_eq!(page.groups().len(), 2);
            // List: column header, "Pastas", docs, "Imagens", a.png, b.png.
            assert_eq!(page.visual_rows_of(2).0, 5);
            // Search results replace the entries without grouping them.
            page.search_results = Some(Vec::new());
            assert!(page.groups().is_empty());
        })
        .unwrap();
}

#[gpui::test]
async fn config_reload_keeps_a_sort_chosen_in_the_session(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            let ui = config::Ui {
                language: "auto".to_string(),
                default_sort: config::SortOrder::Name,
                default_sort_descending: false,
                date_format: config::DateFormat::Date,
                show_hidden: false,
                show_extensions: config::Ui::default().show_extensions,
                icon_pack: "default".to_string(),
                name_lines: 0,
                scroll_smoothness: 50,
                infinite_scroll: true,
                tab_icons: false,
                type_to_select: false,
                info_tips: true,
                folder_previews: false,
                command_bar: false,
                audio_waveforms: false,
                preview_autoplay: false,
                welcome_done: false,
                hover_audio: false,
                hover_audio_delay_ms: 400,
                new_tab_path: String::new(),
                new_tab_mode: config::NewTabMode::Folder,
            };
            page.apply_config_ui(&ui, cx);
            page.set_sort(SortKey::Modified, false, cx);
            // Another section of the file changed (the theme, from the menu).
            page.apply_config_ui(&ui, cx);
            assert!(page.sort_key == SortKey::Modified);
            assert!(!page.sort_asc);
            // The default sort itself changed in the file: that wins.
            let sorted_by_size = config::Ui {
                default_sort: config::SortOrder::Size,
                ..ui
            };
            page.apply_config_ui(&sorted_by_size, cx);
            assert!(page.sort_key == SortKey::Size);
        })
        .unwrap();
}

#[gpui::test]
async fn apply_filter_uses_native_hidden_semantics_until_enabled(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            let mut hidden = file(".hidden", "file", 1);
            // The Hidden bit is significant on Windows, not Linux.
            hidden.attributes = 0x2;
            page.entries = vec![
                hidden,
                file(".workspace", "dir", 0),
                file("visible.txt", "file", 2),
                file("docs", "dir", 0),
            ].into_iter().map(std::sync::Arc::new).collect();

            page.show_hidden = false;
            page.apply_filter();
            assert!(page.filtered_entries.iter().all(|entry| entry.name != ".hidden"));
            assert_eq!(page.filtered_entries.iter().any(|entry| entry.name == ".workspace"), cfg!(windows));
            assert_eq!(page.filtered_entries.len(), if cfg!(windows) { 3 } else { 2 });

            page.show_hidden = true;
            page.apply_filter();
            assert!(page.filtered_entries.iter().any(|entry| entry.name == ".hidden"));
            assert!(page.filtered_entries.iter().any(|entry| entry.name == ".workspace"));
            assert_eq!(page.filtered_entries.len(), 4);
        })
        .unwrap();
}

#[gpui::test]
async fn status_message_set_and_clear(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.set_status(StatusLevel::Error, "boom");
            assert_eq!(
                page.status_for_footer(),
                Some(("boom".to_string(), StatusLevel::Error))
            );
            page.clear_status();
            assert_eq!(page.status_for_footer(), None);
        })
        .unwrap();
}

#[gpui::test]
async fn open_preview_loads_text_off_thread(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("note.txt");
    std::fs::write(&file_path, "hello, gpui test world\n").unwrap();
    let path = file_path.to_string_lossy().to_string();

    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            page.open_preview(path.clone(), window, cx);
        })
        .unwrap();

    // `open_preview` reads the file on the background executor and applies the
    // result on the foreground thread. Drive both to completion: the executor
    // timer advances the test clock, then `run_until_parked` flushes the spawned
    // tasks. (Using `smol`/`tokio` sleeps here would not be tracked by the GPUI
    // scheduler and `run_until_parked` would return early.)
    cx.background_executor
        .timer(Duration::from_millis(50))
        .await;
    cx.run_until_parked();

    window
        .read_with(cx, |page, _cx| {
            assert_eq!(
                page.preview_text.as_deref(),
                Some("hello, gpui test world\n")
            );
            assert!(page.preview_editor.is_some());
        })
        .unwrap();
}

// The preview follows the arrow keys, as Explorer's does, but only once they
// stop: holding Down through a folder reads the file it stops on, not every
// file it passes.
#[gpui::test]
async fn the_preview_follows_the_arrow_keys_once_they_stop(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [("a.txt", "A"), ("b.txt", "B"), ("c.txt", "C")] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let window = open_pane_at(cx, dir.path());
    let half = super::preview::PREVIEW_FOLLOW_DELAY / 2;
    window
        .update(cx, |pane, window, cx| {
            pane.select_single(0);
            pane.move_active_following(1, false, window, cx);
        })
        .unwrap();
    cx.executor().advance_clock(half);
    cx.run_until_parked();
    window
        .update(cx, |pane, window, cx| {
            assert_eq!(pane.preview_path, None, "nothing is read while the keys are moving");
            pane.move_active_following(1, false, window, cx);
        })
        .unwrap();
    cx.executor().advance_clock(half);
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            assert_eq!(pane.preview_path, None, "each key press starts the wait over");
        })
        .unwrap();
    cx.executor().advance_clock(super::preview::PREVIEW_FOLLOW_DELAY);
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            let c = dir.path().join("c.txt").to_string_lossy().into_owned();
            assert_eq!(pane.preview_path.as_deref(), Some(c.as_str()));
            assert_eq!(pane.preview_text.as_deref(), Some("C"));
        })
        .unwrap();
}

// A press on an item the preview lists becomes a drag out only once the
// pointer has moved past the threshold with the button held, as in the
// listing; a release before that stays the click that opens the item.
#[gpui::test]
async fn a_press_on_a_preview_item_becomes_a_drag_past_the_threshold(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    let moved = |x: f32, y: f32, held: bool| gpui::MouseMoveEvent {
        position: gpui::point(gpui::px(x), gpui::px(y)),
        pressed_button: held.then_some(gpui::MouseButton::Left),
        modifiers: Default::default(),
    };
    window
        .update(cx, |pane, _window, _cx| {
            let photo = r"C:\pasta\foto.jpg";
            pane.press_preview_item(photo, gpui::point(gpui::px(100.0), gpui::px(100.0)));
            assert!(pane.preview_drag_ready(&moved(103.0, 102.0, true)).is_none(), "a tremble is not a drag");
            assert!(pane.preview_drag.is_some(), "and the press is still there");
            let dragged = pane.preview_drag_ready(&moved(100.0, 110.0, true)).expect("past the threshold");
            assert_eq!(dragged.path(), std::path::Path::new(photo));
            assert!(pane.preview_drag.is_none(), "a drag starts once");

            // The button came up somewhere the release was not seen.
            pane.press_preview_item(photo, gpui::point(gpui::px(100.0), gpui::px(100.0)));
            assert!(pane.preview_drag_ready(&moved(130.0, 100.0, false)).is_none());
            assert!(pane.preview_drag.is_none());

            pane.press_preview_item(photo, gpui::point(gpui::px(100.0), gpui::px(100.0)));
            pane.release_preview_item();
            assert!(pane.preview_drag_ready(&moved(130.0, 100.0, true)).is_none(), "released: a click");
        })
        .unwrap();
}

// After a drag out of the folder the preview lists — a move, if it landed in
// Explorer on the same drive — the listing is read again where it was.
#[gpui::test]
async fn the_preview_listing_is_read_again_after_a_drag(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("fotos");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.jpg"), "a").unwrap();
    std::fs::write(folder.join("b.jpg"), "b").unwrap();
    let folder_path = folder.to_string_lossy().into_owned();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, window, cx| pane.open_preview(folder_path.clone(), window, cx))
        .unwrap();
    cx.run_until_parked();
    let names = |pane: &ExplorerPane| -> Vec<String> {
        pane.preview_listing
            .as_ref()
            .map(|listing| listing.items.iter().map(|item| item.name.clone()).collect())
            .unwrap_or_default()
    };
    window
        .read_with(cx, |pane, _cx| assert_eq!(names(pane), ["a.jpg", "b.jpg"]))
        .unwrap();

    // Moved away by whoever took the drop.
    std::fs::remove_file(folder.join("a.jpg")).unwrap();
    window
        .update(cx, |pane, _window, cx| pane.refresh_preview_listing(cx))
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            assert_eq!(names(pane), ["b.jpg"]);
            assert_eq!(pane.preview_path.as_deref(), Some(folder_path.as_str()), "the same folder, still previewed");
        })
        .unwrap();
}

// The keys go where the last press was: on the folder the preview lists they
// are its own, and a pick in the listing takes them back. Before, Ctrl+A and
// Delete with the pointer on the preview acted on the listing behind it.
#[gpui::test]
async fn the_keys_act_on_the_previewed_folder_while_it_was_the_last_pressed(cx: &mut TestAppContext) {
    use prime_files_core::shortcuts::Action;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("fotos");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.jpg"), "a").unwrap();
    std::fs::write(folder.join("b.jpg"), "b").unwrap();
    let folder_path = folder.to_string_lossy().into_owned();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.preview_visible = true;
            pane.open_preview(folder_path.clone(), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, window, cx| {
            assert!(!pane.run_preview_shortcut(Action::SelectAll, window, cx), "not pressed yet: the listing's key");
            pane.preview_listing_focused = true;
            assert!(pane.run_shortcut(Action::SelectAll, window, cx));
            let picked: Vec<String> = pane
                .preview_picked_paths()
                .iter()
                .filter_map(|path| std::path::Path::new(path).file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect();
            assert_eq!(picked, ["a.jpg", "b.jpg"]);
            assert!(pane.selected_paths().is_empty(), "the listing's own selection is left alone");
            // Nothing to rename in, and the listing's selection is not what
            // is on screen under the pointer: the key is taken and does nothing.
            assert!(pane.run_shortcut(Action::DeletePermanently, window, cx));

            pane.open_preview(folder_path.clone(), window, cx);
            assert!(!pane.preview_listing_focused, "a pick in the listing takes the keys back");
        })
        .unwrap();
}

// A fitted image is drawn from the Shell's picture at the pane's size; the
// file is decoded whole only where that is what is needed. A 48 MP photo
// decoded whole took the process from ~122 to ~677 MB (PERFORMANCE.md,
// passada 7).
#[gpui::test]
async fn a_fitted_image_is_not_decoded_whole(cx: &mut TestAppContext) {
    use super::view::preview::fitted_picture;
    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            let photo = r"C:\nao-existe\foto.jpg";
            assert!(fitted_picture(page, photo, window, cx).is_some(), "fitted: the Shell's picture");
            page.preview_zoom = 2.0;
            // Zooming in keeps the fitted decode, at a bigger edge; the file
            // is not handed to the whole decode (the `image` crate's JPEG
            // decode left streaks on some photos at zoom).
            assert!(fitted_picture(page, photo, window, cx).is_some(), "zoomed in: still fitted");
            page.preview_zoom = 1.0;
            assert!(
                fitted_picture(page, r"C:\nao-existe\anima.gif", window, cx).is_none(),
                "animated: the Shell's picture is a single frame"
            );
        })
        .unwrap();
}

#[test]
fn a_fitted_image_is_asked_for_in_steps_that_cover_the_pane() {
    use super::view::preview::fitted_edge;
    // The pane's longer side in device pixels, rounded up to a step.
    assert_eq!(fitted_edge(340.0, 400.0, 1.0, 1.0), 512);
    assert_eq!(fitted_edge(340.0, 789.0, 1.0, 1.0), 1024);
    assert_eq!(fitted_edge(340.0, 789.0, 1.5, 1.0), 2048);
    // At 100% the fit decode still stops at 2048, however big the pane.
    assert_eq!(fitted_edge(340.0, 2160.0, 2.0, 1.0), 2048);
    // The zoom asks for a bigger step, so a zoomed picture stays sharp; below
    // 100% the fit size is what the pane shows.
    assert_eq!(fitted_edge(340.0, 400.0, 1.0, 0.5), 512);
    assert_eq!(fitted_edge(340.0, 400.0, 1.0, 10.0), 4096);
    assert_eq!(fitted_edge(340.0, 789.0, 1.5, 4.0), 8192);
    // Past the top step, the top step.
    assert_eq!(fitted_edge(340.0, 2160.0, 2.0, 8.0), 8192);
}

#[gpui::test]
async fn a_hidden_preview_does_not_follow_the_arrow_keys(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "A").unwrap();
    std::fs::write(dir.path().join("b.txt"), "B").unwrap();
    let window = open_pane_at(cx, dir.path());
    window
        .update(cx, |pane, window, cx| {
            pane.preview_visible = false;
            pane.select_single(0);
            pane.move_active_following(1, false, window, cx);
        })
        .unwrap();
    cx.executor().advance_clock(super::preview::PREVIEW_FOLLOW_DELAY * 2);
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| assert_eq!(pane.preview_path, None))
        .unwrap();
}

// A click while the preview waits on the arrow keys wins: the click previews
// its row at once, and the wait that ends after it must not take the preview
// back to the row the keys were on.
#[gpui::test]
async fn a_click_during_the_wait_is_not_undone_by_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "A").unwrap();
    std::fs::write(dir.path().join("b.txt"), "B").unwrap();
    let window = open_pane_at(cx, dir.path());
    let a = dir.path().join("a.txt").to_string_lossy().into_owned();
    window
        .update(cx, |pane, window, cx| {
            pane.select_single(0);
            pane.move_active_following(1, false, window, cx);
            // The click on a.txt, as `row.rs` handles it.
            pane.select_single(0);
            pane.open_preview(a.clone(), window, cx);
        })
        .unwrap();
    cx.executor().advance_clock(super::preview::PREVIEW_FOLLOW_DELAY * 2);
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            assert_eq!(pane.preview_path.as_deref(), Some(a.as_str()));
            assert_eq!(pane.preview_text.as_deref(), Some("A"));
        })
        .unwrap();
}

#[gpui::test]
async fn navigation_history_supports_back_forward_and_truncation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::create_dir(root.join("other")).unwrap();
    std::fs::write(root.join("a.txt"), "x").unwrap();
    let root_s = root.to_string_lossy().to_string();
    let sub_s = root.join("sub").to_string_lossy().to_string();
    let other_s = root.join("other").to_string_lossy().to_string();

    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            page.change_dir(root_s.clone(), window, cx);
            assert!(page.entries.iter().any(|e| e.name == "a.txt"));
            assert!(page.entries.iter().any(|e| e.name == "sub"));

            // Navigating to the current directory is a no-op.
            let len = page.history.len();
            page.change_dir(root_s.clone(), window, cx);
            assert_eq!(page.history.len(), len);

            page.change_dir(sub_s.clone(), window, cx);
            assert_eq!(page.cwd, sub_s);

            page.go_back(window, cx);
            assert_eq!(page.cwd, root_s);
            page.go_forward(window, cx);
            assert_eq!(page.cwd, sub_s);

            // Back, then a new navigation drops the forward ("sub") entry.
            page.go_back(window, cx);
            page.change_dir(other_s.clone(), window, cx);
            assert_eq!(page.cwd, other_s);
            let cwd = page.cwd.clone();
            page.go_forward(window, cx);
            assert_eq!(page.cwd, cwd, "no forward history remains");
        })
        .unwrap();
}

#[gpui::test]
async fn activate_entry_routes_by_kind(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("folder")).unwrap();
    std::fs::write(root.join("file.txt"), "hi").unwrap();
    let folder = FileEntryDto {
        name: "folder".into(),
        path: root.join("folder").to_string_lossy().to_string(),
        kind: "dir".into(),
        size: 0,
        modified: 0,
        created: 0,
        attributes: 0,
    };
    let doc = FileEntryDto {
        name: "file.txt".into(),
        path: root.join("file.txt").to_string_lossy().to_string(),
        kind: "file".into(),
        size: 2,
        modified: 0,
        created: 0,
        attributes: 0,
    };

    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            page.activate_entry(folder.clone(), window, cx);
            assert_eq!(page.cwd, folder.path, "activating a dir navigates into it");
        })
        .unwrap();
    window
        .update(cx, |page, window, cx| {
            page.activate_entry(doc.clone(), window, cx);
            // A file opens in its default program, as in Explorer; the preview
            // is for selection, not activation.
            let opened = super::navigation::OPENED_WITH_DEFAULT_APP
                .with(|opened| opened.borrow().clone());
            assert_eq!(opened, vec![doc.path.clone()]);
            assert_eq!(page.cwd, folder.path, "activating a file does not navigate");
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui::test]
async fn search_visibility_open_close_toggle(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            assert!(!page.search_visible);
            page.open_search(window, cx);
            assert!(page.search_visible);
            page.close_search(window, cx);
            assert!(!page.search_visible);
            page.toggle_search(window, cx);
            assert!(page.search_visible);
            page.toggle_search(window, cx);
            assert!(!page.search_visible);
        })
        .unwrap();
}

#[gpui::test]
async fn trigger_search_empty_clears_and_no_service_degrades(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            // Empty query clears results without raising an error.
            page.search_query = String::new();
            page.trigger_search(window, cx);
            assert!(page.search_results.is_none());
            assert!(page.status_for_footer().is_none());

            // A real query with no search service falls back to name filtering and
            // surfaces an error status.
            page.search_query = "needle".into();
            page.trigger_search(window, cx);
            assert!(page.search_results.is_none());
            let (_, level) = page.status_for_footer().expect("degraded status set");
            assert_eq!(level, StatusLevel::Error);
        })
        .unwrap();
}

/// Lands a view switch at once. `set_view_mode` glides there over the next
/// frames, and a test has no frames.
fn settle_zoom(page: &mut ExplorerPane, cx: &mut gpui::Context<ExplorerPane>) {
    page.set_zoom(page.zoom_target, cx);
}

#[gpui::test]
async fn view_mode_and_match_toggles_flip_state(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            assert!(page.view_mode == ViewMode::List);
            page.set_view_mode(ViewMode::Grid, cx);
            settle_zoom(page, cx);
            assert!(page.view_mode == ViewMode::Grid);

            assert!(!page.match_case && !page.use_regex && !page.match_whole_word);
            page.toggle_match_case(cx);
            page.toggle_use_regex(cx);
            page.toggle_match_whole_word(cx);
            assert!(page.match_case && page.use_regex && page.match_whole_word);
        })
        .unwrap();
}

#[gpui::test]
async fn column_resize_applies_delta_with_min_clamp(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            let start = page.col_name_width;
            page.start_column_resize(0, point(px(100.0), px(0.0)));
            page.update_column_resize(point(px(150.0), px(0.0)));
            assert_eq!(page.col_name_width, start + 50.0);

            // A large negative drag clamps to the minimum column width.
            page.update_column_resize(point(px(-10_000.0), px(0.0)));
            assert_eq!(page.col_name_width, prime_files_core::config::MIN_COLUMN_WIDTH);

            page.stop_column_resize();
            assert!(page.resizing_column.is_none());
        })
        .unwrap();
}

#[gpui::test]
async fn item_sizes_track_entries_and_table_width_sums_columns(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.filtered_entries = vec![file("a", "file", 1), file("b", "file", 2)].into_iter().map(std::sync::Arc::new).collect();
            page.update_item_sizes();
            assert_eq!(page.item_sizes.len(), 2);

            let expected = page.col_name_width
                + page.col_type_width
                + page.col_size_width
                + page.col_modified_width
                + page.col_action_width
                + prime_files_core::config::TABLE_HORIZONTAL_PADDING;
            assert_eq!(page.total_table_width(), expected);

            page.record_click(1, 2);
            assert!(page.last_click_info.is_some());
        })
        .unwrap();
}

#[gpui::test]
async fn reload_reports_error_for_unreadable_dir(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.cwd = "/nonexistent/prime-files/dir".to_string();
            page.loaded = false;
            page.reload(cx);
            let (_, level) = page.status_for_footer().expect("error status set");
            assert_eq!(level, StatusLevel::Error);
            assert!(page.entries.is_empty());
        })
        .unwrap();
}

#[gpui::test]
async fn explorer_page_starts_with_single_pane(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .read_with(cx, |page, _cx| {
            assert_eq!(page.pane_count(), 1);
            assert_eq!(page.active_index(), 0);
            assert!(!page.is_synced());
        })
        .unwrap();
}

#[gpui::test]
async fn split_opens_second_pane_then_reorients(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            assert_eq!(page.pane_count(), 2, "first split opens a second pane");
            assert_eq!(page.active_index(), 1, "the new pane becomes active");
            assert_eq!(page.direction(), SplitDirection::Vertical);

            // The opposite split shortcut flips orientation without adding a pane
            // (2-way cap, §3.1).
            page.split(SplitDirection::Horizontal, window, cx);
            assert_eq!(page.pane_count(), 2);
            assert_eq!(page.direction(), SplitDirection::Horizontal);
        })
        .unwrap();
}

#[gpui::test]
async fn close_pane_keeps_at_least_one(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            assert_eq!(page.pane_count(), 2);

            page.close_pane(1, window, cx);
            assert_eq!(page.pane_count(), 1);
            assert_eq!(page.active_index(), 0);

            // The final pane can never be closed.
            page.close_pane(0, window, cx);
            assert_eq!(page.pane_count(), 1);
        })
        .unwrap();
}

#[gpui::test]
async fn set_active_selects_pane_in_bounds(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            page.set_active(0, window, cx);
            assert_eq!(page.active_index(), 0);

            // Out-of-range indices are ignored rather than panicking.
            page.set_active(5, window, cx);
            assert_eq!(page.active_index(), 0);
        })
        .unwrap();
}

#[gpui::test]
async fn panes_navigate_independently_by_default(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("left")).unwrap();
    std::fs::create_dir(root.join("right")).unwrap();
    let left = root.join("left").to_string_lossy().to_string();
    let right = root.join("right").to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            let pane0 = page.pane(0);
            let pane1 = page.pane(1);
            pane0.update(cx, |pane, cx| pane.change_dir(left.clone(), window, cx));
            pane1.update(cx, |pane, cx| pane.change_dir(right.clone(), window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            assert_eq!(page.pane_cwd(0, cx).as_deref(), Some(left.as_str()));
            assert_eq!(page.pane_cwd(1, cx).as_deref(), Some(right.as_str()));
        })
        .unwrap();
}

#[gpui::test]
async fn synced_panes_mirror_navigation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("shared")).unwrap();
    let shared = root.join("shared").to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            let synced = config::Explorer {
                split_direction: SplitDirection::Vertical,
                synced_panes: true,
                restore_tabs: true,
                reveal_from_other_apps: true,
                save_in_prime_files: true,
                background_tabs: true,
                ..Default::default()
            };
            page.apply_config_explorer(&synced, cx);
            assert!(page.is_synced());

            let pane0 = page.pane(0);
            pane0.update(cx, |pane, cx| pane.change_dir(shared.clone(), window, cx));
        })
        .unwrap();
    // Navigation events are delivered on the next effect flush; mirror happens there.
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            assert_eq!(page.pane_cwd(0, cx).as_deref(), Some(shared.as_str()));
            assert_eq!(
                page.pane_cwd(1, cx).as_deref(),
                Some(shared.as_str()),
                "sibling pane mirrors the active pane's path"
            );
        })
        .unwrap();
}

#[gpui::test]
async fn synced_navigation_clears_stale_search_state(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("shared")).unwrap();
    let shared = root.join("shared").to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            let synced = config::Explorer {
                split_direction: SplitDirection::Vertical,
                synced_panes: true,
                restore_tabs: true,
                reveal_from_other_apps: true,
                save_in_prime_files: true,
                background_tabs: true,
                ..Default::default()
            };
            page.apply_config_explorer(&synced, cx);

            // Leave the mirrored pane with a stale filter and results from a
            // prior search so the reset is actually exercised (not vacuous).
            page.pane(1).update(cx, |pane, _cx| {
                pane.search_query = "stale".to_string();
                pane.search_visible = true;
                pane.search_results = Some(Vec::new());
            });
            page.pane(0)
                .update(cx, |pane, cx| pane.change_dir(shared.clone(), window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            let pane1 = page.pane(1);
            let pane1 = pane1.read(cx);
            assert!(
                pane1.search_query.is_empty(),
                "stale filter cleared on sync"
            );
            assert!(!pane1.search_visible);
            assert!(pane1.search_results.is_none());
        })
        .unwrap();
}

#[gpui::test]
async fn split_pane_inherits_applied_ui_config(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            let ui = config::Ui {
                language: "auto".to_string(),
                default_sort: config::SortOrder::Size,
                default_sort_descending: false,
                date_format: config::DateFormat::Date,
                show_hidden: true,
                show_extensions: config::Ui::default().show_extensions,
                icon_pack: "default".to_string(),
                name_lines: 0,
                scroll_smoothness: 50,
                infinite_scroll: true,
                tab_icons: false,
                type_to_select: false,
                info_tips: true,
                folder_previews: false,
                command_bar: false,
                audio_waveforms: false,
                preview_autoplay: false,
                welcome_done: false,
                hover_audio: false,
                hover_audio_delay_ms: 400,
                new_tab_path: String::new(),
                new_tab_mode: config::NewTabMode::Folder,
            };
            page.apply_config_ui(&ui, cx);

            // A pane opened by a later split should pick up the applied config
            // rather than reverting to pane defaults.
            page.split(SplitDirection::Vertical, window, cx);
            let pane1 = page.pane(1);
            let pane1 = pane1.read(cx);
            assert!(pane1.show_hidden, "new pane inherits show_hidden");
            assert!(pane1.sort_key == SortKey::Size, "new pane inherits sort");
        })
        .unwrap();
}

#[gpui::test]
async fn root_pane_shows_sidebar_but_split_pane_hides_it(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            assert!(
                page.pane(0).read(cx).sidebar_visible,
                "the root pane shows its sidebar by default (§2)"
            );

            page.split(SplitDirection::Vertical, window, cx);
            assert!(
                !page.pane(1).read(cx).sidebar_visible,
                "a pane opened by a split starts with the sidebar collapsed"
            );
            assert!(
                !page.pane(1).read(cx).preview_visible,
                "and with its preview closed"
            );
            assert!(page.pane(0).read(cx).preview_visible, "the original pane keeps its preview");
            assert!(
                page.pane(0).read(cx).sidebar_visible,
                "splitting does not disturb the original pane's sidebar"
            );
        })
        .unwrap();
}

#[gpui::test]
async fn toggle_sidebar_is_independent_per_pane(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            let pane0 = page.pane(0); // sidebar visible (root)
            let pane1 = page.pane(1); // sidebar hidden (split)

            pane1.update(cx, |pane, cx| pane.toggle_sidebar(cx));
            assert!(pane1.read(cx).sidebar_visible, "pane 1 toggled on");
            assert!(
                pane0.read(cx).sidebar_visible,
                "toggling pane 1 leaves pane 0 untouched"
            );

            pane0.update(cx, |pane, cx| pane.toggle_sidebar(cx));
            assert!(!pane0.read(cx).sidebar_visible, "pane 0 toggled off");
            assert!(pane1.read(cx).sidebar_visible, "pane 1 unchanged");
        })
        .unwrap();
}

#[gpui::test]
async fn close_pane_keeps_subscriptions_aligned(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    let shared = shared.to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            assert_eq!(page.pane_count(), 2);
            assert_eq!(page.subscription_count(), 2, "one subscription per pane");

            // Closing index 0 must drop the subscription at the same index so the
            // Vec stays aligned with the surviving pane.
            page.close_pane(0, window, cx);
            assert_eq!(page.pane_count(), 1);
            assert_eq!(page.subscription_count(), 1);

            // Reuse the container: split again and enable sync. If the
            // subscription Vec had desynced, the mirror below would target the
            // wrong pane (or none).
            page.split(SplitDirection::Vertical, window, cx);
            assert_eq!(page.subscription_count(), 2);
            let synced = config::Explorer {
                split_direction: SplitDirection::Vertical,
                synced_panes: true,
                restore_tabs: true,
                reveal_from_other_apps: true,
                save_in_prime_files: true,
                background_tabs: true,
                ..Default::default()
            };
            page.apply_config_explorer(&synced, cx);
            page.pane(0)
                .update(cx, |pane, cx| pane.change_dir(shared.clone(), window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            assert_eq!(
                page.pane_cwd(1, cx).as_deref(),
                Some(shared.as_str()),
                "the sibling still mirrors after a close/split cycle"
            );
        })
        .unwrap();
}

/// The configured folder is where the tab lands, trimmed, with a folder that is
/// gone falling back to home. The existence check runs off the UI thread, so the
/// test parks the executor before asserting, as the async work needs a turn.
#[gpui::test]
async fn new_tab_opens_the_configured_folder(cx: &mut TestAppContext) {
    use prime_files_core::config::NewTabMode;
    let root = tempfile::tempdir().unwrap();
    let inner = root.path().join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    let inner = inner.to_string_lossy().into_owned();
    // Quoted with spaces, as a hand-edited config.toml can be.
    let configured = format!("  {inner}  ");
    let gone = format!("{inner}\\gone");
    let window = new_explorer_page(cx);

    window
        .update(cx, |page, window, cx| {
            page.test_set_new_tab_mode(NewTabMode::Folder);
            page.test_set_new_tab_path(&configured);
            page.new_tab_request(0, false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            assert_eq!(page.tab_count(0), 2);
            assert_eq!(
                page.tab_cwd(0, 1, cx).as_deref(),
                Some(inner.as_str()),
                "the tab opens the configured folder, trimmed"
            );
        })
        .unwrap();

    window
        .update(cx, |page, window, cx| {
            page.test_set_new_tab_path(&gone);
            page.new_tab_request(0, false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            assert_eq!(page.tab_count(0), 3);
            let home = super::page::home_dir();
            assert_eq!(
                page.tab_cwd(0, 2, cx).as_deref(),
                Some(home.as_str()),
                "a folder that no longer exists falls back to home"
            );
        })
        .unwrap();
}

/// The tab strip's own `+` callback opens a tab in folder mode. The box branch
/// needs a real renderer (the overlay panics headless), so it is not asserted
/// here; `new_tab_asks` covers the decision that picks between them.
#[gpui::test]
async fn the_plus_button_opens_a_tab_in_folder_mode(cx: &mut TestAppContext) {
    use prime_files_core::config::NewTabMode;
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.test_set_new_tab_mode(NewTabMode::Folder);
            page.test_set_new_tab_path("");
            page.test_press_plus(0, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, cx| {
            assert_eq!(page.tab_count(0), 2, "the + opens a tab");
            let home = super::page::home_dir();
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(home.as_str()));
        })
        .unwrap();
}

#[gpui::test]
async fn new_tab_appends_and_activates(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            assert_eq!(page.tab_count(0), 1);
            page.test_new_tab(0, window, cx);
            assert_eq!(page.tab_count(0), 2, "a new tab is appended");
            assert_eq!(page.active_tab(0), 1, "the new tab becomes active");
            // A new tab defaults to home (§4).
            let home = super::page::home_dir();
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(home.as_str()));
            assert!(std::path::Path::new(&home).is_dir(), "home is a real folder");

            // Switching back to the first tab makes it active again.
            page.test_activate_tab(0, 0, window, cx);
            assert_eq!(page.active_tab(0), 0);
        })
        .unwrap();
}

/// The box itself needs a renderer, so this checks the decision it rests on:
/// Shift asks, and `[ui] new_tab_mode = "box"` asks without it.
#[gpui::test]
async fn new_tab_asks_when_shifted_or_configured_to(cx: &mut TestAppContext) {
    use prime_files_core::config::NewTabMode;
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.test_set_new_tab_mode(NewTabMode::Folder);
            assert!(!page.new_tab_asks(false), "the folder mode opens a tab");
            assert!(page.new_tab_asks(true), "Shift always asks");

            page.test_set_new_tab_mode(NewTabMode::Box);
            assert!(page.new_tab_asks(false), "the box mode asks by itself");
            assert!(page.new_tab_asks(true));

            // And the folder mode does open the tab.
            page.test_set_new_tab_mode(NewTabMode::Folder);
            page.new_tab_request(0, false, window, cx);
            assert_eq!(page.tab_count(0), 2);
        })
        .unwrap();
}

#[gpui::test]
async fn close_tab_keeps_pane_when_others_remain(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.test_new_tab(0, window, cx);
            page.test_new_tab(0, window, cx);
            assert_eq!(page.tab_count(0), 3);
            page.test_close_tab(0, 1, window, cx);
            assert_eq!(
                page.tab_count(0),
                2,
                "closing a non-last tab keeps the pane"
            );
            assert_eq!(page.pane_count(), 1);
        })
        .unwrap();
}

#[gpui::test]
async fn closing_last_tab_closes_its_pane(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.split(SplitDirection::Vertical, window, cx);
            assert_eq!(page.pane_count(), 2);
            assert_eq!(page.tab_count(1), 1);

            // Closing pane 1's only tab closes the pane (§3.1 / §4).
            page.test_close_tab(1, 0, window, cx);
            assert_eq!(page.pane_count(), 1);

            // The final tab of the final pane is never closed.
            page.test_close_tab(0, 0, window, cx);
            assert_eq!(page.pane_count(), 1);
            assert_eq!(page.tab_count(0), 1);
        })
        .unwrap();
}

#[gpui::test]
async fn reorder_tab_swaps_order_and_follows_active(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let first = first.to_string_lossy().to_string();
    let second = second.to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            // Tab 0 -> first, tab 1 (new, active) -> second.
            page.pane(0)
                .update(cx, |pane, _cx| pane.cwd = first.clone());
            page.test_new_tab(0, window, cx);
            page.pane(0)
                .update(cx, |pane, _cx| pane.cwd = second.clone());
            assert_eq!(page.tab_cwd(0, 0, cx).as_deref(), Some(first.as_str()));
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(second.as_str()));
            assert_eq!(page.active_tab(0), 1);

            // Drag tab 0 to position 1; the active tab (second) follows its entity.
            page.test_reorder_tab(0, 0, 1, cx);
            assert_eq!(page.tab_cwd(0, 0, cx).as_deref(), Some(second.as_str()));
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(first.as_str()));
            assert_eq!(page.active_tab(0), 0, "the active tab follows the reorder");
        })
        .unwrap();
}

#[gpui::test]
async fn a_reorder_slot_past_the_end_lands_on_the_last_slot(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let first = first.to_string_lossy().to_string();
    let second = second.to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.pane(0)
                .update(cx, |pane, _cx| pane.cwd = first.clone());
            page.test_new_tab(0, window, cx);
            page.pane(0)
                .update(cx, |pane, _cx| pane.cwd = second.clone());

            // The tab being moved is removed before it is inserted, so only the
            // other tab is left: slot 2 is past what remains and has to read as
            // the last slot instead of panicking.
            page.test_reorder_tab(0, 0, 2, cx);
            assert_eq!(page.tab_cwd(0, 0, cx).as_deref(), Some(second.as_str()));
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(first.as_str()));
        })
        .unwrap();
}

#[gpui::test]
async fn cross_pane_move_inserts_at_the_slot_and_closes_the_origin(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin");
    let target = dir.path().join("target");
    std::fs::create_dir(&origin).unwrap();
    std::fs::create_dir(&target).unwrap();
    let origin = origin.to_string_lossy().to_string();
    let target = target.to_string_lossy().to_string();

    let window = new_explorer_page(cx);
    window.update(cx, |page, window, cx| {
        page.split(SplitDirection::Vertical, window, cx);
        page.pane(1).update(cx, |pane, _| pane.cwd = target.clone());
        page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
        // A second tab in the origin pane, so moving it leaves one behind.
        page.test_new_tab(0, window, cx);
        let dropped = origin.clone();
        // Pane 0's active tab is the new one: the tab the test drags.
        page.pane(0).update(cx, |pane, _| pane.cwd = dropped.clone());
        assert_eq!(page.active_tab(1), 0, "the target's active tab before the drop");
        // `test_new_tab` made pane 0 active, so this is what the drop must not change.
        let active_pane_before = page.active_index();

        // Let go over pane 1's second slot.
        page.test_move_tab(page.group.tab(0, 1).expect("the tab is there").entity_id(), window.window_handle(), 1, 1, window, cx);

        assert_eq!(page.tab_cwd(1, 1, cx).as_deref(), Some(origin.as_str()), "inserted where the pointer was");
        assert_eq!(page.active_tab(1), 0, "the moved tab is not made active in the target");
        assert_eq!(page.tab_count(0), 1, "the origin tab closed");
        assert_eq!(page.active_index(), active_pane_before, "the active pane is left as it was");
        assert_eq!(cx.windows().len(), 1, "no new window");
    })
    .unwrap();
}

#[gpui::test]
async fn a_window_s_last_tab_does_not_move(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window.update(cx, |page, window, cx| {
        let before = page.tab_cwd(0, 0, cx);
        page.test_move_tab(page.group.tab(0, 0).expect("the tab is there").entity_id(), window.window_handle(), 0, 0, window, cx);
        assert_eq!(page.tab_count(0), 1, "the tab that keeps the pane open stays");
        assert_eq!(page.tab_cwd(0, 0, cx), before);
    })
    .unwrap();
}

// A tab let go on another window's tab list: it lands there at the slot the
// pointer was over, the origin's tab closes, no new window opens.
#[gpui::test]
async fn a_tab_let_go_on_another_window_lands_there_and_closes_the_origin(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();
    let origin = origin_dir.to_string_lossy().to_string();
    let target = target_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    let target_window = new_explorer_page(cx);

    let mut origin_watched = 0;
    let mut dragged: Option<gpui::EntityId> = None;
    let origin_handle = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
            // A second tab, so the origin window still has one left behind.
            page.test_new_tab(0, window, cx);
            origin_watched = page.subscription_count();
            dragged = Some(page.group.tab(0, 0).expect("the tab is there").entity_id());
            window.window_handle()
        })
        .unwrap();

    let mut target_watched = 0;
    let _target_handle = target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = target.clone());
            assert_eq!(page.tab_count(0), 1, "the target had its own tab");
            assert_eq!(page.active_tab(0), 0, "the target's active tab before the drop");
            target_watched = page.subscription_count();
            window.window_handle()
        })
        .unwrap();

    // Let go over the target's second slot, from the other window.
    target_window
        .update(cx, |page, window, cx| {
            page.test_move_tab(dragged.expect("the tab was on the origin"), origin_handle, 0, 1, window, cx);
            assert_eq!(page.tab_count(0), 2, "the tab landed on the other window");
            assert_eq!(
                page.tab_cwd(0, 1, cx).as_deref(),
                Some(origin.as_str()),
                "at the slot the pointer was over"
            );
            assert_eq!(page.active_tab(0), 0, "the moved tab is not made active there");
            assert_eq!(page.subscription_count(), target_watched + 1, "the landed tab is watched there");
            assert_eq!(cx.windows().len(), 2, "no new window");
        })
        .unwrap();

    origin_window
        .update(cx, |page, _window, _cx| {
            assert_eq!(page.tab_count(0), 1, "the origin tab closed");
            assert_eq!(page.subscription_count(), origin_watched - 1, "the origin stopped watching it");
        })
        .unwrap();
}

// A tab with a running shell crosses to the other window: the shell is handed
// over, so a job it is running is not ended by the origin tab closing.
#[gpui::test]
async fn a_tab_crossing_windows_carries_its_shell(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();
    let origin = origin_dir.to_string_lossy().to_string();
    let target = target_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    let mut dragged: Option<gpui::EntityId> = None;
    let origin_handle = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
            page.test_new_tab(0, window, cx);
            // The tab being moved owns the shell; the other keeps this window open.
            page.test_placeholder_terminal(0, 1);
            assert!(page.holds_terminal(0, 1), "the shell was there before the move");
            dragged = Some(page.group.tab(0, 1).expect("the tab is there").entity_id());
            window.window_handle()
        })
        .unwrap();

    let target_window = new_explorer_page(cx);
    target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = target.clone());
            window.window_handle()
        })
        .unwrap();

    target_window
        .update(cx, |page, window, cx| {
            page.test_move_tab(dragged.expect("the tab was on the origin"), origin_handle, 0, 1, window, cx);
            assert!(
                page.holds_terminal(0, 1),
                "the shell came over with the tab instead of being ended"
            );
        })
        .unwrap();

    origin_window
        .update(cx, |page, _window, _cx| {
            assert_eq!(page.tab_count(0), 1, "the origin tab closed");
            assert!(!page.holds_terminal(0, 0), "the origin no longer owns the shell");
        })
        .unwrap();
}

// A cross-window drop the target refuses: the tab is still open on the page it
// came from, so the shells go back to that page and not to the target, which has
// no tab for them.
#[gpui::test]
async fn a_rejected_cross_window_drop_gives_the_shell_back_to_the_source_page(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();

    let origin_window = new_explorer_page(cx);
    let mut dragged: Option<gpui::EntityId> = None;
    let origin_handle = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin_dir.to_string_lossy().to_string());
            page.test_new_tab(0, window, cx);
            page.test_placeholder_terminal(0, 1);
            dragged = Some(page.group.tab(0, 1).expect("the tab is there").entity_id());
            window.window_handle()
        })
        .unwrap();

    let target_window = new_explorer_page(cx);
    target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = target_dir.to_string_lossy().to_string());
            // Pane 1 does not exist on this page, so nothing takes the tab.
            page.test_move_tab(dragged.expect("the tab was on the origin"), origin_handle, 1, 0, window, cx);
            assert_eq!(page.tab_count(0), 1, "nothing was added on the target");
            assert_eq!(page.subscription_count(), 1, "the target never watched it");
        })
        .unwrap();

    origin_window
        .update(cx, |page, _window, _cx| {
            assert_eq!(page.tab_count(0), 2, "the tab is still open where it came from");
            assert!(
                page.holds_terminal(0, 1),
                "the shell went back to the page that still owns the tab"
            );
        })
        .unwrap();
}

// A tab torn off to a window of its own takes its shell along: the new page
// starts with an empty map, so the set taken from the old page has to be put on
// the tab it opens.
#[gpui::test]
async fn a_torn_off_tab_carries_its_shell_into_the_new_window(cx: &mut TestAppContext) {
    let origin_window = new_explorer_page(cx);
    let carried = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.test_placeholder_terminal(0, 0);
            assert!(page.holds_terminal(0, 0), "the shell was there before the tear-off");
            page.test_take_terminals(0, 0)
        })
        .unwrap();

    // The window that opens has no shell of its own yet, and its panel is shut.
    let new_window = new_explorer_page(cx);
    new_window
        .update(cx, |page, _, cx| {
            assert!(!page.test_terminal_open(), "the new window starts with the panel shut");
            page.adopt_terminals(
                carried.unwrap(),
                prime_files_core::config::DockSide::Right,
                300.0,
                cx,
            );
            assert!(
                page.holds_terminal(0, 0),
                "the shell came over with the tab instead of being ended"
            );
            assert!(page.test_terminal_open(), "and the panel it shows is open too");
            let tab = page.group.tab(0, 0).expect("the tab is there");
            assert!(tab.read(cx).terminal_shown, "on the tab that arrived");
        })
        .unwrap();
}

// The window a tear-off opens may never appear, and then the shells must not be
// dropped with the tab already closed: the tab is closed only after that window
// exists, so a failure leaves the tab with the shell it was carrying.
#[gpui::test]
async fn a_tear_off_that_failed_to_open_its_window_keeps_its_shell(cx: &mut TestAppContext) {
    let origin = new_explorer_page(cx);
    origin
        .update(cx, |page, _, cx| {
            page.test_placeholder_terminal(0, 0);
            let tab_id = page.group.tab(0, 0).expect("the tab is there").entity_id();
            let carried = page.test_take_terminals(0, 0).expect("the shell was taken for the new window");
            assert!(!page.holds_terminal(0, 0), "nothing owned it while the window was opening");
            // `open_window_at` hands the shells back when no window took them.
            page.finish_tear_off(
                0,
                0,
                tab_id,
                Err(Some((carried, prime_files_core::config::DockSide::Right, 300.0))),
                cx,
            );
            assert_eq!(page.group.tab_count(0), 1, "so the tab was not closed");
            assert!(page.holds_terminal(0, 0), "and owns its shell again");
        })
        .unwrap();
}

// The other half: when the new window does take the shells, the tab that left
// can go, and it goes.
#[gpui::test]
async fn the_torn_off_tab_closes_once_its_window_has_taken_the_shells(cx: &mut TestAppContext) {
    let origin = new_explorer_page(cx);
    origin
        .update(cx, |page, window, cx| {
            // A second tab, so closing the one that left leaves the pane open.
            page.test_new_tab(0, window, cx);
            page.test_placeholder_terminal(0, 0);
            let tab_id = page.group.tab(0, 0).expect("the tab is there").entity_id();
            page.finish_tear_off(0, 0, tab_id, Ok(()), cx);
            assert!(page.group.locate_tab(tab_id).is_none(), "the origin tab is closed");
            assert_eq!(page.group.tab_count(0), 1, "and the tab that stays behind");
        })
        .unwrap();
}

// The window a tear-off opens can fail even when the tab carries nothing: the
// tab has to stay, because nothing took its place.
#[gpui::test]
async fn a_tear_off_without_shells_that_failed_to_open_keeps_its_tab(cx: &mut TestAppContext) {
    let origin = new_explorer_page(cx);
    origin
        .update(cx, |page, _, cx| {
            let tab_id = page.group.tab(0, 0).expect("the tab is there").entity_id();
            page.finish_tear_off(0, 0, tab_id, Err(None), cx);
            assert!(
                page.group.locate_tab(tab_id).is_some(),
                "the tab with no shell is not closed"
            );
        })
        .unwrap();
}

// Nothing takes the tab, so nothing takes its shell: the tab keeps it instead of
// losing the ownership of a shell that no longer belongs to any tab.
#[gpui::test]
async fn the_shell_stays_with_the_tab_when_no_pane_takes_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    std::fs::create_dir(&origin_dir).unwrap();
    let origin = origin_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
            page.test_new_tab(0, window, cx);
            page.test_placeholder_terminal(0, 1);
            assert!(page.holds_terminal(0, 1), "the shell was there before the move");
            // No pane at index 1: the tab is nowhere to be added.
            page.test_move_tab(page.group.tab(0, 1).expect("the tab is there").entity_id(), window.window_handle(), 1, 0, window, cx);
            assert!(page.holds_terminal(0, 1), "the tab kept its shell");
            assert_eq!(page.tab_count(0), 2, "the origin tab is still open");
        })
        .unwrap();
}

#[gpui::test]
async fn the_only_tab_of_a_window_crosses_to_the_other_and_that_window_closes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();
    let origin = origin_dir.to_string_lossy().to_string();
    let target = target_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    let target_window = new_explorer_page(cx);

    let mut dragged: Option<gpui::EntityId> = None;
    let origin_handle = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
            dragged = Some(page.group.tab(0, 0).expect("the tab is there").entity_id());
            window.window_handle()
        })
        .unwrap();

    target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = target.clone());
            // The origin has one tab and one pane, so it is emptied by the move.
            page.test_move_tab(dragged.expect("the tab was on the origin"), origin_handle, 0, 1, window, cx);
            assert_eq!(page.tab_count(0), 2, "the only tab of the other window crossed over");
            assert_eq!(
                page.tab_cwd(0, 1, cx).as_deref(),
                Some(origin.as_str()),
                "at the slot the pointer was over"
            );
        })
        .unwrap();

    assert_eq!(cx.windows().len(), 1, "the window left with no tab is gone");
}

#[gpui::test]
async fn subscriptions_track_every_tab(cx: &mut TestAppContext) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            assert_eq!(page.subscription_count(), 1);
            page.test_new_tab(0, window, cx);
            assert_eq!(page.subscription_count(), 2, "one subscription per tab");
            page.split(SplitDirection::Vertical, window, cx);
            assert_eq!(page.subscription_count(), 3, "the split's pane adds a tab");
            page.test_close_tab(0, 1, window, cx);
            assert_eq!(
                page.subscription_count(),
                2,
                "closing a tab drops its subscription"
            );
        })
        .unwrap();
}

#[gpui::test]
async fn tabs_round_trip_through_the_store(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    std::fs::create_dir(&alpha).unwrap();
    let alpha = alpha.to_string_lossy().to_string();
    let store: Arc<dyn KvStore> =
        Arc::new(RedbKvStore::open_in_memory(&StoreLogConfig::default()).unwrap());

    // First session: open a second tab and navigate it, then let the debounced
    // save fire and write to the store.
    let window = new_explorer_page_with_store(cx, store.clone(), true);
    window
        .update(cx, |page, window, cx| {
            page.test_new_tab(0, window, cx);
            page.pane(0)
                .update(cx, |pane, cx| pane.change_dir(alpha.clone(), window, cx));
        })
        .unwrap();
    // Drive the debounce timer past `SAVE_DEBOUNCE`, then flush the spawned save.
    cx.background_executor
        .timer(Duration::from_millis(600))
        .await;
    cx.run_until_parked();

    // Second session with the same store restores both tabs.
    let restored = new_explorer_page_with_store(cx, store.clone(), true);
    restored
        .read_with(cx, |page, cx| {
            assert_eq!(page.tab_count(0), 2, "both tabs are restored");
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(alpha.as_str()));
        })
        .unwrap();
}

#[gpui::test]
async fn restore_disabled_ignores_saved_session(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let beta = dir.path().join("beta");
    std::fs::create_dir(&beta).unwrap();
    let beta = beta.to_string_lossy().to_string();
    let store: Arc<dyn KvStore> =
        Arc::new(RedbKvStore::open_in_memory(&StoreLogConfig::default()).unwrap());

    let window = new_explorer_page_with_store(cx, store.clone(), true);
    window
        .update(cx, |page, window, cx| {
            page.test_new_tab(0, window, cx);
            page.pane(0)
                .update(cx, |pane, cx| pane.change_dir(beta.clone(), window, cx));
        })
        .unwrap();
    cx.background_executor
        .timer(Duration::from_millis(600))
        .await;
    cx.run_until_parked();

    // With restore disabled, a fresh session starts with a single default tab.
    let fresh = new_explorer_page_with_store(cx, store.clone(), false);
    fresh
        .read_with(cx, |page, _cx| {
            assert_eq!(page.tab_count(0), 1, "restore disabled: no extra tabs");
            assert_eq!(page.pane_count(), 1);
        })
        .unwrap();
}

#[gpui::test]
async fn selection_single_toggle_range_and_paths(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.filtered_entries = vec![
                file("a", "file", 1),
                file("b", "file", 2),
                file("c", "file", 3),
                file("d", "file", 4),
            ].into_iter().map(std::sync::Arc::new).collect();

            // Single selection re-anchors and becomes active.
            page.select_single(1);
            assert!(page.is_selected(1));
            assert_eq!(page.selection.len(), 1);
            assert_eq!(page.active_row(), Some(1));

            // Shift range spans from the anchor (row 1) to row 3 inclusive.
            page.select_range_to(3);
            assert_eq!(page.selected_paths(), vec!["/tmp/b", "/tmp/c", "/tmp/d"]);
            assert_eq!(page.active_row(), Some(3));

            // Cmd/Ctrl toggle removes one without clearing the rest and adds
            // another, re-anchoring at the toggled row.
            page.toggle_select(2);
            assert!(!page.is_selected(2) && page.is_selected(1) && page.is_selected(3));
            page.toggle_select(0);
            assert!(page.is_selected(0));

            // `selected_paths` follows row order (rows 0, 1, 3).
            assert_eq!(page.selected_paths(), vec!["/tmp/a", "/tmp/b", "/tmp/d"]);
        })
        .unwrap();
}

#[gpui::test]
async fn selection_all_clear_and_arrow_navigation(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.filtered_entries = vec![
                file("a", "file", 1),
                file("b", "file", 2),
                file("c", "file", 3),
            ].into_iter().map(std::sync::Arc::new).collect();
            // This test is about clamping; the wrap has its own below.
            page.infinite_scroll = false;

            page.select_all();
            assert_eq!(page.selection.len(), 3);
            assert_eq!(page.active_row(), Some(2));

            page.clear_selection();
            assert!(page.selection.is_empty());
            assert_eq!(page.active_row(), None);
            assert_eq!(page.selection_anchor, None);

            // Arrow-down from an empty selection lands on the first row.
            page.move_active(1, false);
            assert_eq!(page.active_row(), Some(0));
            page.move_active(1, false);
            assert_eq!(page.active_row(), Some(1));

            // Shift+down extends the range from the anchor; up is clamped at 0.
            page.move_active(1, true);
            assert_eq!(page.selected_paths(), vec!["/tmp/b", "/tmp/c"]);
            page.select_single(0);
            page.move_active(-1, false);
            assert_eq!(page.active_row(), Some(0));
        })
        .unwrap();
}

// Continuous scrolling: with the setting on, stepping past an end lands on
// the other one instead of stopping, and Shift keeps the plain clamp so a
// range never wraps across the two ends.
#[gpui::test]
async fn infinite_scroll_wraps_around_the_ends(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.filtered_entries = vec![
                file("a", "file", 1),
                file("b", "file", 2),
                file("c", "file", 3),
            ].into_iter().map(std::sync::Arc::new).collect();
            page.infinite_scroll = true;

            // Down past the last row lands on the first.
            page.select_single(2);
            page.move_active(1, false);
            assert_eq!(page.active_row(), Some(0));
            assert_eq!(page.selected_paths(), vec!["/tmp/a"]);

            // Up past the first lands on the last.
            page.move_active(-1, false);
            assert_eq!(page.active_row(), Some(2));

            // Shift+down is still clamped at the last row, not wrapped.
            page.select_single(2);
            page.move_active(1, true);
            assert_eq!(page.active_row(), Some(2), "Shift keeps the clamp");
        })
        .unwrap();
}

#[gpui::test]
async fn sorting_keeps_the_selection_on_the_entries_it_was_made_on(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.entries = vec![
                file("a", "file", 1),
                file("b", "file", 2),
                file("c", "file", 3),
            ].into_iter().map(std::sync::Arc::new).collect();
            page.apply_filter();

            // Pick the first two rows, then reverse the sort. "Select, then sort,
            // then act" used to be impossible: the selection was addressed by row
            // index, so every rebuild had to throw it away.
            page.select_single(0);
            page.select_range_to(1);
            assert_eq!(page.selected_paths(), vec!["/tmp/a", "/tmp/b"]);

            page.set_sort_key(SortKey::Name, cx);
            assert_eq!(
                page.filtered_entries[0].path, "/tmp/c",
                "the sort did reverse"
            );
            assert_eq!(page.selected_paths(), vec!["/tmp/b", "/tmp/a"]);
            assert!(page.is_selected(1) && page.is_selected(2) && !page.is_selected(0));
            assert_eq!(page.active_row(), Some(1), "the active entry moved with it");
        })
        .unwrap();
}

#[gpui::test]
async fn filtering_drops_entries_that_are_no_longer_visible(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.entries = vec![file("a", "file", 1), file("b", "file", 2)].into_iter().map(std::sync::Arc::new).collect();
            page.apply_filter();
            page.select_all();

            // What the user cannot see cannot stay selected, or a later
            // operation would act on an entry that is not on screen.
            page.search_query = "a".to_string();
            page.apply_filter();
            assert_eq!(page.selected_paths(), vec!["/tmp/a"]);

            page.search_query = "zzz".to_string();
            page.apply_filter();
            assert!(page.selection.is_empty());
            assert_eq!(page.active_row(), None);
            assert_eq!(page.selection_anchor, None);
        })
        .unwrap();
}

// Opens a pane rooted at a real directory and loads its listing, so the file
// operation tests can act on actual files. Mirrors how `reload` is driven
// elsewhere, but anchored at a temp dir instead of the cwd.
fn open_pane_at(cx: &mut TestAppContext, root: &std::path::Path) -> WindowHandle<ExplorerPane> {
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = root.to_string_lossy().to_string();
            pane.reload(cx);
        })
        .unwrap();
    window
}

// Builds an `ExplorerPane` wrapped in a `gpui_component::Root`, the way the real
// app mounts it. Operations that open a dialog (paste conflicts, permanent
// delete) or render a focused inline-rename input go through `Root`, so they
// need the Root layer present — a bare-pane window panics otherwise. Returns the
// pane entity so tests can drive it within the window's `Window`.
fn new_explorer_in_root(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<ExplorerPane>) {
    cx.update(gpui_component::init);
    let mut pane = None;
    let window = cx.add_window(|window, cx| {
        let resizable = cx.new(|_| ResizableState::default());
        let search_input = cx.new(|cx| InputState::new(window, cx));
        let entity = cx.new(|cx| {
            ExplorerPane::new(
                resizable,
                search_input,
                None,
                TrashLedger::KeptByOs,
                cx.focus_handle(),
            )
        });
        pane = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    (window, pane.expect("Root::new build closure ran"))
}

#[gpui::test]
async fn permanent_delete_removes_only_the_selected(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(root.join(name), name).unwrap();
    }
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, _window, cx| {
            // Sorted rows: a=0, b=1, c=2. Delete a and c.
            pane.select_single(0);
            pane.toggle_select(2);
            let paths = pane.selected_paths();
            pane.delete_permanent_paths(paths, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!root.join("a.txt").exists());
    assert!(root.join("b.txt").exists(), "unselected file survives");
    assert!(!root.join("c.txt").exists());
}

// Sets up `src` (copied/cut from) and `dst` (pasted into) each containing
// `foo.txt`, so pasting always collides.
fn paste_fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("foo.txt"), "SRC").unwrap();
    std::fs::write(dst.join("foo.txt"), "DST").unwrap();
    (dir, src, dst)
}

#[gpui::test]
async fn paste_copy_with_rename_keeps_both(cx: &mut TestAppContext) {
    let (_dir, src, dst) = paste_fixture();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.copy_selection(cx);

            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            // `prepare_paste` is the dialog-free half of `paste_into_cwd`; the
            // dialog plumbing itself is covered by GUI verification.
            let has_pending = pane.prepare_paste(cx);
            assert!(has_pending, "the name collision is queued");
            let done = pane.resolve_current_conflict(ConflictResolution::Rename, cx);
            assert!(done, "only one conflict to resolve");
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dst.join("foo.txt")).unwrap(), "DST");
    assert_eq!(
        std::fs::read_to_string(dst.join("foo (2).txt")).unwrap(),
        "SRC",
        "rename keeps the existing file and adds a numbered copy"
    );
}

#[gpui::test]
async fn paste_copy_with_overwrite_replaces(cx: &mut TestAppContext) {
    let (_dir, src, dst) = paste_fixture();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.copy_selection(cx);

            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            pane.resolve_current_conflict(ConflictResolution::Overwrite, cx);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dst.join("foo.txt")).unwrap(), "SRC");
    assert!(!dst.join("foo (2).txt").exists());
}

#[gpui::test]
async fn paste_copy_with_skip_leaves_destination(cx: &mut TestAppContext) {
    let (_dir, src, dst) = paste_fixture();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.copy_selection(cx);

            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            pane.resolve_current_conflict(ConflictResolution::Skip, cx);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dst.join("foo.txt")).unwrap(), "DST");
    assert!(!dst.join("foo (2).txt").exists());
    assert!(
        src.join("foo.txt").exists(),
        "a copy leaves the source intact"
    );
}

#[gpui::test]
async fn paste_apply_to_all_resolves_every_conflict_at_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("foo.txt"), "S1").unwrap();
    std::fs::write(src.join("bar.txt"), "S2").unwrap();
    std::fs::write(dst.join("foo.txt"), "D1").unwrap();
    std::fs::write(dst.join("bar.txt"), "D2").unwrap();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.copy_selection(cx);

            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            // Two conflicts queued; one Overwrite choice with "apply to all" set
            // resolves both.
            pane.set_apply_to_all(true, cx);
            let done = pane.resolve_current_conflict(ConflictResolution::Overwrite, cx);
            assert!(done, "apply-to-all clears every remaining conflict");
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dst.join("foo.txt")).unwrap(), "S1");
    assert_eq!(std::fs::read_to_string(dst.join("bar.txt")).unwrap(), "S2");
}

#[gpui::test]
async fn cut_paste_without_conflict_moves_the_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("x.txt"), "X").unwrap();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.cut_selection(cx);
        })
        .unwrap();
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            // No collision, so the paste executes immediately with no dialog.
            pane.paste_into_cwd(window, cx);
            assert!(pane.paste_plan.is_none());
        })
        .unwrap();
    cx.run_until_parked();
    assert!(dst.join("x.txt").exists());
    assert!(!src.join("x.txt").exists(), "a cut removes the source");
}

#[gpui::test]
async fn paste_numbers_a_second_source_sharing_an_existing_name(cx: &mut TestAppContext) {
    // Two clipboard sources named `foo.txt`, and `foo.txt` already exists at the
    // destination. Both collide with the same single destination, so resolving
    // the collision as Overwrite must not point both at it — the second would
    // silently replace the first.
    let dir = tempfile::tempdir().unwrap();
    let (first, second, dst) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("dst"),
    );
    for sub in [&first, &second, &dst] {
        std::fs::create_dir(sub).unwrap();
    }
    std::fs::write(first.join("foo.txt"), "A").unwrap();
    std::fs::write(second.join("foo.txt"), "B").unwrap();
    std::fs::write(dst.join("foo.txt"), "D").unwrap();

    let window = new_explorer(cx);
    // Two files in different directories can't be selected in one listing, so
    // seed them through the system-clipboard path text, which `read_clipboard`
    // accepts as a copy.
    cx.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "{}\n{}",
            first.join("foo.txt").display(),
            second.join("foo.txt").display()
        )));
    });
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            assert!(pane.prepare_paste(cx), "the existing name collides");
            pane.set_apply_to_all(true, cx);
            pane.resolve_current_conflict(ConflictResolution::Overwrite, cx);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(dst.join("foo.txt")).unwrap(),
        "A",
        "the conflicting source overwrites the destination"
    );
    assert_eq!(
        std::fs::read_to_string(dst.join("foo (2).txt")).unwrap(),
        "B",
        "the second source sharing that name is numbered, not dropped"
    );
}

#[gpui::test]
async fn a_destination_taken_after_planning_is_numbered_not_overwritten(cx: &mut TestAppContext) {
    // The plan records collision-free sources by name and the copy runs later on
    // the background executor. Whatever takes the name in between must not be
    // written over — the filesystem, not the plan's lexical comparison, decides
    // whether a name is free.
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    for sub in [&src, &dst] {
        std::fs::create_dir(sub).unwrap();
    }
    std::fs::write(src.join("foo.txt"), "SRC").unwrap();

    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.copy_selection(cx);
        })
        .unwrap();
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            assert!(
                !pane.prepare_paste(cx),
                "the destination name is free when the plan is built"
            );
        })
        .unwrap();
    std::fs::write(dst.join("foo.txt"), "OTHER").unwrap();
    window
        .update(cx, |pane, _window, cx| pane.execute_paste_plan(cx))
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(dst.join("foo.txt")).unwrap(),
        "OTHER",
        "whatever took the name is left alone"
    );
    assert_eq!(
        std::fs::read_to_string(dst.join("foo (2).txt")).unwrap(),
        "SRC",
        "and the pasted source lands numbered beside it"
    );
}

#[gpui::test]
async fn pasting_names_differing_only_by_case_keeps_both_sources(cx: &mut TestAppContext) {
    // `foo.txt` and `FOO.txt` are two destinations on a case-sensitive volume
    // and one on a case-insensitive one (macOS, Windows). Either way neither
    // source may be lost: where they collapse the second is numbered. Asserted
    // on contents rather than names so the expectation holds on both.
    let dir = tempfile::tempdir().unwrap();
    let (first, second, dst) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("dst"),
    );
    for sub in [&first, &second, &dst] {
        std::fs::create_dir(sub).unwrap();
    }
    std::fs::write(first.join("foo.txt"), "A").unwrap();
    std::fs::write(second.join("FOO.txt"), "B").unwrap();

    let window = new_explorer(cx);
    // Two files in different directories can't be selected in one listing, so
    // seed them through the system-clipboard path text.
    cx.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "{}\n{}",
            first.join("foo.txt").display(),
            second.join("FOO.txt").display()
        )));
    });
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            assert!(!pane.prepare_paste(cx), "the destination starts empty");
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();

    let mut contents: Vec<String> = std::fs::read_dir(&dst)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        ["A", "B"],
        "neither source was written over the other"
    );
}

#[gpui::test]
async fn a_paste_during_an_in_flight_cut_finds_nothing_to_paste(cx: &mut TestAppContext) {
    // A cut paste empties the clipboard so a second paste cannot move the same
    // sources twice. The paths stay in the *system* clipboard though, and an
    // empty clipboard is exactly when `read_clipboard` falls back to that text —
    // so the second paste has to find nothing, rather than racing the move it
    // was meant to stand aside for by copying the sources straight back.
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    for sub in [&src, &dst] {
        std::fs::create_dir(sub).unwrap();
    }
    std::fs::write(src.join("x.txt"), "X").unwrap();

    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.cut_selection(cx);
        })
        .unwrap();
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            // Started, not awaited: the move is still on the background executor.
            pane.execute_paste_plan(cx);
            pane.prepare_paste(cx);
            assert!(
                pane.paste_plan.is_none(),
                "an in-flight cut leaves nothing for a second paste"
            );
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(std::fs::read_to_string(dst.join("x.txt")).unwrap(), "X");
    assert!(
        !src.join("x.txt").exists(),
        "the cut moved its source exactly once"
    );
    // The suppression is scoped to the batch: once it finishes, the fallback is
    // live again. `dst/x.txt` is now occupied, so the replanned paste conflicts.
    window
        .update(cx, |pane, _window, cx| {
            assert!(
                pane.prepare_paste(cx),
                "the system-clipboard fallback comes back when the cut completes"
            );
            pane.cancel_paste(cx);
        })
        .unwrap();
}

#[gpui::test]
async fn closing_the_conflict_dialog_leaves_the_plan_for_the_resolving_button(
    cx: &mut TestAppContext,
) {
    // Each conflict button resolves, then calls `window.close_dialog(cx)`, then
    // `execute_paste_plan`. That order is only safe because gpui-component's
    // `WindowExt::close_dialog` pops the dialog stack without running the
    // dialog's own `on_close` — which cancels the paste, and would otherwise
    // take the plan out from under the very paste the button just resolved.
    // Pin it, so an upgrade that starts firing `on_close` from `close_dialog`
    // fails here rather than silently pasting nothing.
    use gpui_component::WindowExt as _;

    let (_dir, src, dst) = paste_fixture();
    let (window, pane) = new_explorer_in_root(cx);
    // Opening the dialog updates the `Root` entity, so the window's own
    // `update` (which already holds it) would panic on the second lease.
    // `VisualTestContext` hands out the `Window` without taking that lease.
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

    pane.update_in(&mut cx, |pane, window, cx| {
        pane.cwd = src.to_string_lossy().to_string();
        pane.reload(cx);
        pane.select_all();
        pane.copy_selection(cx);
        pane.cwd = dst.to_string_lossy().to_string();
        pane.reload(cx);
        pane.paste_into_cwd(window, cx);
    });

    let done = pane.update(&mut cx, |pane, cx| {
        assert!(
            pane.paste_plan.is_some(),
            "the collision opens the dialog with a plan pending"
        );
        pane.resolve_current_conflict(ConflictResolution::Overwrite, cx)
    });
    assert!(done, "the only conflict is resolved");

    cx.update(|window, cx| window.close_dialog(cx));
    pane.update(&mut cx, |pane, cx| {
        assert!(
            pane.paste_plan.is_some(),
            "close_dialog must not cancel the paste it is closing over"
        );
        pane.execute_paste_plan(cx);
    });
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(dst.join("foo.txt")).unwrap(),
        "SRC",
        "the resolved overwrite actually ran"
    );
}

#[gpui::test]
async fn a_failed_cut_does_not_clobber_a_clipboard_claimed_while_it_ran(cx: &mut TestAppContext) {
    // Restoring failed cut sources must not overwrite whatever the user (or an
    // overlapping paste) put on the clipboard while the batch was in flight —
    // that newer state is the one they can see.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("x.txt"), "X").unwrap();
    std::fs::write(src.join("y.txt"), "Y").unwrap();

    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_single(0); // x.txt
            pane.cut_selection(cx);
        })
        .unwrap();

    // Remove the source so the cut fails, then start the paste without parking.
    std::fs::remove_file(src.join("x.txt")).unwrap();
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.paste_into_cwd(window, cx);
            // Still in flight: the user copies something else.
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all(); // only y.txt remains
            pane.copy_selection(cx);
        })
        .unwrap();
    cx.run_until_parked();

    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.paste_into_cwd(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(dst.join("y.txt")).unwrap(),
        "Y",
        "the copy the user made during the paste is what pastes"
    );
    assert!(
        src.join("y.txt").exists(),
        "and it stays a copy — the failed cut did not replace it"
    );
}

// Randomized scheduling: the two batches below complete in an order the
// dispatcher picks, and the whole point of the generation stamp is that the
// outcome no longer depends on it. Varying the seed exercises both orders.
#[gpui::test(iterations = 25)]
async fn overlapping_cut_pastes_restore_only_the_live_clipboard(cx: &mut TestAppContext) {
    // Two failed cut pastes in flight at once. Both left the clipboard empty, so
    // ownership cannot be read off "is the clipboard empty" — whichever finished
    // first would claim the restore, and with A first that strands B's sources
    // as non-retryable. Keyed on the generation each paste left behind, only B
    // (whose clear is the clipboard's current state) restores, whichever order
    // they finish in.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("x.txt"), "X").unwrap();
    std::fs::write(src.join("y.txt"), "Y").unwrap();

    let window = new_explorer(cx);
    // Batch A: cut x.txt, delete it so the move fails, start the paste.
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_single(0); // x.txt
            pane.cut_selection(cx);
        })
        .unwrap();
    std::fs::remove_file(src.join("x.txt")).unwrap();
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.paste_into_cwd(window, cx);
        })
        .unwrap();

    // Batch B: same again for y.txt, without parking — so A is still in flight.
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all(); // only y.txt remains
            pane.cut_selection(cx);
        })
        .unwrap();
    std::fs::remove_file(src.join("y.txt")).unwrap();
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.paste_into_cwd(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // Restore both sources and retry whatever the clipboard kept.
    std::fs::write(src.join("x.txt"), "X").unwrap();
    std::fs::write(src.join("y.txt"), "Y").unwrap();
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.paste_into_cwd(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(dst.join("y.txt")).unwrap(),
        "Y",
        "the later batch's failed source is the one retained"
    );
    assert!(
        !src.join("y.txt").exists(),
        "and it retries as a move, not a copy"
    );
    assert!(
        !dst.join("x.txt").exists(),
        "the earlier batch did not claim the restore"
    );
    assert!(src.join("x.txt").exists());
}

#[gpui::test]
async fn cut_paste_keeps_failed_sources_on_the_clipboard_as_a_cut(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("x.txt"), "X").unwrap();

    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.cut_selection(cx);
        })
        .unwrap();

    // Make the move fail by removing the source out from under the paste.
    std::fs::remove_file(src.join("x.txt")).unwrap();
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.paste_into_cwd(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            let (_, level) = pane.status_for_footer().expect("the failure is reported");
            assert_eq!(level, StatusLevel::Error, "the move failed");
        })
        .unwrap();
    assert!(!dst.join("x.txt").exists());

    // Retrying must still be a *move*. Were the failed source dropped from the
    // clipboard, this would fall back to the system clipboard's path text, which
    // carries no cut/copy distinction and so would copy instead.
    std::fs::write(src.join("x.txt"), "X").unwrap();
    window
        .update(cx, |pane, window, cx| pane.paste_into_cwd(window, cx))
        .unwrap();
    cx.run_until_parked();

    assert_eq!(std::fs::read_to_string(dst.join("x.txt")).unwrap(), "X");
    assert!(
        !src.join("x.txt").exists(),
        "the retry moves the source rather than copying it"
    );
}

#[gpui::test]
async fn rename_collision_falls_back_to_numbering(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "a").unwrap();
    std::fs::write(root.join("b.txt"), "b").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, window, cx| {
            // Rename b.txt (row 1) to the already-taken "a.txt".
            pane.begin_rename(1, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("a.txt", window, cx));
            pane.commit_rename(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");
    assert_eq!(
        std::fs::read_to_string(root.join("a (2).txt")).unwrap(),
        "b",
        "the conflicting rename is numbered rather than overwriting"
    );
    assert!(!root.join("b.txt").exists());
}

// Changing only the case of a name is a rename, not a collision with the file
// itself: on NTFS it used to come out as `A (2).txt`.
#[gpui::test]
async fn a_rename_that_only_changes_case_is_not_numbered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    let window = open_pane_at(cx, dir.path());
    window
        .update(cx, |pane, window, cx| {
            pane.begin_rename(0, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("A.txt", window, cx));
            pane.commit_rename(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["A.txt"]);
}

// The rename asks the disk off the UI thread: a folder on a share that
// stopped answering must not freeze the window on it.
#[gpui::test]
async fn a_rename_runs_off_the_ui_thread(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    let window = open_pane_at(cx, dir.path());
    window
        .update(cx, |pane, window, cx| {
            pane.begin_rename(0, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("b.txt", window, cx));
            pane.commit_rename(window, cx);
            // The test executor runs background work only when it is let to.
            assert!(dir.path().join("a.txt").exists(), "nothing touched the disk on the UI thread");
            assert!(pane.renaming.is_none(), "the field closes at once");
        })
        .unwrap();
    cx.run_until_parked();
    assert!(dir.path().join("b.txt").exists());
    assert!(!dir.path().join("a.txt").exists());
}

#[gpui::test]
async fn new_folder_picks_a_unique_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("Nova pasta")).unwrap();
    let (window, pane) = new_explorer_in_root(cx);
    window
        .update(cx, |_root, window, cx| {
            pane.update(cx, |pane, cx| {
                pane.cwd = root.to_string_lossy().to_string();
                pane.reload(cx);
                pane.create_new_folder(window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        root.join("Nova pasta (2)").is_dir(),
        "a new folder avoids colliding with the existing one"
    );
}

#[gpui::test]
async fn copy_selection_reports_status(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, _window, cx| {
            pane.select_all();
            pane.copy_selection(cx);
            assert_eq!(
                pane.status_for_footer(),
                Some(("1 item copiado".to_string(), StatusLevel::Info))
            );
        })
        .unwrap();
}

#[gpui::test]
async fn paste_copy_into_same_directory_duplicates(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, _window, cx| {
            pane.select_all();
            pane.copy_selection(cx);
            // Pasting back into the same directory duplicates without a dialog.
            let has_pending = pane.prepare_paste(cx);
            assert!(!has_pending);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "A");
    assert_eq!(
        std::fs::read_to_string(root.join("a (2).txt")).unwrap(),
        "A"
    );
}

#[gpui::test]
async fn prepare_paste_without_clipboard_is_noop(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let window = open_pane_at(cx, dir.path());
    window
        .update(cx, |pane, _window, cx| {
            assert!(!pane.prepare_paste(cx));
            assert!(pane.paste_plan.is_none());
        })
        .unwrap();
}

#[gpui::test]
async fn trash_selection_removes_from_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    std::fs::write(root.join("b.txt"), "B").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, _window, cx| {
            pane.select_single(0); // a.txt
            pane.trash_selection(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        !root.join("a.txt").exists(),
        "trashed file leaves the source"
    );
    assert!(root.join("b.txt").exists());
}

#[gpui::test]
async fn a_reload_that_fails_takes_the_selection_with_it(cx: &mut TestAppContext) {
    // The error path empties the listing without going through `apply_filter`,
    // so nothing pruned the selection: it survived the empty rows and came back
    // the moment those paths were on screen again, selected by nobody.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, &root);
    window
        .update(cx, |pane, _window, cx| {
            pane.select_all();
            assert_eq!(pane.selected_paths().len(), 1);

            pane.cwd = root.join("gone").to_string_lossy().into_owned();
            pane.reload(cx);

            assert!(pane.filtered_entries.is_empty(), "the listing is empty");
            assert!(pane.selection.is_empty(), "and so is the selection");
            assert_eq!(pane.active_row(), None);
            assert_eq!(pane.selection_anchor, None);
        })
        .unwrap();
}

#[gpui::test]
async fn trash_refuses_when_nothing_can_record_where_the_item_came_from(cx: &mut TestAppContext) {
    // On a platform whose OS trash indexes nothing, a ledger that cannot be
    // opened is not the same as not needing one. Trashing would still succeed —
    // and the item would be in the trash with no way back — so it has to be
    // refused, and said out loud, rather than reported as a delete that worked.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, _window, cx| {
            pane.trash_ledger = TrashLedger::Unavailable("the database is locked".into());
            pane.select_single(0);
            pane.trash_selection(cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert!(root.join("a.txt").exists(), "the item must not be trashed");
    window
        .read_with(cx, |pane, _cx| {
            let (text, level) = pane.status_for_footer().expect("a status is reported");
            assert_eq!(level, StatusLevel::Error, "{text}");
            assert!(text.contains("the database is locked"), "{text}");
        })
        .unwrap();
}

#[gpui::test]
async fn delete_permanent_reports_failure_in_status(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let window = open_pane_at(cx, dir.path());
    window
        .update(cx, |pane, _window, cx| {
            pane.delete_permanent_paths(vec!["/no/such/path/xyzzy".to_string()], cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            let (text, level) = pane.status_for_footer().expect("a status was set");
            assert_eq!(level, StatusLevel::Error);
            assert!(text.contains("1 de 1"), "got: {text}");
        })
        .unwrap();
}

#[gpui::test]
async fn rename_to_invalid_name_reports_error(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, window, cx| {
            pane.begin_rename(0, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            // A name with a path separator is rejected by `rename_in_place`.
            input.update(cx, |state, cx| state.set_value("bad/name", window, cx));
            pane.commit_rename(window, cx);
        })
        .unwrap();
    // The rename answers from the background (`a_rename_runs_off_the_ui_thread`).
    cx.run_until_parked();
    window
        .read_with(cx, |pane, _cx| {
            let (text, level) = pane.status_for_footer().expect("a status was set");
            assert_eq!(level, StatusLevel::Error);
            assert!(text.contains("Não foi possível renomear"), "got: {text}");
        })
        .unwrap();
    assert!(root.join("a.txt").exists(), "the original is untouched");
}

#[gpui::test]
async fn paste_falls_back_to_system_clipboard_paths(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("x.txt"), "X").unwrap();
    let src_path = src.join("x.txt").to_string_lossy().to_string();
    let window = open_pane_at(cx, &dst);
    window
        .update(cx, |pane, _window, cx| {
            // No internal clipboard set; a bare path on the system clipboard is
            // read back as a copy source.
            cx.write_to_clipboard(ClipboardItem::new_string(src_path));
            let has_pending = pane.prepare_paste(cx);
            assert!(!has_pending);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        dst.join("x.txt").exists(),
        "pasted from the system clipboard path"
    );
}

#[gpui::test]
async fn paste_numbers_same_basename_sources(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let dst = dir.path().join("dst");
    for d in [&a, &b, &dst] {
        std::fs::create_dir(d).unwrap();
    }
    std::fs::write(a.join("foo.txt"), "A1").unwrap();
    std::fs::write(b.join("foo.txt"), "B1").unwrap();
    let window = open_pane_at(cx, &dst);
    window
        .update(cx, |pane, _window, cx| {
            // Two sources with the same basename from different directories.
            let paths = format!(
                "{}\n{}",
                a.join("foo.txt").display(),
                b.join("foo.txt").display()
            );
            cx.write_to_clipboard(ClipboardItem::new_string(paths));
            let has_pending = pane.prepare_paste(cx);
            assert!(!has_pending, "batch collisions are numbered, not prompted");
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    // Both land instead of one clobbering the other.
    let mut got = vec![
        std::fs::read_to_string(dst.join("foo.txt")).unwrap(),
        std::fs::read_to_string(dst.join("foo (2).txt")).unwrap(),
    ];
    got.sort();
    assert_eq!(got, vec!["A1".to_string(), "B1".to_string()]);
}

#[gpui::test]
async fn hiding_a_column_keeps_its_width_for_when_it_returns(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.col_size_width = 123.0;
            page.toggle_column(2);
            assert!(!page.column_visible(2));
            assert_eq!(page.col_size_width, 0.0);
            page.toggle_column(2);
            assert!(page.column_visible(2));
            assert_eq!(page.col_size_width, 123.0);
            // Name cannot be hidden.
            page.toggle_column(0);
            assert!(page.column_visible(0));
        })
        .unwrap();
}

#[gpui::test]
async fn fitting_a_column_follows_its_longest_value(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.entries = vec![file("a.txt", "file", 1), file(&"x".repeat(60), "file", 1)].into_iter().map(std::sync::Arc::new).collect();
            page.apply_filter();
            page.fit_column(0);
            let long = page.col_name_width;
            page.entries = vec![file("a.txt", "file", 1)].into_iter().map(std::sync::Arc::new).collect();
            page.apply_filter();
            page.fit_column(0);
            assert!(page.col_name_width < long);
        })
        .unwrap();
}

#[gpui::test]
async fn the_tree_view_splices_an_open_folder_under_it(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.entries = vec![file("docs", "dir", 0), file("z.txt", "file", 1)].into_iter().map(std::sync::Arc::new).collect();
            page.set_view_mode(ViewMode::Tree, cx);
            settle_zoom(page, cx);
            let docs = page.filtered_entries[0].path.clone();
            page.tree.children.insert(
                docs.clone(),
                vec![file("b.txt", "file", 1), file("a.txt", "file", 1)],
            );
            page.tree.expanded.insert(docs.clone());
            page.apply_filter();
            let names: Vec<&str> = page.filtered_entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["docs", "a.txt", "b.txt", "z.txt"]);
            assert_eq!(page.tree_depth(&page.filtered_entries[1].path.clone()), 1);
            assert_eq!(page.tree_depth(&docs), 0);
            // Leaving the Tree view puts the folder back to one row.
            page.set_view_mode(ViewMode::List, cx);
            settle_zoom(page, cx);
            assert_eq!(page.filtered_entries.len(), 2);
        })
        .unwrap();
}

#[gpui::test]
async fn choosing_the_view_back_mid_glide_turns_the_glide_around(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, cx| {
            page.set_view_mode(ViewMode::Grid, cx);
            // Still in List on screen: the glide has not started moving.
            assert!(page.view_mode == ViewMode::List);
            page.set_view_mode(ViewMode::List, cx);
            assert_eq!(page.zoom_target, 0.0);
        })
        .unwrap();
}

#[gpui::test]
async fn the_highlight_is_the_literal_part_of_the_filter(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            page.name_filter = "*.png".to_string();
            assert_eq!(page.highlight_query(), ".png");
            page.name_filter = "deltarune".to_string();
            assert_eq!(page.highlight_query(), "deltarune");
            page.name_filter.clear();
            assert_eq!(page.highlight_query(), "");
        })
        .unwrap();
}

#[gpui::test]
async fn path_field_shows_the_path_and_goes_where_it_is_told(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // An accent, so the UTF-16 selection is exercised on more than ASCII.
    let sub = root.join("Extensões");
    std::fs::create_dir(&sub).unwrap();
    // In a `Root`, as in the app: the answer from the disk comes back on a
    // later turn, and the window renders the field in between.
    let (window, pane) = new_explorer_in_root(cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    pane.update_in(&mut cx, |pane, window, cx| {
        pane.cwd = root.to_string_lossy().to_string();
        pane.reload(cx);
        pane.begin_path_edit(window, cx);
        let input = pane.path_edit.as_ref().unwrap().input.clone();
        assert_eq!(input.read(cx).value().to_string(), pane.cwd, "the field starts with the folder's path");

        // A path that does not exist keeps the field open to fix it.
        input.update(cx, |state, cx| state.set_value(r"Z:\nao\existe", window, cx));
        pane.commit_path_edit(window, cx);
    });
    cx.run_until_parked();
    pane.update_in(&mut cx, |pane, window, cx| {
        assert!(pane.path_edit.is_some());
        let input = pane.path_edit.as_ref().unwrap().input.clone();
        input.update(cx, |state, cx| state.set_value(sub.to_string_lossy().to_string(), window, cx));
        pane.commit_path_edit(window, cx);
        // The disk is asked on another thread: nothing moved yet.
        assert!(pane.path_edit.is_some(), "the field closed before the disk answered");
    });
    cx.run_until_parked();
    pane.update_in(&mut cx, |pane, window, cx| {
        assert!(pane.path_edit.is_none(), "Enter on a real folder closes the field");
        assert_eq!(pane.cwd, sub.to_string_lossy());

        pane.begin_path_edit(window, cx);
        pane.cancel_path_edit(window, cx);
        assert!(pane.path_edit.is_none());
        assert_eq!(pane.cwd, sub.to_string_lossy(), "Escape goes nowhere");
    });
}

#[gpui::test]
async fn dropping_files_on_a_folder_moves_them_on_the_same_drive(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let target = root.join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(root.join("a.txt"), "a").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, window, cx| {
            pane.drop_paths(&[root.join("a.txt")], target.clone(), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "a");
    assert!(!root.join("a.txt").exists(), "a drop on the same drive is a move");
}

// A phone's file dropped here is a Shell item with no path (`::{…}`): the
// Shell copies it, never the copy for files on disk, which would fail on it
// ("1 of 1 failed"). One that is not there comes back as the device's error.
#[gpui::test]
async fn a_phones_file_dropped_here_goes_through_the_shell(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let window = open_pane_at(cx, dir.path());
    let phone = std::path::PathBuf::from(r"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\prime-files-sem-aparelhooto.jpg");
    window
        .update(cx, |pane, window, cx| {
            pane.drop_paths(&[phone.clone()], dir.path().to_path_buf(), window, cx);
            assert!(pane.paste_plan.is_none(), "planned as a copy of files on disk");
        })
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        cx.run_until_parked();
        let status = window.read_with(cx, |pane, _| pane.status_message.as_ref().map(|status| status.text.clone())).unwrap();
        if status.is_some() || std::time::Instant::now() > until {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let status = status.expect("the Shell's copy never answered");
    assert!(status.contains("aparelho") || status.contains("device"), "{status}");
}

#[gpui::test]
async fn a_folder_dropped_into_itself_is_refused(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = root.join("folder");
    std::fs::create_dir_all(folder.join("inner")).unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, window, cx| {
            pane.drop_paths(&[folder.clone()], folder.join("inner"), window, cx);
            assert!(pane.paste_plan.is_none(), "nothing is planned");
        })
        .unwrap();
    cx.run_until_parked();
    assert!(folder.join("inner").is_dir());
    assert!(!folder.join("inner").join("folder").exists());
}

// A folder that does not answer within `listing_wait` is read in the
// background, and a read overtaken by a later navigation never lands: the
// pane shows the folder navigated to last, not the one that answered last.
#[gpui::test]
async fn a_slow_folder_is_read_in_the_background_and_an_overtaken_read_is_dropped(
    cx: &mut TestAppContext,
) {
    // The read runs on a real thread, so the executor has to be allowed to
    // wait for it.
    cx.executor().allow_parking();
    let first = tempfile::tempdir().unwrap();
    std::fs::write(first.path().join("a.txt"), "A").unwrap();
    let second = tempfile::tempdir().unwrap();
    std::fs::write(second.path().join("b.txt"), "B").unwrap();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.listing_wait = std::time::Duration::ZERO;
            pane.cwd = first.path().to_string_lossy().into_owned();
            pane.reload(cx);
            pane.cwd = second.path().to_string_lossy().into_owned();
            pane.reload(cx);
            assert!(pane.listing_pending, "nothing waited, so the read must still be on its way");
        })
        .unwrap();

    let mut names = Vec::new();
    for _ in 0..500 {
        cx.run_until_parked();
        let (pending, listed) = window
            .update(cx, |pane, _window, _cx| {
                let listed: Vec<String> =
                    pane.filtered_entries.iter().map(|entry| entry.name.clone()).collect();
                (pane.listing_pending, listed)
            })
            .unwrap();
        names = listed;
        if !pending {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(names, ["b.txt"]);
}

// A refresh of the folder on screen (F5, or what runs after a delete, paste,
// rename or drop) is not a visit: the folders open in the Tree view stay open,
// and they are read again, so a file deleted inside one leaves. Until
// 04/11/2026 every refresh closed them all.
#[gpui::test]
async fn a_refresh_keeps_tree_folders_open_and_reads_them_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    std::fs::write(docs.join("a.txt"), "a").unwrap();
    std::fs::write(docs.join("b.txt"), "b").unwrap();
    std::fs::write(dir.path().join("z.txt"), "z").unwrap();
    let window = open_pane_at(cx, dir.path());
    let names = |pane: &ExplorerPane| -> Vec<String> {
        pane.filtered_entries.iter().map(|entry| entry.name.clone()).collect()
    };
    window
        .update(cx, |pane, _window, cx| {
            pane.set_view_mode(ViewMode::Tree, cx);
            settle_zoom(pane, cx);
            let docs_path = pane.filtered_entries[0].path.clone();
            pane.toggle_tree_folder(docs_path, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, _window, _cx| {
            assert_eq!(names(pane), ["docs", "a.txt", "b.txt", "z.txt"]);
        })
        .unwrap();

    std::fs::remove_file(docs.join("b.txt")).unwrap();
    window
        .update(cx, |pane, _window, cx| {
            pane.reload(cx);
            assert_eq!(names(pane), ["docs", "a.txt", "z.txt"], "still open, and read again");
        })
        .unwrap();

    // A folder open in the tree that went away closes instead of failing.
    std::fs::remove_dir_all(&docs).unwrap();
    window
        .update(cx, |pane, _window, cx| {
            pane.reload(cx);
            assert_eq!(names(pane), ["z.txt"]);
            assert!(pane.tree.expanded.is_empty());
        })
        .unwrap();
}

// A file that changed on disk since the last read gets its picture made
// again on the refresh; one that did not keeps it. The cache is by path, and
// a file overwritten in place used to keep the old picture.
#[gpui::test]
async fn a_refresh_forgets_the_picture_of_a_file_that_changed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let changed = dir.path().join("foto.png");
    let kept = dir.path().join("outra.png");
    std::fs::write(&changed, "antes").unwrap();
    std::fs::write(&kept, "igual").unwrap();
    let window = open_pane_at(cx, dir.path());
    let (changed_path, kept_path) = (
        changed.to_string_lossy().into_owned(),
        kept.to_string_lossy().into_owned(),
    );
    window
        .update(cx, |pane, _window, cx| {
            pane.thumbnails.get(&changed_path, 256, cx);
            pane.thumbnails.get(&kept_path, 256, cx);
            assert!(pane.thumbnails.holds(&changed_path) && pane.thumbnails.holds(&kept_path));
        })
        .unwrap();

    std::fs::write(&changed, "depois, com outro tamanho").unwrap();
    window
        .update(cx, |pane, _window, cx| {
            pane.reload(cx);
            assert!(!pane.thumbnails.holds(&changed_path), "changed: asked for again");
            assert!(pane.thumbnails.holds(&kept_path), "unchanged: kept");
        })
        .unwrap();
}

// Going to another folder still starts with every folder closed.
#[gpui::test]
async fn a_visit_to_another_folder_starts_with_the_tree_closed(cx: &mut TestAppContext) {
    let first = tempfile::tempdir().unwrap();
    std::fs::create_dir(first.path().join("docs")).unwrap();
    std::fs::write(first.path().join("docs").join("a.txt"), "a").unwrap();
    let second = tempfile::tempdir().unwrap();
    std::fs::create_dir(second.path().join("docs")).unwrap();
    let window = open_pane_at(cx, first.path());
    window
        .update(cx, |pane, _window, cx| {
            pane.set_view_mode(ViewMode::Tree, cx);
            settle_zoom(pane, cx);
            let docs_path = pane.filtered_entries[0].path.clone();
            pane.toggle_tree_folder(docs_path, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, _window, cx| {
            assert!(!pane.tree.expanded.is_empty());
            pane.cwd = second.path().to_string_lossy().into_owned();
            pane.reload(cx);
            assert!(pane.tree.expanded.is_empty());
            assert!(pane.tree.children.is_empty());
        })
        .unwrap();
}

// The preview stays on a refresh while its file is there, and closes when the
// file is gone; going to another folder closes it as before.
#[gpui::test]
async fn a_refresh_keeps_the_preview_while_its_file_is_there(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("nota.txt");
    std::fs::write(&note, "texto").unwrap();
    std::fs::write(dir.path().join("outro.txt"), "x").unwrap();
    let window = open_pane_at(cx, dir.path());
    let note_path = note.to_string_lossy().into_owned();
    window
        .update(cx, |pane, _window, cx| {
            pane.preview_path = Some(note_path.clone());
            pane.preview_text = Some("texto".to_string());
            pane.reload(cx);
            assert_eq!(pane.preview_path.as_deref(), Some(note_path.as_str()));
            assert_eq!(pane.preview_text.as_deref(), Some("texto"));
        })
        .unwrap();

    std::fs::remove_file(&note).unwrap();
    window
        .update(cx, |pane, _window, cx| {
            pane.reload(cx);
            assert_eq!(pane.preview_path, None);
            assert_eq!(pane.preview_text, None);
        })
        .unwrap();
}

// Explorer keeps the row it just renamed selected; the selection is kept by
// path, so the refresh after a rename used to drop it.
#[gpui::test]
async fn a_renamed_row_stays_selected(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    std::fs::write(dir.path().join("b.txt"), "b").unwrap();
    let window = open_pane_at(cx, dir.path());
    window
        .update(cx, |pane, window, cx| {
            pane.select_single(1);
            pane.begin_rename(1, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("c.txt", window, cx));
            pane.commit_rename(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, _window, _cx| {
            let renamed = dir.path().join("c.txt").to_string_lossy().into_owned();
            assert_eq!(pane.active_path.as_deref(), Some(renamed.as_str()));
            assert_eq!(pane.selected_paths(), [renamed]);
        })
        .unwrap();
}

// A folder opens as it was left (zoom and sort), as in Explorer; a folder
// never changed opens with the configured sort and keeps the tab's zoom; and a
// refresh does not undo a change made in the folder.
#[gpui::test]
async fn each_folder_opens_with_the_zoom_and_sort_it_was_left_with(cx: &mut TestAppContext) {
    let photos = tempfile::tempdir().unwrap();
    std::fs::write(photos.path().join("a.png"), "A").unwrap();
    let music = tempfile::tempdir().unwrap();
    std::fs::write(music.path().join("b.wav"), "B").unwrap();
    let photos_path = photos.path().to_string_lossy().into_owned();
    let music_path = music.path().to_string_lossy().into_owned();

    cx.update(|cx| super::folder_views::FolderViews::install(None, cx));
    let window = new_explorer(cx);
    window
        .update(cx, |page, window, cx| {
            let ui = config::Ui {
                language: "auto".to_string(),
                default_sort: config::SortOrder::Name,
                default_sort_descending: true,
                date_format: config::DateFormat::Date,
                show_hidden: false,
                show_extensions: config::Ui::default().show_extensions,
                icon_pack: "default".to_string(),
                name_lines: 0,
                scroll_smoothness: 50,
                infinite_scroll: true,
                tab_icons: false,
                type_to_select: false,
                info_tips: true,
                folder_previews: false,
                command_bar: false,
                audio_waveforms: false,
                preview_autoplay: false,
                welcome_done: false,
                hover_audio: false,
                hover_audio_delay_ms: 400,
                new_tab_path: String::new(),
                new_tab_mode: config::NewTabMode::Folder,
            };
            page.apply_config_ui(&ui, cx);

            page.change_dir(photos_path.clone(), window, cx);
            // Never changed: the configured default, descending.
            assert!(page.sort_key == SortKey::Name && !page.sort_asc);
            page.set_zoom(0.6, cx);
            page.set_sort(SortKey::Size, true, cx);
            page.set_group_by(super::grouping::GroupBy::Kind, cx);
            page.toggle_column(2);
            page.remember_folder_view(cx);
            page.reload(cx);
            assert!(page.sort_key == SortKey::Size && page.sort_asc, "a refresh keeps it");

            page.change_dir(music_path.clone(), window, cx);
            assert!(page.sort_key == SortKey::Name && !page.sort_asc);
            assert_eq!(page.zoom, 0.6, "a folder never changed keeps the tab's zoom");
            assert!(page.group_by == super::grouping::GroupBy::None, "the grouping is the folder's");
            page.set_zoom(0.0, cx);

            page.change_dir(photos_path.clone(), window, cx);
            assert!(page.sort_key == SortKey::Size && page.sort_asc);
            assert_eq!(page.zoom, 0.6);
            assert!(page.view_mode == ViewMode::Grid);
            // Grouped and with Size hidden, as it was left (22/11/2026).
            assert!(page.group_by == super::grouping::GroupBy::Kind);
            assert!(!page.column_visible(2));

            page.go_back(window, cx);
            assert_eq!(page.zoom, 0.0);
            assert!(page.view_mode == ViewMode::List);
        })
        .unwrap();
}

// A file another program saves in the folder on screen shows up without F5,
// and one it deletes goes (folder_watch.rs). Until 05/11/2026 neither did.
#[gpui::test]
async fn the_folder_on_screen_follows_what_other_programs_do(cx: &mut TestAppContext) {
    // The notifications and the read come on real threads.
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, dir.path());
    let names = |cx: &mut TestAppContext| -> Vec<String> {
        window
            .read_with(cx, |pane, _cx| pane.filtered_entries.iter().map(|entry| entry.name.clone()).collect())
            .unwrap()
    };
    let wait_for = |cx: &mut TestAppContext, wanted: &[&str]| {
        for _ in 0..300 {
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            if names(cx) == wanted {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };
    assert!(wait_for(cx, &["a.txt"]), "the first listing: {:?}", names(cx));

    std::fs::write(dir.path().join("b.txt"), "saved by someone else").unwrap();
    assert!(wait_for(cx, &["a.txt", "b.txt"]), "after a save elsewhere: {:?}", names(cx));

    std::fs::remove_file(dir.path().join("a.txt")).unwrap();
    assert!(wait_for(cx, &["b.txt"]), "after a delete elsewhere: {:?}", names(cx));
}

// Cut, paste in another folder, Ctrl+Z: the pasted files come out selected
// (issue #21), the cut ones are faded until the paste (issue #22), and the
// undo moves them back where they were (issue #28).
#[gpui::test]
async fn a_cut_paste_selects_what_arrived_and_undoes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a.txt"), "A").unwrap();
    std::fs::write(src.join("b.txt"), "B").unwrap();
    std::fs::write(dst.join("outro.txt"), "-").unwrap();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.cut_selection(cx);
            let a = src.join("a.txt").to_string_lossy().to_string();
            assert!(super::file_ops::is_cut(&a, cx), "a cut file is drawn faded");

            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            assert!(!pane.prepare_paste(cx), "no conflict");
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(dst.join("a.txt").exists() && dst.join("b.txt").exists());
    assert!(!src.join("a.txt").exists());
    window
        .update(cx, |pane, _window, cx| {
            let a = dst.join("a.txt").to_string_lossy().to_string();
            let b = dst.join("b.txt").to_string_lossy().to_string();
            let selected = |path: &str| pane.selection.iter().any(|held| super::same_path(held, path));
            assert!(selected(&a) && selected(&b), "both pasted files selected: {:?}", pane.selection);
            assert!(
                !selected(&dst.join("outro.txt").to_string_lossy()),
                "what was there before is not"
            );
            assert!(!super::file_ops::is_cut(&src.join("a.txt").to_string_lossy(), cx), "the paste ends the cut");
            assert!(pane.undo_is_move(), "Ctrl+Z would undo the move");
            pane.undo_trash(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(src.join("a.txt")).unwrap(), "A");
    assert_eq!(std::fs::read_to_string(src.join("b.txt")).unwrap(), "B");
    assert!(!dst.join("a.txt").exists() && !dst.join("b.txt").exists(), "nothing left at the destination");
    assert!(dst.join("outro.txt").exists());
}

// A move whose source place was taken since is left where it is, not
// written over.
#[gpui::test]
async fn undoing_a_move_leaves_a_taken_name_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a.txt"), "A").unwrap();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.cut_selection(cx);
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    std::fs::write(src.join("a.txt"), "NOVO").unwrap();
    window.update(cx, |pane, _window, cx| pane.undo_trash(cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(src.join("a.txt")).unwrap(), "NOVO");
    assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "A");
}

// Copy, paste, Ctrl+Z: the copies go to the Recycle Bin and the originals
// stay (issue #33). A copy is not a move.
#[gpui::test]
async fn undoing_a_copy_paste_removes_only_the_copies(cx: &mut TestAppContext) {
    let (_dir, src, _dst) = paste_fixture();
    let empty = src.parent().unwrap().join("vazia");
    std::fs::create_dir(&empty).unwrap();
    let originals: Vec<_> = std::fs::read_dir(&src).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(!originals.is_empty());
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            pane.select_all();
            pane.copy_selection(cx);
            assert!(!super::file_ops::is_cut(&src.join("foo.txt").to_string_lossy(), cx));
            pane.cwd = empty.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    for name in &originals {
        assert!(empty.join(name).exists(), "{name:?} was copied");
    }
    window
        .update(cx, |pane, _window, cx| {
            assert!(pane.undo_is_copy() && !pane.undo_is_move(), "Ctrl+Z would undo the copy");
            pane.undo_trash(cx);
        })
        .unwrap();
    cx.run_until_parked();
    for name in &originals {
        assert!(!empty.join(name).exists(), "{name:?} copy taken back");
        assert!(src.join(name).exists(), "{name:?} original kept");
    }
    window
        .update(cx, |pane, _window, _cx| assert!(!pane.can_undo_trash(), "the undo is used up"))
        .unwrap();
}

// A rename goes back with Ctrl+Z and forward again with Ctrl+Y, as many
// times as asked; the undo and redo lists trade the batch each time.
#[gpui::test]
async fn a_rename_is_undone_and_redone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let window = open_pane_at(cx, root);
    window
        .update(cx, |pane, window, cx| {
            pane.begin_rename(0, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("b.txt", window, cx));
            pane.commit_rename(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(root.join("b.txt").exists() && !root.join("a.txt").exists());
    for _ in 0..2 {
        window
            .update(cx, |pane, _window, cx| {
                assert_eq!(pane.undo_kind(), Some(super::file_ops::UndoKind::Renamed));
                assert!(!pane.can_redo());
                pane.undo_trash(cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(root.join("a.txt").exists() && !root.join("b.txt").exists(), "Ctrl+Z gives the old name back");
        window
            .update(cx, |pane, _window, cx| {
                assert!(pane.can_redo() && !pane.can_undo_trash());
                pane.redo(cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(root.join("b.txt").exists() && !root.join("a.txt").exists(), "Ctrl+Y renames it again");
    }
    assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "A");
}

// Undo a move, then redo it: the files go back to where they were pasted.
// A new operation after an undo empties the redo list.
#[gpui::test]
async fn a_move_is_redone_and_a_new_operation_ends_the_redo(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a.txt"), "A").unwrap();
    std::fs::write(src.join("c.txt"), "C").unwrap();
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            if let Some(ix) = pane.filtered_entries.iter().position(|entry| entry.name == "a.txt") {
                pane.select_single(ix);
            }
            pane.cut_selection(cx);
            pane.cwd = dst.to_string_lossy().to_string();
            pane.reload(cx);
            pane.prepare_paste(cx);
            pane.execute_paste_plan(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window.update(cx, |pane, _window, cx| pane.undo_trash(cx)).unwrap();
    cx.run_until_parked();
    assert!(src.join("a.txt").exists() && !dst.join("a.txt").exists());
    window.update(cx, |pane, _window, cx| pane.redo(cx)).unwrap();
    cx.run_until_parked();
    assert!(dst.join("a.txt").exists() && !src.join("a.txt").exists(), "Ctrl+Y moves it again");

    window.update(cx, |pane, _window, cx| pane.undo_trash(cx)).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, window, cx| {
            assert!(pane.can_redo());
            pane.cwd = src.to_string_lossy().to_string();
            pane.reload(cx);
            let ix = pane.filtered_entries.iter().position(|entry| entry.name == "c.txt").unwrap();
            pane.begin_rename(ix, window, cx);
            let input = pane.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("d.txt", window, cx));
            pane.commit_rename(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, _window, _cx| {
            assert!(!pane.can_redo(), "a new rename ends the redo");
            assert_eq!(pane.undo_kind(), Some(super::file_ops::UndoKind::Renamed));
        })
        .unwrap();
}

// "Nova pasta" and the name typed for it are one step: Ctrl+Z takes the
// folder away (to the Recycle Bin), Ctrl+Y brings it back with its name.
#[gpui::test]
async fn a_new_folder_and_its_name_are_one_undo(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (window, pane) = new_explorer_in_root(cx);
    window
        .update(cx, |_root, window, cx| {
            pane.update(cx, |pane, cx| {
                pane.cwd = root.to_string_lossy().to_string();
                pane.reload(cx);
                pane.create_new_folder(window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |_root, window, cx| {
            pane.update(cx, |pane, cx| {
                pane.take_rename_when_listed(window, cx);
                let input = pane.renaming.as_ref().expect("the new folder is being named").input.clone();
                input.update(cx, |state, cx| state.set_value("Fotos", window, cx));
                pane.commit_rename(window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(root.join("Fotos").is_dir());
    pane.update(cx, |pane, cx| {
        assert_eq!(pane.undo_kind(), Some(super::file_ops::UndoKind::Created));
        pane.undo_trash(cx);
    });
    cx.run_until_parked();
    assert!(!root.join("Fotos").exists(), "Ctrl+Z takes the named folder away");
    pane.update(cx, |pane, cx| {
        assert!(!pane.can_undo_trash(), "one step, not two");
        pane.redo(cx);
    });
    cx.run_until_parked();
    assert!(root.join("Fotos").is_dir(), "Ctrl+Y brings it back from the Recycle Bin");
}

// Every style draws, as a column and as a band, with bookmarks, recent
// folders and a tree that follows the folder on screen; and the tree opens
// down to it: every folder above it, not the folder itself (Explorer's
// "Expand to open folder").
#[gpui::test]
async fn every_sidebar_style_draws_and_the_tree_follows_the_folder(cx: &mut TestAppContext) {
    use super::places::{Place, Places, THIS_PC};
    use prime_files_core::config::{DockSide, SidebarStyle};

    let dir = tempfile::tempdir().unwrap();
    let client = dir.path().join("Projetos").join("Cliente");
    std::fs::create_dir_all(&client).unwrap();
    std::fs::create_dir(dir.path().join("Outros")).unwrap();
    // The temporary folder stands for a drive: the walk only needs the
    // folder on screen to start with the drive's path.
    let root = format!("{}\\", dir.path().to_string_lossy());
    let drive = Place {
        name: "Teste (T:)".into(),
        path: Some(root.clone()),
        parsing_name: root.clone(),
        pinned: false,
    };
    let folder = |path: &std::path::Path| {
        let path = path.to_string_lossy().into_owned();
        Place {
            name: "Projetos".into(),
            path: Some(path.clone()),
            parsing_name: path,
            pinned: false,
        }
    };
    let places = Places {
        quick_access: vec![folder(&dir.path().join("Projetos"))],
        favorites: Vec::new(),
        this_pc: None,
        drives: vec![drive.clone()],
        devices: Vec::new(),
        other: Vec::new(),
        user_folders: vec![folder(&dir.path().join("Projetos"))],
        ..Default::default()
    };

    cx.update(|cx| super::bookmarks::Bookmarks::install(None, cx));
    let window = open_pane_at(cx, &client);
    window
        .update(cx, |pane, _window, cx| {
            pane.sidebar.set_places_for_test(places.clone());
            let group = super::bookmarks::Bookmarks::groups(cx)[0].id;
            super::bookmarks::Bookmarks::add(
                group,
                &[dir.path().join("Outros").to_string_lossy().into_owned()],
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();

    for side in [DockSide::Left, DockSide::Top] {
        super::view::panels::set_sides(side, DockSide::Right);
        for style in SidebarStyle::ALL {
            let look = style.look();
            super::view::panels::set_icon_strip(look.icons_only);
            super::places::set_look(look);
            // Twice, with the reads the first one asked for in between.
            for _ in 0..2 {
                window
                    .update(cx, |pane, window, cx| {
                        super::view::sidebar::render(pane, window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
            }
        }
    }
    super::view::panels::set_sides(DockSide::Left, DockSide::Right);
    super::view::panels::set_icon_strip(false);
    // Following is off in Explorer's style since issue #59, as in Windows
    // 11; turned on, the tree walks down to the folder.
    super::places::set_look(prime_files_core::config::SidebarLook {
        follow_folder: true,
        ..SidebarStyle::Explorer.look()
    });
    for _ in 0..4 {
        window
            .update(cx, |pane, window, cx| {
                super::view::sidebar::render(pane, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
    }
    super::places::set_look(SidebarStyle::Explorer.look());

    let projetos = dir.path().join("Projetos").to_string_lossy().into_owned();
    let cwd = client.to_string_lossy().into_owned();
    window
        .update(cx, |pane, _window, cx| {
            assert!(pane.sidebar.expanded.contains(THIS_PC));
            assert!(pane.sidebar.expanded.contains(&root), "the drive opens");
            assert!(
                pane.sidebar.expanded.contains(&projetos),
                "the folder above opens"
            );
            assert!(
                !pane.sidebar.expanded.contains(&cwd),
                "the folder on screen stays closed"
            );
            assert_eq!(pane.sidebar.followed(), Some(cwd.as_str()));
            assert!(
                super::bookmarks::Bookmarks::recent(cx)
                    .iter()
                    .any(|path| path.eq_ignore_ascii_case(&cwd)),
                "the folder listed went into the recent ones"
            );
        })
        .unwrap();
}

// The gesture end to end, through the window's own mouse events: a press on
// the empty space of the folder the preview lists, dragged over its items,
// picks them. Both layouts, since each paints its items its own way.
fn drag_a_rectangle_over_the_preview(cx: &mut TestAppContext, zoom: f32) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("sub");
    std::fs::create_dir(&folder).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(folder.join(name), name).unwrap();
    }
    let window = open_pane_at(cx, dir.path());
    let listing = std::rc::Rc::new(super::preview_listing::read_folder(&folder, false).unwrap());
    window
        .update(cx, |pane, _window, cx| {
            pane.preview_visible = true;
            pane.preview_path = Some(folder.to_string_lossy().to_string());
            pane.preview_listing = Some(listing.clone());
            pane.preview_listing_zoom = zoom;
            cx.notify();
        })
        .unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    // Twice: the grid counts its columns from the width the first frame measured.
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let (bounds, first) = window.read_with(&cx, |pane, _| pane.preview_listing_painted(0)).unwrap();
    let bounds = bounds.expect("the preview's listing was painted");
    let first = first.expect("its first item was painted");
    // From the empty corner under the items up to the middle of the first.
    let press = point(bounds.right() - px(24.0), bounds.bottom() - px(24.0));
    let over = point(first.origin.x + first.size.width / 2.0, first.origin.y + first.size.height / 2.0);
    let none = gpui::Modifiers::default();
    cx.simulate_mouse_down(press, gpui::MouseButton::Left, none);
    cx.simulate_mouse_move(over, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    window
        .read_with(&cx, |pane, _| {
            assert!(pane.preview_marquee_dragging(), "the press on empty space became a rectangle");
            assert_eq!(
                pane.preview_listing_selection.picked_in(&listing).len(),
                3,
                "the rectangle picked every item it went over"
            );
        })
        .unwrap();
    cx.simulate_mouse_up(over, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    window
        .read_with(&cx, |pane, _| {
            assert!(!pane.preview_marquee_dragging(), "letting go ends the rectangle");
            assert_eq!(
                pane.preview_listing_selection.picked_in(&listing).len(),
                3,
                "and what it picked stays picked"
            );
        })
        .unwrap();
}

// Settings' preview is the sidebar itself: the pointer lights the group it is
// over, and a click on one of its rows opens nothing.
#[gpui::test]
async fn the_sidebars_preview_lights_groups_and_opens_nothing(cx: &mut TestAppContext) {
    use super::places::{Place, Places};
    use prime_files_core::config::SidebarSection;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    cx.update(|cx| super::bookmarks::Bookmarks::install(None, cx));
    let window = new_explorer(cx);
    let pane = window.root(cx).unwrap();
    let before = pane.update(cx, |pane, _| {
        let place = Place { name: "Projetos".into(), path: Some(path.clone()), parsing_name: path, pinned: true };
        pane.sidebar.set_places_for_test(Places {
            quick_access: vec![place],
            favorites: Vec::new(),
            this_pc: None,
            drives: Vec::new(),
            devices: Vec::new(),
            other: Vec::new(),
            user_folders: Vec::new(),
            ..Default::default()
        });
        pane.cwd.clone()
    });
    let shown = cx.add_window(|_, cx| {
        let mut preview = crate::settings::preview::SidebarPreview::new(gpui::WeakEntity::new_invalid());
        preview.follow(&pane, cx);
        preview
    });
    let preview = shown.root(cx).unwrap();
    let mut cx = gpui::VisualTestContext::from_window(shown.into(), cx);
    cx.run_until_parked();
    let over = gpui::point(gpui::px(40.0), gpui::px(20.0));
    cx.simulate_mouse_move(over, None, gpui::Modifiers::default());
    cx.run_until_parked();
    preview.read_with(&cx, |preview, _| assert_eq!(preview.hovered, Some(SidebarSection::QuickAccess)));
    cx.simulate_click(over, gpui::Modifiers::default());
    cx.run_until_parked();
    pane.read_with(&cx, |pane, _| assert_eq!(pane.cwd, before));
    cx.simulate_mouse_move(gpui::point(gpui::px(900.0), gpui::px(900.0)), None, gpui::Modifiers::default());
    cx.run_until_parked();
    preview.read_with(&cx, |preview, _| assert_eq!(preview.hovered, None));
}

// The wheel button on the preview: an item opens in its own tab (a file
// selected in its folder), and the rest of the panel opens what it shows.
#[gpui::test]
async fn the_middle_click_on_the_preview_opens_a_new_tab(cx: &mut TestAppContext) {
    use super::types::PaneEvent;
    use gpui::{point, px};
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("pasta");
    std::fs::create_dir(&folder).unwrap();
    let file = folder.join("a.txt");
    std::fs::write(&file, "x").unwrap();
    let window = open_pane_at(cx, dir.path());
    let listing = std::rc::Rc::new(super::preview_listing::read_folder(&folder, false).unwrap());
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pane = window.root(cx).unwrap();
    cx.update({
        let opened = opened.clone();
        |cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if let PaneEvent::OpenInNewTab { folder, select, .. } = event {
                    opened.lock().unwrap().push((folder.clone(), select.clone()));
                }
            })
            .detach()
        }
    });
    window
        .update(cx, |pane, _window, cx| {
            pane.preview_visible = true;
            pane.preview_path = Some(folder.to_string_lossy().to_string());
            pane.preview_listing = Some(listing.clone());
            cx.notify();
        })
        .unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (bounds, first) = window.read_with(&cx, |pane, _| pane.preview_listing_painted(0)).unwrap();
    let (bounds, first) = (bounds.unwrap(), first.unwrap());
    let none = gpui::Modifiers::default();
    let on_item = point(first.origin.x + px(8.0), first.origin.y + first.size.height / 2.0);
    let blank = point(bounds.right() - px(24.0), bounds.bottom() - px(24.0));
    let folder = folder.to_string_lossy().into_owned();
    let wait_for = |count: usize, cx: &mut gpui::VisualTestContext| {
        // The panel asks the disk on a thread of its own.
        for _ in 0..200 {
            cx.run_until_parked();
            if opened.lock().unwrap().len() >= count {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    cx.simulate_mouse_down(on_item, gpui::MouseButton::Middle, none);
    wait_for(1, &mut cx);
    let item = (folder.clone(), Some(file.to_string_lossy().into_owned()));
    assert_eq!(*opened.lock().unwrap(), vec![item.clone()]);
    cx.simulate_mouse_down(blank, gpui::MouseButton::Middle, none);
    wait_for(2, &mut cx);
    assert_eq!(*opened.lock().unwrap(), vec![item, (folder, None)]);
}

#[gpui::test]
async fn a_rectangle_dragged_over_the_preview_lines_picks_them(cx: &mut TestAppContext) {
    drag_a_rectangle_over_the_preview(cx, 1.0);
}

#[gpui::test]
async fn a_rectangle_dragged_over_the_preview_grid_picks_its_items(cx: &mut TestAppContext) {
    drag_a_rectangle_over_the_preview(cx, 3.0);
}

// The sidebar asks every row for its address on every frame; reading the
// disk there held each frame for the 21 s of a dead share's SMB timeout
// (11/11/2026, a user on X: "it takes a long time after a click, but
// Settings is smooth"). An existing file answers with its path: only a
// disk read could tell it from a folder.
#[test]
fn a_places_address_is_answered_without_reading_the_disk() {
    use super::places::Place;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("favorito.txt");
    std::fs::write(&file, "x").unwrap();
    let path = file.to_string_lossy().into_owned();
    let place = Place { name: "favorito.txt".into(), path: Some(path.clone()), parsing_name: path.clone(), pinned: true };
    assert_eq!(ExplorerPane::place_address(&place), Some(path));
}

// The click still tells them apart, off the UI thread: a favorite file has
// no tab to open (issue #14), a folder opens in one.
#[gpui::test]
async fn the_middle_click_on_a_place_opens_folders_and_skips_files(cx: &mut TestAppContext) {
    use super::places::Place;
    use super::types::PaneEvent;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("favorito.txt");
    std::fs::write(&file, "x").unwrap();
    let place = |path: &std::path::Path| {
        let path = path.to_string_lossy().into_owned();
        Place { name: "lugar".into(), path: Some(path.clone()), parsing_name: path, pinned: true }
    };
    let window = new_explorer(cx);
    let pane = window.root(cx).unwrap();
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    cx.update({
        let opened = opened.clone();
        |cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if let PaneEvent::OpenInNewTab { folder, .. } = event {
                    opened.lock().unwrap().push(folder.clone());
                }
            })
            .detach()
        }
    });
    window
        .update(cx, |page, _, cx| {
            page.open_place_in_new_tab(&place(&file), cx);
            page.open_place_in_new_tab(&place(dir.path()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*opened.lock().unwrap(), vec![dir.path().to_string_lossy().into_owned()]);
}

// A playing video sends a frame many times a second. Each used to redraw
// the whole pane, the listing and the sidebar with it; only the player
// draws again now (`docs/PERFORMANCE.md`, pass 31). A change to the pane
// itself still redraws the listing.
#[gpui::test]
async fn a_video_frame_redraws_the_player_alone(cx: &mut TestAppContext) {
    use crate::explorer::media::MediaPreview;
    use crate::explorer::view::{listing, sidebar};
    let dir = tempfile::tempdir().unwrap();
    for index in 0..200 {
        std::fs::write(dir.path().join(format!("clipe-{index:03}.txt")), "x").unwrap();
    }
    let window = new_explorer_page(cx);
    let pane = window.update(cx, |page, _, _| page.group.active_pane().clone()).unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    pane.update_in(&mut cx, |pane, _, cx| {
        pane.cwd = dir.path().to_string_lossy().into_owned();
        pane.reload(cx);
        pane.sidebar_visible = true;
        pane.preview_visible = true;
        pane.preview_media = Some(MediaPreview::for_test(true));
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let counts = || (listing::RENDERS.get(), sidebar::RENDERS.get());
    let before = counts();
    for _ in 0..30 {
        // What the player's task does with each frame.
        pane.update_in(&mut cx, |pane, _, cx| {
            let surface = pane.preview_media.as_ref().and_then(|media| media.redraw);
            crate::explorer::media::redraw(surface, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
    }
    let after = counts();
    eprintln!("30 frames: listing built {} times, sidebar {}", after.0 - before.0, after.1 - before.1);
    assert_eq!(after.0 - before.0, 0, "a video frame rebuilt the listing");
    assert_eq!(after.1 - before.1, 0, "a video frame rebuilt the sidebar");

    pane.update_in(&mut cx, |pane, _, cx| {
        pane.show_hidden = !pane.show_hidden;
        pane.apply_filter();
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let changed = counts();
    assert!(changed.0 > after.0, "a change to the pane did not rebuild the listing");

    // A change elsewhere in the window (the page around the pane) draws the
    // listing and the sidebar again too, as when they were not cached.
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.update(|window, cx| window.draw(cx).clear());
    let elsewhere = counts();
    assert!(elsewhere.0 > changed.0 && elsewhere.1 > changed.1, "a change elsewhere left them stale");
}

// A video in the preview goes full screen and comes back: the pane draws
// the player alone, the window goes full screen with it, and Esc, the
// button again, or the video leaving the preview put everything back.
#[gpui::test]
async fn a_video_in_the_preview_goes_full_screen_and_back(cx: &mut TestAppContext) {
    use crate::explorer::media::MediaPreview;
    let window = new_explorer_page(cx);
    let pane = window.update(cx, |page, _, _| page.group.active_pane().clone()).unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    let state = |cx: &mut gpui::VisualTestContext| {
        pane.update_in(cx, |pane, window, _| (pane.media_fullscreen, window.is_fullscreen()))
    };

    // A sound has no picture to fill the screen with.
    pane.update_in(&mut cx, |pane, window, cx| {
        pane.preview_media = Some(MediaPreview::for_test(false));
        pane.toggle_media_fullscreen(window, cx);
    });
    assert_eq!(state(&mut cx), (false, false), "a sound went full screen");

    pane.update_in(&mut cx, |pane, window, cx| {
        pane.preview_media = Some(MediaPreview::for_test(true));
        pane.toggle_media_fullscreen(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(state(&mut cx), (true, true));
    // The page draws the pane alone, and the pane its player.
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_keystrokes("escape");
    assert_eq!(state(&mut cx), (false, false), "Esc did not leave full screen");

    // The video leaving the preview (another file selected) ends it.
    pane.update_in(&mut cx, |pane, window, cx| pane.toggle_media_fullscreen(window, cx));
    assert_eq!(state(&mut cx), (true, true));
    pane.update_in(&mut cx, |pane, _, cx| {
        pane.preview_media = None;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(state(&mut cx), (false, false), "full screen outlived its video");

    // A window already full screen stays so after the video leaves it.
    cx.update(|window, _| window.toggle_fullscreen());
    pane.update_in(&mut cx, |pane, window, cx| {
        pane.preview_media = Some(MediaPreview::for_test(true));
        pane.toggle_media_fullscreen(window, cx);
        pane.toggle_media_fullscreen(window, cx);
    });
    assert_eq!(state(&mut cx), (false, true), "the window's own full screen was undone");
}

// Feed a completed real-file hit through the same lifecycle as the recursive
// worker. The deterministic GPUI executor need not race an OS thread.
fn set_recursive_hit(pane: &mut ExplorerPane, path: &std::path::Path, kind: &str) {
    let (_sender, receiver) = async_channel::unbounded();
    let run = super::quick_search::SearchRun::new(pane.cwd.clone());
    pane.deep_search = Some(super::quick_search::DeepSearch::new(
        "hit".into(), run, receiver, gpui::Task::ready(()),
    ));
    pane.begin_search_hits();
    let mut hit = file(&path.file_name().unwrap().to_string_lossy(), kind, 1);
    hit.path = path.to_string_lossy().into_owned();
    pane.add_search_hits(vec![hit]);
    pane.select_single(0);
}

#[gpui::test]
async fn clearing_recursive_search_releases_only_clean_orphaned_previews(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("visible-folder");
    std::fs::create_dir(&folder).unwrap();
    let nested = folder.join("nested-hit.txt");
    std::fs::write(&nested, "real nested preview").unwrap();
    let nested_text = nested.to_string_lossy().into_owned();
    let saved_text = std::fs::read_to_string(&nested).unwrap();
    let window = new_explorer(cx);
    window.update(cx, |pane, _, _| {
        // This regression exercises listing/preview ownership, not background
        // folder discovery (covered separately). Seed the actual root item.
        pane.cwd = dir.path().to_string_lossy().into_owned();
        let mut item = file("visible-folder", "dir", 0);
        item.path = folder.to_string_lossy().into_owned();
        pane.entries = vec![Arc::new(item)];
        pane.apply_filter();
    }).unwrap();

    // Initialize the same real GPUI PreviewEditor synchronously as
    // apply_preview_outcome does, avoiding worker timing in this policy test.
    for (dirty, saving) in [(false, false), (true, false), (false, true)] {
        window.update(cx, |pane, window, cx| {
            pane.clear_preview(cx);
            pane.preview_back.clear();
            set_recursive_hit(pane, &nested, "file");
            let editor = cx.new(|cx| super::view::preview::editor::PreviewEditor::new(window, cx));
            let editor_text = if dirty { "unsaved edit".to_string() } else { saved_text.clone() };
            editor.update(cx, |editor, cx| editor.set_text(editor_text.clone(), window, cx));
            pane.preview_editor = Some(editor.clone());
            pane.preview_path = Some(nested_text.clone());
            pane.preview_text = Some(saved_text.clone());
            pane.preview_saveable = true;
            pane.preview_dirty = dirty;
            pane.preview_saving = saving;
            pane.search_subfolders(String::new(), cx);
            assert!(pane.deep_search.is_none());
            assert!(pane.search_results.is_none());
            assert!(pane.selection.is_empty());
            assert!(pane.active_path.is_none());
            assert!(pane.filtered_entries.iter().any(|entry| entry.name == "visible-folder"));
            if dirty || saving {
                assert_eq!(pane.preview_path.as_deref(), Some(nested_text.as_str()));
                assert_eq!(pane.preview_editor.as_ref().unwrap().entity_id(), editor.entity_id());
                assert_eq!(editor.read(cx).text(cx),editor_text);
                assert_eq!(pane.preview_dirty, dirty);
                assert_eq!(pane.preview_saving, saving);
            } else {
                assert!(pane.preview_path.is_none());
                assert!(pane.preview_editor.is_none());
            }
        }).unwrap();
    }

    // The visible folder owns its independent preview's Back history.
    window.update(cx, |pane, window, cx| {
        pane.clear_preview(cx);
        pane.preview_saving = false;
        set_recursive_hit(pane, &folder, "dir");
        let editor = cx.new(|cx| super::view::preview::editor::PreviewEditor::new(window,cx));
        editor.update(cx, |editor,cx| editor.set_text(saved_text.clone(),window,cx));
        pane.preview_editor = Some(editor.clone());
        pane.preview_path = Some(nested_text.clone());
        pane.preview_back = vec![folder.to_string_lossy().into_owned()];
        pane.search_subfolders(String::new(), cx);
        assert_eq!(pane.preview_path.as_deref(), Some(nested_text.as_str()));
        assert_eq!(pane.preview_back, vec![folder.to_string_lossy().into_owned()]);
        assert_eq!(pane.preview_editor.as_ref().unwrap().entity_id(),editor.entity_id());
        assert_eq!(editor.read(cx).text(cx),saved_text);
    }).unwrap();
    assert_eq!(std::fs::read_to_string(&nested).unwrap(), "real nested preview");
}

// The analysis covers the listing, and the selection is still the
// listing's: Delete there would send away a folder nobody sees.
#[gpui::test]
async fn the_storage_analysis_reads_the_selected_folder_and_keeps_the_hidden_listing_safe(cx: &mut TestAppContext) {
    use prime_files_core::shortcuts::Action;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("pasta");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("dado.bin"), "dado").unwrap();
    std::fs::write(dir.path().join("solto.txt"), "solto").unwrap();
    let root = dir.path().to_string_lossy().into_owned();
    let window = new_explorer(cx);
    window.update(cx, |pane, window, cx| pane.change_dir(root.clone(), window, cx)).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |pane, window, cx| {
            let index = pane.filtered_entries.iter().position(|entry| entry.name == "pasta").unwrap();
            pane.select_single(index);
            let target = pane.storage_target().unwrap();
            assert!(super::same_path(&target, &folder.to_string_lossy()), "the selected folder, not {target}");
            pane.analyze_storage_here(cx);
            assert!(pane.storage.is_some());
            assert!(pane.run_shortcut(Action::Trash, window, cx), "taken, so it reaches nothing else");
            assert!(pane.run_shortcut(Action::DeletePermanently, window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    assert!(folder.join("dado.bin").exists(), "the hidden selection was left alone");
    window
        .update(cx, |pane, _, cx| {
            let file = pane.filtered_entries.iter().position(|entry| entry.name == "solto.txt").unwrap();
            pane.select_single(file);
            assert!(super::same_path(&pane.storage_target().unwrap(), &root), "a file selected: the folder on screen");
            pane.close_storage(cx);
            assert!(pane.storage.is_none());
        })
        .unwrap();
}

// The release is delivered to the window the drag started in, so the window the
// pointer is over is hit-tested from the areas its tab rows measured at paint.
#[gpui::test]
async fn the_slot_hit_tested_for_another_window_is_the_row_under_the_pointer(
    cx: &mut TestAppContext,
) {
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| page.test_new_tab(0, window, cx))
        .unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, cx| window.draw(cx).clear());

    let first = window
        .read_with(&cx, |page, _| page.group.tab_area(0, 0))
        .unwrap()
        .expect("the row was measured");
    let landing = |point: gpui::Point<gpui::Pixels>| {
        window
            .read_with(&cx, |page, _| page.group.landing(point))
            .unwrap()
    };

    assert_eq!(landing(first.center()), Some((0, 0)), "over the first tab");
    let second = window
        .read_with(&cx, |page, _| page.group.tab_area(0, 1))
        .unwrap()
        .expect("the second row was measured");
    assert_eq!(landing(second.center()), Some((0, 1)), "over the second tab");

    // Empty space at the end of the row takes the end, as a drop there does.
    // Measured past the last tab: 40 px past the first one can fall inside the
    // second tab, whose minimum width is 84 px.
    let empty = point(px(f32::from(second.right()) + 40.0), px(f32::from(first.origin.y)));
    assert_eq!(landing(empty), Some((0, 2)), "empty space past the last tab appends");

    // In the pane but not on its row: still the end of that row.
    let body = point(px(f32::from(first.origin.x) + 20.0), px(f32::from(first.bottom()) + 60.0));
    assert_eq!(landing(body), Some((0, 2)), "not on a row: the end of it");

    // Over nothing: no slot, so the release is a new window.
    assert_eq!(landing(point(px(-10.0), px(-10.0))), None);
}

// The drag names the tab by its entity: a tab closed while the drag is still
// going must not move whatever now sits at the index it had at the press.
#[gpui::test]
async fn a_drop_after_the_dragged_tab_was_closed_does_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();
    let target = target_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    let (dragged, stayed, origin_handle) = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin_dir.to_string_lossy().to_string());
            page.test_new_tab(0, window, cx);
            // The dragged tab is the one that gets closed during the drag; the
            // other stays open at index 1, so an index taken at the press would
            // name the wrong tab by the time of the drop.
            let dragged = page.group.tab(0, 0).expect("the tab is there").entity_id();
            let stayed = page.group.tab(0, 1).expect("the other tab is there").entity_id();
            page.test_close_tab(0, 0, window, cx);
            (dragged, stayed, window.window_handle())
        })
        .unwrap();

    let target_window = new_explorer_page(cx);
    target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = target.clone());
            let source = crate::windows::page_for(origin_handle, cx).expect("the origin page is registered");
            page.test_move_tab(dragged, origin_handle, 0, 1, window, cx);
            assert_eq!(page.tab_count(0), 1, "the target received nothing");
            assert_eq!(
                page.tab_cwd(0, 0, cx).as_deref(),
                Some(target.as_str()),
                "the target's own tab is still the one there"
            );
            assert_eq!(source.read(cx).group.tab_count(0), 1, "the source keeps only the tab that stayed");
            assert_eq!(
                source.read(cx).group.tab(0, 0).expect("the tab that stayed").entity_id(),
                stayed,
                "and it is the same tab, not the one that was closed"
            );
        })
        .unwrap();
}

// Inserting at or before the active slot moves the active tab along with the tab
// it points at; past it, the active tab is left alone.
#[gpui::test]
async fn a_drop_before_the_active_slot_keeps_the_active_tab_on_the_same_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();
    let origin = origin_dir.to_string_lossy().to_string();
    let target = target_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    let dragged_and_handle = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
            page.test_new_tab(0, window, cx);
            let id = page.group.tab(0, 1).expect("the tab is there").entity_id();
            (id, window.window_handle())
        })
        .unwrap();
    let (dragged, origin_handle) = dragged_and_handle;
    let target_window = new_explorer_page(cx);
    target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.split(SplitDirection::Vertical, window, cx);
            page.pane(1).update(cx, |pane, _| pane.cwd = target.clone());
            // A second tab here, so this pane is not the one the drop comes from,
            // and the new tab is the active one.
            page.test_new_tab(1, window, cx);
            let active_before = page.group.tab(1, 1).expect("the tab is there").entity_id();
            assert_eq!(page.active_tab(1), 1, "the active tab before the drop");

            page.test_move_tab(dragged, origin_handle, 1, 0, window, cx);

            assert_eq!(page.tab_count(1), 3, "the tab landed at the slot the pointer was over");
            assert_eq!(page.active_tab(1), 2, "the active tab followed the tab it pointed at");
            assert_eq!(
                page.group.tab(1, 2).expect("the tab is there").entity_id(),
                active_before,
                "still the same tab, one slot over"
            );
        })
        .unwrap();
}

// Unsaved edits live only in the pane's editor, which the move does not carry to
// another page, so the drop is refused with a message rather than losing them.
#[gpui::test]
async fn a_drop_of_a_tab_with_unsaved_edits_is_refused(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let origin_dir = dir.path().join("origin");
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&origin_dir).unwrap();
    std::fs::create_dir(&target_dir).unwrap();
    let origin = origin_dir.to_string_lossy().to_string();
    let target = target_dir.to_string_lossy().to_string();

    let origin_window = new_explorer_page(cx);
    let dragged_and_handle = origin_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = origin.clone());
            page.test_new_tab(0, window, cx);
            let tab = page.group.tab(0, 1).expect("the tab is there");
            (tab.entity_id(), window.window_handle())
        })
        .unwrap();
    let (dragged, origin_handle) = dragged_and_handle;
    let target_window = new_explorer_page(cx);
    target_window
        .update(cx, |page, window, cx| {
            crate::windows::register_page_for_test(window.window_handle(), &cx.entity(), cx);
            page.pane(0).update(cx, |pane, _| pane.cwd = target.clone());
            // Marked here, so no pending preview work runs in between and clears it.
            let origin_page = crate::windows::page_for(origin_handle, cx).expect("the origin page is registered");
            let origin_tab = origin_page.read(cx).group.tab(0, 1).expect("the tab is there");
            origin_tab.update(cx, |pane, _cx| pane.preview_dirty = true);
            page.test_move_tab(dragged, origin_handle, 0, 1, window, cx);
            assert_eq!(page.tab_count(0), 1, "nothing was added on the target");
        })
        .unwrap();

    origin_window
        .update(cx, |page, _window, cx| {
            assert_eq!(page.tab_count(0), 2, "the tab with the edits is still open where it was");
            let tab = page.group.tab(0, 1).expect("the tab is there");
            let (text, level) = tab.read(cx).status_for_footer().expect("the refusal is said");
            assert_eq!(level, StatusLevel::Error, "the refusal reads as a failure");
            assert!(text.contains("não salvas"), "the message says why: {text}");
        })
        .unwrap();
}

// A tear-off takes the tab out of the page, so it would also throw away
// unsaved edits: the same refusal applies there.
#[gpui::test]
async fn a_tear_off_of_a_tab_with_unsaved_edits_keeps_the_tab_where_it_is(cx: &mut TestAppContext) {
    let origin = new_explorer_page(cx);
    origin
        .update(cx, |page, window, cx| {
            page.test_new_tab(0, window, cx);
            let tab = page.group.tab(0, 0).expect("the tab is there");
            let tab_id = tab.entity_id();
            tab.update(cx, |pane, _cx| pane.preview_dirty = true);
            // The new window took the copy, which is when the origin tab would close.
            page.finish_tear_off(0, 0, tab_id, Ok(()), cx);
            assert!(page.group.locate_tab(tab_id).is_some(), "the tab with the edits is not closed");
            let (text, level) = tab.read(cx).status_for_footer().expect("the refusal is said");
            assert_eq!(level, StatusLevel::Error, "the refusal reads as a failure");
            assert!(text.contains("não salvas"), "the message says why: {text}");
        })
        .unwrap();
}

// The guard in `tear_off_tab` itself, not only the one in `finish_tear_off`:
// the release outside the window is the point where a dirty tab would be taken
// out of the page, so it has to be refused before anything is placed and before
// a window of its own opens.
#[gpui::test]
async fn a_dirty_tab_let_go_outside_the_window_never_leaves_it(cx: &mut TestAppContext) {
    let origin = new_explorer_page(cx);
    origin
        .update(cx, |page, window, cx| {
            page.test_new_tab(0, window, cx);
            let tab = page.group.tab(0, 0).expect("the tab is there");
            let tab_id = tab.entity_id();
            tab.update(cx, |pane, _cx| pane.preview_dirty = true);
            page.test_placeholder_terminal(0, 0);
            // Past the window, where a tear-off would open a window of its own.
            page.test_tear_off(tab_id, point(px(5000.0), px(5000.0)), window, cx);
            assert_eq!(cx.windows().len(), 1, "no window opened");
            assert!(page.group.locate_tab(tab_id).is_some(), "the tab with the edits is still here");
            assert!(page.holds_terminal(0, 0), "and still owns its shell");
            let (text, level) = tab.read(cx).status_for_footer().expect("the refusal is said");
            assert_eq!(level, StatusLevel::Error, "the refusal reads as a failure");
            assert!(text.contains("não salvas"), "the message says why: {text}");
        })
        .unwrap();
}

// Issue #70: the copy opens on the original's folder, right after it, and
// comes to the front; the tab that was after the original moves one along.
#[gpui::test]
async fn a_duplicated_tab_opens_beside_the_original_on_its_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_string_lossy().into_owned();
    let window = new_explorer_page(cx);
    window
        .update(cx, |page, window, cx| {
            page.test_new_tab(0, window, cx);
            let home = super::page::home_dir();
            let first = page.group.tab(0, 0).unwrap();
            first.update(cx, |pane, _| pane.cwd = folder.clone());
            // From a tab that is not the active one, as the menu can be.
            assert_eq!(page.active_tab(0), 1);
            page.duplicate_tab(0, 0, window, cx);
            assert_eq!(page.tab_count(0), 3);
            assert_eq!(page.active_tab(0), 1, "the copy comes forward");
            assert_eq!(page.tab_cwd(0, 1, cx).as_deref(), Some(folder.as_str()), "on the same folder");
            assert_eq!(page.tab_cwd(0, 0, cx).as_deref(), Some(folder.as_str()), "the original stays");
            assert_eq!(page.tab_cwd(0, 2, cx).as_deref(), Some(home.as_str()), "the next tab moved along");
        })
        .unwrap();
}

// Issue #67: Created is a column of its own, hidden out of the box as in
// Explorer; shown, it takes room in the table and comes back hidden from a
// view saved before it existed.
#[gpui::test]
async fn the_created_column_starts_hidden_and_shows_from_the_header_menu(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |page, _window, _cx| {
            assert!(!page.column_visible(4));
            assert_eq!(page.col_created_width, 0.0);
            let without = page.total_table_width();
            page.toggle_column(4);
            assert!(page.column_visible(4));
            assert!(page.col_created_width >= config::MIN_COLUMN_WIDTH);
            assert_eq!(page.total_table_width(), without + page.col_created_width);
            page.toggle_column(4);
            assert!(!page.column_visible(4));
            assert_eq!(page.total_table_width(), without);
        })
        .unwrap();
    let old: super::folder_views::SavedColumns =
        serde_json::from_str(r#"{"widths":[300,120,90,120],"hidden":[0,0,0,0]}"#).unwrap();
    assert_eq!(old.created, None, "a view saved before the column still reads");
}

// Autoplay: a click opens a video paused, the arrow keys play it.
#[gpui::test]
async fn with_autoplay_a_click_opens_paused_and_the_arrows_play(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.preview_autoplay = true;
            pane.open_preview_playing("/tmp/a.mp4".into(), true, window, cx);
            assert!(pane.preview_load_plays, "reached by the keys: plays");
            pane.open_preview("/tmp/b.mp4".into(), window, cx);
            assert!(!pane.preview_load_plays, "clicked: opens paused");
        })
        .unwrap();
}

// Autoplay: a file that ends hands over to the next video or sound of the
// folder, skipping what does not play, and the run stops at the last one.
#[gpui::test]
async fn with_autoplay_the_next_media_of_the_folder_follows_the_one_that_ended(cx: &mut TestAppContext) {
    let window = new_explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.filtered_entries = vec![
                file("a.mp4", "file", 1),
                file("notas.txt", "file", 1),
                file("pasta", "dir", 0),
                file("c.mp3", "file", 1),
            ]
            .into_iter()
            .map(Arc::new)
            .collect();
            pane.preview_path = Some("/tmp/a.mp4".into());
            assert_eq!(pane.next_media_index(), Some(3));

            pane.preview_autoplay = false;
            pane.media_ended(cx);
            assert!(!pane.preview_advance_pending, "autoplay off: nothing follows");

            pane.preview_autoplay = true;
            pane.media_ended(cx);
            assert!(pane.preview_advance_pending);
            assert_eq!(pane.active_path.as_deref(), Some("/tmp/c.mp3"), "the next one is selected");

            pane.preview_advance_pending = false;
            pane.preview_path = Some("/tmp/c.mp3".into());
            assert_eq!(pane.next_media_index(), None);
            pane.media_ended(cx);
            assert!(!pane.preview_advance_pending, "the last one ends the run");
        })
        .unwrap();
}
