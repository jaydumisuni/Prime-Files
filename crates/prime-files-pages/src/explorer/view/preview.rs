use prime_files_core::{k, t, tf};
use prime_files_core::i18n;
use crate::explorer::ExplorerPane;
use gpui::prelude::*;
use gpui::*;
use gpui_component::text::TextView;
use gpui_component::{Icon, IconName};
use prime_files_ui::theme::theme;

/// Edge of the system thumbnail asked for when the pane has no richer preview.
const PREVIEW_THUMBNAIL_SIZE: u32 = 512;

/// The edges a fitted image is asked of Windows' decoder in. Steps rather than
/// the pane's exact size, so dragging the divider (or zooming) does not ask
/// again at every pixel; the first ones cover a full-height pane at 100%, and
/// the larger ones a zoomed-in picture, whose decode stays with Windows' codec
/// (the `image` crate's JPEG decoder left streaks on some photos at zoom).
const FITTED_EDGES: [u32; 5] = [512, 1024, 2048, 4096, 8192];

/// At 100% the fit decode stops at 2048, where it always did, so a big
/// high-DPI pane does not start decoding more than before; only a zoom asks
/// past it, up to [`ZOOM_CAP`].
const FITTED_CAP: u32 = 2048;
/// The most a zoomed decode asks for. 8192 is a 256 MiB buffer; past it the
/// pane would show fewer pixels than the decode holds anyway.
const ZOOM_CAP: u32 = 8192;

/// The edge to ask for so an image fitted in the preview, at its `zoom`, is
/// drawn from at least as many pixels as it covers.
pub(crate) fn fitted_edge(preview_width: f32, window_height: f32, scale: f32, zoom: f32) -> u32 {
    let zoom = zoom.max(1.0);
    let needed = (preview_width.max(window_height) * scale * zoom).ceil();
    let cap = if zoom > 1.0 { ZOOM_CAP } else { FITTED_CAP };
    FITTED_EDGES
        .into_iter()
        .find(|&edge| edge as f32 >= needed)
        .unwrap_or(cap)
        .min(cap)
}

/// The width the preview draws at: the quick look covers the whole window, the
/// side panel its own width.
fn display_width(page: &ExplorerPane, window: &Window) -> f32 {
    if page.quick_look {
        f32::from(window.viewport_size().width)
    } else {
        super::panels::preview_width()
    }
}

/// The edge the fitted image is decoded at for the mode `page` shows at 100%:
/// what the early decode and the prefetch use, and what a quick look, which
/// covers the whole window, needs.
pub(crate) fn fitted_edge_for(page: &ExplorerPane, window: &Window) -> u32 {
    fitted_edge(
        display_width(page, window),
        f32::from(window.viewport_size().height),
        window.scale_factor(),
        1.0,
    )
}

/// An image fitted in the preview, drawn from the Shell's picture at the
/// size the pane shows, or `None` to decode the file itself.
///
/// Windows' decoder is asked for the size the pane shows, actually shown: a
/// fit at 100%, or `edge` growing with the zoom, up to the picture's own size.
/// Decoding the file whole is what `img(path)` does: a 48 MP photo took the
/// process from ~122 to ~677 MB, held for as long as it stayed in the preview
/// (`docs/PERFORMANCE.md`, passada 7), and its `image`-crate JPEG decode left
/// streaks on some photos. Fitted, the pane shows at most what it draws; the
/// Shell's picture comes from the same cache and workers as the grid's tiles,
/// and the grid tile of the same file is shown while it is made. The file is
/// still decoded whole only for an animated GIF (the Shell's picture is one
/// frame) or a format Windows' decoder cannot read.
pub(crate) fn fitted_picture(
    page: &mut ExplorerPane,
    image_path: &str,
    window: &Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let animated = image_path.to_lowercase().ends_with(".gif");
    if animated {
        return None;
    }
    // Quick look shows the picture over the whole pane: decoded for the side
    // panel's width, it was stretched there and looked blurred.
    let edge = fitted_edge(
        display_width(page, window),
        f32::from(window.viewport_size().height),
        window.scale_factor(),
        page.preview_zoom,
    );
    // The file decoded at this size, sharp; the Shell's picture (or the grid
    // tile) only while that is being made, or if it cannot be.
    // A file Windows' decoder could not read (a WebP or HEIC without its
    // codec, say) is decoded whole, as before, rather than leaving a small
    // tile stretched to the pane.
    if page.preview_sharp.as_ref().is_some_and(|sharp| sharp.path == image_path && sharp.failed) {
        return None;
    }
    if let Some(sharp) = sharp_picture(page, image_path, edge, cx) {
        page.gif_cache = None;
        return Some(
            img(ImageSource::Render(sharp))
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
        );
    }
    // The Shell's picture (or the smaller fitted one already held) shows while
    // the sharp decode is made: better a soft picture at once than an empty
    // panel. A prefetched neighbour skips this and draws sharp on the first
    // frame (`prefetch_neighbours`). The placeholder is asked at a fit size,
    // not the zoomed one: a zoomed request would have the Shell build a huge
    // thumbnail for a picture about to be replaced.
    let shown = match page.thumbnails.picture(image_path, edge.min(2048), cx) {
        crate::explorer::thumbnails::Picture::Shown(image) => Some(image),
        crate::explorer::thumbnails::Picture::Waiting(meanwhile) => meanwhile,
        crate::explorer::thumbnails::Picture::Unavailable => return None,
    };
    // Back to fitted after a zoom: the whole decode that the zoom needed is
    // not drawn any more, and holding it would keep the memory this saves.
    page.gif_cache = None;
    Some(match shown {
        Some(image) => img(ImageSource::Render(image))
            .size_full()
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element(),
        // Nothing yet: an empty frame, not the full decode, which would cost
        // the very memory this avoids just to be replaced a moment later.
        None => div().size_full().into_any_element(),
    })
}

/// Starts the fitted decode as soon as an image becomes the active preview.
/// Rendering can then use the completed result on its first frame instead of
/// waiting for the preview classifier to finish.
pub(crate) fn warm_sharp_picture(
    page: &mut ExplorerPane,
    path: &str,
    edge: u32,
    cx: &mut Context<ExplorerPane>,
) {
    sharp_picture(page, path, edge, cx);
}

/// How many decoded photos are kept ahead of the active one. Each is the
/// panel's size, so this is a few rows of arrowing through a folder; a whole
/// folder would be hundreds of megabytes.
const PREFETCH_CAP: usize = 6;

/// Whether `path` is a photo the fitted preview decodes itself, and so one
/// worth decoding ahead: the raster formats WIC reads. A GIF is drawn frame
/// by frame and an SVG is not a WIC raster, so neither is prefetched.
fn prefetchable_image(path: &str) -> bool {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "webp")
}

/// The photos next to `row` in `entries` (row and path), nearest first. With `wrap` the ends
/// prefetch each other, as the arrows do with continuous scrolling; without it
/// the listing has ends and a photo across one is not reachable to prefetch.
fn neighbours_to_prefetch<E: AsRef<prime_files_services::fs::listing::FileEntryDto>>(
    entries: &[E],
    row: usize,
    wrap: bool,
) -> Vec<(usize, String)> {
    let len = entries.len();
    if len < 2 {
        return Vec::new();
    }
    let mut wanted = Vec::new();
    for delta in [1isize, -1, 2, -2] {
        let index = row as isize + delta;
        let index = if wrap {
            index.rem_euclid(len as isize)
        } else if index < 0 || index >= len as isize {
            continue;
        } else {
            index
        } as usize;
        // A folder of two photos: +-2 lands back on the active one.
        if index == row {
            continue;
        }
        let Some(entry) = entries.get(index).map(AsRef::as_ref) else {
            continue;
        };
        if entry.kind == "file"
            && prefetchable_image(&entry.path)
            && !wanted.iter().any(|(_, path): &(usize, String)| *path == entry.path)
        {
            wanted.push((index, entry.path.clone()));
        }
    }
    wanted
}

/// Drops kept decodes until `keep` remain, the ones furthest from `active`
/// first, so the neighbours right next to the selection survive a fast scroll.
/// Distance is by the row each was asked from: a listing of 100k entries is
/// not walked for a cache of six.
fn trim_prefetch(page: &mut ExplorerPane, active: usize, keep: usize, cx: &mut Context<ExplorerPane>) {
    while page.preview_prefetched.len() > keep {
        let Some(furthest) = page
            .preview_prefetched
            .iter()
            .max_by_key(|(_, (_, row, _))| row.abs_diff(active))
            .map(|(path, _)| path.clone())
        else {
            break;
        };
        if let Some((_, _, image)) = page.preview_prefetched.remove(&furthest) {
            cx.drop_image(image, None);
        }
    }
}

