//! Native, non-modal Prime Drop panel. Session selection is separate from
//! transport discovery. No sample peers or manufactured progress in this view.
use gpui::*;
use gpui::prelude::*;
use prime_files_core::prime_drop::{DropState, Visibility, DropPresentation, DropEvent, DropCommand};
use prime_files_ui::theme::theme;
use prime_files_services::nearby_provider::{self, NativeCommandSink, NativeDropConfig};
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::OnceLock, time::{Duration, Instant}};

thread_local! {
    static SESSION: Rc<RefCell<DropState>> = Rc::new(RefCell::new(DropState::default()));
    static OPEN: RefCell<Option<WindowHandle<PrimeDropWindow>>> = const { RefCell::new(None) };
    static LOCAL_DRAG: RefCell<Option<Vec<PathBuf>>> = const { RefCell::new(None) };
}
/// In-app Linux drag only, while the native Drop window is actually open.
pub(crate) fn start_local_drag(paths: Vec<PathBuf>, cx: &mut App) -> bool {
    if paths.is_empty() { return false; }
    let Some(handle) = OPEN.with(|o| *o.borrow()) else { return false };
    if handle.read(cx).is_err() { return false; }
    LOCAL_DRAG.with(|drag| *drag.borrow_mut() = Some(paths));
    true
}
pub(crate) fn cancel_local_drag() {
    LOCAL_DRAG.with(|drag| { drag.borrow_mut().take(); });
}
fn in_send_area(p: Point<Pixels>) -> bool {
    p.x >= px(20.) && p.x <= px(412.) && p.y >= px(309.) && p.y <= px(388.)
}
/// Mouse released from the originating explorer pane. Match screen coordinates
/// to the actual movable Drop window, then enqueue without moving originals.
pub(crate) fn finish_local_drag(position: Point<Pixels>, source: &Window, cx: &mut App) -> bool {
    let Some(paths) = LOCAL_DRAG.with(|drag| drag.borrow_mut().take()) else { return false };
    let Some(handle) = OPEN.with(|o| *o.borrow()) else { return false };
    let screen = source.inner_window_bounds().get_bounds().origin + position;
    handle.update(cx, |view, window, cx| {
        let local = screen - window.inner_window_bounds().get_bounds().origin;
        if !in_send_area(local) { return false; }
        view.state.borrow_mut().add_paths(paths, now()); view.queue_open=true; cx.notify(); true
    }).unwrap_or(false)
}

