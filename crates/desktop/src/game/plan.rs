use super::{
    BAR_Y0, BATTLE_W, BattleView, CAM_ORIGIN_X, CAM_ORIGIN_Y, Canvas, Capture, Game, Input, Mode,
    Pose, Terrain, field_endpoint,
};
use rera21_match::battle::{BattleSession, PlanBlock, PlannedOrder, Request};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Plan {
    pub(super) active: bool,
    steps: Vec<PlannedOrder>,
    // Cache route links when editing so painting many interleaved squads is linear.
    previous: Vec<Option<usize>>,
    selected: Option<usize>,
    notice: Option<(Instant, &'static str, &'static str)>,
}
impl Plan {
    pub(super) fn begin(&mut self, now: Instant, button: bool) {
        self.notice = Some(if button {
            (
                now,
                "msg:planningmodeintro1button",
                "进入路径点模式。再次单击路径点按钮退出。",
            )
        } else {
            (
                now,
                "msg:planningmodeintro1key",
                "进入路径点模式。松开路径点功能键退出。",
            )
        });
        self.active = true;
    }
    pub(super) fn cancel(&mut self) {
        self.active = false;
        self.steps.clear();
        self.previous.clear();
        self.selected = None;
        self.notice = None;
    }
    pub(super) fn deselect(&mut self) {
        self.selected = None;
    }

    fn pop(&mut self) {
        let Some(i) = self.selected.take() else {
            return;
        };
        if i >= self.steps.len() {
            return;
        }
        let removed = self.steps.remove(i);
        let before = self.previous.remove(i);
        for link in &mut self.previous[i..] {
            if *link == Some(i) {
                *link = before;
            } else if let Some(index) = link
                && *index > i
            {
                *index -= 1;
            }
        }
        // Other squads may have been given orders between adjacent nodes.
        if let Some(&actor) = removed.ids().first() {
            self.selected = (i..self.steps.len())
                .find(|&next| self.steps[next].ids().binary_search(&actor).is_ok());
        }
    }
    pub(super) fn prompt(&self, now: Instant) -> Option<(&'static str, &'static str)> {
        let (at, key, fallback) = self.notice?;
        (now.saturating_duration_since(at) < Duration::from_secs(8)).then_some((key, fallback))
    }
    pub(super) fn reject(&mut self, cmd: crate::commands::Command, now: Instant) -> bool {
        use crate::commands::Command::*;
        let (key, text) = match cmd {
            StopObject => ("msg:planningmodenostop", "路径点模式下无法停止。"),
            ScatterObject => ("msg:planningmodenoscatter", "路径点模式下无法散开。"),
            DeployObject => ("msg:planningmodenodeploy", "路径点模式下无法部署。"),
            GuardObject => ("msg:planningmodenoguardarea", "路径点模式下无法就地守卫。"),
            _ => return false,
        };
        self.notice = Some((now, key, text));
        true
    }
    fn hit(&self, at: (i32, i32), land: &Terrain, view: &BattleView) -> Option<usize> {
        if !self.active || field_endpoint(at) != at {
            return None;
        }
        self.steps.iter().position(|step| {
            anchor(step, land, view.camera, &view.poses).is_some_and(|(x, y)| {
                (-8..8).contains(&(at.0 - x)) && (-8..8).contains(&(at.1 - y))
            })
        })
    }
    pub(super) fn release_node(&mut self, pressed: usize, released: Option<usize>, now: Instant) {
        if self.active && released == Some(pressed) && pressed < self.steps.len() {
            self.selected = Some(pressed);
            self.notice = Some((
                now,
                "msg:planningmodedeletehelp",
                "已选中路径点，按 Delete 删除。",
            ));
        }
    }
    /// Non-unit requests can still update the economy or advance the battle.
    /// An unsupported unit action must never escape as an immediate command.
    pub(super) fn record(
        &mut self,
        request: Request,
        session: Option<&BattleSession>,
        now: Instant,
    ) -> Result<(), Request> {
        use crate::commands::Command;
        match &request {
            Request::Start(_)
            | Request::Step { .. }
            | Request::State {}
            | Request::Produce { .. }
            | Request::Cancel {}
            | Request::Repair { .. }
            | Request::Build { .. }
            | Request::PauseBuild { .. }
            | Request::Place { .. }
            | Request::Sell { .. }
            | Request::CancelBuild { .. }
            | Request::CancelAllBuild { .. }
            | Request::Support { .. } => return Err(request),
            _ => {}
        }
        let Some(session) = session else {
            return Ok(());
        };
        let step = match PlannedOrder::from_request(request) {
            Ok(step) => step,
            Err(request) => {
                let command = match request {
                    Request::Stop { .. } => Command::StopObject,
                    Request::Guard { .. } => Command::GuardObject,
                    Request::Scatter { .. } => Command::ScatterObject,
                    Request::Deploy { .. }
                    | Request::DeploySelected { .. }
                    | Request::Unload { .. } => Command::DeployObject,
                    _ => {
                        self.notice = Some((
                            now,
                            "msg:planningmodeunsupported",
                            "该操作不支持路径点模式。",
                        ));
                        return Ok(());
                    }
                };
                self.reject(command, now);
                return Ok(());
            }
        };
        if let Err(reason) = session.check_waypoint(&self.steps, &step) {
            let (key, text) = match reason {
                PlanBlock::Locked => return Ok(()),
                PlanBlock::Aircraft => ("msg:planningmodenoaircraft", "战机不能使用路径点。"),
                PlanBlock::Building => ("msg:planningmodenobuildings", "建筑不能使用路径点。"),
                PlanBlock::Terminal => ("msg:postterminatingcommand", "上一条指令已结束路径。"),
                PlanBlock::Continuous => ("msg:postcontinualcommand", "上一条指令将持续执行。"),
                PlanBlock::Invalid => ("msg:planningmodeinvalidnodex", "无法在此处添加路径点。"),
            };
            self.notice = Some((now, key, text));
            return Ok(());
        }
        self.push(step);
        Ok(())
    }

