//! A host can open only these destinations. The feed never supplies a URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Home,
    Downloads,
}

impl Page {
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    pub(crate) fn open(self) -> bool {
        use std::process::{Command, Stdio};
        let url = match self {
            Self::Home => "https://rera21.org/",
            Self::Downloads => "https://rera21.org/download/",
        };
        #[cfg(target_os = "windows")]
        let mut browser = {
            let mut cmd = Command::new("rundll32.exe");
            cmd.arg("url.dll,FileProtocolHandler");
            cmd
        };
        #[cfg(target_os = "macos")]
        let mut browser = Command::new("/usr/bin/open");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let mut browser = Command::new("xdg-open");

        let Ok(mut child) = browser.arg(url).stdin(Stdio::null()).spawn() else {
            return false;
        };
        // Some Linux openers wait for the browser window to close.
        let _ = std::thread::Builder::new()
            .name("browser".into())
            .spawn(move || {
                let _ = child.wait();
            });
        true
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(crate) fn open(self) -> bool {
        self == Self::Home && crate::host_hooks::open_website()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn open(self) -> bool {
        self == Self::Home && crate::browser::visit_website().is_ok()
    }
}