/// Decodes the photos around `path` in the background, so arrowing onto one
/// of them draws it on the first frame instead of waiting for its decode. The
/// kept decodes live on the pane, keyed by path, and are dropped when the
/// panel is resized or the cap is passed.
pub(crate) fn prefetch_neighbours(
    page: &mut ExplorerPane,
    path: &str,
    edge: u32,
    cx: &mut Context<ExplorerPane>,
) {
    // A new panel size makes every kept decode the wrong size.
    if page.preview_prefetch_edge != edge {
        page.preview_prefetch_edge = edge;
        for (_, (_, _, image)) in page.preview_prefetched.drain() {
            cx.drop_image(image, None);
        }
        page.preview_prefetching.clear();
    }
    // Most calls are for the row the arrows just reached.
    let row = match page.active_path.as_deref() {
        Some(active) if active == path => page.active_row(),
        _ => page.filtered_entries.iter().position(|entry| entry.path == path),
    };
    let Some(row) = row else {
        return;
    };
    let wrap = page.infinite_scroll;
    for (neighbour_row, neighbour) in neighbours_to_prefetch(&page.filtered_entries, row, wrap) {
        // Holding an arrow key walks the whole folder; this keeps the decodes
        // running to the few rows around where the keys are.
        if page.preview_prefetching.len() >= PREFETCH_CAP {
            break;
        }
        if page.preview_prefetched.contains_key(&neighbour)
            || !page.preview_prefetching.insert(neighbour.clone())
        {
            continue;
        }
        // Room for the new one: the kept decodes furthest from the active row
        // go first, so the immediate neighbours survive a fast scroll.
        trim_prefetch(page, row, PREFETCH_CAP - 1, cx);
        let decode = cx.background_spawn({
            let neighbour = neighbour.clone();
            async move { crate::explorer::picture::decode_fitted(&neighbour, edge) }
        });
        cx.spawn(async move |this: gpui::WeakEntity<ExplorerPane>, cx| {
            let decoded = decode.await;
            this.update(cx, |pane, cx| {
                pane.preview_prefetching.remove(&neighbour);
                let Ok((width, height, pixels)) = decoded else {
                    return;
                };
                let Some(image) = crate::explorer::thumbnails::render_image(width, height, pixels) else {
                    return;
                };
                let image = std::sync::Arc::new(image);
                // The panel may have been resized while this decoded.
                if pane.preview_prefetch_edge != edge {
                    cx.drop_image(image, None);
                    return;
                }
                // The picture's own decode won the race and is on screen:
                // keeping this one as well would only hold a second copy.
                let shown = pane.preview_sharp.as_ref().is_some_and(|sharp| {
                    sharp.path == neighbour && sharp.edge == edge && sharp.image.is_some()
                });
                if shown {
                    cx.drop_image(image, None);
                    return;
                }
                pane.preview_prefetched.insert(neighbour, (edge, neighbour_row, image));
                // Where the keys are now, which may be rows away from where
                // they were when this was asked for.
                let active = pane.active_row().unwrap_or(row);
                trim_prefetch(pane, active, PREFETCH_CAP, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// The preview's image decoded from its file (`explorer/picture.rs`): for
/// which file and size, and the picture once it is made (`None` while it is,
/// or when the file could not be decoded).
pub(crate) struct SharpPicture {
    path: String,
    edge: u32,
    image: Option<std::sync::Arc<gpui::RenderImage>>,
    // The decoder gave up on the file.
    failed: bool,
    // The same file's picture at the size asked before, shown until this one
    // is made, so resizing the panel never falls back to the Shell's.
    previous: Option<std::sync::Arc<gpui::RenderImage>>,
    // Dropped with the request: a newer file or size cancels the wait.
    _decode: Option<gpui::Task<()>>,
}

/// The sharp picture of `path` at `edge`, asking for it the first time.
fn sharp_picture(
    page: &mut ExplorerPane,
    path: &str,
    edge: u32,
    cx: &mut Context<ExplorerPane>,
) -> Option<std::sync::Arc<gpui::RenderImage>> {
    if let Some(sharp) = &page.preview_sharp
        && sharp.path == path
        && sharp.edge == edge
    {
        return sharp.image.clone().or_else(|| sharp.previous.clone());
    }
    // A photo the prefetch already decoded: show it now, with no wait.
    if let Some((cached_edge, _, image)) = page.preview_prefetched.remove(path) {
        if cached_edge == edge {
            let previous = page
                .preview_sharp
                .take()
                .filter(|sharp| sharp.path == path)
                .and_then(|sharp| sharp.image.or(sharp.previous));
            page.preview_sharp = Some(SharpPicture {
                path: path.to_string(),
                edge,
                image: Some(image.clone()),
                failed: false,
                previous,
                _decode: None,
            });
            return Some(image);
        }
        // Decoded for a size the panel no longer shows.
        cx.drop_image(image, None);
    }
    let decode = cx.background_spawn({
        let path = path.to_string();
        async move { crate::explorer::picture::decode_fitted(&path, edge) }
    });
    let wanted = path.to_string();
    let task = cx.spawn(async move |this: gpui::WeakEntity<ExplorerPane>, cx| {
        let decoded = decode.await;
        this.update(cx, |pane, cx| {
            let Some(sharp) = pane.preview_sharp.as_mut().filter(|sharp| sharp.path == wanted && sharp.edge == edge) else {
                return;
            };
            match decoded {
                Ok((width, height, pixels)) => {
                    sharp.image = crate::explorer::thumbnails::render_image(width, height, pixels).map(std::sync::Arc::new);
                    if sharp.image.is_some() {
                        // The smaller decode it replaced is no longer drawn.
                        // Releasing it is what keeps a zoomed decode from
                        // staying in memory after the zoom is left.
                        sharp.previous = None;
                    }
                }
                Err(error) => {
                    tracing::debug!("could not decode {wanted} for the preview: {error}");
                    sharp.failed = true;
                    // The whole-file decode takes over; the smaller picture it
                    // would have replaced is not drawn any more.
                    sharp.previous = None;
                }
            }
            sharp._decode = None;
            // A prefetch of this same picture, if one finished meanwhile, is a
            // second copy of what is now on screen.
            if let Some((cached_edge, row, image)) = pane.preview_prefetched.remove(&wanted) {
                if cached_edge == edge {
                    cx.drop_image(image, None);
                } else {
                    pane.preview_prefetched.insert(wanted.clone(), (cached_edge, row, image));
                }
            }
            cx.notify();
        })
        .ok();
    });
    // The previous size stays on screen until the new one is ready.
    let previous = page
        .preview_sharp
        .take()
        .filter(|sharp| sharp.path == path)
        .and_then(|sharp| sharp.image.or(sharp.previous));
    page.preview_sharp = Some(SharpPicture {
        path: path.to_string(),
        edge,
        image: None,
        failed: false,
        previous: previous.clone(),
        _decode: Some(task),
    });
    previous
}

/// Space's quick look: the preview panel, large, over the whole pane. A
/// click on the dimmed edge closes it; Space and Esc close it from the
/// keyboard (`view.rs`). It is the same panel the side shows, so every kind
/// of file the side previews, it previews, with the same zoom.
pub fn render_quick_look(
    page: &mut ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    if !page.quick_look {
        return None;
    }
    let content = render(page, window, cx);
    let (inset_x, inset_y, right, bottom) = quick_look_insets(page, window);
    let measured = page.quick_look_bounds.clone();
    Some(
        div()
            .id("quick-look")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.5))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| this.close_quick_look(cx)),
            )
            .child(crate::dock::measure(measured))
            .child(
                div()
                    .id("quick-look-card")
                    .absolute()
                    .top(px(inset_y))
                    .bottom(px(bottom))
                    .left(px(inset_x))
                    .right(px(right))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgb(theme::border()))
                    .bg(rgb(theme::bg()))
                    .shadow_lg()
                    // Clicks inside are the preview's, not the backdrop's.
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| cx.stop_propagation())
                    .child(content),
            )
            .into_any_element(),
    )
}

/// Where the quick look's card sits in the room it covers: its (left, top,
/// right, bottom) insets. Insets rather than a size: a percentage size under
/// a centring parent comes out 0 in this layout engine.
///
/// A video gets a card of its own shape, as large as the room allows and
/// centred, so the picture fills it at any window size; the fixed margins of
/// everything else left a wide video in a tall card (or the other way round)
/// small in the middle of empty bars.
fn quick_look_insets(page: &ExplorerPane, window: &Window) -> (f32, f32, f32, f32) {
    let measured = page.quick_look_bounds.get().size;
    let room = if measured.width > px(0.0) && measured.height > px(0.0) { measured } else { window.viewport_size() };
    let (width, height) = (f32::from(room.width), f32::from(room.height));
    let inset_x = (width * 0.07).clamp(16.0, 120.0);
    let inset_y = (height * 0.06).clamp(16.0, 80.0);
    let fixed = (inset_x, inset_y, inset_x, inset_y);

    let Some(frame) = page.preview_media.as_ref().and_then(|media| media.frame.as_ref()) else {
        return fixed;
    };
    let frame = frame.size(0);
    if frame.width.0 == 0 || frame.height.0 == 0 {
        return fixed;
    }
    let aspect = frame.width.0 as f32 / frame.height.0 as f32;
    // The card's header and the player's bar of controls, with their lines.
    let chrome = super::listing::list::HEADER_HEIGHT + 41.0 + 2.0;
    // A video can take more of the room than the fixed card did.
    let margin = 24.0_f32.min(width / 10.0).min(height / 10.0);
    let most_w = (width - 2.0 * margin).max(1.0);
    let most_h = (height - 2.0 * margin - chrome).max(1.0);
    let video_w = most_w.min(most_h * aspect);
    // Wide enough for the controls.
    let card_w = video_w.max(420.0_f32.min(most_w));
    let card_h = video_w / aspect + chrome;
    let left = ((width - card_w) / 2.0).max(0.0);
    let top = ((height - card_h) / 2.0).max(0.0);
    (left, top, left, top)
}

// Calculate the maximum line width in characters for horizontal scroll sizing
/// Renders the preview pane for the selected file, showing a text editor,
/// image, status message, or an empty placeholder.
pub fn render(
    page: &mut ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> impl IntoElement + use<> {
    let title = page
        .preview_path
        .as_ref()
        .map(|p| path_name(p))
        .unwrap_or_else(|| t!("Visualizador").to_string());

    let text_zoom = page.preview_zoom;
    let content = if let Some(editor) = &page.preview_editor {
        editor.update(cx, |editor, cx| editor.set_zoom(text_zoom, cx));
        // Held the same way as the Markdown below: under the wheel's flex
        // column the editor's full height came out as none, and text files
        // previewed blank in the side panel (the quick look's card, sized
        // by its insets, showed them).
        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(editor.clone()),
            )
            .into_any_element()
    } else if let Some(markdown) = page.preview_markdown.clone() {
        // Keyed by path so the view's scroll and parse state belong to one
        // file and do not carry over to the next one opened.
        let id = SharedString::from(format!(
            "preview-markdown:{}",
            page.preview_path.as_deref().unwrap_or_default()
        ));
        // The view scrolls with a gpui `list`, which draws nothing without a
        // definite height, and its `size_full` under this flex column came
        // out as no height at all: the preview of every .md was blank. Laid
        // absolutely over a holder, its 100% is the holder's size.
        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                TextView::markdown(id, markdown, window, cx)
                    // Headings, code blocks and the gaps between paragraphs
                    // have sizes of their own, which the body's size does
                    // not reach: zoomed, only the plain lines grew.
                    .style(markdown_style(text_zoom))
                    .selectable(true)
                    .scrollable(true)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .px(px(16.0))
                    .py(px(12.0))
                    .text_size(px(14.0 * text_zoom))
                    .line_height(px(20.0 * text_zoom))
                    .text_color(rgb(theme::fg())),
            )
            .into_any_element()
    } else if page.preview_model.is_some() {
        render_model(page, window, cx)
    } else if page.preview_media.is_some() {
        // A view of its own, which the player tells of each frame instead
        // of the pane (`view::parts`).
        match page.parts.as_ref() {
            Some(parts) => {
                let player = super::parts::player_view(parts);
                let surface = parts.player.entity_id();
                if let Some(media) = page.preview_media.as_mut() {
                    media.redraw = Some(surface);
                }
                player
            }
            None => render_media(page, cx),
        }
    } else if page.preview_pdf.is_some() {
        render_pdf(page)
    } else if let Some(listing) = page.preview_listing.clone() {
        render_listing(page, listing, window, cx)
    } else if let Some(picture) = page.preview_picture.clone() {
        let picture = img(ImageSource::Render(picture)).size_full().object_fit(gpui::ObjectFit::Contain);
        zoom_frame(page, "preview-picture-frame", picture.into_any_element(), true, cx)
    } else if let Some(image_path) = page.preview_image_path.clone()
        && let Some(fitted) = fitted_picture(page, &image_path, window, cx)
    {
        zoom_frame(page, "preview-image-frame", fitted, true, cx)
    } else if let Some(image_path) = page.preview_image_path.clone() {
        let cache = page.preview_image_cache(&image_path, cx);
        let image = img(std::path::PathBuf::from(&image_path))
            .image_cache(&cache)
            // GPUI only advances an animated image's frames for an element
            // with an id (the frame counter is element state); without one a
            // GIF showed its first frame only. A `PathBuf`, not the string:
            // GPUI reads a string source as a URL or an embedded asset.
            .id(SharedString::from(format!("preview-image-{image_path}")))
            .size_full()
            .object_fit(gpui::ObjectFit::Contain);
        zoom_frame(page, "preview-image-frame", image.into_any_element(), true, cx)
    } else if let Some(msg) = &page.preview_message {
        // No text and no image the pane can draw itself (a video, a program, an
        // archive): the system thumbnail still says what the file is, often a
        // frame of the video or the program's own icon.
        let thumbnail = page
            .preview_path
            .clone()
            .and_then(|path| page.thumbnails.get(&path, PREVIEW_THUMBNAIL_SIZE, cx));
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p(px(16.0))
            // Without this the image's own 512px became the pane's minimum
            // width and pushed the divider over. Not `min_w(0)`: on a
            // stretched item of a column taffy then measured the text at its
            // narrowest, one letter a line, and kept that height.
            .overflow_hidden()
            .when_some(thumbnail, |this, image| {
                this.child(
                    img(ImageSource::Render(image))
                        .min_w(px(0.0))
                        .w_full()
                        .max_h(px(PREVIEW_THUMBNAIL_SIZE as f32))
                        .flex_shrink()
                        .object_fit(gpui::ObjectFit::Contain),
                )
            })
            .child(
                div()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(msg.clone()),
            )
            .into_any_element()
    } else {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                Icon::new(IconName::File)
                    .size_8()
                    .text_color(rgb(theme::gray_300())),
            )
            .child(
                // On one line: under `items_center` a text is laid out at its
                // narrowest, one letter a line, and `w_full` there came out 0.
                div()
                    .whitespace_nowrap()
                    .text_sm()
                    .text_color(rgb(theme::muted()))
                    .child(t!("Nenhum arquivo selecionado")),
            )
            .into_any_element()
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .when(!page.framed.preview, |this| this.bg(gpui::rgba(theme::surface(theme::bg(),theme::Surface::Panel))))
        // The wheel button anywhere no item (or drag of a zoomed picture)
        // took it: what is on the preview, in a tab of its own.
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.open_previewed_in_new_tab(cx);
            }),
        )
        .child(
            // Header. Matches the listing's column-header height so the two
            // line up across the divider between the panes.
            div()
                .h(px(super::listing::list::HEADER_HEIGHT))
                .flex()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .pl(px(if page.preview_back.is_empty() { 16.0 } else { 6.0 }))
                .pr(px(6.0))
                .border_b_1()
                .border_color(rgb(theme::border()))
                .when(!page.preview_back.is_empty(), |header| {
                    header.child(
                        header_button("preview-back", "\u{e72b}")
                            .on_click(cx.listener(|this, _, window, cx| this.preview_go_back(window, cx))),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::fg()))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(title),
                )
                .when_some(page.preview_caption.clone(), |header, caption| {
                    header.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .whitespace_nowrap()
                            .child(caption),
                    )
                })
                // A Markdown file: its source to edit, and back to the view.
                .when(page.preview_saveable && (page.preview_markdown.is_some() || page.preview_editing), |header| {
                    let (glyph, tip) = if page.preview_editing {
                        ("\u{e890}", t!("Ver formatado"))
                    } else {
                        ("\u{e70f}", t!("Editar"))
                    };
                    header.child(
                        header_button("preview-edit", glyph)
                            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_preview_editing(window, cx))),
                    )
                })
                .when(page.preview_dirty, |header| {
                    header.child(
                        header_button("preview-save", "\u{e74e}")
                            .text_color(rgb(theme::accent()))
                            .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Salvar (Ctrl+S)")).build(window, cx))
                            .on_click(cx.listener(|this, _, _window, cx| this.save_preview(cx))),
                    )
                })
                .when(zoomable(page), |header| header.child(render_zoom_controls(page, cx))),
        )
        .child(with_preview_wheel(content, cx))
}

