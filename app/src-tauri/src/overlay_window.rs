use std::sync::{LazyLock, Mutex};
use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Room for a wrapped reward name, the value row, a badge row and the set row at a slip's foot.
/// The window hangs below the game's reward cards, so its extra height never covers them.
const OVERLAY_HEIGHT: f32 = 180.0 / 1080.0;

/// Place the overlay directly under the game's reward cards.
///
/// The rectangle comes from `reward_ocr`'s calibrated card block rather than from proportions
/// invented here, so the overlay is exactly as wide as the cards and starts just below the
/// player-name row. It used to be 75% of the screen wide at 56% of the height, which on a 1080p
/// screen made it 1440px against the cards' 966 and put it ~75px too low, with columns that lined
/// up with nothing.
///
/// `cards` is how many the screen is showing, because the game centres the block on that count:
/// a three-player squad's cards sit half a pitch right of a four-player squad's. Same reason the
/// reader takes it, and the same source, so the strip and the crops can never disagree.
///
/// The block is measured against window *height* and centred horizontally, which is how Warframe
/// scales its HUD. At 16:9 that is indistinguishable from fractions of width, which is why this was
/// width-based for so long. At 16:10 (a Steam Deck's 1280x800) the two disagree by up to 36px
/// on a 178px card, enough to cut a title in half.
///
/// No clamp on the width: the point is to track the cards, and a clamp is what would break that.
pub fn reward_overlay_geometry(
    screen_width: u32,
    screen_height: u32,
    screen_x: i32,
    screen_y: i32,
    cards: usize,
) -> OverlayGeometry {
    let fraction = |value: f32, of: u32| f64::from(value) * f64::from(of);
    let width = f64::from(crate::reward_ocr::card_block_width(cards, screen_height)).round() as u32;
    let height = (f64::from(OVERLAY_HEIGHT) * f64::from(screen_height)).round() as u32;
    let x = screen_x
        + i32::try_from(
            f64::from(crate::reward_ocr::card_block_left(
                cards,
                screen_width,
                screen_height,
            ))
            .round() as i64,
        )
        .unwrap_or_default();
    let y = screen_y
        + i32::try_from(
            fraction(crate::reward_ocr::CARD_BLOCK_BOTTOM, screen_height).round() as i64,
        )
        .unwrap_or_default();
    OverlayGeometry {
        x,
        y,
        width,
        height,
    }
}

fn overlay_geometry(
    window: &WebviewWindow,
    cards: usize,
    game_rect: Option<WindowRect>,
) -> tauri::Result<Option<OverlayGeometry>> {
    let monitor = if game_rect.is_none() {
        window
            .primary_monitor()?
            .or(window.current_monitor()?)
            .or_else(|| window.available_monitors().ok()?.into_iter().next())
    } else {
        None
    };
    Ok(game_rect
        .map(|rect| reward_overlay_geometry(rect.width, rect.height, rect.x, rect.y, cards))
        .or_else(|| {
            monitor.map(|monitor| {
                let size = monitor.size();
                let position = monitor.position();
                reward_overlay_geometry(size.width, size.height, position.x, position.y, cards)
            })
        }))
}

/// The kiosk overlay's rectangle: the game window, all of it.
///
/// The reward strip spans only the card block because its columns line up with cards that never
/// move. The kiosk chips ride a scrolling grid, so they have to move *inside* the overlay window
/// rather than have the window moved under them, which only works if the window owns the whole
/// game rect to scroll within.
pub fn kiosk_overlay_geometry(
    screen_width: u32,
    screen_height: u32,
    screen_x: i32,
    screen_y: i32,
) -> OverlayGeometry {
    OverlayGeometry {
        x: screen_x,
        y: screen_y,
        width: screen_width,
        height: screen_height,
    }
}

fn kiosk_geometry_from_sources(
    game_rect: Option<WindowRect>,
    monitor_rect: Option<WindowRect>,
    require_game_rect: bool,
) -> Option<OverlayGeometry> {
    game_rect
        .map(|rect| kiosk_overlay_geometry(rect.width, rect.height, rect.x, rect.y))
        .or_else(|| {
            (!require_game_rect).then(|| {
                monitor_rect
                    .map(|rect| kiosk_overlay_geometry(rect.width, rect.height, rect.x, rect.y))
            })?
        })
}