// A thin UI adapter for the existing native transport, matching Ferry's
// Peers/Offer/Receiving/Progress/Finished event vocabulary. No provider is
// registered by a preview; the panel stays truthful and can queue files.
thread_local! {
    static PRESENTATION: Rc<RefCell<DropPresentation>> = Rc::new(RefCell::new(DropPresentation::default()));
    static COMMANDS: RefCell<Option<NativeCommandSink>> = const { RefCell::new(None) };
    static INCOMING: RefCell<Option<WindowHandle<IncomingView>>> = const { RefCell::new(None) };
    static RECEIVING: RefCell<Option<WindowHandle<ReceivingView>>> = const { RefCell::new(None) };
    static RECEIVED_POPUP: RefCell<Option<u64>> = const { RefCell::new(None) };
}
pub(crate) fn transfer_busy(_cx:&App)->bool {
    PRESENTATION.with(|p| {let p=p.borrow();p.offer.is_some()
        || p.sending.as_ref().is_some_and(|t|t.finished.is_none())
        || p.receiving.as_ref().is_some_and(|t|t.finished.is_none())})
}
fn connected() -> bool { COMMANDS.with(|s| s.borrow().as_ref().is_some_and(|tx|!tx.is_closed())) }
fn command(value:DropCommand) -> bool {
    COMMANDS.with(|s| s.borrow().as_ref().is_some_and(|tx|tx.try_send(value)))
}
/// Install the actual transport's event/command link. The transport owns all
/// sharing actions and returns evidence; this view must never invent peers.
pub fn connect_provider(commands:NativeCommandSink, events:async_channel::Receiver<DropEvent>, cx:&mut App) {
    COMMANDS.with(|s|*s.borrow_mut()=Some(commands));
    cx.spawn(async move |cx| {
        while let Ok(event)=events.recv().await {
            let updated=cx.update(|cx| {
                if matches!(event,DropEvent::VisibilityEnded){SESSION.with(|state|state.borrow_mut().end_visibility());}
                if matches!(event,DropEvent::ProviderSessionStarted){RECEIVED_POPUP.with(|s|*s.borrow_mut()=None);}
                PRESENTATION.with(|p|p.borrow_mut().apply(event));
                refresh_receipt_views(cx);
            });
            if updated.is_err(){return;}
        }
        let _=cx.update(|cx| {
            COMMANDS.with(|s|s.borrow_mut().take());
            PRESENTATION.with(|p|p.borrow_mut().apply(DropEvent::Disconnected));
            refresh_receipt_views(cx);
        });
    }).detach();
}
/// Connect the production provider to the native UI. It stays socket-free
/// until the user switches the droplet on.
pub fn initialize_native_provider(cx:&mut App){
    let data=prime_files_core::config::paths::data_dir();
    let name=std::env::var("COMPUTERNAME").or_else(|_|std::env::var("HOSTNAME")).ok()
        .filter(|s|!s.is_empty()).or_else(||std::fs::read_to_string("/etc/hostname").ok().map(|s|s.trim().to_string()).filter(|s|!s.is_empty()))
        .unwrap_or_else(||"This Machine".into());
    let home=dirs::home_dir().unwrap_or_else(||data.clone());
    let mut cfg=NativeDropConfig{name,os:std::env::consts::OS.into(),state_dir:data.join("prime-drop"),
        inbox:dirs::download_dir().unwrap_or_else(||home.join("Downloads")),discovery:true,local_only:false};
    // Debug-only, deliberately isolated transport proof. Release builds have
    // no environment-based fallback or substitute discovery path.
    #[cfg(debug_assertions)]
    if std::env::var_os("PRIME_FILES_DROP_PROOF_LOCALHOST").is_some(){
        cfg.local_only=true;cfg.discovery=false;cfg.inbox=data.join("prime-drop-proof-inbox");
    }
    match nearby_provider::start(cfg){
        Ok(link)=>connect_provider(link.commands,link.events,cx),
        Err(error)=>PRESENTATION.with(|p|p.borrow_mut().apply(DropEvent::ProviderProblem(error.to_string()))),
    }
}
fn receipt_window_options(w:f32,h:f32,cx:&App)->WindowOptions {
    WindowOptions{window_bounds:Some(WindowBounds::centered(size(px(w),px(h)),cx)),titlebar:None,
        focus:true,show:true,kind:WindowKind::Floating,is_movable:true,is_resizable:false,is_minimizable:false,
        window_background:WindowBackgroundAppearance::Blurred,window_decorations:Some(WindowDecorations::Client),
        ..Default::default()}
}
fn refresh_receipt_views(cx:&mut App) {
    if let Some(handle)=OPEN.with(|o|*o.borrow()){let _=handle.update(cx,|_,_,cx|cx.notify());}
    let (offer,receiving)=PRESENTATION.with(|p|{let p=p.borrow();(p.offer.clone(),p.receiving.clone())});
    let existing=INCOMING.with(|s|*s.borrow());
    if offer.is_some() {
        if !existing.is_some_and(|h|h.update(cx,|_,_,cx|cx.notify()).is_ok()) {
            if let Ok(h)=cx.open_window(receipt_window_options(404.,208.,cx),|window,cx|{window.set_window_title("Prime Drop · Incoming");cx.new(|_|IncomingView)}) {
                INCOMING.with(|s|*s.borrow_mut()=Some(h));
            }
        }
    }else if let Some(h)=existing{let _=h.update(cx,|_,w,_|w.remove_window());INCOMING.with(|s|*s.borrow_mut()=None);}
    if let Some(receipt)=receiving {
        let previous=RECEIVING.with(|s|*s.borrow());
        let shown=RECEIVED_POPUP.with(|s|*s.borrow());
        if shown!=Some(receipt.transfer) {
            if let Some(h)=previous{let _=h.update(cx,|_,w,_|w.remove_window());}
            if let Ok(h)=cx.open_window(receipt_window_options(324.,108.,cx),|window,cx|{window.set_window_title("Prime Drop · Receiving");cx.new(|_|ReceivingView)}) {
                RECEIVED_POPUP.with(|s|*s.borrow_mut()=Some(receipt.transfer));
                RECEIVING.with(|s|*s.borrow_mut()=Some(h));
            }
        }else if let Some(h)=previous {let _=h.update(cx,|_,_,cx|cx.notify());}
    }else if let Some(h)=RECEIVING.with(|s|*s.borrow()){
        let _=h.update(cx,|_,w,_|w.remove_window());
        RECEIVING.with(|s|*s.borrow_mut()=None);
    }
}
fn ring(pct:Option<u8>,diameter:f32)->Div {
    div().size(px(diameter)).relative().flex().items_center().justify_center()
        .child(canvas(|_,_,_|(),move |bounds,_,window,_|{
            let center=bounds.center(); let radius=diameter/2.-2.;
            let stroke=|fraction:f32|->Option<Path<Pixels>>{
                if fraction<=0.{return None;}
                let mut p=PathBuilder::stroke(px(2.5));
                let pieces=(64.*fraction).ceil().max(1.) as usize;
                for i in 0..=pieces {
                    let a=-std::f32::consts::FRAC_PI_2+std::f32::consts::TAU*fraction*(i as f32/pieces as f32);
                    let point=point(center.x+px(radius*a.cos()),center.y+px(radius*a.sin()));
                    if i==0{p.move_to(point);}else{p.line_to(point);}
                }
                p.build().ok()
            };
            if let Some(track)=stroke(1.){window.paint_path(track,rgba(0x7896B747));}
            if let Some(pct)=pct {if let Some(arc)=stroke(f32::from(pct)/100.){window.paint_path(arc,rgb(theme::accent()));}}
        }).absolute().size_full())
        .child(label(pct.map_or_else(||"…".to_string(),|p|format!("{p}%")),if diameter<40.{9.3}else{12.},0xF0F8FF).font_weight(FontWeight::SEMIBOLD))
}
fn names_text(names:&[String])->String {
    match names { []=>"Files".into(), [name]=>name.clone(), [name,rest @ ..]=>format!("{name} +{} more",rest.len()) }
}
fn bytes_text(bytes:u64)->String{
    if bytes<1024 {format!("{bytes} B")}else if bytes<1024*1024 {format!("{:.1} KB",bytes as f64/1024.)}else if bytes<1024*1024*1024{format!("{:.1} MB",bytes as f64/(1024.*1024.))}else{format!("{:.1} GB",bytes as f64/(1024.*1024.*1024.))}
}
struct IncomingView;
impl Render for IncomingView {
    fn render(&mut self,_window:&mut Window,_cx:&mut Context<Self>)->impl IntoElement {
        let offer=PRESENTATION.with(|s|s.borrow().offer.clone());
        let mut root=div().size_full().relative().rounded(px(13.)).border_1().border_color(rgba(0x8AB2DFA6)).bg(surface()).font_family("DejaVu Sans");
        if let Some(o)=offer{
            let id=o.id;
            root=root.child(place(20.,18.,48.,56.).child(img("prime-drop/on.png").size_full()))
                .child(place(79.,20.,300.,44.).flex().flex_col().child(label("Incoming file",18.,0xEEF6FF).font_weight(FontWeight::BOLD)).child(label(format!("{} · {}",o.from_name,if o.verification.is_some(){"Quick Share"}else{"Prime Drop"}),11.,0x9BAFC7)).on_mouse_down(MouseButton::Left,|_,window,_|window.start_window_move()))
                .child(card(20.,86.,364.,50.).flex().items_center().px(px(12.)).gap(px(12.)).child(icon("icons/file.svg",0x9FCAEF,22.))
                    .child(div().flex().flex_col().min_w(px(0.)).child(label(names_text(&o.names),12.,0xEEF6FF).text_ellipsis().overflow_hidden().whitespace_nowrap()).child(label(if let Some(pin)=o.verification.as_ref(){format!("{} · Match PIN {pin}",bytes_text(o.total_bytes))}else{bytes_text(o.total_bytes)},10.5,0x9BAFC7))))
                .child(place(20.,153.,174.,34.).id("drop-decline").rounded(px(10.)).bg(rgba(0xFFFFFF11)).cursor_pointer().flex().items_center().justify_center().child(label("Decline",12.,0xCAD7E8)).on_click(move|_,_,_|{command(DropCommand::Decline(id));}))
                .child(place(210.,153.,174.,34.).id("drop-accept").rounded(px(10.)).bg(linear_gradient(90.,linear_color_stop(rgb(0x6F4ED8),0.),linear_color_stop(rgb(0x287EAE),1.))).cursor_pointer().flex().items_center().justify_center().child(label("Accept",12.,0xFFFFFF)).on_click(move|_,_,_|{command(DropCommand::Accept(id));}));
        }
        root
    }
}
struct ReceivingView;
impl Render for ReceivingView {
    fn render(&mut self,_window:&mut Window,_cx:&mut Context<Self>)->impl IntoElement {
        let receipt=PRESENTATION.with(|p|p.borrow().receiving.clone());
        let mut root=div().size_full().relative().rounded(px(13.)).border_1().border_color(rgba(0x8AB2DFA6)).bg(surface()).font_family("DejaVu Sans");
        if let Some(t)=receipt{
            let title=match t.finished{None=>"Receiving",Some(true)=>"Received",Some(false)=>"Transfer failed"};
            root=root.child(place(18.,26.,54.,54.).child(ring(t.percent(),54.)))
                .child(place(88.,18.,211.,69.).flex().flex_col().gap(px(4.)).child(label(title,15.5,0xEEF6FF).font_weight(FontWeight::BOLD)).child(label(names_text(&t.names),12.,0xEEF6FF).text_ellipsis().overflow_hidden().whitespace_nowrap()).child(label(t.peer_name,10.3,0x9BAFC7)).on_mouse_down(MouseButton::Left,|_,window,_|window.start_window_move()))
                .child(place(294.,10.,22.,22.).id("receiving-hide").cursor_pointer().flex().items_center().justify_center().child(icon("icons/close.svg",0xB3C3D6,12.)).on_click(|_,w,_|w.remove_window()));
        }
        root
    }
}

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

