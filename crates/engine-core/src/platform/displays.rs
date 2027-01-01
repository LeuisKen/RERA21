//! Only this layer owns native monitor handles, never the gameplay state.
use super::App;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use super::live_window_logical;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::display::Screen;
use crate::display::{DisplayChoice, DisplayState};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event_loop::ActiveEventLoop;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use winit::monitor::MonitorHandle;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use winit::window::Fullscreen;
use winit::window::{Window, WindowAttributes};

#[derive(Default)]
pub(super) struct Displays {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    monitors: Vec<MonitorHandle>,
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    resize_after_exit: bool,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn requested_size(preferred: Option<(u32, u32)>, desktop: (f64, f64)) -> LogicalSize<f64> {
    let max_w = (desktop.0 - 32.).max(320.);
    let max_h = (desktop.1 - 64.).max(240.);
    let Some((w, h)) = preferred else {
        return live_window_logical(max_w, max_h);
    };
    let (w, h) = (f64::from(w), f64::from(h));
    let ratio = (max_w / w).min(max_h / h).min(1.);
    LogicalSize::new((w * ratio).round(), (h * ratio).round())
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn bounds(
    choice: DisplayChoice,
    monitor: &MonitorHandle,
) -> (LogicalSize<f64>, PhysicalPosition<i32>) {
    let scale = monitor.scale_factor().max(0.1);
    let physical = monitor.size();
    let desktop = physical.to_logical::<f64>(scale);
    let size = requested_size(choice.resolution, (desktop.width, desktop.height));
    let position = monitor.position();
    let target = size.to_physical::<i32>(scale);
    let left = position.x + (physical.width as i32 - target.width).max(0) / 2;
    let top = position.y + (physical.height as i32 - target.height).max(0) / 2;
    (size, PhysicalPosition::new(left, top))
}

impl Displays {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn discover(
        &mut self,
        state: &mut DisplayState,
        monitors: Vec<MonitorHandle>,
        primary: Option<MonitorHandle>,
    ) {
        let selected = monitors
            .iter()
            .position(|m| Some(m) == primary.as_ref())
            .unwrap_or(0);
        let screens = monitors
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let name = m
                    .name()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| (i + 1).to_string());
                let size = m.size();
                Screen::new(
                    name,
                    (size.width, size.height),
                    m.video_modes().map(|mode| {
                        let size = mode.size();
                        (size.width, size.height)
                    }),
                )
            })
            .collect();
        if monitors.is_empty() {
            state.use_virtual_screen();
        } else {
            state.install(screens, selected);
        }
        self.monitors = monitors;
    }

    #[cfg(target_os = "android")]
    pub(super) fn startup(
        &mut self,
        _event_loop: &ActiveEventLoop,
        state: &mut DisplayState,
        attrs: WindowAttributes,
        _measuring: bool,
    ) -> WindowAttributes {
        state.use_virtual_screen();
        attrs
    }

    #[cfg(target_os = "ios")]
    pub(super) fn startup(
        &mut self,
        _event_loop: &ActiveEventLoop,
        state: &mut DisplayState,
        attrs: WindowAttributes,
        _measuring: bool,
    ) -> WindowAttributes {
        use winit::platform::ios::{ScreenEdge, ValidOrientations, WindowAttributesExtIOS};
        state.use_virtual_screen();
        attrs
            .with_valid_orientations(ValidOrientations::Landscape)
            .with_prefers_status_bar_hidden(true)
            .with_prefers_home_indicator_hidden(true)
            .with_preferred_screen_edges_deferring_system_gestures(ScreenEdge::ALL)
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(super) fn startup(
        &mut self,
        event_loop: &ActiveEventLoop,
        state: &mut DisplayState,
        mut attrs: WindowAttributes,
        measuring: bool,
    ) -> WindowAttributes {
        self.discover(
            state,
            event_loop.available_monitors().collect(),
            event_loop.primary_monitor(),
        );
        if measuring {
            return attrs;
        }
        let choice = state.applied();
        let monitor = self.monitors.get(choice.monitor);
        if let Some(m) = monitor {
            let (size, position) = bounds(choice, m);
            attrs = attrs.with_inner_size(size);
            if Some(m) != event_loop.primary_monitor().as_ref() {
                attrs = attrs.with_position(position);
            }
        }
        attrs.with_fullscreen(
            choice
                .fullscreen
                .then(|| Fullscreen::Borderless(monitor.cloned())),
        )
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn place_window(&self, window: &Window, choice: DisplayChoice) {
        if let Some(m) = self.monitors.get(choice.monitor) {
            let (size, position) = bounds(choice, m);
            window.set_outer_position(position);
            let _ = window.request_inner_size(size);
        }
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    fn apply(&mut self, window: &Window, state: &mut DisplayState, prior: DisplayChoice) {
        let _ = (window, state, prior);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn apply(&mut self, window: &Window, state: &mut DisplayState, prior: DisplayChoice) {
        // An unplug can intervene between opening the settings page and applying it.
        self.discover(
            state,
            window.available_monitors().collect(),
            window.primary_monitor(),
        );
        let choice = state.applied();
        let target = self.monitors.get(choice.monitor);
        let moved = choice.monitor != prior.monitor;
        let changed_size = choice.resolution != prior.resolution;
        let fullscreen = window.fullscreen().is_some();
        // A change accepted while fullscreen must also resize the *next*
        // windowed view, even when the user exits via a native control.
        self.resize_after_exit |= moved || changed_size;
        if choice.fullscreen {
            if !fullscreen || moved {
                if fullscreen {
                    // A full-screen space must be left before moving to another monitor.
                    window.set_fullscreen(None);
                }
                window.set_fullscreen(Some(Fullscreen::Borderless(target.cloned())));
            }
        } else if fullscreen {
            window.set_fullscreen(None);
        } else if self.resize_after_exit {
            self.resize_after_exit = false;
            self.place_window(window, choice);
        }
    }
}

impl App {
    pub(super) fn commit_display(&mut self) {
        let Some(prior) = self.game.display.take_change() else {
            return;
        };
        if let Some(window) = &self.window {
            self.displays.apply(window, &mut self.game.display, prior);
            window.request_redraw();
        }
        // A recording must not replace the operator's personal preferences.
        if (!self.measuring() && self.offscreen.is_none() && self.script.is_empty())
            || std::env::var_os("RERA21_CONFIG_DIR").is_some_and(|v| !v.is_empty())
        {
            self.game.display.save();
        }
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(super) fn native_display(&mut self, _refresh: bool) {}

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(super) fn native_display(&mut self, refresh: bool) {
        let Some(window) = &self.window else {
            return;
        };
        if self.measuring() || !self.script.is_empty() {
            return;
        }
        if refresh {
            self.displays.discover(
                &mut self.game.display,
                window.available_monitors().collect(),
                window.primary_monitor(),
            );
        }
        let full = window.fullscreen().is_some();
        if self.displays.resize_after_exit && !full {
            self.displays.resize_after_exit = false;
            if self.game.display.observe(false, None) {
                self.game.display.save();
            }
            self.displays
                .place_window(window, self.game.display.applied());
            return;
        }
        let index = window
            .current_monitor()
            .and_then(|active| self.displays.monitors.iter().position(|m| *m == active));
        if self.game.display.observe(full, index) {
            self.game.display.save();
            window.request_redraw();
        }
    }
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
    use super::*;

    #[test]
    fn window_size_fits_the_selected_screen_without_changing_aspect() {
        assert_eq!(
            requested_size(Some((1280, 720)), (1920., 1080.)),
            LogicalSize::new(1280., 720.)
        );
        assert_eq!(
            requested_size(Some((1920, 1080)), (1312., 784.)),
            LogicalSize::new(1280., 720.)
        );
        assert_eq!(
            requested_size(None, (1920., 1080.)),
            LogicalSize::new(1280., 960.)
        );
    }
}