fn kiosk_geometry(window: &WebviewWindow) -> tauri::Result<Option<OverlayGeometry>> {
    let game_rect = warframe_window_rect_with_origin().map(|(rect, _)| rect);
    let monitor = if game_rect.is_none() {
        window
            .primary_monitor()?
            .or(window.current_monitor()?)
            .or_else(|| window.available_monitors().ok()?.into_iter().next())
            .map(|monitor| {
                let size = monitor.size();
                let position = monitor.position();
                WindowRect {
                    x: position.x,
                    y: position.y,
                    width: size.width,
                    height: size.height,
                }
            })
    } else {
        None
    };
    Ok(kiosk_geometry_from_sources(
        game_rect,
        monitor,
        cfg!(target_os = "linux"),
    ))
}

/// What to tell the player when the game window could not be located.
///
/// On Windows an exclusive-fullscreen game owns the display outright: it is absent from the
/// window enumeration and no window style draws above it, so borderless is the fix.
///
/// On Linux the advice is the same but the reason is different. A native Wayland game is
/// invisible to X11 window enumeration no matter what mode it is in, so the capture path falls
/// back to casting the monitor, which only lines up with the cards when the game fills that
/// monitor. This used to return `None` on every non-Windows platform, so the one user who hit
/// it was told nothing at all.
pub const fn placement_notice(
    exact_window_found: bool,
    session: crate::reward_capture::SessionKind,
) -> Option<&'static str> {
    if exact_window_found {
        return None;
    }
    if cfg!(windows) {
        return Some(
            "Warframe window not found. Set Display Mode to Borderless in the game's options; \
             the overlay cannot draw over exclusive fullscreen.",
        );
    }
    match session {
        crate::reward_capture::SessionKind::Wayland => Some(
            "Warframe window not found. On Wayland the overlay reads the whole monitor, so set \
             Display Mode to Borderless (or Fullscreen) and keep the game on one screen.",
        ),
        crate::reward_capture::SessionKind::X11 => {
            Some("Warframe window not found. Set Display Mode to Borderless in the game's options.")
        }
    }
}