// The Markdown view's own sizes, at the preview's zoom: headings, code
// blocks and the gaps between paragraphs are sized apart from the body, and
// zoomed only through here (only the plain lines grew).
fn markdown_style(zoom: f32) -> gpui_component::text::TextViewStyle {
    let mut code_block = StyleRefinement::default();
    code_block.text.get_or_insert_with(Default::default).font_size = Some(px(13.0 * zoom).into());
    gpui_component::text::TextViewStyle {
        heading_base_font_size: px(14.0 * zoom),
        ..Default::default()
    }
    .paragraph_gap(rems(zoom))
    .code_block(code_block)
}

/// Whether what the preview shows can be magnified.
fn zoomable(page: &ExplorerPane) -> bool {
    page.preview_is_text()
        || page.preview_image_path.is_some()
        || page.preview_picture.is_some()
        || page.preview_pdf.is_some()
        || page.preview_model.is_some()
        || page.preview_listing.is_some()
        || page
            .preview_media
            .as_ref()
            .is_some_and(|media| media.has_video || !media.peaks.is_empty())
}

// A small square button of the header, a Segoe Fluent glyph in it.
fn header_button(id: &'static str, glyph: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .size(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .font_family(theme::icon_font())
        .text_size(px(12.0))
        .text_color(rgb(theme::fg_secondary()))
        .child(glyph)
}

// Out, the zoom as a percentage (a click goes back to fit), and in.
fn render_zoom_controls(page: &ExplorerPane, cx: &mut Context<ExplorerPane>) -> impl IntoElement {
    let zoom = page.current_preview_zoom();
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .child(
            header_button("preview-zoom-out", "\u{e71f}")
                .on_click(cx.listener(|this, _, _, cx| this.step_preview_zoom(-1.0, None, cx))),
        )
        .child(
            div()
                .id("preview-zoom-reset")
                .min_w(px(40.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .text_xs()
                .text_color(rgb(theme::fg_secondary()))
                .on_click(cx.listener(|this, _, _, cx| this.set_preview_zoom(1.0, cx)))
                .child(format!("{:.0}%", zoom * 100.0)),
        )
        .child(
            header_button("preview-zoom-in", "\u{e710}")
                .on_click(cx.listener(|this, _, _, cx| this.step_preview_zoom(1.0, None, cx))),
        )
}

// The wheel over the preview's content zooms it (Ctrl+wheel for what also
// scrolls), ahead of the scrolling the content would otherwise do (the
// capture phase, as the listing's own zoom).
fn with_preview_wheel(content: AnyElement, cx: &mut Context<ExplorerPane>) -> AnyElement {
    let entity = cx.entity();
    div()
        .relative()
        .flex_1()
        .flex()
        .flex_col()
        .min_h(px(0.0))
        .overflow_hidden()
        .child(content)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    let entity = entity.clone();
                    window.on_mouse_event(move |event: &ScrollWheelEvent, phase, _window, cx| {
                        if phase != DispatchPhase::Capture || !bounds.contains(&event.position) {
                            return;
                        }
                        // A picture, a video, a waveform or a model zooms
                        // with the plain wheel too: it fits the view, so the
                        // wheel has nothing to scroll. A PDF, a folder or a
                        // text scrolls with it and zooms with Ctrl.
                        let plain = {
                            let page = entity.read(cx);
                            // The decoded picture too: it was left out, and a
                            // picture shown that way scrolled nothing and
                            // zoomed nothing with the wheel.
                            page.preview_model.is_some()
                                || page.preview_image_path.is_some()
                                || page.preview_picture.is_some()
                                || page.preview_media.is_some()
                        };
                        if !event.modifiers.secondary() && !plain {
                            return;
                        }
                        // Shift, or a wheel that tilts sideways, moves along
                        // what is zoomed instead: the frame under it scrolls.
                        // A zoomed waveform had no other way to be scrolled.
                        let sideways = match event.delta {
                            ScrollDelta::Lines(lines) => lines.x != 0.0,
                            ScrollDelta::Pixels(pixels) => pixels.x != px(0.0),
                        };
                        if plain && (event.modifiers.shift || sideways) {
                            return;
                        }
                        let notches = match event.delta {
                            ScrollDelta::Lines(lines) => lines.y.signum(),
                            ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / 60.0,
                        };
                        if notches != 0.0 {
                            let anchor = event.position;
                            entity.update(cx, |page, cx| page.step_preview_zoom(notches, Some(anchor), cx));
                        }
                        cx.stop_propagation();
                    });
                },
            )
            .absolute()
            .size_full(),
        )
        .into_any_element()
}

/// Factor of one zoom step: a wheel notch or a click on + or -.
const ZOOM_STEP: f32 = 1.2;

impl ExplorerPane {
    /// The zoom of what the preview shows: the listing keeps its own.
    pub(crate) fn current_preview_zoom(&self) -> f32 {
        if self.preview_listing.is_some() { self.preview_listing_zoom } else { self.preview_zoom }
    }

    /// Zooms by `steps` steps, in (positive) or out, keeping still the point
    /// under `anchor` (the mouse, in window coordinates) — or the middle of
    /// the view, for the + and - buttons.
    pub(crate) fn step_preview_zoom(
        &mut self,
        steps: f32,
        anchor: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let zoom = self.current_preview_zoom() * ZOOM_STEP.powf(steps);
        self.set_preview_zoom_at(zoom, anchor, cx);
    }

    /// Sets the preview's zoom, held to what each kind of content can use,
    /// and keeps the point at the middle of the view in the middle.
    pub(crate) fn set_preview_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.set_preview_zoom_at(zoom, None, cx);
    }

    fn set_preview_zoom_at(&mut self, zoom: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if self.preview_listing.is_some() {
            self.preview_listing_zoom = zoom.clamp(LISTING_ZOOM.0, LISTING_ZOOM.1);
        } else {
            let old = self.preview_zoom;
            // A waveform only grows (it already spans the view at 1): below
            // it the number went down to 25% with nothing on screen changing,
            // and the way back took as many notches doing nothing.
            let (least, most) = if self.preview_is_waveform() {
                (1.0, 12.0)
            } else if self.preview_is_text() {
                // Text is laid out again at each size: under half it is
                // unreadable, and past four a line holds a word or two.
                (0.5, 4.0)
            } else {
                (0.25, 12.0)
            };
            let zoom = zoom.clamp(least, most);
            self.preview_zoom = zoom;
            let bounds = self.preview_scroll.bounds();
            // Where the anchor sits in the view; outside it (the buttons
            // below the frame) the middle stands in.
            let local = anchor
                .filter(|anchor| bounds.contains(anchor))
                .map_or(point(bounds.size.width / 2.0, bounds.size.height / 2.0), |anchor| {
                    anchor - bounds.origin
                });
            // What scrolls now, as laid out at the old zoom, and how it grows.
            let reach = self.preview_scroll.max_offset();
            let content = size(bounds.size.width + reach.width, bounds.size.height + reach.height);
            let grows = zoom.max(1.0) / old.max(1.0);
            let growth = if self.preview_pdf.is_some() {
                // The pages are as wide as the zoom says, below 1 too.
                (zoom / old, zoom / old)
            } else if self.preview_is_waveform() {
                (grows, 1.0)
            } else {
                (grows, grows)
            };
            self.preview_scroll.set_offset(anchored_offset_in(
                self.preview_scroll.offset(),
                bounds.size,
                content,
                local,
                growth,
            ));
            self.draw_model(cx);
        }
        cx.notify();
    }

    /// Whether the preview shows text: a text file in the editor, or a
    /// Markdown (or a document read as one).
    fn preview_is_text(&self) -> bool {
        self.preview_editor.is_some() || self.preview_markdown.is_some()
    }

    /// Whether the preview shows an audio file's waveform.
    fn preview_is_waveform(&self) -> bool {
        self.preview_media
            .as_ref()
            .is_some_and(|media| media.frame.is_none() && !media.peaks.is_empty())
    }

    // Pans the zoomed content by a drag to `position`.
    fn pan_preview(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(last) = self.preview_pan.replace(position) else {
            return;
        };
        let max = self.preview_scroll.max_offset();
        let offset = self.preview_scroll.offset() + (position - last);
        self.preview_scroll.set_offset(point(
            offset.x.clamp(-max.width, px(0.0)),
            offset.y.clamp(-max.height, px(0.0)),
        ));
        cx.notify();
    }
}

