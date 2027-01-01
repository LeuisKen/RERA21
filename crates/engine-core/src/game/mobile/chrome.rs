//! Chrome draws the shared layout: rails, keys, stick and settings console.
mod metal;

use super::layout::{Key, Layout, MAX_SHORTCUTS, Rect, STICK_RADIUS};
// Constants are also visible to metal/glyph through this module.

use super::{
    CANCEL, CLOSE, COMBAT, CYCLE, DEPLOY, DOCK, EDIT, EDIT_OFFSET, EVENT, FLOAT, FORCE, GUARD,
    HOME, LESS_TRANSPARENT, MAX_TRANSPARENCY, MORE_TRANSPARENT, MOVE_ATTACK, PLAN, Prefs, SAME,
    SETTINGS, STICK, STOP, TEAM_FIRST, TEAM_LAST,
};
use crate::{canvas::Canvas, hud::TouchTheme, menu::font::label};
use metal::{Art, Color};
use rera21_client::touch::Touch;

fn caption_ink(theme: TouchTheme, down: bool) -> Color {
    if down { theme.highlight } else { theme.ink }
}

fn caption(id: u8, zh: bool) -> &'static str {
    const ZH: [&str; 29] = [
        "移攻",
        "强制",
        "取消",
        "队1",
        "队2",
        "队3",
        "队4",
        "队5",
        "队6",
        "队7",
        "队8",
        "队9",
        "队10",
        "同类",
        "部署",
        "警戒",
        "停止",
        "路径",
        "战斗",
        "侧栏",
        "设置",
        "回家",
        "事件",
        "虚拟摇杆",
        "快捷栏位置",
        "游戏菜单",
        "恢复默认",
        "编辑快捷栏",
        "完成",
    ];
    const EN: [&str; 29] = [
        "A-Move",
        "Force",
        "Cancel",
        "Team 1",
        "Team 2",
        "Team 3",
        "Team 4",
        "Team 5",
        "Team 6",
        "Team 7",
        "Team 8",
        "Team 9",
        "Team 10",
        "Type",
        "Deploy",
        "Guard",
        "Stop",
        "Plan",
        "Combat",
        "Left",
        "Setup",
        "Base",
        "Event",
        "Camera stick",
        "Shortcut bar",
        "Game menu",
        "Reset",
        "Edit shortcuts",
        "Done",
    ];
    (if zh { ZH } else { EN })
        .get(usize::from(id))
        .copied()
        .unwrap_or("")
}

fn title(c: &mut Canvas, rect: Rect, text: &str, size: i32, color: Color) {
    let (_, y) = rect.center();
    label(
        c,
        text,
        rect.x,
        y - size / 2,
        rect.w,
        size as u32,
        true,
        color,
    );
}

#[derive(Default)]
pub(super) struct Chrome {
    art: Option<Art>,
}