fn configure_reward_overlay(
    window: &WebviewWindow,
    geometry: Option<OverlayGeometry>,
) -> tauri::Result<()> {
    if let Some(geometry) = geometry {
        window.set_size(PhysicalSize::new(geometry.width, geometry.height))?;
        window.set_position(PhysicalPosition::new(geometry.x, geometry.y))?;
    }
    // The three that make this a strip over a game rather than a window: no activation (so clicking
    // nothing steals the game's focus), no hit testing (so the pointer passes through), topmost.
    // On Windows these are exactly `WS_EX_NOACTIVATE`, `WS_EX_TRANSPARENT | WS_EX_LAYERED` and
    // `WS_EX_TOPMOST`; re-asserting topmost on every show is what recovers the z-order after the
    // game has been alt-tabbed back to the front.
    window.set_focusable(false)?;
    window.set_ignore_cursor_events(true)?;
    window.set_always_on_top(true)?;
    // Escape hatch for the one failure this cannot be tested for from here: a WebView2 child HWND
    // under `WS_EX_LAYERED` with no layer attributes is the likeliest way `transparent: true` comes
    // out invisible or black on a real Windows machine. Setting a colour makes the strip opaque,
    // uglier but readable, and costs nothing when unset.
    if std::env::var_os("TENNOSCOPE_OPAQUE_OVERLAY").is_some() {
        window.set_background_color(Some(tauri::window::Color(14, 16, 22, 255)))?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GameRectOrigin {
    X11,
    MatchedCapture,
}

fn warframe_window_rect_with_origin() -> Option<(WindowRect, GameRectOrigin)> {
    use crate::reward_capture::{GameRectSource, x11::X11Capture};
    preferred_game_rect(
        X11Capture::new().game_rect().ok(),
        crate::reward_ocr::latest_matched_rect(),
    )
}

fn preferred_game_rect(
    x11_rect: Option<WindowRect>,
    matched_rect: Option<WindowRect>,
) -> Option<(WindowRect, GameRectOrigin)> {
    x11_rect
        .map(|rect| (rect, GameRectOrigin::X11))
        .or_else(|| matched_rect.map(|rect| (rect, GameRectOrigin::MatchedCapture)))
}

/// Same trio of window styles as the reward strip (click-through, no activation, topmost),
/// sized to the whole game window instead of a card block. See `configure_reward_overlay` for why
/// each of the three is load-bearing.
pub fn configure_kiosk_overlay(window: &WebviewWindow) -> tauri::Result<()> {
    if let Some(geometry) = kiosk_geometry(window)? {
        window.set_size(PhysicalSize::new(geometry.width, geometry.height))?;
        window.set_position(PhysicalPosition::new(geometry.x, geometry.y))?;
    }
    window.set_focusable(false)?;
    window.set_ignore_cursor_events(true)?;
    window.set_always_on_top(true)?;
    if std::env::var_os("TENNOSCOPE_OPAQUE_OVERLAY").is_some() {
        window.set_background_color(Some(tauri::window::Color(14, 16, 22, 255)))?;
    }
    Ok(())
}

/// The X11 geometry expressed in the units GTK's `move_` and `resize` take.
///
/// `geometry` is in physical pixels: it comes from the game's X11 rectangle. GTK positions and
/// sizes windows in logical pixels, so on a HiDPI session (Xft.dpi 192, GDK scale factor 2)
/// handing it the physical values put the strip twice as far from the origin and twice as
/// large: a 2880x1800 panel below a 4K monitor had the strip at y=6086 on a 3960-pixel-tall
/// screen, created and shown and entirely off it. A scale below 1 is treated as 1 so a
/// backend that reports nothing cannot zero the rect.
///
/// Only `show_over_game` calls it and that is Linux-only, so outside Linux it is compiled for
/// tests alone; otherwise the Windows build fails on dead code under `-D warnings`.
#[cfg(any(target_os = "linux", test))]
fn logical_for_gtk(geometry: OverlayGeometry, scale_factor: i32) -> OverlayGeometry {
    let scale = scale_factor.max(1);
    OverlayGeometry {
        x: geometry.x / scale,
        y: geometry.y / scale,
        width: geometry.width / u32::try_from(scale).unwrap_or(1),
        height: geometry.height / u32::try_from(scale).unwrap_or(1),
    }
}

/// Put the overlay above the game on any window manager or compositor.
///
/// The window is made *override-redirect*, which takes it out of the window manager's hands
/// altogether: it is never reparented, restacked, or tiled, and its position is the one we give
/// it. That is what makes the behaviour identical everywhere. The alternatives each cover only
/// part of the field: `wlr-layer-shell` is absent on GNOME, `_NET_WM_STATE_ABOVE` is ignored by
/// sway, and neither can be relied on to beat a fullscreen game.
///
/// It only works because the whole app runs on X11 (see `run`), in the same display server and the
/// same coordinate space as the Wine/Proton game window it has to line up with.
///
/// Focus is the one thing override-redirect does not settle by itself on a wlroots compositor
/// (sway, and anything else built on wlroots). `set_accept_focus(false)` only clears the ICCCM
/// `WM_HINTS` input field, which pure X11 window managers honour but which sway's XWayland
/// override-redirect path (`unmanaged_handle_map` in `sway/desktop/xwayland.c`) never looks at:
/// it decides purely from `_NET_WM_WINDOW_TYPE`, and a plain GTK window (type `NORMAL`, or no type
/// at all) is treated as *wanting* focus, so sway hands the overlay's surface keyboard focus and
/// activation the instant it maps. For a native-Wayland game client (`PROTON_ENABLE_WAYLAND=1`,
/// e.g. the `warframe-wayland` launcher) that focus steal deactivates its `xdg_toplevel`, and
/// winewayland.drv's fullscreen-focus-loss handling can leave the game's own render loop stalled
/// Confirmed live: the game froze on-screen the instant the overlay mapped, and refocusing it
/// with `swaymsg '[app_id="warframe.x64.exe"] focus'` was what unstuck it. XWayland Warframe never
/// showed this because the game's own window shares the same X11/XWM focus semantics as the
/// overlay there, and winex11.drv's borderless mode does not tie itself to activation the same way.
///
/// The fix is to give the override-redirect window a `_NET_WM_WINDOW_TYPE` that is on wlroots'
/// exclusion list for `wlr_xwayland_or_surface_wants_focus` (utility, tooltip, notification, menu,
/// splash, combo, dnd, or a popup/dropdown menu) instead of the default `NORMAL`. `Utility` is the
/// closest fit for a strip that only ever displays, never accepts input.
#[cfg(target_os = "linux")]
fn show_over_game(window: &WebviewWindow, geometry: OverlayGeometry) -> bool {
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    let Ok(gtk_window) = window.gtk_window() else {
        return false;
    };
    gtk_window.set_accept_focus(false);
    // Override-redirect has to be set while the window is unmapped, or the window manager has
    // already taken it. Realizing first is what creates the underlying window to set it on.
    gtk_window.realize();
    let Some(gdk_window) = gtk_window.window() else {
        return false;
    };
    gdk_window.set_override_redirect(true);
    // Stops wlroots compositors (sway) from handing this window keyboard focus/activation on map
    // See the doc comment above for why that matters beyond just stealing input.
    gdk_window.set_type_hint(gtk::gdk::WindowTypeHint::Utility);
    let logical = logical_for_gtk(geometry, gdk_window.scale_factor());
    let width = i32::try_from(logical.width).unwrap_or(966);
    let height = i32::try_from(logical.height).unwrap_or(180);
    // The overlay is one column per card, sized to the game's own card block, so extra width is
    // shared out and every column renders wider than the reward it sits under. `set_default_size`
    // is only a hint; `set_size_request` is the part that pins it.
    gtk_window.set_size_request(width, height);
    gtk_window.resize(width, height);
    gtk_window.move_(logical.x, logical.y);
    gtk_window.show_all();
    // Nothing else will restack us, so raising is ours to do, and the move is reissued because a
    // position set before the window is on screen is not always the one it keeps.
    gdk_window.raise();
    gtk_window.move_(logical.x, logical.y);
    // Click-through is the property that is felt: without it the strip is an input-grabbing surface
    // over the game and the pointer catches on it for as long as the overlay is up.
    let _ = window.set_ignore_cursor_events(true);
    true
}

/// Both ends of the overlay's life are traced, because "the overlay lingered" has several possible
/// owners (the poller not noticing the screen went, the monitor not acting on it, or the hide
/// call itself not taking effect), and they are indistinguishable from outside.
fn trace_overlay(action: &str) {
    log::debug!("[DEBUG-overlay] {action}");
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub(super) struct RewardOverlayVisibility {
    visible: bool,
    cards: usize,
    revision: u64,
}

#[derive(Default)]
struct RewardStrip {
    visibility: RewardOverlayVisibility,
    last_live_cards: Option<usize>,
}

static REWARD_STRIP: LazyLock<Mutex<RewardStrip>> = LazyLock::new(Mutex::default);

pub(super) fn reward_visibility() -> RewardOverlayVisibility {
    REWARD_STRIP.lock().unwrap().visibility
}

#[derive(Clone, Copy)]
enum RewardChange {
    Live(usize),
    Preview,
    Hide,
}

type RewardReply = Result<RewardOverlayVisibility, String>;

fn reward_action<'a>(
    strip: &'a Mutex<RewardStrip>,
    change: RewardChange,
    native: impl FnOnce(Option<usize>) -> Result<(), String> + 'a,
    emit: impl FnOnce(RewardOverlayVisibility) + 'a,
) -> impl FnOnce() -> RewardReply + 'a {
    move || {
        use crate::reward_ocr::MAX_CARDS;
        let cards = match change {
            RewardChange::Live(cards @ 1..=MAX_CARDS) => Some(cards),
            RewardChange::Live(_) => return Err("invalid reward strip width".to_owned()),
            RewardChange::Preview => {
                Some(strip.lock().unwrap().last_live_cards.unwrap_or(MAX_CARDS))
            }
            RewardChange::Hide => None,
        };
        native(cards)?;
        let visibility = {
            let mut strip = strip.lock().unwrap();
            if let RewardChange::Live(count) = change {
                strip.last_live_cards = Some(count);
            }
            strip.visibility = RewardOverlayVisibility {
                visible: cards.is_some(),
                cards: cards.unwrap_or_default(),
                revision: strip.visibility.revision + 1,
            };
            strip.visibility
        };
        emit(visibility);
        Ok(visibility)
    }
}

fn set_reward_window_visible(window: &WebviewWindow, visible: bool) -> tauri::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // Tao queues even a main-thread show/hide on GTK. Map the widget here so that a
        // queued hide cannot run after the next override-redirect show.
        use gtk::prelude::WidgetExt;
        let widget = window.gtk_window()?;
        if visible {
            widget.show_all();
        } else {
            widget.hide();
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    if visible {
        window.show()
    } else {
        window.hide()
    }
}

fn apply_reward_window(
    window: &WebviewWindow,
    cards: Option<usize>,
    game_rect: Option<WindowRect>,
) -> tauri::Result<()> {
    let Some(cards) = cards else {
        trace_overlay("hide");
        return set_reward_window_visible(window, false);
    };
    trace_overlay(&format!("show cards={cards}"));
    let geometry = overlay_geometry(window, cards, game_rect)?;
    #[cfg(target_os = "linux")]
    if let Some(geometry) = geometry
        && show_over_game(window, geometry)
    {
        return Ok(());
    }
    configure_reward_overlay(window, geometry)?;
    set_reward_window_visible(window, true)?;
    // On Windows a show can drop the strip out of the topmost band. Restacking does
    // not change whether it is visible.
    if let Err(error) = window.set_always_on_top(true) {
        log::warn!("Could not restack the reward overlay: {error}");
    }
    Ok(())
}

fn queue_reward_change(
    app: &tauri::AppHandle,
    change: RewardChange,
    done: impl FnOnce(RewardReply) + Send + 'static,
) -> Result<Option<&'static str>, String> {
    let window = app
        .get_webview_window("reward-overlay")
        .ok_or("reward overlay window is unavailable")?;
    let located = match change {
        RewardChange::Hide => None,
        _ => warframe_window_rect_with_origin(),
    };
    let notice = match change {
        RewardChange::Live(_) => placement_notice(
            matches!(located, Some((_, GameRectOrigin::X11))),
            crate::reward_capture::session_kind(),
        ),
        _ => None,
    };
    let publisher = app.clone();
    let action = reward_action(
        &REWARD_STRIP,
        change,
        move |cards| {
            apply_reward_window(&window, cards, located.map(|(rect, _)| rect))
                .map_err(|e| e.to_string())?;
            if window.is_visible().map_err(|e| e.to_string())? != cards.is_some() {
                return Err("reward overlay visibility did not change as requested".to_owned());
            }
            Ok(())
        },
        move |snapshot| {
            if let Err(error) = publisher.emit("reward-overlay-visibility", snapshot) {
                log::warn!("Could not report reward overlay visibility: {error}");
            }
        },
    );
    app.run_on_main_thread(move || done(action()))
        .map_err(|e| e.to_string())?;
    Ok(notice)
}