    fn push(&mut self, step: PlannedOrder) {
        self.selected = None;
        self.previous
            .push(self.steps.iter().rposition(|s| s.ids() == step.ids()));
        self.steps.push(step);
    }
    /// Return whether the small pointer should be drawn over an editable node.
    pub(super) fn draw(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        view: &BattleView,
        input: &Input,
    ) -> bool {
        if !self.active || self.steps.is_empty() {
            return false;
        }
        let selected = self.selected.and_then(|i| self.steps.get(i));
        let hovered = if input.mode == Mode::Normal && input.drag.is_none() {
            self.hit(input.hover, land, view)
        } else {
            None
        };
        let style = |step: &PlannedOrder| {
            let active = selected.is_some_and(|s| s.ids() == step.ids())
                || input
                    .selected
                    .iter()
                    .any(|id| step.ids().binary_search(id).is_ok());
            let edge = if active { WHITE } else { BLACK };
            let tint = if step.attack() {
                [255, 115, 115, 255]
            } else {
                MOVE
            };
            (edge, tint)
        };
        let position = |s: &PlannedOrder| anchor(s, land, view.camera, &view.poses);
        for (i, step) in self.steps.iter().enumerate() {
            let Some(end) = position(step) else { continue };
            let (edge, tint) = style(step);
            if let Some(previous) = self.previous[i] {
                if let Some(start) = position(&self.steps[previous]) {
                    segment(c, start, end, tint, edge, view.tick);
                }
            } else {
                for &id in step.ids() {
                    if let Some(p) = crate::input::pose_by_id(&view.poses, id) {
                        segment(c, (p.x, p.y), end, tint, edge, view.tick);
                    }
                }
            }
        }
        // Draw markers last to keep a passing line from painting over them.
        for (i, step) in self.steps.iter().enumerate() {
            let Some(end) = position(step) else { continue };
            let (edge, tint) = style(step);
            square(c, end, 4, 1, edge);
            square(c, end, 3, 3, tint);
            if hovered == Some(i) {
                square(c, end, 8, 3, WHITE);
            }
            if self.selected == Some(i) {
                square(c, end, 12, 3, WHITE);
            }
        }
        hovered.is_some() && input.selected.is_empty()
    }
}

type Color = [u8; 4];
const WHITE: Color = [255; 4];
const BLACK: Color = [0, 0, 0, 255];
const MOVE: Color = [131, 214, 164, 255];

fn square(c: &mut Canvas, (x, y): (i32, i32), radius: i32, width: i32, color: Color) {
    let inner = radius - width;
    for dy in -radius..radius {
        for dx in -radius..radius {
            if !(-inner..inner).contains(&dy) || !(-inner..inner).contains(&dx) {
                put(c, x + dx, y + dy, color);
            }
        }
    }
}