impl Chrome {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        c: &mut Canvas,
        layout: &Layout,
        prefs: &Prefs,
        touch: &Touch,
        dragging: bool,
        active: Option<u8>,
        placing: bool,
        theme: TouchTheme,
        zh: bool,
    ) {
        let r = layout.bottom;
        let radius = layout.stick.map_or(STICK_RADIUS, |(_, r)| r);
        let art = match &self.art {
            Some(a)
                if a.theme == theme
                    && a.diameter == layout.key_size
                    && a.wheel.w == (2 * radius) as usize
                    && a.transparency == prefs.transparency =>
            {
                a
            }
            _ => self
                .art
                .insert(Art::new(theme, layout.key_size, prefs.transparency, radius)),
        };
        if r.h != 0 {
            art.rail(c, r);
        }
        if layout.dock.w > 0 {
            c.rect(0, 0, layout.dock.w, layout.dock.h, theme.base);
            art.panel(c, layout.dock, false);
        }
        if let Some(panel) = layout.panel {
            draw_settings(c, art, panel, layout, prefs, touch, zh);
            return;
        }
        if let Some(((x, y), _)) = layout.stick {
            c.blit(&art.wheel, x - radius, y - radius);
            let half = (art.knob.w / 2) as i32;
            let excursion = radius as f32 * 42. / STICK_RADIUS as f32;
            let (dx, dy) = touch.stick();
            c.blit(
                &art.knob,
                x - half + (dx * excursion).round() as i32,
                y - half + (dy * excursion).round() as i32,
            );
        }
        if let Some(center) = layout.handle() {
            art.grip(c, center, dragging);
        }
        let stick_opacity = ((100 - u16::from(art.transparency)) * 255 / 100) as u8;
        for &Key { id, rect } in &layout.keys[..layout.count] {
            let (x, y) = rect.center();
            let down = touch.held(id) || active == Some(id) || id == FLOAT && layout.expanded;
            let mut ink = caption_ink(theme, down);
            if layout.follows_stick(id) {
                ink[3] = stick_opacity;
            }
            art.key(c, id, (x, y), down, ink[3]);
            let size = if zh { 26 } else { 20 } * layout.key_size / 96;
            title(
                c,
                Rect::centered(
                    (x, y + layout.key_size * 19 / 96),
                    layout.key_size - 6,
                    size,
                ),
                if id == CYCLE {
                    match (prefs.next_dock(), zh) {
                        (2, true) => "悬浮",
                        (2, false) => "Float",
                        (0, true) => "底部",
                        (0, false) => "Bottom",
                        _ => caption(id, zh),
                    }
                } else if id == FLOAT {
                    match (layout.expanded, zh) {
                        (true, true) => "收起",
                        (true, false) => "Hide",
                        (false, true) => "展开",
                        (false, false) => "Show",
                    }
                } else {
                    caption(id, zh)
                },
                size,
                ink,
            );
        }
        let held = |id| touch.held(id) || active == Some(id);
        let hint = if touch.held(CANCEL) {
            Some((
                "另一只手点击则取消对应内容",
                "Tap with your other hand to cancel that item",
            ))
        } else if placing {
            Some((
                "战场上按住松手摆放建筑，按住拖动变换位置",
                "Hold and drag to position the building. Release to place.",
            ))
        } else if held(MOVE_ATTACK) {
            Some((
                "点击目的地，沿途攻击",
                "Tap a destination to attack on the way",
            ))
        } else if held(FORCE) {
            Some(("点击目标，强制攻击", "Tap a target to force fire"))
        } else {
            None
        };
        if let Some((cn, en)) = hint {
            let text = if zh { cn } else { en };
            let available = r.w - layout.dock.w;
            let natural = crate::menu::font::line_width(text, 30).max(1);
            let width = (natural + 60).min(available - 24);
            let size = (30 * (width - 44) / natural).clamp(12, 30);
            let msg = Rect::centered((layout.dock.w + available / 2, 76), width, 74);
            art.panel(c, msg, false);
            title(c, msg, text, size, caption_ink(theme, false));
        }
    }
}