pub fn open(paths: Vec<PathBuf>, parent: &Window, cx: &mut App) {
    let state = SESSION.with(Clone::clone);
    {
        let mut s = state.borrow_mut();
        s.tick(now(), false);
        s.add_paths(paths, now());
        s.show(now());
    }
    if let Some(handle) = OPEN.with(|o| *o.borrow()) {
        if handle.update(cx, |_, window, cx| { window.activate_window(); cx.notify(); }).is_ok() {
            return;
        }
    }
    let parent_bounds = parent.window_bounds().get_bounds();
    let origin = point(parent_bounds.origin.x + parent_bounds.size.width - px(452.0),
                       parent_bounds.origin.y + px(72.0));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size(px(432.0), px(432.0))))),
        titlebar: None,
        focus: true, show: true, kind: WindowKind::Floating,
        is_movable: true, is_resizable: false, is_minimizable: false,
        window_background: WindowBackgroundAppearance::Blurred,
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    match cx.open_window(options, |window, cx| {
        window.set_window_title("Prime Drop");
        cx.new(|cx| PrimeDropWindow::new(state, window, cx))
    }) {
        Ok(handle) => OPEN.with(|o| *o.borrow_mut() = Some(handle)),
        Err(error) => tracing::warn!("could not open Prime Drop: {error}"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Guide { AirDrop, QuickShare }

struct PrimeDropWindow {
    state: Rc<RefCell<DropState>>,
    timer_menu: bool,
    guide: Option<Guide>,
    queue_open: bool,
    choosing: bool,
}
impl PrimeDropWindow {
    fn new(state: Rc<RefCell<DropState>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // One low-frequency tick, no redraw unless visibility changes.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this.update_in(cx, |this, window, cx| {
                    let mut state = this.state.borrow_mut();
                    let was_enabled = state.enabled();
                    state.tick(now(), this.choosing || cx.has_active_drag() || LOCAL_DRAG.with(|d| d.borrow().is_some()));
                    if !state.visible() { window.remove_window(); return false; }
                    if was_enabled != state.enabled() { cx.notify(); }
                    true
                }).unwrap_or(false);
                if !keep { break; }
            }
        }).detach();
        Self { state, timer_menu: false, guide: None, queue_open: false, choosing: false }
    }
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing { return; }
        self.choosing = true;
        let selected = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Add to Prime Drop".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let selected = selected.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.choosing = false;
                if let Ok(Ok(Some(paths))) = selected { this.state.borrow_mut().add_paths(paths, now()); }
                this.state.borrow_mut().touch(now());
                cx.notify();
            });
        }).detach();
    }
    fn hide(&mut self, window: &mut Window) {
        self.state.borrow_mut().hide();
        cancel_local_drag();
        window.remove_window();
    }
}