/// The scroll offset that keeps the content point under `anchor` (in view
/// coordinates) under it when the zoom goes from `old` to `new`. Content only
/// grows past the view above 1, so the scale between the two is that of the
/// part above 1; the result stays within what the grown content can scroll.
#[cfg(test)]
fn anchored_offset(
    offset: Point<Pixels>,
    view: Size<Pixels>,
    anchor: Point<Pixels>,
    old: f32,
    new: f32,
) -> Point<Pixels> {
    let factor = new.max(1.0) / old.max(1.0);
    let content = size(view.width * old.max(1.0), view.height * old.max(1.0));
    anchored_offset_in(offset, view, content, anchor, (factor, factor))
}

/// [`anchored_offset`] for content of any size (`content`, before the zoom)
/// that grows by `growth` along each axis. A PDF is many views tall and
/// grows in both; a waveform grows only sideways. Taking the content as the
/// view's size times the zoom held a tall PDF's offset to a view's height or
/// two, and every zoom with the wheel threw the reading back to the top.
fn anchored_offset_in(
    offset: Point<Pixels>,
    view: Size<Pixels>,
    content: Size<Pixels>,
    anchor: Point<Pixels>,
    growth: (f32, f32),
) -> Point<Pixels> {
    let axis = |offset: Pixels, view: Pixels, content: Pixels, anchor: Pixels, factor: f32| {
        let (offset, view, content, anchor) = (f32::from(offset), f32::from(view), f32::from(content), f32::from(anchor));
        let under = anchor - offset;
        let most = (content * factor - view).max(0.0);
        px((anchor - under * factor).clamp(-most, 0.0))
    };
    point(
        axis(offset.x, view.width, content.width, anchor.x, growth.0),
        axis(offset.y, view.height, content.height, anchor.y, growth.1),
    )
}

// Content shown at the preview's zoom: at 1 it fits the view, smaller below
// it, and above it it grows past the view, which then scrolls to show the
// rest. Dragging with the wheel button pans it in every preview; with `pan`,
// the left button does too (not in the player, where a click plays).
fn zoom_frame(
    page: &ExplorerPane,
    id: &'static str,
    child: AnyElement,
    pan: bool,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let zoom = page.preview_zoom;
    let frame = div()
        .id(id)
        // Laid over a holder rather than in the flow: the frame must be the
        // size of the room it is given, never of what it shows. In the flow
        // the picture's own size (a 512 px icon, a 1280 px video) came up as
        // the frame's minimum width: at 100% it showed cropped, the zoom kept
        // still a point of that oversized frame instead of the one under the
        // mouse, and with nothing left over to scroll the wheel-button drag
        // did not move it. `min_w(0)` used to hold it, but on the preview's
        // columns it also measured every text at its narrowest, one letter a
        // line; an absolute child adds nothing to its holder's size at all.
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .bg(rgb(theme::preview_backdrop()))
        .overflow_scroll()
        .track_scroll(&page.preview_scroll)
        .when(pan && zoom > 1.0, |frame| {
            frame
                .cursor_grab()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _window, _cx| {
                        this.preview_pan = Some(event.position);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseUpEvent, _window, _cx| this.preview_pan = None),
                )
        })
        .when(zoom > 1.0, |frame| {
            frame
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                        this.preview_pan = Some(event.position);
                        // The player under it must not take the press.
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(|this, _event: &MouseUpEvent, _window, _cx| this.preview_pan = None),
                )
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                    let dragging = match event.pressed_button {
                        Some(MouseButton::Middle) => true,
                        Some(MouseButton::Left) => pan,
                        _ => false,
                    };
                    if dragging {
                        this.pan_preview(event.position, cx);
                    } else {
                        this.preview_pan = None;
                    }
                }))
        })
        .child(zoomed_content(zoom, child));
    div()
        .relative()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .child(frame)
        .into_any_element()
}

// What the zoom frame scrolls: `child` at `zoom` of the view, centred, and
// the room it grows into past 1.
fn zoomed_content(zoom: f32, child: AnyElement) -> Div {
    let grown = zoom.max(1.0);
    div()
        .w(relative(grown))
        .h(relative(grown))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                // Flex, not the default block: a block lays its children out
                // with no height to take a percentage of, so the picture's
                // `size_full` lost its height and the picture took it from
                // its own shape — a square one as tall as the view was wide,
                // cropped at the bottom, and no zoom brought it back in.
                .flex()
                .w(relative(zoom.min(1.0)))
                .h(relative(zoom.min(1.0)))
                .child(child),
        )
}

// The model, turned by dragging, zoomed by the wheel; a double click puts
// it back as it opened.
fn render_model(page: &mut ExplorerPane, window: &mut Window, cx: &mut Context<ExplorerPane>) -> AnyElement {
    let Some(model) = page.preview_model.as_ref() else {
        return div().into_any_element();
    };
    let status = match (&model.error, model.mesh.is_some()) {
        (Some(error), _) => tf!("Não foi possível abrir o modelo: {error}", error = error),
        (None, false) => t!("Abrindo…").to_string(),
        (None, true) => tf!(
            "{n} triângulos · arraste para girar, roda para aproximar, duplo clique volta",
            n = model.triangle_count()
        ),
    };
    let view = model.view.clone();
    let scale = window.scale_factor();
    let image = model.image.clone();
    // The view's size changed since the last drawing (the pane was resized,
    // or this is the first frame): draw again at the new size.
    page.draw_model(cx);
    div()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_shrink_0()
                .px(px(16.0))
                .py(px(8.0))
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(status),
        )
        .child(
            div()
                .id("preview-model")
                .flex_1()
                .min_h(px(0.0))
                .relative()
                .bg(rgb(theme::preview_backdrop()))
                .cursor_grab()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                        if event.click_count >= 2 {
                            this.reset_model_view(cx);
                        }
                        this.preview_pan = Some(event.position);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseUpEvent, _window, _cx| this.preview_pan = None),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        this.preview_pan = None;
                        return;
                    }
                    if let Some(last) = this.preview_pan.replace(event.position) {
                        let delta = event.position - last;
                        this.turn_model(f32::from(delta.x), f32::from(delta.y), cx);
                    }
                }))
                .when_some(image, |area, image| {
                    area.child(img(ImageSource::Render(image)).size_full().object_fit(gpui::ObjectFit::Fill))
                })
                .child(
                    canvas(
                        move |bounds, window, _| {
                            let size = (
                                (f32::from(bounds.size.width) * scale).round() as u32,
                                (f32::from(bounds.size.height) * scale).round() as u32,
                            );
                            if view.replace(size) != size {
                                window.refresh();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                ),
        )
        .into_any_element()
}

// The PDF's pages, one under the other, as they finish rendering.
fn render_pdf(page: &ExplorerPane) -> AnyElement {
    let Some(pdf) = page.preview_pdf.as_ref() else {
        return div().into_any_element();
    };
    let status = match (&pdf.error, pdf.total) {
        (Some(error), _) => tf!("Não foi possível abrir o PDF: {error}", error = error),
        (None, None) => t!("Abrindo…").to_string(),
        (None, Some(total)) if (pdf.pages.len() as u32) < total.min(40) => {
            tf!("{loaded} de {total} páginas…", loaded = pdf.pages.len(), total = total)
        }
        (None, Some(total)) if total > 40 => tf!("Primeiras 40 de {total} páginas", total = total),
        (None, Some(total)) => i18n::plural(total as usize, k!("{n} página"), k!("{n} páginas")),
    };
    div()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_shrink_0()
                .px(px(16.0))
                .py(px(8.0))
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(status),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "preview-pdf:{}",
                    page.preview_path.as_deref().unwrap_or_default()
                )))
                .flex_1()
                .min_h(px(0.0))
                .overflow_scroll()
                .track_scroll(&page.preview_scroll)
                .bg(rgb(theme::preview_backdrop()))
                .p(px(12.0))
                .child(
                    // At the preview's zoom: wider than the view past 1, which
                    // then scrolls sideways too; centred below it.
                    div()
                        .relative()
                        .w(relative(page.preview_zoom))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .children(pdf.pages.iter().map(|image| {
                            // Each page as wide as the column and as tall as
                            // its own proportions make it. With only a
                            // relative width, gpui gave the image the height
                            // it was rendered at (1100 px wide), and every
                            // page left that much empty below it in a narrow
                            // panel (seen 05/11/2026).
                            let rendered = image.size(0);
                            let page_width = f32::from(page.preview_pdf_bounds.get().size.width);
                            let picture = img(ImageSource::Render(image.clone())).flex_shrink_0();
                            if page_width > 0.0 && rendered.width.0 > 0 {
                                let ratio = rendered.height.0 as f32 / rendered.width.0 as f32;
                                picture.w(px(page_width)).h(px(page_width * ratio))
                            } else {
                                picture.w_full()
                            }
                        }))
                        .child(crate::dock::measure(page.preview_pdf_bounds.clone())),
                ),
        )
        .into_any_element()
}

