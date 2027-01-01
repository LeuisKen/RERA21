//! Engine identity is available before any game data has been selected.
pub(crate) const LOGO: &[u8] = include_bytes!("../branding/RERA21.png");
pub(crate) const RIGHTS: &str = "RERA21项目全体开发者和贡献者享有对RERA21的相关权利";
pub(crate) const LICENSE: &str = "任何人都可以基于MIT协议二次开发";
pub(crate) const REPOSITORY: &str = "https://github.com/ra2web/RERA21";

use std::time::Duration;
pub(crate) const NOTICE_DURATION: Duration = Duration::from_secs(2);
const GROUP: &str = "300804960";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Contact {
    Project,
    Group,
}

impl Contact {
    pub(crate) fn label(self, zh: bool) -> &'static str {
        use std::sync::LazyLock;
        static ZH: LazyLock<String> = LazyLock::new(|| format!("QQ交流群 {GROUP}"));
        static EN: LazyLock<String> = LazyLock::new(|| format!("QQ group {GROUP}"));
        match self {
            Self::Project => REPOSITORY,
            Self::Group if zh => &ZH,
            Self::Group => &EN,
        }
    }

    pub(crate) fn copy(self) -> CopyNotice {
        self.write_to(write_clipboard)
    }

    fn write_to(self, write: impl FnOnce(&'static str) -> bool) -> CopyNotice {
        let ok = write(match self {
            Self::Project => REPOSITORY,
            Self::Group => GROUP,
        });
        CopyNotice { contact: self, ok }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn write_clipboard(value: &'static str) -> bool {
    use arboard::Clipboard;
    use std::cell::RefCell;
    // On X11 the clipboard owner must stay alive to serve paste requests.
    thread_local! {
        static OWNER: RefCell<Option<Clipboard>> = const { RefCell::new(None) };
    }
    OWNER.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Clipboard::new().ok();
        }
        slot.as_mut().is_some_and(|c| c.set_text(value).is_ok())
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn write_clipboard(_: &'static str) -> bool {
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CopyNotice {
    pub contact: Contact,
    pub ok: bool,
}

impl CopyNotice {
    pub(crate) fn message(self, zh: bool) -> &'static str {
        match (self.ok, self.contact, zh) {
            (false, _, true) => "复制失败",
            (false, _, false) => "Copy failed",
            (true, Contact::Project, true) => "项目地址已复制",
            (true, Contact::Project, false) => "Project URL copied",
            (true, Contact::Group, true) => "QQ群号已复制",
            (true, Contact::Group, false) => "QQ ID copied",
        }
    }
}

#[test]
fn contacts_copy_only_the_value_and_report_write_failures() {
    for (contact, value) in [
        (Contact::Project, REPOSITORY),
        (Contact::Group, "300804960"),
    ] {
        let ok = contact.write_to(|s| {
            assert_eq!(s, value);
            true
        });
        assert!(ok.message(true).contains("已复制"));
        assert!(ok.message(false).contains("copied"));
        let failed = contact.write_to(|_| false);
        assert_eq!(failed.message(true), "复制失败");
        assert_eq!(failed.message(false), "Copy failed");
    }
}