fn log_window_error<T>(result: Result<T, String>) -> Option<T> {
    result
        .inspect_err(|error| log::warn!("Reward overlay: {error}"))
        .ok()
}

fn monitor_reward_change(app: &tauri::AppHandle, change: RewardChange) -> Option<&'static str> {
    log_window_error(queue_reward_change(app, change, |reply| {
        log_window_error(reply);
    }))
    .flatten()
}

pub fn show_reward_overlay(app: &tauri::AppHandle, cards: usize) -> Option<&'static str> {
    monitor_reward_change(app, RewardChange::Live(cards))
}

pub fn hide_reward_overlay(app: &tauri::AppHandle) {
    monitor_reward_change(app, RewardChange::Hide);
}

pub(super) struct PendingRewardChange(tauri::async_runtime::Receiver<RewardReply>);

impl PendingRewardChange {
    pub(super) async fn finish(mut self) -> RewardReply {
        self.0
            .recv()
            .await
            .ok_or("reward overlay window closed before completing the request")?
    }
}

pub(super) fn set_preview_visibility(
    app: &tauri::AppHandle,
    visible: bool,
) -> Result<PendingRewardChange, String> {
    let change = if visible {
        RewardChange::Preview
    } else {
        RewardChange::Hide
    };
    let (send, receive) = tauri::async_runtime::channel(1);
    queue_reward_change(app, change, move |result| {
        let _ = send.try_send(result);
    })?;
    Ok(PendingRewardChange(receive))
}