fn draw_settings(
    c: &mut Canvas,
    art: &Art,
    r: Rect,
    l: &Layout,
    prefs: &Prefs,
    touch: &Touch,
    zh: bool,
) {
    c.rect(0, 0, c.w as i32, c.h as i32, [0, 0, 0, 118]);
    let s = |cn, en| if zh { cn } else { en };
    art.console(c, r);
    let (x, _) = r.center();
    title(
        c,
        Rect::centered((x, r.y + 62), r.w - 80, 60),
        if l.editing {
            caption(EDIT, zh)
        } else {
            s("触控设置", "Touch controls")
        },
        42,
        caption_ink(art.theme, false),
    );

    if l.editing {
        title(
            c,
            Rect::centered((x, r.y + 152), r.w - 80, 48),
            s(
                "点亮或移除快捷键，依次排列",
                "Tap to add or remove buttons in order",
            ),
            30,
            art.theme.ink,
        );
    }
    for &Key { id, rect } in &l.keys[..l.count] {
        if id == LESS_TRANSPARENT || id == MORE_TRANSPARENT {
            let lit = touch.held(id);
            art.panel(c, rect, lit);
            let minus = id == LESS_TRANSPARENT;
            title(
                c,
                rect,
                if minus { "−" } else { "+" },
                40,
                caption_ink(art.theme, lit),
            );
            if minus {
                let y = rect.center().1;
                label(
                    c,
                    s("透明程度", "Transparency"),
                    r.x + 80,
                    y - 16,
                    rect.x - r.x - 90,
                    32,
                    false,
                    art.theme.ink,
                );
                let gauge = rect.x - 190;
                if gauge > r.x + 305 {
                    for i in 0..(MAX_TRANSPARENCY / 10) {
                        let color = if i < prefs.transparency / 10 {
                            art.theme.highlight
                        } else {
                            art.theme.metal
                        };
                        c.rect(gauge + 21 * i32::from(i), y - 11, 16, 22, color);
                    }
                }
                title(
                    c,
                    Rect::centered((rect.x + 143, y), 108, 42),
                    &format!("{}%", prefs.transparency),
                    32,
                    art.theme.ink,
                );
            }
            continue;
        }
        if let Some(key) = id.checked_sub(EDIT_OFFSET) {
            let selected = prefs.shortcuts[..prefs.count.min(MAX_SHORTCUTS)].contains(&key);
            art.panel(c, rect, selected || touch.held(id));
            let (x, y) = rect.center();
            art.key(c, key, (x, y), selected || touch.held(id), 255);
            title(
                c,
                Rect::centered((x, y + 19), 92, 24),
                caption(key, zh),
                if zh { 24 } else { 20 },
                caption_ink(art.theme, selected || touch.held(id)),
            );
            continue;
        }
        let lit = touch.held(id) || id == CLOSE;
        art.panel(c, rect, lit);
        let value = match id {
            STICK => Some(if prefs.stick {
                s("开启", "On")
            } else {
                s("关闭", "Off")
            }),
            DOCK => Some(match prefs.dock {
                1 => s("左侧", "Left"),
                2 => s("悬浮", "Floating"),
                _ => s("底部", "Bottom"),
            }),
            EDIT if !l.editing => Some(s("编辑", "Edit")),
            _ => None,
        };
        if let Some(v) = value {
            art.selector(c, rect, id == EDIT);
            label(
                c,
                caption(id, zh),
                rect.x + 30,
                rect.y + (rect.h - 32) / 2,
                rect.w - 280,
                32,
                false,
                caption_ink(art.theme, lit),
            );
            title(
                c,
                Rect::centered((rect.x + rect.w - 135, rect.center().1), 154, 48),
                v,
                32,
                art.theme.ink,
            );
        } else {
            let text = if id == EDIT {
                s("返回", "Back")
            } else {
                caption(id, zh)
            };
            title(c, rect, text, 30, caption_ink(art.theme, lit));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparency_covers_the_whole_moving_group_including_pressed_keys() {
        let (theme, _) = crate::hud::Hud::default().touch_theme();
        let mut chrome = Chrome::default();
        let mut canvas = Canvas::new();
        for (dock, open, transparency) in
            [(2, false, 50), (2, true, 80), (2, true, 0), (0, false, 50)]
        {
            let prefs = Prefs {
                dock,
                transparency,
                ..Prefs::default()
            };
            let layout = Layout::new(1280, 0, [0; 4], &prefs, false, false, open);
            canvas.clear([0; 4]);
            chrome.draw(
                &mut canvas,
                &layout,
                &prefs,
                &Touch::default(),
                open,
                Some(PLAN),
                false,
                theme,
                false,
            );
            let alpha =
                |x: i32, y: i32| canvas.pixels[(y as usize * canvas.w + x as usize) * 4 + 3];
            let opacity = ((100 - u16::from(transparency)) * 255 / 100) as u8;
            let (hx, hy) = layout.handle().unwrap();
            assert_eq!(alpha(hx, hy), opacity);
            for &Key { id, rect } in &layout.keys[..layout.count] {
                let (x, y) = rect.center();
                let moving = id <= CANCEL
                    || dock == 2 && (id == FLOAT || (TEAM_FIRST..=COMBAT).contains(&id));
                let expected = if moving { opacity } else { 255 };
                assert_eq!(alpha(x + layout.key_size / 3, y), expected, "face {id}");
                if expected < 255 {
                    // Both glyphs and captions overlap the face. Neither may
                    // restore fully opaque pixels on a transparent canvas.
                    let r = layout.key_size / 3;
                    for v in y - r..y + r {
                        assert!(
                            (x - r..x + r).all(|u| alpha(u, v) < 255),
                            "icon or label {id}"
                        );
                    }
                }
            }
        }
    }
}
