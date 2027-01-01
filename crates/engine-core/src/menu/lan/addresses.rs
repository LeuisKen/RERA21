//! Display individual connection targets. Never copy a whole room advertisement.
use super::{Lobby, Rect, contains, view::PAPER};
use crate::menu::{
    Canvas, YELLOW,
    dialogs::{TRACK, button},
    font::label,
};

const BUTTON: i32 = 60;

struct Endpoint {
    rect: Rect,
    text: String,
    size: u32,
}

#[derive(Default)]
pub(super) struct Addresses {
    entries: Vec<Endpoint>,
    pressed: Option<usize>,
    notice: Option<(usize, bool, u128)>,
}

impl Addresses {
    /// The transport advertises at most two IPv4 routes and one IPv6 route.
    /// Parse only on a change and share the layout between hit testing and drawing.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(super) fn new(raw: &str) -> Self {
        let mut addresses = Self::default();
        let mut ipv6 = None;
        let mut push = |rect: Rect, addr: std::net::SocketAddr| {
            let text = addr.to_string();
            let size = (10..=14)
                .rev()
                .find(|&s| crate::menu::font::line_width(&text, s) <= rect.2 - BUTTON - 10)
                .unwrap_or(10);
            addresses.entries.push(Endpoint { rect, text, size });
        };
        let mut v4 = 0;
        for addr in raw
            .split_whitespace()
            .filter_map(|s| s.parse::<std::net::SocketAddr>().ok())
        {
            if addr.is_ipv4() && v4 < 2 {
                push((116 + v4 * 239, 434, 229, 26), addr);
                v4 += 1;
            } else if addr.is_ipv6() {
                ipv6.get_or_insert(addr);
            }
        }
        if let Some(addr) = ipv6 {
            push((116, if v4 == 0 { 434 } else { 465 }, 468, 26), addr);
        }
        addresses
    }

    pub(super) fn cancel(&mut self) {
        self.pressed = None;
    }

    fn hit(&self, xy: (i32, i32)) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| contains(xy, entry.rect))
    }

    pub(super) fn pointer(
        &mut self,
        action: &str,
        xy: (i32, i32),
        now: u128,
        write: impl FnOnce(&str) -> bool,
    ) -> bool {
        match action {
            "down" => self.pressed = self.hit(xy),
            "up" => {
                let Some(index) = self.pressed.take() else {
                    return false;
                };
                if self.hit(xy) == Some(index) {
                    let ok = write(&self.entries[index].text);
                    self.notice = Some((index, ok, now));
                }
                return true;
            }
            "right" => self.cancel(),
            _ => {}
        }
        self.pressed.is_some()
    }

    fn feedback(&self, index: usize, now: u128) -> Option<bool> {
        let (entry, ok, at) = self.notice?;
        (entry == index && now.saturating_sub(at) < 2_000).then_some(ok)
    }
}

impl Lobby {
    pub(super) fn draw_addresses(&self, c: &mut Canvas, hover: (i32, i32), now: u128) {
        label(c, self.t("主机地址", "Host"), 46, 440, 65, 14, false, PAPER);
        if self.addresses.entries.is_empty() {
            label(
                c,
                self.t("未检测到地址", "No address detected"),
                116,
                440,
                467,
                14,
                false,
                TRACK,
            );
        }
        for (i, entry) in self.addresses.entries.iter().enumerate() {
            let (x, y, w, h) = entry.rect;
            let size = entry.size;
            let hot = contains(hover, entry.rect);
            let edge = x + w - BUTTON;
            let width = edge - x - 10;
            c.rect(
                x,
                y,
                w,
                h,
                if hot {
                    [78, 10, 6, 255]
                } else {
                    [14, 14, 16, 255]
                },
            );
            c.outline(x, y, w, h, if hot { YELLOW } else { TRACK });
            label(
                c,
                &entry.text,
                x + 5,
                y + (h - size as i32) / 2,
                width,
                size,
                false,
                if hot { YELLOW } else { PAPER },
            );
            let caption = match self.addresses.feedback(i, now) {
                Some(true) => self.t("已复制", "Copied"),
                Some(false) => self.t("失败", "Failed"),
                None => self.t("复制", "Copy"),
            };
            let highlight = if hot { (edge, y) } else { hover };
            button(c, (edge, y, BUTTON, h), caption, highlight, true);
        }
    }
}

#[test]
fn copy_one_endpoint_with_port_only_on_matching_release() {
    let mut addrs = Addresses::new("192.168.1.5:32121 10.0.0.1:3000 [fe80::1%3]:32121");
    for (down, up, expected) in [
        ((125, 440), (323, 444), "192.168.1.5:32121"),
        ((555, 445), (400, 445), "10.0.0.1:3000"),
        ((200, 470), (550, 482), "[fe80::1%3]:32121"),
    ] {
        let index = addrs.hit(down).unwrap();
        assert!(addrs.pointer("down", down, 0, |_| unreachable!()));
        let mut copied = None;
        assert!(addrs.pointer("up", up, 100, |s| {
            copied = Some(s.to_owned());
            true
        }));
        assert_eq!(copied.as_deref(), Some(expected));
        assert_eq!(addrs.feedback(index, 101), Some(true));
        assert_eq!(addrs.feedback(index, 2100), None);
    }
    assert!(addrs.pointer("down", (130, 440), 0, |_| unreachable!()));
    assert!(addrs.pointer("up", (420, 440), 0, |_| unreachable!()));
    assert!(addrs.pointer("down", (130, 440), 0, |_| unreachable!()));
    addrs.cancel();
    assert!(!addrs.pointer("up", (130, 440), 0, |_| unreachable!()));
    let mut lone = Addresses::new("invalid [fd01::3]:32121");
    assert!(lone.pointer("down", (130, 440), 0, |_| unreachable!()));
    assert!(lone.pointer("up", (130, 440), 0, |_| false));
    assert_eq!(lone.feedback(0, 1), Some(false));
    assert_eq!(Addresses::new("").hit((130, 440)), None);
}