pub fn show_kiosk_overlay(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("kiosk-overlay") {
        let _ = app.run_on_main_thread(move || {
            trace_overlay("show kiosk");
            #[cfg(target_os = "linux")]
            if let Ok(Some(geometry)) = kiosk_geometry(&window) {
                if show_over_game(&window, geometry) {
                    trace_overlay(&format!(
                        "kiosk shown override-redirect {}x{} at {},{}",
                        geometry.width, geometry.height, geometry.x, geometry.y
                    ));
                    return;
                }
            }
            #[cfg(target_os = "linux")]
            if kiosk_geometry(&window).ok().flatten().is_none() {
                trace_overlay("kiosk show deferred until capture locates the game");
                return;
            }
            let _ = configure_kiosk_overlay(&window);
            let _ = window.show();
        });
    }
}

fn dispatch_on_main_thread_and_wait<E>(
    dispatch: impl FnOnce(Box<dyn FnOnce() + Send>) -> Result<(), E>,
    action: impl FnOnce() + Send + 'static,
) {
    let (done, wait) = std::sync::mpsc::sync_channel(0);
    if dispatch(Box::new(move || {
        action();
        let _ = done.send(());
    }))
    .is_ok()
    {
        let _ = wait.recv();
    }
}

pub fn hide_kiosk_overlay(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("kiosk-overlay") {
        let main_thread = app.clone();
        dispatch_on_main_thread_and_wait(
            move |action| main_thread.run_on_main_thread(action),
            move || {
                trace_overlay("hide kiosk");
                let _ = window.hide();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GameRectOrigin, OverlayGeometry, WindowRect, kiosk_geometry_from_sources, logical_for_gtk,
        placement_notice, preferred_game_rect,
    };
    use crate::overlay_window::kiosk_overlay_geometry;
    use crate::reward_capture::SessionKind;

    #[test]
    fn reward_visibility_follows_native_completion_and_keeps_the_last_live_width() {
        use super::{RewardChange, RewardStrip, reward_action};
        use std::{cell::RefCell, sync::Mutex};

        let strip = &Mutex::new(RewardStrip::default());
        let events = &RefCell::new(Vec::new());
        let task = move |change, expected, success| {
            reward_action(
                strip,
                change,
                move |cards| {
                    assert_eq!(cards, expected);
                    if success {
                        Ok(())
                    } else {
                        Err("native window unavailable".to_owned())
                    }
                },
                move |snapshot| {
                    events
                        .borrow_mut()
                        .push((snapshot.visible, snapshot.cards, snapshot.revision));
                },
            )
        };

        let (dispatch, ui) = std::sync::mpsc::channel();
        assert!(
            dispatch
                .send(task(RewardChange::Preview, Some(4), true))
                .is_ok()
        );
        assert!(events.borrow().is_empty());
        assert!(ui.recv().unwrap()().is_ok());
        drop(ui);
        assert!(
            dispatch
                .send(task(RewardChange::Live(2), Some(2), true))
                .is_err()
        );
        assert_eq!(strip.lock().unwrap().last_live_cards, None);
        assert!(task(RewardChange::Live(3), Some(3), true)().is_ok());
        assert!(task(RewardChange::Hide, None, false)().is_err());
        assert!(strip.lock().unwrap().visibility.visible);
        assert!(task(RewardChange::Live(1), Some(1), false)().is_err());
        assert!(task(RewardChange::Hide, None, true)().is_ok());
        assert!(!strip.lock().unwrap().visibility.visible);
        assert!(task(RewardChange::Preview, Some(3), true)().is_ok());
        assert_eq!(
            *events.borrow(),
            [(true, 4, 1), (true, 3, 2), (false, 0, 3), (true, 3, 4)]
        );
    }

    /// Current X11 geometry is fresher than the last OCR-matched rectangle after the game moves.
    #[test]
    fn overlay_prefers_current_x11_geometry_then_uses_the_ocr_match() {
        let x11 = WindowRect {
            x: 50,
            y: 60,
            width: 1600,
            height: 900,
        };
        let matched = WindowRect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
        };

        assert_eq!(
            preferred_game_rect(Some(x11), Some(matched)),
            Some((x11, GameRectOrigin::X11))
        );
        assert_eq!(
            preferred_game_rect(None, Some(matched)),
            Some((matched, GameRectOrigin::MatchedCapture))
        );
        assert_eq!(preferred_game_rect(None, None), None);
    }

    #[test]
    fn linux_kiosk_geometry_waits_for_a_located_game_capture() {
        let monitor = WindowRect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
        };

        assert_eq!(kiosk_geometry_from_sources(None, Some(monitor), true), None);
        assert_eq!(
            kiosk_geometry_from_sources(Some(monitor), None, true),
            Some(kiosk_overlay_geometry(1920, 1080, 1920, 0))
        );
    }

    /// Exact X11 geometry needs no advice, including for XWayland under a Wayland session.
    #[test]
    fn an_exact_window_match_says_nothing() {
        assert!(placement_notice(true, SessionKind::X11).is_none());
        assert!(placement_notice(true, SessionKind::Wayland).is_none());
    }

    /// An OCR match can supply monitor geometry without proving that the game fills that monitor.
    /// Wayland players still need the display-mode guidance in that case.
    #[test]
    fn a_missing_exact_window_on_wayland_names_borderless_and_fullscreen() {
        let notice = placement_notice(false, SessionKind::Wayland)
            .expect("a Wayland session without exact window geometry has something to say");
        let lower = notice.to_lowercase();
        assert!(lower.contains("borderless"), "notice was: {notice}");
        assert!(lower.contains("fullscreen"), "notice was: {notice}");
    }

    /// The strip is placed from the game's X11 rectangle, which is physical pixels, through GTK
    /// calls that take logical ones. At scale 2 the physical rect must halve or the strip maps
    /// off-screen: the numbers are the live case, a 2880x1800 panel at 544,2160 under a 4K
    /// monitor, where the unscaled strip landed at y=6086 on a 3960-pixel-tall screen.
    #[test]
    fn a_hidpi_scale_halves_the_physical_rect_for_gtk() {
        let physical = OverlayGeometry {
            x: 1180,
            y: 3042,
            width: 1610,
            height: 300,
        };
        assert_eq!(
            logical_for_gtk(physical, 2),
            OverlayGeometry {
                x: 590,
                y: 1521,
                width: 805,
                height: 150,
            }
        );
    }

    /// Scale 1 is the only case the overlay was ever verified on before, and it must stay
    /// byte-for-byte what it was.
    #[test]
    fn scale_one_leaves_the_rect_alone() {
        let physical = OverlayGeometry {
            x: 477,
            y: 605,
            width: 966,
            height: 180,
        };
        assert_eq!(logical_for_gtk(physical, 1), physical);
    }

    /// A backend that reports no scale must not collapse the strip to nothing.
    #[test]
    fn a_missing_scale_is_treated_as_one() {
        let physical = OverlayGeometry {
            x: 477,
            y: 605,
            width: 966,
            height: 180,
        };
        assert_eq!(logical_for_gtk(physical, 0), physical);
        assert_eq!(logical_for_gtk(physical, -1), physical);
    }

    #[test]
    fn a_missing_window_on_an_x11_session_also_explains_itself() {
        assert!(placement_notice(false, SessionKind::X11).is_some());
    }

    #[test]
    fn main_thread_dispatch_waits_until_the_ui_action_finishes() {
        let (queued_tx, queued_rx) = std::sync::mpsc::channel();
        let (acted_tx, acted_rx) = std::sync::mpsc::channel();

        let waiter = std::thread::spawn(move || {
            super::dispatch_on_main_thread_and_wait(
                |action| queued_tx.send(action).map_err(|_| ()),
                move || acted_tx.send(()).expect("record action"),
            );
        });

        let action = queued_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("UI action queued");
        assert!(
            !waiter.is_finished(),
            "dispatch returned before the UI action ran"
        );
        action();
        acted_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("UI action finished");
        waiter.join().expect("dispatch waiter");
    }
}