fn place(x: f32, y: f32, w: f32, h: f32) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
}
fn label(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div().text_size(px(size)).text_color(rgb(color)).child(text.into())
}
fn border() -> Rgba { rgba(0x8AA4C830) }
fn surface() -> Background {
    rgba(theme::window_surface(theme::bg_secondary())).into()
}
fn card(x: f32, y: f32, w: f32, h: f32) -> Div {
    place(x,y,w,h).rounded(px(13.0)).border_1().border_color(border()).bg(rgba(0x0F1A2B88))
}
fn icon(path: &'static str, color: u32, size: f32) -> Svg {
    svg().path(path).size(px(size)).text_color(rgb(color))
}
impl Render for PrimeDropWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.borrow();
        let enabled = state.enabled();
        let duration = state.duration();
        let queued = state.paths().to_vec();
        drop(state);
        let count = queued.len();
        let (peers, sending, problem, mobile_status) = PRESENTATION.with(|p| { let p=p.borrow(); (p.peers.clone(),p.sending.clone(),p.problem.clone(),p.mobile_status.clone()) });
        let sending_active = sending.as_ref().filter(|t|t.finished.is_none());
        let queue_open = self.queue_open && count > 0;
        let queue_h = 39.0 + 29.0 * count.min(3) as f32;
        let queue_y = 303.0 - queue_h;
        let fg = 0xEEF6FF;
        let sub = 0x9BAFC7;
        let accent = theme::accent();
        let title = place(80.,10.,298.,55.).flex().flex_col().justify_center()
            .child(label("Prime Drop",20.,fg).font_weight(FontWeight::BOLD))
            .child(label(if enabled {"Share with nearby devices"} else {"Prime Drop is off"},10.8,sub))
            .on_mouse_down(MouseButton::Left, cx.listener(|this,_,window,_| { this.state.borrow_mut().touch(now()); window.start_window_move(); }));
        let visibility = card(20.,96.,392.,39.).id("prime-drop-visibility").cursor_pointer().flex().items_center().px(px(11.)).gap(px(8.))
            .child(div().size(px(9.)).rounded_full().bg(rgb(if enabled {0x68D7BE} else {0x748599})))
            .child(label("Visibility",11.,0xB6C5D8)).child(div().flex_1())
            .child(label(if enabled {"Nearby devices"} else {"Off"},10.8,fg))
            .when(enabled,|d| d.child(icon("icons/chevron-down.svg",sub,12.)))
            .on_click(cx.listener(|this,_,_,cx|{ this.timer_menu = !this.timer_menu; this.guide=None; this.state.borrow_mut().touch(now()); cx.notify(); }));
        let empty = card(20.,173.,392.,120.)
            .child(place(186.,23.,24.,24.).child(icon("icons/wifi.svg",sub,24.)))
            .child(place(10.,50.,372.,20.).flex().items_center().justify_center().child(label(if enabled {"No devices available"} else {"Prime Drop is off"},11.8,0xA4B6CA).font_weight(FontWeight::SEMIBOLD)))
            .child(place(10.,68.,372.,20.).flex().items_center().justify_center().child(label(if let Some(problem)=problem.as_ref(){problem.clone()}else if enabled && !connected() {"Native sharing provider not connected".into()} else if enabled {mobile_status.clone().unwrap_or_else(||"Waiting for nearby devices".into())} else {"Click the droplet to start sharing".into()},10.2,0x8597AF).text_ellipsis().overflow_hidden().whitespace_nowrap()));
        let devices = if enabled && !peers.is_empty() {
            place(20.,173.,392.,120.).id("prime-drop-peers").overflow_y_scroll().flex().flex_col().gap(px(8.)).children(peers.iter().enumerate().map(|(i,peer)| {
                let id=peer.id.clone(); let paths=queued.clone();
                let receipt = sending.as_ref().filter(|t|t.peer_id==id);
                let active=sending_active.is_some();
                div().id(("prime-drop-peer",i)).h(px(56.)).flex_shrink_0().rounded(px(14.)).bg(rgba(0xFFFFFF0E)).border_1().border_color(border()).px(px(10.)).flex().items_center().gap(px(12.)).cursor_pointer()
                    .child(div().size(px(40.)).rounded(px(12.)).bg(rgba(0x87CFFD1A)).flex().items_center().justify_center().child(icon("icons/app-window.svg",0x9ACFFA,22.)))
                    .child(div().flex_1().flex().flex_col().child(label(peer.name.clone(),12.8,fg).font_weight(FontWeight::SEMIBOLD)).child(label(if let Some(t)=receipt{format!("{} · {}",peer.transport,match t.finished{None=>"Sending",Some(true)=>"Sent",Some(false)=>"Failed"})}else{peer.transport.clone()},10.2,sub)))
                    .child(if let Some(t)=receipt{ring(t.percent(),36.)}else{div().size(px(7.)).rounded_full().bg(rgb(0x69CFB3))})
                    .on_click(move |_,_,_| { if !paths.is_empty()&&!active{ command(DropCommand::Send{peer_id:id.clone(),paths:paths.clone()}); } })
            })).into_any_element()
        }else{empty.into_any_element()};
        let area = place(20.,309.,392.,79.).id("prime-drop-send-area")
            .when(!enabled && count==0, |d|d.opacity(0.4))
            .child(place(0.,0.,392.,79.).child(img("prime-drop/send-border.png").size_full()))
            .drag_over::<ExternalPaths>(|style,_,window,_| { window.set_file_drop_effect(FileDropEffect::Copy); style.bg(rgb(0x243B58)) })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.state.borrow_mut().add_paths(paths.paths().iter().cloned(),now());
                this.queue_open=true; cx.notify();
            }))
            .child(place(18.,20.,38.,38.).flex().items_center().justify_center().child(icon("icons/prime-drop-folder.svg",0xA4C5F3,34.)))
            .child(place(67.,11.,198.,44.).flex().flex_col().justify_center()
                .child(label(if let Some(t)=sending_active {format!("Sending {} files",t.names.len())} else if count==0 {"Drop files here".to_string()} else if count==1 {"1 file ready".to_string()} else {format!("{count} files ready")},12.4,fg).font_weight(FontWeight::SEMIBOLD))
                .child(label(if let Some(t)=sending_active {if let Some(pin)=t.pin.as_ref(){format!("Match PIN {pin}")}else{format!("To {}",t.peer_name)}} else if count==0 {"or choose what to share".into()} else {"Choose a nearby device".into()},10.3,sub)))
            .when(sending_active.is_none(),|d|d.child(place(275.,22.,101.,34.).id("prime-drop-add").rounded(px(10.)).border_1().border_color(rgba(0xB2BAFF59))
                .bg(linear_gradient(90.,linear_color_stop(rgb(0x6F4ED8),0.),linear_color_stop(rgb(if accent == theme::palette_accent() {0x287EAE} else {accent}),1.)))
                .flex().items_center().justify_center().cursor_pointer()
                .child(label(if count==0 {"Choose files"} else {"Add files"},10.7,0xFFFFFF).font_weight(FontWeight::SEMIBOLD))
                .on_click(cx.listener(|this,_,window,cx|this.choose(window,cx)))))
            .when_some(sending_active,|d,t|d.child(place(342.,14.,48.,48.).child(ring(t.percent(),48.))));
        let footer = card(15.,394.,96.,30.).id("prime-drop-connect").flex().items_center().px(px(10.)).gap(px(8.)).cursor_pointer()
            .child(icon("icons/wifi.svg",0x9DC3E7,15.)).child(label("Connect",10.7,0xB5C7DE))
            .on_click(cx.listener(|this,_,_,cx| { this.guide=if this.guide.is_some(){None}else{Some(Guide::AirDrop)}; this.timer_menu=false; this.state.borrow_mut().touch(now()); cx.notify(); }));
        let mut root = div().size_full().relative().rounded(px(25.)).border_1().border_color(rgba(0x83AFE093))
            .bg(surface()).font_family("DejaVu Sans").text_color(rgb(fg))
            .on_mouse_move(cx.listener(move |this,event:&MouseMoveEvent,_,cx| {
                this.state.borrow_mut().touch(now());
                let p=event.position;
                let on_area=p.x>=px(20.) && p.x<=px(412.) && p.y>=px(309.) && p.y<=px(388.);
                let on_queue=this.queue_open && p.x>=px(20.) && p.x<=px(296.) && p.y>=px(queue_y) && p.y<px(309.);
                let next=on_area||on_queue;
                if next!=this.queue_open { this.queue_open=next; cx.notify(); }
            }))
            .on_mouse_up(MouseButton::Left,cx.listener(|this,event:&MouseUpEvent,_,cx| {
                if let Some(paths)=LOCAL_DRAG.with(|drag|drag.borrow_mut().take()) {
                    if in_send_area(event.position) { this.state.borrow_mut().add_paths(paths,now()); this.queue_open=true; cx.notify(); }
                }
            }))
            .child(place(20.,18.,48.,56.).id("prime-drop-power").cursor_pointer().flex().items_center().justify_center()
                .child(img(if enabled {"prime-drop/on.png"} else {"prime-drop/off.png"}).w(px(48.)).h(px(56.)))
                .on_click(cx.listener(|this,_,_,cx| { let mut s=this.state.borrow_mut(); let on=!s.enabled(); let sent=command(DropCommand::Visibility(if on{Some(s.duration())}else{None})); s.set_enabled(on && sent,now()); cx.notify(); })))
            .child(title)
            .child(place(393.,16.,26.,26.).id("prime-drop-close").rounded_full().bg(rgba(0xFFFFFF0B)).cursor_pointer().flex().items_center().justify_center()
                .child(icon("icons/close.svg",0xB3C3D6,12.)).on_click(cx.listener(|this,_,window,_|this.hide(window))))
            .child(place(20.,83.,392.,1.).bg(rgba(0xD1E0FD20)))
            .child(visibility)
            .child(place(21.,145.,250.,22.).flex().items_center().child(label("Nearby devices",11.6,0xCBD8E6).font_weight(FontWeight::SEMIBOLD)))
            .child(place(379.,146.,22.,22.).id("prime-drop-refresh").cursor_pointer().flex().items_center().justify_center().child(icon("icons/refresh-cw.svg",0x83CDE5,15.)).on_click(|_,_,_|{command(DropCommand::Refresh);}))
            .child(devices).child(area).child(footer);
        if self.timer_menu {
            let mut menu = card(255.,139.,157.,125.).bg(rgb(0x22344A)).p(px(8.)).flex().flex_col().gap(px(2.))
                .child(label("Keep on",10.4,0x9FB6CE).px(px(4.)));
            for v in [Visibility::Seconds30, Visibility::Minutes10, Visibility::Always] {
                menu=menu.child(div().id(("prime-drop-duration",v as usize)).h(px(27.)).rounded(px(6.)).px(px(10.)).flex().items_center().cursor_pointer()
                    .when(v==duration,|d|d.bg(rgba(0x5379A4A6))).hover(|d|d.bg(rgb(0x314B65)))
                    .child(label(v.label(),11.3,fg)).child(div().flex_1())
                    .when(v==duration,|d|d.child(icon("icons/check.svg",0xA5F0DF,13.)))
                    .on_click(cx.listener(move |this,_,_,cx| { let mut state=this.state.borrow_mut(); state.set_duration(v,now()); if state.enabled(){command(DropCommand::Visibility(Some(v)));} this.timer_menu=false; cx.notify(); })));
            }
            root=root.child(menu);
        }
        if queue_open {
            let rows=queued.iter().enumerate().map(|(i,p)| {
                let filename=p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
                div().h(px(26.)).flex_shrink_0().rounded(px(6.)).bg(rgba(0x111E31AA)).px(px(8.)).flex().items_center().gap(px(8.))
                    .child(icon("icons/file.svg",0xA4C5EE,13.)).child(label(filename,10.5,fg).flex_1().overflow_hidden().text_ellipsis().whitespace_nowrap())
                    .child(div().id(("prime-drop-remove",i)).cursor_pointer().size(px(20.)).flex().items_center().justify_center().child(icon("icons/close.svg",sub,11.))
                        .on_click(cx.listener(move |this,_,_,cx| { this.state.borrow_mut().remove(i,now()); cx.notify(); })))
            }).collect::<Vec<_>>();
            root=root.child(card(20.,queue_y,276.,queue_h).bg(rgb(0x22344A)).p(px(10.)).flex().flex_col().gap(px(3.))
                .child(label(format!("Queued files · {count}"),11.4,fg).font_weight(FontWeight::SEMIBOLD))
                .child(div().id("prime-drop-queue-list").flex_1().overflow_y_scroll().flex().flex_col().gap(px(3.)).children(rows)));
        }
        if let Some(guide)=self.guide {
            let mut tabs=div().flex().gap(px(2.)).h(px(29.)).rounded(px(9.)).bg(rgb(0x111C2E)).p(px(2.));
            for (i,g,name) in [(0,Guide::AirDrop,"AirDrop"),(1,Guide::QuickShare,"Quick Share")] {
                tabs=tabs.child(div().id(("prime-drop-guide-tab",i as usize)).flex_1().rounded(px(7.)).flex().items_center().justify_center().cursor_pointer()
                    .when(guide==g,|d|d.bg(rgba(0x56749E88))).child(label(name,10.5,if guide==g {fg}else{sub}))
                    .on_click(cx.listener(move |this,_,_,cx| { this.guide=Some(g); cx.notify(); })));
            }
            let is_air=guide==Guide::AirDrop;
            let header=div().flex().items_center().gap(px(12.)).child(div().size(px(40.)).rounded(px(13.)).bg(rgb(if is_air{0x3678CC}else{0xC8DDFF})).flex().items_center().justify_center()
                .child(img(if is_air {"prime-drop/airdrop.png"} else {"prime-drop/quick-share.png"}).size(px(24.))))
                .child(div().flex().flex_col().child(label(if is_air {"AirDrop"} else {"Quick Share"},13.,fg).font_weight(FontWeight::SEMIBOLD)).child(label(if is_air {"On your iPhone"} else {"On Android"},10.6,sub)));
            let mut instructions=div().rounded(px(11.)).border_1().border_color(border()).bg(rgb(0x101A28)).flex().flex_col().p(px(6.)).gap(px(2.));
            if is_air {
                for (i,line) in ["Receiving Off","Contacts Only","Everyone for 10 Minutes"].iter().enumerate() {
                    instructions=instructions.child(label(*line,10.5,fg).px(px(8.)).py(px(3.)).when(i==2,|d|d.bg(rgba(0x41689160)).rounded(px(6.))));
                }
            } else {
                instructions=instructions.child(label("Receive",11.8,fg).text_center().py(px(8.)).rounded(px(7.)).bg(rgba(0x41689180)))
                    .child(label("Keep this screen open",10.2,sub).text_center().py(px(6.)));
            }
            root=root.child(card(20.,152.,244.,230.).bg(rgb(0x1E2F44)).p(px(12.)).flex().flex_col().gap(px(8.)).child(tabs).child(header)
                .child(label(if is_air {"Open Control Centre and tap AirDrop"} else {"Open Quick Settings and tap Quick Share"},10.2,0xB1C4DA))
                .child(instructions).child(label(if is_air{"AirDrop adapter not qualified".into()}else{mobile_status.clone().unwrap_or_else(nearby_provider::quickshare_availability)},9.4,0x8EA8C5).text_center().overflow_hidden().text_ellipsis().whitespace_nowrap()));
        }
        root
    }
}

