//! A scan is a single, explicit request. Candidates live only in this page
//! until the player chooses a directory and the normal link validation succeeds.
use super::{Action, Page, ProfileId, Request, Tab, scan};
use scan::Candidate;
use std::sync::{Arc, atomic::Ordering::Relaxed, mpsc};

pub(super) enum Discovery {
    Idle,
    Prompt(Option<Action>),
    Searching(Worker),
    Found {
        folders: Vec<Candidate>,
        index: usize,
        profile: ProfileId,
    },
}

impl Discovery {
    pub fn active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

pub(super) struct Worker {
    pub progress: Arc<scan::Progress>,
    result: mpsc::Receiver<Vec<Candidate>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

impl Candidate {
    fn preferred(&self, requested: ProfileId) -> ProfileId {
        if self.supports(requested) {
            requested
        } else if self.ra2 {
            ProfileId::Ra2
        } else {
            ProfileId::Yuri
        }
    }

    fn supports(&self, profile: ProfileId) -> bool {
        match profile {
            ProfileId::Ra2 => self.ra2,
            ProfileId::Yuri => self.yuri,
        }
    }
}

impl Page {
    pub(crate) fn startup(profile: ProfileId, interactive: bool) -> Self {
        let mut page = Self::new(profile, &[], interactive, None);
        if interactive && page.status.is_none() {
            if page.entries.is_empty() {
                page.discovery = Discovery::Prompt(None);
            } else if let Some(base) = &page.base
                && let Some(index) = page.slot(profile).index
                && !page.slot(profile).ready
                && let Err(error) = super::store::registered_roots(
                    base,
                    &page.entries,
                    profile,
                    &page.entries[index],
                )
            {
                page.tab = Tab::Storage;
                page.mount_error(error.to_string());
            }
        }
        page
    }

    pub(super) fn scan_key(&mut self, key: &str) {
        if let Discovery::Prompt(focus) = &mut self.discovery {
            // A stray Enter at startup must not grant access.
            match key {
                "Tab" | "ArrowLeft" | "ArrowRight" => {
                    *focus = Some(if *focus == Some(Action::Cancel) {
                        Action::AllowScan
                    } else {
                        Action::Cancel
                    });
                }
                "Enter" | "NumpadEnter" | "Space" => {
                    if let Some(action) = *focus {
                        self.scan_action(action);
                    }
                }
                "Escape" => self.scan_action(Action::Cancel),
                _ => {}
            }
            return;
        }
        let action = match key {
            "Escape" => Action::Cancel,
            "ArrowUp" | "ArrowLeft" => Action::Previous,
            "ArrowDown" | "ArrowRight" => Action::Next,
            "Enter" | "NumpadEnter" if matches!(self.discovery, Discovery::Found { .. }) => {
                Action::UseFound
            }
            _ => return,
        };
        self.scan_action(action);
    }

    pub(super) fn scan_action(&mut self, action: Action) {
        self.pressed = None;
        match action {
            Action::Language => self.zh = !self.zh,
            Action::Cancel => self.discovery = Discovery::Idle,
            Action::AllowScan => {
                let base = self.base.clone();
                self.begin_scan(move |progress| scan::find(base.as_deref(), progress));
            }
            _ => {
                let Discovery::Found {
                    folders,
                    index,
                    profile,
                } = &mut self.discovery
                else {
                    return;
                };
                match action {
                    Action::Previous | Action::Next => {
                        *index = if action == Action::Previous {
                            index.saturating_sub(1)
                        } else {
                            (*index + 1).min(folders.len() - 1)
                        };
                        *profile = folders[*index].preferred(self.profile);
                    }
                    Action::Profile(id) if folders[*index].supports(id) => *profile = id,
                    Action::UseFound if self.interactive => {
                        let path = folders[*index].path.clone();
                        let managed = folders[*index].managed.clone();
                        self.profile = *profile;
                        self.discovery = Discovery::Idle;
                        self.tab = Tab::Local;
                        self.copy = false;
                        self.choose(&path);
                        let request = managed.map_or(Request::Link(path), Request::Existing);
                        self.prepare(self.profile, request, super::Intent::Play);
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn begin_scan(
        &mut self,
        search: impl FnOnce(&scan::Progress) -> Vec<Candidate> + Send + 'static,
    ) {
        if !self.interactive || !matches!(self.discovery, Discovery::Prompt(_)) {
            return;
        }
        let progress = Arc::new(scan::Progress::default());
        let flag = progress.clone();
        let (tx, result) = mpsc::channel();
        match std::thread::Builder::new()
            .name("game-data-scan".into())
            .spawn(move || {
                let _ = tx.send(search(&flag));
            }) {
            Ok(_) => self.discovery = Discovery::Searching(Worker { progress, result }),
            Err(error) => {
                self.discovery = Discovery::Idle;
                self.error(error.to_string());
            }
        }
    }

    pub(super) fn poll_scan(&mut self) {
        let Discovery::Searching(worker) = &self.discovery else {
            return;
        };
        let result = match worker.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            result => result,
        };
        let partial = worker.progress.partial.load(Relaxed);
        self.pressed = None;
        self.discovery = Discovery::Idle;
        match result {
            Ok(folders) if !folders.is_empty() => {
                let index = folders
                    .iter()
                    .position(|f| f.supports(self.profile))
                    .unwrap_or(0);
                let profile = folders[index].preferred(self.profile);
                self.discovery = Discovery::Found {
                    folders,
                    index,
                    profile,
                };
            }
            Ok(_) => {
                let msg = if partial {
                    self.t(
                        "部分位置未能检查。请手动选择游戏目录或 ZIP 包。",
                        "Some locations could not be checked. Choose a folder or ZIP.",
                    )
                } else {
                    self.t(
                        "未找到完整资源。请手动选择游戏目录或 ZIP 包。",
                        "No installation found. Choose a folder or ZIP.",
                    )
                };
                self.status = Some((msg.into(), false));
            }
            Err(_) => self.error(self.t(
                "扫描中断，请重试或手动选择文件夹。",
                "Scan interrupted. Try again or choose a folder.",
            )),
        }
    }
}