// The player: the video (or a note for audio) and a bar of controls under it.
pub(crate) fn render_media(page: &ExplorerPane, cx: &mut Context<ExplorerPane>) -> AnyElement {
    let Some(media) = page.preview_media.as_ref() else {
        return div().into_any_element();
    };
    // Glyphs from Segoe Fluent Icons, as the window's caption buttons use.
    let glyph = |text: &'static str| {
        div()
            .font_family(theme::icon_font())
            .text_size(px(14.0))
            .text_color(rgb(theme::fg()))
            .child(text)
    };
    let fraction = if media.duration > 0.0 { (media.position / media.duration).clamp(0.0, 1.0) } else { 0.0 };
    let track = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let track_for_click = track.clone();
    let screen = div()
        .id("preview-media-screen")
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .bg(rgb(theme::preview_backdrop()))
        .cursor_pointer()
        // A click plays or pauses; a double click goes full screen (or comes
        // back), as in a video player. Its first click already toggled
        // playing, so the second puts that back.
        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
            this.toggle_media(cx);
            if event.click_count() == 2 {
                this.toggle_media_fullscreen(window, cx);
            }
        }))
        .map(|screen| match (&media.error, &media.frame) {
            (Some(error), _) => screen.child(
                div().px(px(16.0)).text_sm().text_color(rgb(theme::muted())).child(error.clone()),
            ),
            (None, Some(frame)) => {
                // Stretched, as the waveform below: the frame then takes the
                // screen's whole width at any size of the panel or the quick
                // look, instead of depending on how a percentage width
                // resolves under `items_center`.
                let mut screen = screen;
                screen.style().align_items = Some(gpui::AlignItems::Stretch);
                // The box the frame is drawn in, zoom included, tells the
                // player what size to copy frames at (`media::frame_size`).
                let room = media.room.clone();
                let measure = canvas(
                    move |bounds, window, _| {
                        let scale = window.scale_factor();
                        crate::explorer::media::set_frame_room(
                            &room,
                            f32::from(bounds.size.width) * scale,
                            f32::from(bounds.size.height) * scale,
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full();
                screen.child(zoom_frame(
                    page,
                    "preview-media-frame",
                    div()
                        .relative()
                        .size_full()
                        // Flex for the frame's height, as in `zoomed_content`:
                        // in a block the video took its height from its shape
                        // and a tall one ran off the bottom of the view.
                        .flex()
                        .child(
                            img(ImageSource::Render(frame.clone()))
                                .size_full()
                                .object_fit(gpui::ObjectFit::Contain),
                        )
                        .child(measure)
                        .into_any_element(),
                    false,
                    cx,
                ))
            }
            (None, None) if !media.peaks.is_empty() => {
                // Stretched across the screen rather than `w_full`: under the
                // screen's `items_center` a percentage width came out 0 and the
                // wave was not drawn at all.
                let mut screen = screen;
                screen.style().align_items = Some(gpui::AlignItems::Stretch);
                screen.child(
                // Zoomed, the wave grows sideways and scrolls.
                div()
                    .id("preview-media-wave-scroll")
                    .h(relative(0.5))
                    // Flex, here and in the zoomed strip: in a plain block
                    // the percentage widths below came out as wide as the
                    // wave's own contents, which is nothing (a canvas).
                    .flex()
                    .overflow_x_scroll()
                    .track_scroll(&page.preview_scroll)
                    // The left button seeks; the wheel button drags along
                    // the zoomed wave, as it pans a zoomed video.
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            // Not zoomed there is nothing to drag along: the
                            // panel takes the press, for a new tab.
                            if this.preview_zoom <= 1.0 {
                                return;
                            }
                            this.preview_pan = Some(event.position);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(|this, _event: &MouseUpEvent, _window, _cx| this.preview_pan = None),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        if event.pressed_button == Some(MouseButton::Middle) {
                            this.pan_preview(event.position, cx);
                        } else if this.preview_pan.is_some() && event.pressed_button.is_none() {
                            this.preview_pan = None;
                        }
                    }))
                    .child(
                        div()
                            .h_full()
                            .w(relative(page.preview_zoom.max(1.0)))
                            .flex_shrink_0()
                            .flex()
                            .child(render_waveform(media, cx)),
                    ),
                )
            }
            (None, None) if !media.has_video && media.duration > 0.0 => screen.child(
                Icon::new(Icon::empty())
                    .path("icons/music.svg")
                    .size_16()
                    .text_color(rgb(theme::gray_400())),
            ),
            // A video Windows cannot decode, being converted for the preview
            // (`video_proxy`): how far it got, and why it waits.
            (None, None) if media.preparing.is_some() => screen.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(16.0))
                    .child(div().text_sm().text_color(rgb(theme::fg())).child(match media.preparing.flatten() {
                        Some(done) => prime_files_core::tf!(
                            "Preparando a prévia… {percent}%",
                            percent = (done * 100.0).round() as u32
                        ),
                        None => t!("Preparando a prévia…").to_string(),
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_center()
                            .text_color(rgb(theme::muted()))
                            .child(t!("O Windows não abre este formato; o FFmpeg faz uma cópia leve para a prévia.")),
                    ),
            ),
            (None, None) => screen.child(div().text_xs().text_color(rgb(theme::muted())).child(t!("Carregando…"))),
        });
    let controls = div()
        .flex_shrink_0()
        .h(px(40.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap_3()
        .border_t_1()
        .border_color(rgb(theme::border()))
        .child(
            div()
                .id("preview-media-play")
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(|this, _event, _window, cx| this.toggle_media(cx)))
                .child(glyph(if media.playing { "\u{e769}" } else { "\u{e768}" })),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(rgb(theme::fg_secondary()))
                .child(format!(
                    "{} / {}",
                    crate::explorer::media::clock(media.position),
                    crate::explorer::media::clock(media.duration)
                )),
        )
        .child(
            div()
                .id("preview-media-track")
                .flex_1()
                .h(px(20.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .relative()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        let bounds = track_for_click.get();
                        let width = f32::from(bounds.size.width);
                        if width > 0.0 {
                            let x = f32::from(event.position.x - bounds.origin.x);
                            this.seek_media(f64::from(x / width), cx);
                        }
                    }),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded_full()
                        .bg(rgb(theme::border()))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(rgb(theme::accent()))
                                .w(relative(fraction as f32)),
                        ),
                )
                .child(
                    canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                ),
        )
        .child(render_autoplay(page, cx))
        .child(render_speed(media, cx))
        .when(media.audio_streams.len() > 1, |bar| bar.child(render_audio_streams(media, glyph, cx)))
        .child(render_volume(page, glyph, cx))
        .when(media.is_video(), |bar| {
            let full = page.media_fullscreen;
            bar.child(
                div()
                    .id("preview-media-fullscreen")
                    .size(px(28.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(if full {
                            t!("Sair da tela cheia (Esc)")
                        } else {
                            t!("Tela cheia (duplo clique no vídeo)")
                        })
                        .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _event, window, cx| this.toggle_media_fullscreen(window, cx)))
                    // Segoe's "full screen" and "back to window".
                    .child(glyph(if full { "\u{e73f}" } else { "\u{e740}" })),
            )
        });
    div()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(screen)
        .child(controls)
        .into_any_element()
}

/// The preview's video filling the pane, which then fills the window
/// (`ExplorerPane::toggle_media_fullscreen`): the picture and the player's
/// bar, nothing else. `None` when the preview holds no video to show.
pub(crate) fn render_media_fullscreen(page: &ExplorerPane, cx: &mut Context<ExplorerPane>) -> Option<AnyElement> {
    if !page.preview_media.as_ref().is_some_and(crate::explorer::media::MediaPreview::is_video) {
        return None;
    }
    Some(
        div()
            .id("preview-media-fullscreen-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::preview_backdrop()))
            .track_focus(&page.focus_handle)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let keys = &event.keystroke;
                if keys.modifiers.control || keys.modifiers.alt || keys.modifiers.platform {
                    return;
                }
                match keys.key.as_str() {
                    "escape" | "f11" => this.leave_media_fullscreen(window, cx),
                    "space" | " " => this.toggle_media(cx),
                    "left" => this.nudge_media(-5.0, cx),
                    "right" => this.nudge_media(5.0, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(render_media(page, cx))
            .into_any_element(),
    )
}

// A menu over the player bar, opened from one of its buttons. It shuts
// when the mouse goes down anywhere else.
fn media_menu(id: &'static str, title: &'static str, rows: Vec<AnyElement>, cx: &mut Context<ExplorerPane>) -> AnyElement {
    deferred(
        div()
            .id(id)
            .absolute()
            .bottom(px(34.0))
            .right_0()
            .min_w(px(132.0))
            .max_w(px(320.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(rgb(theme::border()))
            .bg(rgb(theme::bg_secondary()))
            .shadow_xl()
            // Over the video, whose click would otherwise play or pause too.
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _event, _window, cx| this.toggle_media_menu(None, cx)))
            .child(
                div()
                    .px(px(6.0))
                    .pb(px(2.0))
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(i18n::tr(title)),
            )
            .children(rows),
    )
    .into_any_element()
}

// A row of a player menu: a check where it is on, then its label.
fn media_menu_row(id: SharedString, label: String, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(4.0))
        .text_xs()
        .text_color(rgb(theme::fg()))
        .cursor_pointer()
        .hover(|row| row.bg(rgb(theme::bg_hover())))
        .child(
            div()
                .w(px(14.0))
                .flex_shrink_0()
                .font_family(theme::icon_font())
                .text_size(px(12.0))
                .text_color(rgb(theme::accent()))
                .when(on, |check| check.child("\u{e73e}")),
        )
        .child(div().min_w(px(0.0)).truncate().child(label))
}

// The autoplay switch. A switch and not a second play glyph, because beside
// the real play button a lit icon would read as "playing now"; the play mark
// on the knob is what says which setting it is.
fn render_autoplay(page: &ExplorerPane, cx: &mut Context<ExplorerPane>) -> AnyElement {
    const WIDTH: f32 = 30.0;
    const HEIGHT: f32 = 18.0;
    const KNOB: f32 = 14.0;
    let on = page.preview_autoplay;
    let inset = (HEIGHT - KNOB) / 2.0;
    let (track, edge, knob, mark) = if on {
        (theme::accent(), theme::accent(), theme::accent_fg(), theme::accent())
    } else {
        (theme::bg(), theme::border_hover(), theme::fg_secondary(), theme::bg())
    };
    div()
        .id("preview-media-autoplay")
        .h(px(28.0))
        .px(px(3.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Reprodução automática")).build(window, cx))
        .on_click(cx.listener(|this, _event, _window, cx| this.toggle_preview_autoplay(cx)))
        .child(
            div()
                .relative()
                .w(px(WIDTH))
                .h(px(HEIGHT))
                .rounded_full()
                .border_1()
                .bg(rgb(track))
                .border_color(rgb(edge))
                .child(
                    div()
                        .absolute()
                        .top(px(inset - 1.0))
                        .left(px(if on { WIDTH - KNOB - inset - 1.0 } else { inset - 1.0 }))
                        .size(px(KNOB))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(knob))
                        .font_family(theme::icon_font())
                        .text_size(px(8.0))
                        .text_color(rgb(mark))
                        .child("\u{e768}"),
                ),
        )
        .into_any_element()
}

// The speed button, showing the speed, and its menu of speeds.
fn render_speed(media: &crate::explorer::media::MediaPreview, cx: &mut Context<ExplorerPane>) -> AnyElement {
    use crate::explorer::media::{MediaMenu, RATES, rate_label};
    let open = media.menu == Some(MediaMenu::Speed);
    let current = media.rate;
    div()
        .relative()
        .flex_shrink_0()
        .child(
            div()
                .id("preview-media-speed")
                .h(px(28.0))
                .min_w(px(36.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_xs()
                .text_color(rgb(if current == 1.0 { theme::fg_secondary() } else { theme::accent() }))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .when(open, |style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(|this, _event, _window, cx| this.toggle_media_menu(Some(MediaMenu::Speed), cx)))
                .child(rate_label(current)),
        )
        .when(open, |this| {
            let rows = RATES
                .into_iter()
                .rev()
                .map(|rate| {
                    media_menu_row(SharedString::from(format!("preview-media-rate-{rate}")), rate_label(rate), rate == current)
                        .on_click(cx.listener(move |this, _event, _window, cx| this.set_media_rate(rate, cx)))
                        .into_any_element()
                })
                .collect();
            this.child(media_menu("preview-media-speed-menu", k!("Velocidade"), rows, cx))
        })
        .into_any_element()
}

// The audio streams button, for a file with more than one, and its list:
// each stream switched on or off, the ones on heard together.
fn render_audio_streams(
    media: &crate::explorer::media::MediaPreview,
    glyph: impl Fn(&'static str) -> Div,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    use crate::explorer::media::{MediaMenu, stream_label};
    let open = media.menu == Some(MediaMenu::AudioStreams);
    let on = media.audio_streams.iter().filter(|stream| stream.enabled).count();
    div()
        .relative()
        .flex_shrink_0()
        .child(
            div()
                .id("preview-media-streams")
                .h(px(28.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .when(open, |style| style.bg(rgb(theme::bg_hover())))
                .on_click(
                    cx.listener(|this, _event, _window, cx| this.toggle_media_menu(Some(MediaMenu::AudioStreams), cx)),
                )
                // Segoe Fluent's music note.
                .child(glyph("\u{e8d6}"))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::fg_secondary()))
                        .child(format!("{on}/{}", media.audio_streams.len())),
                ),
        )
        .when(open, |this| {
            let rows = media
                .audio_streams
                .iter()
                .enumerate()
                .map(|(position, stream)| {
                    let index = stream.index;
                    media_menu_row(
                        SharedString::from(format!("preview-media-stream-{index}")),
                        stream_label(position, stream),
                        stream.enabled,
                    )
                    .on_click(cx.listener(move |this, _event, _window, cx| this.toggle_media_audio_stream(index, cx)))
                    .into_any_element()
                })
                .collect();
            this.child(media_menu("preview-media-streams-menu", k!("Faixas de áudio"), rows, cx))
        })
        .into_any_element()
}

// Width of the volume slider's track.
const VOLUME_TRACK: f32 = 72.0;

// The mute button and a slider beside it; click or drag along the slider,
// or turn the wheel over either, to set the volume.
fn render_volume(
    page: &ExplorerPane,
    glyph: impl Fn(&'static str) -> Div,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let level = if page.media_muted() { 0.0 } else { page.media_volume() as f32 };
    // Segoe Fluent's speaker with no, one, two or three waves.
    let speaker = match level {
        0.0 => "\u{e74f}",
        level if level < 0.34 => "\u{e993}",
        level if level < 0.67 => "\u{e994}",
        _ => "\u{e995}",
    };
    let track = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let (track_down, track_move) = (track.clone(), track.clone());
    let set_from = |bounds: Bounds<Pixels>, x: Pixels| {
        let width = f32::from(bounds.size.width);
        (width > 0.0).then(|| f64::from(f32::from(x - bounds.origin.x) / width))
    };
    let wheel = cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
        let delta = f32::from(event.delta.pixel_delta(window.line_height()).y);
        if delta != 0.0 {
            let current = if this.media_muted() { 0.0 } else { this.media_volume() };
            this.set_media_volume(current + 0.05 * f64::from(delta.signum()), cx);
            cx.stop_propagation();
        }
    });
    div()
        .id("preview-media-volume")
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .on_scroll_wheel(wheel)
        .child(
            div()
                .id("preview-media-mute")
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(|this, _event, _window, cx| this.toggle_media_mute(cx)))
                .child(glyph(speaker)),
        )
        .child(
            div()
                .id("preview-media-volume-track")
                .w(px(VOLUME_TRACK))
                .h(px(20.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .relative()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        if let Some(volume) = set_from(track_down.get(), event.position.x) {
                            this.set_media_volume(volume, cx);
                        }
                    }),
                )
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                    if event.pressed_button == Some(MouseButton::Left)
                        && let Some(volume) = set_from(track_move.get(), event.position.x)
                    {
                        this.set_media_volume(volume, cx);
                    }
                }))
                .child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded_full()
                        .bg(rgb(theme::border()))
                        .child(div().h_full().rounded_full().bg(rgb(theme::accent())).w(relative(level))),
                )
                .child(
                    // The knob, centred on the fill's end.
                    div()
                        .absolute()
                        .left(px(level * VOLUME_TRACK - 5.0))
                        .size(px(10.0))
                        .rounded_full()
                        .bg(rgb(theme::fg())),
                )
                .child(
                    canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                ),
        )
        .into_any_element()
}