fn put(c: &mut Canvas, x: i32, y: i32, color: Color) {
    if y < BAR_Y0 {
        super::target_lines::put_field(c, x, y, color);
    }
}

fn anchor(
    step: &PlannedOrder,
    land: &Terrain,
    cam: (i32, i32),
    poses: &[Pose],
) -> Option<(i32, i32)> {
    if let Some((x, y)) = step.cell() {
        let (x, y) = land.world(x, y);
        Some((x + CAM_ORIGIN_X - cam.0, y + CAM_ORIGIN_Y - cam.1))
    } else {
        crate::input::pose_by_id(poses, step.target()?).map(|p| (p.x, p.y))
    }
}
/// Animate a two-pixel dashed core inside a four-pixel stroke. Restrict
/// work to the visible part of the dominant axis even on large maps.
fn segment(
    c: &mut Canvas,
    start: (i32, i32),
    end: (i32, i32),
    tint: Color,
    edge: Color,
    tick: u32,
) {
    let vertical = start.1.abs_diff(end.1) > start.0.abs_diff(end.0);
    let ((a, b), (u, v), limit) = if vertical {
        ((start.1, start.0), (end.1, end.0), BAR_Y0)
    } else {
        (start, end, BATTLE_W)
    };
    let len = (u - a).abs();
    if len == 0 {
        return;
    }
    let dir = (u - a).signum();
    let (first, last) = if dir > 0 {
        (-a, limit - 1 - a)
    } else {
        (a - limit + 1, a)
    };
    for n in first.max(0)..=last.min(len) {
        let major = a + n * dir;
        let minor = b + (i64::from(v - b) * i64::from(n) / i64::from(len)) as i32;
        let dash = (n as u32).wrapping_sub(tick) % 8 < 4;
        for off in -1..=2 {
            let color = if dash && (0..=1).contains(&off) {
                tint
            } else {
                edge
            };
            let (x, y) = if vertical {
                (minor + off, major)
            } else {
                (major, minor + off)
            };
            put(c, x, y, color);
        }
    }
}
impl Game {
    pub(super) fn waypoint_at(&self, at: (i32, i32)) -> Option<usize> {
        if !self.plan.active || self.input.mode != Mode::Normal || !self.input.selected.is_empty() {
            return None;
        }
        self.plan
            .hit(at, self.land.as_ref()?, self.views.displayed.as_ref()?)
    }
    pub(super) fn delete_waypoint(&mut self) {
        if self.plan.active
            && self.input.selected.is_empty()
            && !matches!(self.press_origin, Some(Capture::Waypoint(_)))
        {
            self.plan.pop();
        }
    }
    pub(super) fn execute_plan(&mut self) {
        if !self.plan.active {
            return;
        }
        self.plan.active = false;
        self.plan.selected = None;
        self.plan.previous.clear();
        let steps = self.plan.steps.drain(..);
        let committed = self
            .session
            .as_mut()
            .is_some_and(|session| session.commit_plan(steps));
        if committed {
            self.target_lines.restart(self.tick());
            self.pending_order_tick = Some(self.tick());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_actions_do_not_dispatch_while_editing_a_route() {
        let mut plan = Plan::default();
        let now = Instant::now();
        plan.begin(now, false);
        let session = BattleSession::new();
        for req in [
            Request::RepairTarget {
                ids: vec![1],
                target: 2,
            },
            Request::DisarmCharge {
                ids: vec![1],
                target: 2,
            },
            Request::Demolish { id: 1, target: 2 },
            Request::AttackTerrain {
                ids: vec![1],
                x: 1,
                y: 2,
                force: false,
            },
            Request::Guard { ids: vec![1] },
            Request::Stop { ids: vec![1] },
            Request::Deploy { id: 1 },
            Request::Unload { id: 1 },
            Request::Scatter { ids: vec![1] },
        ] {
            assert!(plan.record(req, Some(&session), now).is_ok());
            assert!(plan.steps.is_empty());
        }
        assert!(matches!(
            plan.record(Request::Cancel {}, Some(&session), now),
            Err(Request::Cancel {})
        ));
        assert!(matches!(
            plan.record(
                Request::Build {
                    type_id: "GAPOWR".into()
                },
                Some(&session),
                now
            ),
            Err(Request::Build { .. })
        ));
    }

    fn route_step(id: u32, x: i32, y: i32) -> PlannedOrder {
        PlannedOrder::from_request(Request::Move {
            ids: vec![id],
            x,
            y,
        })
        .unwrap()
    }

    fn route() -> (Plan, Terrain, BattleView) {
        let mut plan = Plan::default();
        plan.begin(Instant::now(), false);
        let cells = [(48, 48), (50, 46), (51, 47)];
        for (x, y) in cells {
            plan.push(route_step(1, x, y));
        }
        let land = crate::terrain::test_terrain_with_map(
            50,
            50,
            [2, 4, 40, 40],
            cells.into_iter().map(|(x, y)| (x, y, 0, 1)).collect(),
        );
        let view = BattleView {
            tick: 0,
            camera: land.world(48, 48),
            poses: vec![],
            hovered: None,
        };
        (plan, land, view)
    }

    fn color_at(c: &Canvas, x: usize, y: usize) -> Color {
        let i = (y * c.w + x) * 4;
        c.pixels[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn waypoint_requires_press_and_release_on_the_same_node() {
        let (mut plan, land, view) = route();
        let at = |p| plan.hit(p, &land, &view);
        assert_eq!(at((548, 472)), Some(0));
        assert_eq!(at((563, 487)), Some(0));
        assert_eq!(at((564, 480)), None);
        assert_eq!(at((556, 471)), None);
        let first = at((556, 480)).unwrap();
        let second = at((676, 480));
        let now = Instant::now();
        plan.pop();
        assert_eq!(plan.steps.len(), 3, "hover alone must not arm deletion");
        plan.release_node(first, second, now);
        plan.release_node(first, None, now);
        plan.pop();
        assert_eq!(
            plan.steps.len(),
            3,
            "dragging off a node cancels its capture"
        );
        plan.release_node(first, Some(first), now);
        plan.deselect();
        plan.pop();
        assert_eq!(plan.steps.len(), 3);
    }

    #[test]
    fn deleting_a_waypoint_selects_the_same_squads_successor() {
        let mut plan = Plan::default();
        plan.begin(Instant::now(), false);
        for (id, x) in [(1, 1), (1, 2), (2, 3), (1, 4), (2, 5)] {
            plan.push(route_step(id, x, 1));
        }
        plan.release_node(1, Some(1), Instant::now());
        plan.pop();
        assert_eq!(plan.selected, Some(2));
        assert_eq!(plan.steps[2].cell(), Some((4, 1)));
        assert_eq!(plan.previous, [None, None, Some(0), Some(1)]);
        plan.pop();
        assert_eq!(plan.selected, None);
        assert_eq!(plan.previous, [None, None, Some(1)]);
        plan.cancel();
        assert!(plan.previous.is_empty());
    }

    #[test]
    fn waypoint_hover_selection_and_moving_dashes_have_independent_art() {
        let (mut plan, land, mut view) = route();
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        input.hover = (676, 480);
        plan.draw(&mut canvas, &land, &view, &input);
        assert_eq!(color_at(&canvas, 668, 472), WHITE);
        assert_eq!(color_at(&canvas, 670, 474), WHITE);
        assert_ne!(color_at(&canvas, 664, 468), WHITE);
        assert_eq!(color_at(&canvas, 676, 480), MOVE);
        assert_eq!(color_at(&canvas, 566, 479), BLACK);
        assert_eq!(color_at(&canvas, 566, 480), MOVE);
        assert_eq!(color_at(&canvas, 566, 481), MOVE);
        assert_eq!(color_at(&canvas, 566, 482), BLACK);
        input.hover = (0, 0);
        view.tick = 4;
        plan.release_node(1, Some(1), Instant::now());
        canvas.clear(BLACK);
        plan.draw(&mut canvas, &land, &view, &input);
        assert_eq!(color_at(&canvas, 664, 468), WHITE);
        assert_eq!(color_at(&canvas, 687, 491), WHITE);
        assert_eq!(color_at(&canvas, 566, 479), WHITE);
        assert_eq!(color_at(&canvas, 566, 480), WHITE);
        plan.pop();
        canvas.clear(BLACK);
        plan.draw(&mut canvas, &land, &view, &input);
        assert_eq!(color_at(&canvas, 664, 468), BLACK);
        assert_eq!(color_at(&canvas, 664, 498), WHITE);
        assert_eq!(
            color_at(&canvas, 616, 494),
            WHITE,
            "first and third nodes reconnect"
        );
    }
}
