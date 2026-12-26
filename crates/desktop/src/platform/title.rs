//! This state belongs to the window, not to the replaceable game session.
use super::{App, ControlFlow, Duration, ElementState, Instant, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

const DISPLAY: Duration = Duration::from_secs(5);

pub(super) enum Title {
    Waiting,
    Visible {
        start: Instant,
        end: Instant,
        small: bool,
    },
    Done,
}

impl Title {
    pub(super) fn new(interactive: bool, direct: bool) -> Self {
        if interactive && !direct {
            Self::Waiting
        } else {
            Self::Done
        }
    }

    pub(super) fn active(&self, configuring: bool) -> bool {
        match self {
            Self::Waiting => !configuring,
            Self::Visible { .. } => true,
            Self::Done => false,
        }
    }

    fn presented(&mut self, now: Instant, small: bool) {
        if matches!(self, Self::Waiting) {
            *self = Self::Visible {
                start: now,
                end: now + DISPLAY,
                small,
            };
        } else if let Self::Visible { small: current, .. } = self {
            *current = small;
        }
    }

    pub(super) fn resume(&mut self, hidden: Instant, now: Instant) {
        if let Self::Visible { end, .. } = self {
            *end += now.saturating_duration_since(hidden);
        }
    }

    pub(super) fn wake(&self, now: Instant) -> Option<(bool, ControlFlow)> {
        if let Self::Visible { end, .. } = *self {
            return Some(if now < end {
                (false, ControlFlow::WaitUntil(end))
            } else {
                (true, ControlFlow::Poll)
            });
        }
        None
    }

    pub(super) fn dismiss(&mut self, event: &WindowEvent) -> bool {
        let skip = match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                event.state == ElementState::Pressed
                    && !event.repeat
                    && matches!(
                        event.physical_key,
                        PhysicalKey::Code(
                            KeyCode::Escape
                                | KeyCode::Space
                                | KeyCode::Enter
                                | KeyCode::NumpadEnter
                        )
                    )
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => true,
            WindowEvent::Touch(touch) => touch.phase == winit::event::TouchPhase::Ended,
            _ => false,
        };
        if skip && let Self::Visible { start, end, .. } = self {
            *end = *start;
            return true;
        }
        false
    }
}

impl App {
    pub(super) fn showing_title(&self) -> bool {
        self.title.active(self.game.asset_page.is_some())
    }

    pub(super) fn present_title(&mut self) -> Result<bool, String> {
        if !self.showing_title() || !self.visibility.drawable() {
            return Ok(false);
        }
        let now = Instant::now();
        if let Title::Visible { start, end, .. } = self.title
            && now >= end
        {
            self.title = Title::Done;
            self.game.resume_after_hide(start, now);
            self.last_frame = now;
            self.next_paint = now;
            return Ok(false);
        }
        let Some(presenter) = &mut self.presenter else {
            return Ok(true);
        };
        // Reuse the composed canvas on expose and resize. The title never
        // advances a menu movie, simulation clock or scripted frame number.
        let width = crate::present::fit(self.surface_w, self.surface_h)
            .map_or(self.surface_w, |(_, _, w, _)| w);
        let small = width == 640;
        if !matches!(self.title, Title::Visible { small: current, .. } if current == small) {
            self.game.draw_title(&mut self.canvas, width);
        }
        presenter.present(&self.canvas)?;
        self.title.presented(Instant::now(), small);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_setup_and_times_only_the_first_visible_presentation() {
        assert!(!Title::new(false, false).active(false));
        assert!(!Title::new(true, true).active(false));
        let mut title = Title::new(true, false);
        assert!(!title.active(true));
        assert!(title.active(false));
        let start = Instant::now();
        assert!(title.wake(start).is_none());
        title.presented(start, false);
        title.presented(start + Duration::from_secs(1), true);
        assert!(matches!(title, Title::Visible { small: true, .. }));
        assert!(
            matches!(title.wake(start), Some((false, ControlFlow::WaitUntil(t))) if t == start + DISPLAY)
        );
        title.resume(
            start + Duration::from_secs(2),
            start + Duration::from_secs(8),
        );
        assert!(matches!(title.wake(start + DISPLAY), Some((false, _))));
        assert!(matches!(
            title.wake(start + DISPLAY + Duration::from_secs(6)),
            Some((true, _))
        ));
        assert!(!Title::Done.active(false));
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires both game profiles and a local output folder"]
fn capture_installed_titles() {
    use crate::{
        canvas::{Canvas, as_pixels},
        config,
        game::Game,
        menu::font::Overlay,
    };
    let assets = std::env::var_os("RERA21_ASSETS").expect("RERA21_ASSETS");
    let dir = std::path::PathBuf::from(
        std::env::var_os("RERA21_TEST_OUTPUT").expect("RERA21_TEST_OUTPUT"),
    );
    for profile in ["ra2", "yuri"] {
        let cfg =
            config::parse_from([format!("--profile={profile}")], Some(assets.clone())).unwrap();
        let game = Game::new(cfg).unwrap();
        assert!(game.asset_page.is_none());
        let mut canvas = Canvas::new();
        game.draw_title(&mut canvas, 1280);
        let mut overlay = Overlay::new(canvas.w as u32, canvas.h as u32);
        assert!(overlay.update(&canvas.labels));
        let frame = overlay.capture(&canvas);
        assert!(
            as_pixels(&frame.pixels)
                .iter()
                .filter(|px| px[..3] != [0, 0, 0])
                .count()
                > canvas.w * canvas.h / 4
        );
        super::write_png(&dir.join(format!("title-{profile}.png")), &frame).unwrap();
    }
}