// An audio file's waveform across the player, the part already played in the
// accent colour. Click or drag on it to seek; it fills in as the file is read.
fn render_waveform(media: &crate::explorer::media::MediaPreview, cx: &mut Context<ExplorerPane>) -> AnyElement {
    // Bar and gap, in logical pixels.
    const BAR: f32 = 2.0;
    const GAP: f32 = 1.0;
    let peaks = media.peaks.clone();
    let (peak_max, duration) = (media.peak_max, media.duration);
    let played = if duration > 0.0 { (media.position / duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let (played_color, rest_color) = (rgb(theme::accent()), rgb(theme::gray_400()));
    let area = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let (area_down, area_move) = (area.clone(), area.clone());
    let fraction_at = |bounds: Bounds<Pixels>, x: Pixels| {
        let width = f32::from(bounds.size.width);
        (width > 0.0).then(|| f64::from(f32::from(x - bounds.origin.x) / width))
    };
    div()
        .id("preview-media-waveform")
        .size_full()
        .px(px(16.0))
        // A press here seeks; it does not reach the screen, whose click plays.
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                if let Some(fraction) = fraction_at(area_down.get(), event.position.x) {
                    this.seek_media(fraction, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
            if event.pressed_button == Some(MouseButton::Left)
                && let Some(fraction) = fraction_at(area_move.get(), event.position.x)
            {
                this.seek_media(fraction, cx);
            }
        }))
        .child(
            canvas(
                move |bounds, _, _| area.set(bounds),
                move |bounds, _, window, _| {
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height);
                    let count = (width / (BAR + GAP)).floor() as usize;
                    let bars = crate::explorer::media::waveform_bars(&peaks, peak_max, duration, count);
                    for (index, bar) in bars.into_iter().enumerate() {
                        let Some(level) = bar else { continue };
                        let x = index as f32 * (BAR + GAP);
                        // At least a hairline, so silence still shows as a line.
                        let bar_height = (level * height).max(1.0);
                        let color = if x / width < played { played_color } else { rest_color };
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + px(x), bounds.origin.y + px((height - bar_height) / 2.0)),
                                size(px(BAR), px(bar_height)),
                            ),
                            color,
                        ));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Height of one line of a folder or archive listing, at zoom 1.
const LISTING_ROW: f32 = 26.0;

/// Range of the listing's zoom.
pub(crate) const LISTING_ZOOM: (f32, f32) = (0.6, 5.0);

/// From this zoom up the listing is a grid of thumbnails, as the
/// explorer's own icons view.
const LISTING_GRID_AT: f32 = 1.6;

/// Lines of a name under a thumbnail in the listing's grid.
const LISTING_NAME_LINES: f32 = 2.0;

// A folder's contents or an archive's entries: a summary line, then the
// items, virtualized so a folder of thousands lays out only what is on
// screen. A click on an item of a folder opens it in the preview, a folder
// as its own listing; the header's back button returns.
fn render_listing(
    page: &mut ExplorerPane,
    listing: std::rc::Rc<crate::explorer::preview_listing::PreviewListing>,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let zoom = page.preview_listing_zoom;
    let scale = window.scale_factor();
    let width = page.preview_width.clone();
    let measured = width.clone();
    let scroll = page.preview_listing_scroll.clone();
    page.sync_preview_hit_boxes(zoom >= LISTING_GRID_AT, 0, width.get());
    let entity = cx.entity();
    let list = if zoom >= LISTING_GRID_AT {
        render_listing_grid(listing.clone(), zoom, scale, width.get(), &scroll, cx)
    } else {
        render_listing_rows(listing.clone(), zoom, scale, &scroll, cx)
    };
    div()
        .id("preview-listing-area")
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        // Here, around the items rather than on each: a press that moves fast
        // leaves its row before it has moved far enough to be a drag.
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            this.preview_drag_moved(event, window, cx);
        }))
        // Bubbles up after the items' own presses: one that no item took was
        // on empty space, where a press draws a selection rectangle.
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                if this.preview_drag.is_none() && this.preview_marquee.is_none() {
                    this.start_preview_marquee(event.position, event.modifiers, None, cx);
                }
            }),
        )
        // After an item's own click, which has to see that the press became
        // a rectangle and leave the pick alone.
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                this.release_preview_item();
                this.end_preview_marquee(cx);
            }),
        )
        // The folder's own menu, on the space no item took. Stopped here:
        // further up a right press is the listing's.
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_preview_menu(None, event.modifiers.shift, window, cx);
            }),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(px(16.0))
                .py(px(8.0))
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(match listing.hidden {
                    0 => listing.summary.clone(),
                    hidden => tf!("{summary} · mais {hidden} não listados", summary = listing.summary, hidden = hidden),
                }),
        )
        .children(whole_archive_strip(page, &listing, cx))
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .px(px(4.0))
                .relative()
                .child(list)
                .children(page.preview_marquee_overlay())
                .child(
                    // The grid's columns follow the pane's width.
                    canvas(
                        move |bounds, window, _| {
                            let now = f32::from(bounds.size.width);
                            if (measured.replace(now) - now).abs() > 0.5 {
                                window.refresh();
                            }
                        },
                        move |bounds, _, window, cx| {
                            entity.read(cx).set_preview_listing_bounds(bounds);
                            // The rectangle follows the pointer out of the
                            // listing too (that is how it scrolls it), so
                            // these listen to the whole window.
                            window.on_mouse_event({
                                let entity = entity.clone();
                                move |event: &MouseMoveEvent, phase, _window, cx| {
                                    if phase != DispatchPhase::Capture {
                                        return;
                                    }
                                    let pressed = event.pressed_button == Some(MouseButton::Left);
                                    entity.update(cx, |page, cx| {
                                        if page.preview_marquee.is_some() {
                                            page.preview_marquee_moved(event.position, pressed, cx);
                                        }
                                    });
                                }
                            });
                            // A press on the folder gives it the keys (Ctrl+A,
                            // Delete, Ctrl+C); one anywhere else in the window
                            // gives them back to the listing.
                            window.on_mouse_event({
                                let entity = entity.clone();
                                move |event: &MouseDownEvent, phase, _window, cx| {
                                    if phase != DispatchPhase::Capture {
                                        return;
                                    }
                                    let inside = bounds.contains(&event.position);
                                    entity.update(cx, |page, cx| {
                                        // The menu is drawn over everything:
                                        // choosing from it is not a press on
                                        // what lies under it.
                                        if page.context_menu.is_none() && page.preview_listing_focused != inside {
                                            page.preview_listing_focused = inside;
                                            cx.notify();
                                        }
                                    });
                                }
                            });
                            window.on_mouse_event({
                                let entity = entity.clone();
                                move |event: &MouseUpEvent, phase, _window, cx| {
                                    // Inside, the listing's own mouse-up ends it.
                                    if phase != DispatchPhase::Capture
                                        || event.button != MouseButton::Left
                                        || bounds.contains(&event.position)
                                    {
                                        return;
                                    }
                                    entity.update(cx, |page, cx| page.end_preview_marquee(cx));
                                }
                            });
                        },
                    )
                    .absolute()
                    // Pinned to the corner: this holder is a block, where an
                    // absolute child with no inset is placed after the list,
                    // a whole height below it. The bounds recorded from there
                    // held no press, and no rectangle ever started.
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
        )
        .into_any_element()
}

