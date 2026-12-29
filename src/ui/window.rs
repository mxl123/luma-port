//! One title bar. Only unused space can initiate a window gesture.
use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[cfg(windows)]
mod win32;

pub(crate) fn viewport(viewport: ViewportBuilder) -> ViewportBuilder {
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_title_shown(false)
        .with_titlebar_shown(false);
    #[cfg(windows)]
    let viewport = viewport.with_decorations(false);
    viewport
}

pub(super) fn install(cc: &eframe::CreationContext<'_>) {
    let handle = cc.window_handle().ok().map(|h| h.as_raw());
    #[cfg(target_os = "macos")]
    if let Some(RawWindowHandle::AppKit(handle)) = handle {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{
            NSTitlebarSeparatorStyle, NSToolbar, NSToolbarDisplayMode, NSView, NSWindowToolbarStyle,
        };
        // SAFETY: creation runs on AppKit's main thread. eframe owns this live
        // NSView. Never keep the borrowed view or manually reposition its buttons.
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        if let Some(window) = view.window() {
            let toolbar = NSToolbar::new(main);
            toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
            window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
            window.setToolbarStyle(NSWindowToolbarStyle::Unified);
            window.setToolbar(Some(&toolbar));
        }
    }
    #[cfg(windows)]
    if !matches!(handle, Some(RawWindowHandle::Win32(h)) if win32::install(h.hwnd)) {
        // A platform that disallows subclassing must still have a usable title bar.
        cc.egui_ctx
            .data_mut(|d| d.insert_temp(Id::new("native-caption"), true));
        cc.egui_ctx
            .send_viewport_cmd(ViewportCommand::Decorations(true));
    }
}

pub(super) fn height(ui: &Ui) -> f32 {
    if cfg!(target_os = "macos") {
        52. / ui.ctx().zoom_factor().min(1.)
    } else if ui.max_rect().height() < 540. {
        44.
    } else {
        52.
    }
}

pub(super) fn insets(ctx: &Context) -> (f32, f32) {
    if cfg!(target_os = "macos") && !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
        return (98. / ctx.zoom_factor(), 16.);
    }
    #[cfg(windows)]
    if win32::custom(ctx) {
        return (20., win32::BUTTON * 3. + 12.);
    }
    (20., 16.)
}

/// Returns true if a close was declined while updating the board.
pub(super) fn titlebar(
    ui: &mut Ui,
    bar: Rect,
    actions: f32,
    _writing: bool,
    _labels: &Labels,
) -> bool {
    #[cfg(windows)]
    if win32::custom(ui.ctx()) {
        return win32::controls(ui, bar, actions, _writing, _labels);
    }
    #[cfg(target_os = "macos")]
    if !ui.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
        let drag = bar
            .with_min_x(bar.left() + 88. / ui.ctx().zoom_factor())
            .with_max_x(actions);
        let response = ui.interact(drag, ui.id().with("move-window"), Sense::click_and_drag());
        if response.double_clicked_by(PointerButton::Primary) {
            let zoomed = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Maximized(!zoomed));
        } else if response.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
    false
}
