//! The HUD owns no ride or trainer state. Closing it only destroys a window.
use crate::controller::Phase;
use anyhow::{Context, Result, ensure};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

// Tauri's core permissions do not restrict the app's own commands. In particular a
// polling HUD must never acknowledge a quit request for an unresponsive main page.
pub fn allows(command: &str) -> bool {
    matches!(
        command,
        "get_state"
            | "workout_blocks"
            | "set_paused"
            | "stop_ride"
            | "release_resistance"
            | "drag_hud"
            | "close_hud"
    )
}

pub fn can_open(phase: Phase) -> bool {
    !matches!(phase, Phase::Idle | Phase::Working | Phase::Finished)
}

pub fn open(app: &AppHandle, phase: Phase) -> Result<()> {
    ensure!(can_open(phase), "No ride is running.");
    let main = app
        .get_webview_window("main")
        .context("The main window is closed.")?;
    if let Some(hud) = app.get_webview_window("hud") {
        #[cfg(not(target_os = "macos"))]
        hud.set_focus()?;
        #[cfg(target_os = "macos")]
        panel::show(&hud)?;
        return Ok(());
    }
    let mut builder =
        WebviewWindowBuilder::new(app, "hud", WebviewUrl::App("index.html#hud".into()))
            .title("Ride HUD")
            .inner_size(440., 280.)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .decorations(false)
            .shadow(false)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .accept_first_mouse(true)
            .focused(false)
            .visible(!cfg!(target_os = "macos"));
    if let Some(monitor) = main.current_monitor()? {
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let pos = area.position.to_logical::<f64>(scale);
        let width = area.size.to_logical::<f64>(scale).width;
        builder = builder.position(pos.x + (width - 464.).max(0.), pos.y + 24.);
    }
    let hud = builder.build()?;
    // Building is asynchronous: main may have closed in the meantime.
    if app.get_webview_window("main").is_none() {
        hud.destroy()?;
        anyhow::bail!("The main window is closed.");
    }
    #[cfg(target_os = "macos")]
    if let Err(error) = panel::show(&hud) {
        hud.destroy()?;
        return Err(error);
    }
    Ok(())
}

pub fn drag(hud: WebviewWindow) -> Result<()> {
    ensure!(hud.label() == "hud", "Only the HUD can be dragged.");
    #[cfg(target_os = "macos")]
    hud.run_on_main_thread(panel::drag)?;
    #[cfg(not(target_os = "macos"))]
    hud.start_dragging()?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub mod panel {
    use super::*;
    use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
    use objc2_app_kit::{
        NSBackingStoreType, NSEvent, NSEventType, NSPanel, NSPopUpMenuWindowLevel, NSWindow,
        NSWindowCollectionBehavior as Behavior, NSWindowStyleMask as Style,
    };

    thread_local!(static PANEL: std::cell::RefCell<Option<Retained<NSPanel>>> = const { std::cell::RefCell::new(None) });

    pub fn show(hud: &WebviewWindow) -> Result<()> {
        let (send, receive) = std::sync::mpsc::channel();
        let app = hud.app_handle().clone();
        hud.run_on_main_thread(move || {
            let _ = send.send(attach(&app));
        })?;
        receive.recv()?
    }

    fn attach(app: &AppHandle) -> Result<()> {
        if let Some(panel) = PANEL.with_borrow(Clone::clone) {
            panel.orderFrontRegardless();
            return Ok(());
        }
        let mtm = MainThreadMarker::new().context("Not the main thread")?;
        let hud = app.get_webview_window("hud").context("HUD closed")?;
        // SAFETY: the live Tauri window's NSWindow, borrowed only on the main thread.
        let window: &NSWindow = unsafe { &*hud.ns_window()?.cast() };
        let view = window.contentView().context("No HUD view")?;
        // A normal NSWindow disappears behind another app in native full screen.
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            window.frame(),
            Style::Borderless | Style::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: PANEL owns the retained reference; AppKit must not release it too.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setHidesOnDeactivate(false);
        panel.setHasShadow(false);
        panel.setContentView(Some(&view));
        panel.setCollectionBehavior(
            Behavior::CanJoinAllSpaces | Behavior::FullScreenAuxiliary | Behavior::Stationary,
        );
        panel.setLevel(NSPopUpMenuWindowLevel);
        panel.orderFrontRegardless();
        PANEL.set(Some(panel));
        Ok(())
    }

    pub fn drag() {
        let Some(panel) = PANEL.with_borrow(Clone::clone) else {
            return;
        };
        if NSEvent::pressedMouseButtons() & 1 == 0 {
            return;
        }
        // The original mouse-down may already be gone by the time WebKit sends the command.
        let down = panel.currentEvent().filter(|e| {
            e.r#type() == NSEventType::LeftMouseDown && e.windowNumber() == panel.windowNumber()
        });
        if let Some(event) = down.or_else(|| NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDown, panel.mouseLocationOutsideOfEventStream(), NSEvent::modifierFlags_class(),
            objc2_foundation::NSProcessInfo::processInfo().systemUptime(), panel.windowNumber(), None, 0, 1, 1.0,
        )) { panel.performWindowDragWithEvent(&event); }
    }

    pub fn close() {
        if let Some(panel) = PANEL.take() {
            panel.close();
        }
    }
}