// The archive itself, over its entries: dragged out, it lands as a folder
// named after it with everything inside, as 7-Zip's "Extract to <name>\"
// does, without opening anything (asked by the owner, 10/11/2026). Only for
// an archive's listing; a folder's items already drag as they are.
fn whole_archive_strip(
    page: &ExplorerPane,
    listing: &crate::explorer::preview_listing::PreviewListing,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let archive = listing.items.iter().find_map(|item| item.archive_member.as_ref().map(|(archive, _)| archive.clone()))?;
    let name = crate::explorer::preview_listing::archive_folder_name(&archive);
    let extracting = page.archive_extracting.as_ref().is_some_and(|(at, member)| *at == archive && member.is_empty());
    let pressed = archive.clone();
    Some(
        div()
            .id("preview-whole-archive")
            .relative()
            .flex_shrink_0()
            .mx(px(8.0))
            .mb(px(6.0))
            .h(px(40.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .overflow_hidden()
            .rounded(px(8.0))
            .border_1()
            .border_dashed()
            .border_color(rgb(theme::border()))
            .bg(rgb(theme::bg_secondary()))
            .cursor(CursorStyle::OpenHand)
            .hover(|style| style.border_color(rgb(theme::accent())))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new(t!("Arraste para extrair tudo numa pasta com o nome do arquivo"))
                    .build(window, cx)
            })
            // Its own press: not the empty space's rectangle around it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.press_preview_whole_archive(pressed.clone(), event.position);
                }),
            )
            .child(
                Icon::new(Icon::empty())
                    .path("icons/folder.svg")
                    .size_4()
                    .text_color(rgb(theme::accent())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_sm()
                    .text_color(rgb(theme::fg()))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(name),
            )
            .child(if extracting {
                extracting_label(usize::MAX, page.archive_extract_progress)
            } else {
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(t!("Arraste para extrair"))
                    .into_any_element()
            })
            .when(extracting, |this| this.child(extracting_bar(usize::MAX)))
            .into_any_element(),
    )
}

// A press on an item of the listing, which becomes a drag out if the pointer
// moves (`drag::preview_drag_moved`, wired on the listing around the items).
// Archive entries are staged to a temporary file before the native drag.
fn listing_press(
    item: &crate::explorer::preview_listing::ListingItem,
    ix: usize,
    picked: bool,
    cx: &mut Context<ExplorerPane>,
) -> Option<impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static> {
    let archive_member = item.archive_member.clone();
    let path = item.path.clone();
    let item_is_dir = item.is_dir;
    if archive_member.is_none() && path.is_none() {
        return None;
    }
    Some(cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
        // Beside a line's icon and name a press draws a rectangle, as in
        // Explorer; a picked line is picked up from anywhere on it.
        if !picked
            && this.press_beside_preview_item(ix, event.position)
            && this.start_preview_marquee(event.position, event.modifiers, Some(ix), cx)
        {
            return;
        }
        if let Some((archive, member)) = &archive_member {
            this.press_preview_archive_item(archive.clone(), member.clone(), item_is_dir, event.position);
        } else if let Some(path) = &path {
            this.press_preview_item(path, event.position);
        }
    }))
}

// The right button on item `ix` of the listing: its menu, as on a file of the
// listing itself. Stopped there, so the folder's empty space does not answer.
fn listing_menu(ix: usize, cx: &mut Context<ExplorerPane>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
        cx.stop_propagation();
        this.open_preview_menu(Some(ix), event.modifiers.shift, window, cx);
    })
}

// The wheel button on item `ix`: a tab of its own, as on a file of the
// listing itself. An archive's entry has no place of its own: the press goes
// on to the panel, which shows the archive.
fn listing_new_tab(
    item: &crate::explorer::preview_listing::ListingItem,
    cx: &mut Context<ExplorerPane>,
) -> Option<impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static> {
    let (path, is_dir) = (item.path.clone()?, item.is_dir);
    Some(cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
        cx.stop_propagation();
        this.open_path_in_new_tab(&path, is_dir, true, cx);
    }))
}

// Whether `item` is the archive entry a drag out is still extracting.
fn extracting_entry(page: &ExplorerPane, item: &crate::explorer::preview_listing::ListingItem) -> bool {
    page.archive_extracting.is_some() && page.archive_extracting == item.archive_member
}

// A thin stripe sweeping along the bottom of an entry being extracted: that
// it is still going, and when it stops. The label beside it carries the
// percentage once it is measured (`drag::bytes_on_disk`).
fn extracting_bar(ix: usize) -> AnyElement {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(2.0))
        .overflow_hidden()
        .rounded(px(1.0))
        .child(
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(relative(0.35))
                .bg(rgb(theme::accent()))
                .with_animation(
                    ("archive-extracting-bar", ix),
                    Animation::new(std::time::Duration::from_millis(1100)).repeat(),
                    |bar, delta| bar.left(relative(-0.35 + 1.35 * delta)),
                ),
        )
        .into_any_element()
}

// "Extracting…" where the entry's size was, pulsing with the stripe, with
// how far it is once that is known.
fn extracting_label(ix: usize, progress: Option<f32>) -> AnyElement {
    let text = match progress {
        Some(done) => format!("{} {:.0}%", t!("Extraindo…"), done * 100.0),
        None => t!("Extraindo…").to_string(),
    };
    div()
        .flex_shrink_0()
        .text_xs()
        .text_color(rgb(theme::accent()))
        .child(text)
        .with_animation(
            ("archive-extracting-label", ix),
            Animation::new(std::time::Duration::from_millis(1100))
                .repeat()
                .with_easing(pulsating_between(0.45, 1.0)),
            |label, delta| label.opacity(delta),
        )
        .into_any_element()
}

// What a click on an item of the listing does, as on a file of the listing
// itself: a click selects it, a double click opens it in the preview; with
// Ctrl, pick it (or drop it); with Shift, pick everything from the last item
// clicked to it. An archive's entries are not on disk, so they have nothing
// to open or pick.
fn listing_click(
    listing: &std::rc::Rc<crate::explorer::preview_listing::PreviewListing>,
    item: &crate::explorer::preview_listing::ListingItem,
    ix: usize,
    cx: &mut Context<ExplorerPane>,
) -> Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static> {
    let path = item.path.clone()?;
    let listing = listing.clone();
    Some(cx.listener(move |this, event: &ClickEvent, window, cx| {
        if this.preview_marquee_dragging() {
            return;
        }
        let modifiers = event.modifiers();
        if modifiers.shift {
            this.preview_listing_selection.extend_to(&listing, ix);
            cx.notify();
        } else if modifiers.secondary() {
            this.preview_listing_selection.toggle(&listing, ix);
            cx.notify();
        } else if event.click_count() >= 2 {
            this.preview_listing_selection.clear();
            this.preview_into(path.clone(), window, cx);
        } else {
            this.preview_listing_selection.select_only(&listing, ix);
            cx.notify();
        }
    }))
}

// The listing as lines: icon, name and size, larger with the zoom.
fn render_listing_rows(
    listing: std::rc::Rc<crate::explorer::preview_listing::PreviewListing>,
    zoom: f32,
    scale: f32,
    scroll: &gpui_component::VirtualListScrollHandle,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let row = (LISTING_ROW * zoom).round();
    let icon = (16.0 * zoom).round();
    let icon_px = (icon * scale).round() as u32;
    let sizes = std::rc::Rc::new(vec![size(px(1.0), px(row)); listing.items.len()]);
    let rows = listing.clone();
    gpui_component::v_virtual_list(
        cx.entity(),
        "preview-listing",
        sizes,
        move |page, range, _window, cx| {
            range
                .filter_map(|ix| {
                    let item = rows.items.get(ix)?.clone();
                    let shell_icon = item
                        .path
                        .as_deref()
                        .and_then(|path| page.thumbnails.icon(path, item.is_dir, icon_px, cx));
                    let extracting = extracting_entry(page, &item);
                    let click = listing_click(&rows, &item, ix, cx);
                    let picked = page.preview_listing_selection.contains(&rows, ix);
                    let press = listing_press(&item, ix, picked, cx);
                    // Icon and name only, so the rest of the line is where a
                    // press draws a rectangle.
                    let grab = page.track_preview_grab(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .child(listing_icon(&item, shell_icon, icon))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .text_color(rgb(theme::fg()))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(item.name.clone()),
                            ),
                        ix,
                    );
                    let line = div()
                        .id(("preview-listing-row", ix))
                        .relative()
                        .when_some(press, |row, press| row.on_mouse_down(MouseButton::Left, press))
                        .when_some(listing_new_tab(&item, cx), |row, open| row.on_mouse_down(MouseButton::Middle, open))
                        .when(item.path.is_some(), |row| row.on_mouse_down(MouseButton::Right, listing_menu(ix, cx)))
                        .h(px(row))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl(px(12.0 + 14.0 * zoom * item.depth as f32))
                        .pr(px(12.0))
                        .text_size(px(13.0 * zoom.min(2.0)))
                        // The listing's own selection: a flush-left accent
                        // bar over the accent tint, and hover only on the
                        // lines not picked, so the pick stays legible.
                        .border_l_2()
                        .border_color(if picked { Hsla::from(rgb(theme::accent())) } else { transparent_black() })
                        .when(picked, |row| row.bg(rgb(theme::accent_subtle())))
                        .when(!picked, |row| row.hover(|style| style.bg(rgb(theme::bg_hover()))))
                        .when(item.archive_member.is_some(), |row| row.cursor_pointer())
                        .when_some(click, |row, click| row.cursor_pointer().on_click(click))
                        .child(grab)
                        .child(div().flex_1())
                            .when_some(item.size.filter(|_| !extracting), |row, bytes| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(rgb(theme::muted()))
                                        .child(crate::explorer::preview_listing::human_size(bytes)),
                                )
                            })
                            .when(extracting, |row| row.child(extracting_label(ix, page.archive_extract_progress)).child(extracting_bar(ix)));
                    Some(page.track_preview_hit(line, ix).into_any_element())
                })
                .collect()
        },
    )
    .track_scroll(scroll)
    .into_any_element()
}

// The listing as a grid: each item's thumbnail (a frame of a video, the
// picture itself, the folder's icon) with its name under it.
fn render_listing_grid(
    listing: std::rc::Rc<crate::explorer::preview_listing::PreviewListing>,
    zoom: f32,
    scale: f32,
    width: f32,
    scroll: &gpui_component::VirtualListScrollHandle,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    const GAP: f32 = 6.0;
    let tile = (48.0 * zoom).round();
    let line = 16.0;
    let cell_w = tile + 2.0 * GAP;
    let cell_h = tile + LISTING_NAME_LINES * line + 3.0 * GAP;
    let columns = (((width - 8.0) / cell_w).floor() as usize).max(1);
    let row_count = listing.items.len().div_ceil(columns);
    let thumb_px = (tile * scale).round() as u32;
    let sizes = std::rc::Rc::new(vec![size(px(1.0), px(cell_h)); row_count]);
    let rows = listing.clone();
    gpui_component::v_virtual_list(
        cx.entity(),
        "preview-listing-grid",
        sizes,
        move |page, range, _window, cx| {
            range
                .map(|row_ix| {
                    let start = row_ix * columns;
                    let end = (start + columns).min(rows.items.len());
                    let cells = (start..end).filter_map(|ix| {
                        let item = rows.items.get(ix)?.clone();
                        // Sound files with waveforms on, as in the icons view:
                        // the type's icon until the waveform arrives.
                        let waveform_wanted = page.audio_waveforms
                            && !item.is_dir
                            && item.path.as_deref().is_some_and(crate::explorer::waveforms::is_audio);
                        let waveform = match (&item.path, waveform_wanted) {
                            (Some(path), true) => {
                                page.waveforms.get(path, item.size.unwrap_or(0), item.modified, cx)
                            }
                            _ => None,
                        };
                        let image = item.path.as_deref().filter(|_| waveform.is_none()).and_then(|path| {
                            if item.is_dir {
                                page.thumbnails.icon(path, true, thumb_px, cx)
                            } else if waveform_wanted {
                                page.thumbnails.icon(path, false, thumb_px, cx)
                            } else {
                                page.thumbnails.get(path, thumb_px, cx)
                            }
                        });
                        let extracting = extracting_entry(page, &item);
                        let click = listing_click(&rows, &item, ix, cx);
                        let picked = page.preview_listing_selection.contains(&rows, ix);
                        let press = listing_press(&item, ix, picked, cx);
                        let cell = div()
                                .id(("preview-listing-cell", ix))
                                .relative()
                                // The icons view's own selection: tint and an
                                // accent outline, hover only when not picked.
                                .border_1()
                                .border_color(if picked { Hsla::from(rgb(theme::accent())) } else { transparent_black() })
                                .when(picked, |cell| cell.bg(rgb(theme::accent_subtle())))
                                .when(!picked, |cell| cell.hover(|style| style.bg(rgb(theme::bg_secondary()))))
                                .when_some(press, |cell, press| cell.on_mouse_down(MouseButton::Left, press))
                                .when_some(listing_new_tab(&item, cx), |cell, open| {
                                    cell.on_mouse_down(MouseButton::Middle, open)
                                })
                                .when(item.path.is_some(), |cell| {
                                    cell.on_mouse_down(MouseButton::Right, listing_menu(ix, cx))
                                })
                                .w(px(cell_w))
                                .h(px(cell_h))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(GAP))
                                .p(px(GAP))
                                .rounded(px(8.0))
                                .when(item.archive_member.is_some(), |cell| cell.cursor_pointer())
                                .when(extracting, |cell| cell.child(extracting_bar(ix)))
                                .when_some(click, |cell, click| cell.cursor_pointer().on_click(click))
                                .child(
                                    div()
                                        .size(px(tile))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(match (waveform, image) {
                                            (Some(bars), _) => crate::explorer::waveforms::canvas(bars, tile, false, None),
                                            (None, Some(image)) => img(ImageSource::Render(image))
                                                .size_full()
                                                .object_fit(gpui::ObjectFit::Contain)
                                                .into_any_element(),
                                            (None, None) => listing_icon(&item, None, tile * 0.6),
                                        }),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(LISTING_NAME_LINES * line))
                                        .overflow_hidden()
                                        .text_xs()
                                        .line_height(px(line))
                                        .text_center()
                                        .text_color(rgb(theme::fg()))
                                        .child(item.name.clone()),
                                );
                        Some(page.track_preview_hit(cell, ix))
                    });
                    div()
                        .id(("preview-listing-grid-row", row_ix))
                        .h(px(cell_h))
                        .w_full()
                        .flex()
                        .children(cells)
                        .into_any_element()
                })
                .collect()
        },
    )
    .track_scroll(scroll)
    .into_any_element()
}

// An item's icon: the Shell's when it has arrived, a drawn one before.
fn listing_icon(
    item: &crate::explorer::preview_listing::ListingItem,
    shell_icon: Option<std::sync::Arc<RenderImage>>,
    edge: f32,
) -> AnyElement {
    match shell_icon {
        Some(image) => img(ImageSource::Render(image)).size(px(edge)).flex_shrink_0().into_any_element(),
        None => Icon::new(if item.is_dir { IconName::Folder } else { IconName::File })
            .size(px(edge))
            .flex_shrink_0()
            .text_color(rgb(if item.is_dir { 0xE8B339 } else { theme::gray_500() }))
            .into_any_element(),
    }
}

fn path_name(p: &str) -> String {
    std::path::Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| p.to_string())
}

/// The text editor used to render file previews.
pub mod editor;

#[cfg(test)]
mod zoom_anchor_tests {
    use super::anchored_offset;
    use gpui::{point, px, size};

    // The content point under the anchor before the zoom is under it after.
    #[test]
    fn the_point_under_the_mouse_stays_under_it() {
        let view = size(px(400.0), px(300.0));
        for (offset, anchor, old, new) in [
            (point(px(0.0), px(0.0)), point(px(100.0), px(50.0)), 1.0, 2.0),
            (point(px(-120.0), px(-40.0)), point(px(300.0), px(200.0)), 2.0, 3.0),
            (point(px(-500.0), px(-300.0)), point(px(10.0), px(290.0)), 3.0, 2.4),
        ] {
            let after = anchored_offset(offset, view, anchor, old, new);
            for (offset, after, anchor) in [(offset.x, after.x, anchor.x), (offset.y, after.y, anchor.y)] {
                let before = (f32::from(anchor) - f32::from(offset)) / old;
                let now = (f32::from(anchor) - f32::from(after)) / new;
                assert!((before - now).abs() < 0.01, "{before} against {now}");
            }
        }
    }

    // Zooming in at a corner cannot scroll past the content, and back at 1
    // nothing is scrolled.
    #[test]
    fn the_offset_stays_inside_the_content() {
        let view = size(px(400.0), px(300.0));
        let corner = anchored_offset(point(px(0.0), px(0.0)), view, point(px(400.0), px(300.0)), 1.0, 2.0);
        assert_eq!(corner, point(px(-400.0), px(-300.0)));
        let back = anchored_offset(point(px(-400.0), px(-300.0)), view, point(px(0.0), px(0.0)), 2.0, 1.0);
        assert_eq!(back, point(px(0.0), px(0.0)));
    }

    // A PDF ten views tall, read halfway down: zooming in keeps the line
    // under the mouse there instead of throwing the reading to the top.
    #[test]
    fn a_tall_document_keeps_its_place() {
        use super::anchored_offset_in;
        let view = size(px(400.0), px(300.0));
        let content = size(px(400.0), px(3000.0));
        let offset = point(px(0.0), px(-1500.0));
        let anchor = point(px(200.0), px(150.0));
        let after = anchored_offset_in(offset, view, content, anchor, (1.2, 1.2));
        let line_before = 150.0 + 1500.0;
        let line_after = (150.0 - f32::from(after.y)) / 1.2;
        assert!((line_before - line_after).abs() < 0.5, "{line_before} against {line_after}");
        assert!(f32::from(after.y) < -1500.0, "still far down: {after:?}");
    }
}

#[cfg(test)]
mod zoom_fit_tests {
    // Named, not `gpui::*`: the glob brings gpui's own `test` attribute in,
    // and `#[gpui::test]` below then expands into itself.
    use gpui::prelude::*;
    use gpui::{
        div, img, px, Bounds, Context, ImageSource, ObjectFit, Pixels, Render, RenderImage, TestAppContext,
        VisualTestContext, Window,
    };
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    struct Probe {
        zoom: f32,
        picture: Arc<RenderImage>,
        seen: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    }

    impl Render for Probe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            // The picture as `fitted_picture` gives it, held in a box that
            // reports where it was laid out.
            let picture = div()
                .size_full()
                .flex()
                .on_children_prepainted(move |bounds, _, _| *seen.borrow_mut() = bounds)
                .child(img(ImageSource::Render(self.picture.clone())).size_full().object_fit(ObjectFit::Contain))
                .into_any_element();
            // The frame as `zoom_frame` lays it: over a holder, scrolling.
            div().size(px(800.0)).h(px(600.0)).flex().flex_col().child(
                div().relative().flex_1().w_full().min_h(px(0.0)).child(
                    div()
                        .id("frame")
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .overflow_scroll()
                        .child(super::zoomed_content(self.zoom, picture)),
                ),
            )
        }
    }

    fn laid_out(cx: &mut TestAppContext, zoom: f32) -> Bounds<Pixels> {
        let buffer = image::RgbaImage::new(1000, 1000);
        let picture = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let probe_seen = seen.clone();
        let window = cx.add_window(move |_, _| Probe { zoom, picture, seen: probe_seen });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear());
        let bounds = seen.borrow().first().copied().expect("the picture was not laid out");
        bounds
    }

    // A square picture in an 800 x 600 view: at 100% the picture's box is the
    // view, at 50% half of it — never taller than the view because the
    // picture is square. The Space preview showed pictures cropped at the
    // bottom, their box as tall as it was wide.
    #[gpui::test]
    fn the_picture_fits_the_view(cx: &mut TestAppContext) {
        for (zoom, width, height) in [(1.0, 800.0, 600.0), (0.5, 400.0, 300.0), (2.0, 1600.0, 1200.0)] {
            let bounds = laid_out(cx, zoom);
            assert_eq!(
                (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                (width, height),
                "at {zoom}"
            );
        }
    }
}

#[cfg(test)]
mod prefetch_tests {
    use super::{neighbours_to_prefetch, prefetchable_image};
    use prime_files_services::fs::listing::FileEntryDto;

    fn paths(found: Vec<(usize, String)>) -> Vec<String> {
        found.into_iter().map(|(_, path)| path).collect()
    }

    /// A listing entry with only the fields the prefetch reads.
    fn entry(path: &str, kind: &str) -> FileEntryDto {
        FileEntryDto {
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            path: path.to_string(),
            kind: kind.to_string(),
            size: 0,
            modified: 0,
            created: 0,
            attributes: 0,
        }
    }

    // The photos next to a row are asked for nearest first, wrapping at the
    // ends; folders, text and formats the fitted preview does not decode are
    // left alone.
    #[test]
    fn neighbours_are_the_photos_around_the_row() {
        let entries = vec![
            entry("/f/a.png", "file"),
            entry("/f/b.txt", "file"),
            entry("/f/c.jpg", "file"),
            entry("/f/d", "dir"),
            entry("/f/e.webp", "file"),
            entry("/f/f.gif", "file"),
        ];
        assert_eq!(paths(neighbours_to_prefetch(&entries, 2, true)), vec!["/f/e.webp", "/f/a.png"]);
        // Wrapping: the last photo's neighbours are the first ones.
        assert_eq!(paths(neighbours_to_prefetch(&entries, 4, true)), vec!["/f/a.png", "/f/c.jpg"]);
        // Without continuous scrolling the listing has ends; a photo across one
        // is not reachable, so it is not prefetched.
        assert_eq!(paths(neighbours_to_prefetch(&entries, 0, false)), vec!["/f/c.jpg"]);
        // Two photos: +-2 lands back on the active one, which is left out.
        let two = vec![entry("/f/a.jpg", "file"), entry("/f/b.jpg", "file")];
        assert_eq!(paths(neighbours_to_prefetch(&two, 0, true)), vec!["/f/b.jpg"]);
        // A single row has nothing to prefetch.
        assert_eq!(paths(neighbours_to_prefetch(&entries[..1], 0, true)), Vec::<String>::new());
    }

    #[test]
    fn only_the_formats_the_fitted_preview_decodes() {
        for path in ["a.png", "a.JPG", "a.jpeg", "a.bmp", "a.webp"] {
            assert!(prefetchable_image(path), "{path}");
        }
        for path in ["a.gif", "a.svg", "a.txt", "a.mp4", "a"] {
            assert!(!prefetchable_image(path), "{path}");
        }
    }
}
