//! Process-local desktop release notices. No network work on the render thread.
use crate::config::Config;
use semver::Version;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const FEED: &str = "https://rera21.org/latest.json";
const MAX_BYTES: u64 = 1024;
const REFRESH: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);

fn stable(text: &str) -> Option<Version> {
    let version = Version::parse(text).ok()?;
    (version.pre.is_empty() && version.build.is_empty()).then_some(version)
}

fn decode(data: &[u8]) -> Option<Version> {
    #[derive(serde::Deserialize)]
    struct Feed<'a> {
        version: &'a str,
    }
    stable(serde_json::from_slice::<Feed>(data).ok()?.version)
}

fn fetch() -> Option<Version> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(3)))
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .into();
    let response = agent.get(FEED).header("User-Agent", "RERA21").call().ok()?;
    if response.status() != 200 {
        return None;
    }
    let data = response
        .into_body()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .ok()?;
    decode(&data)
}

enum State {
    Idle(Instant),
    Waiting(Receiver<Option<Version>>),
    Available(String),
}

pub(super) struct Check {
    current: Version,
    state: State,
}

impl Check {
    pub(super) fn new(cfg: &Config, label: &str) -> Option<Self> {
        if cfg.lobby_launch.external_updates || !cfg.interactive() || cfg.direct {
            return None;
        }
        // A checkout's revision or workspace version is not a published release.
        let current = stable(label.strip_prefix("RERA21 v")?)?;
        Some(Self {
            current,
            state: State::Idle(Instant::now()),
        })
    }

    /// Called only at the main menu. Reuse the result across profile switches
    /// and returns from battle without starting a second request.
    pub(super) fn poll(&mut self, now: Instant) -> Option<&str> {
        if let State::Idle(next) = self.state
            && now >= next
        {
            let (tx, rx) = mpsc::channel();
            let _ = std::thread::Builder::new()
                .name("release-check".into())
                .spawn(move || {
                    let _ = tx.send(fetch());
                });
            self.state = State::Waiting(rx);
        }
        if let State::Waiting(rx) = &self.state {
            self.state = match rx.try_recv() {
                Ok(Some(latest)) if latest > self.current => State::Available(latest.to_string()),
                Ok(Some(_)) => State::Idle(now + REFRESH),
                Ok(None) | Err(TryRecvError::Disconnected) => State::Idle(now + RETRY),
                Err(TryRecvError::Empty) => return None,
            };
        }
        match &self.state {
            State::Available(version) => Some(version),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(args: &[&str]) -> Config {
        crate::config::parse_from(args.iter().map(|arg| arg.to_string()), Some(".".into())).unwrap()
    }

    #[test]
    fn only_standalone_interactive_stable_releases_check_for_updates() {
        let label = "RERA21 v0.0.4";
        let cfg = config(&[]);
        assert!(Check::new(&cfg, label).is_some());
        for build in [
            "",
            "RERA21 5b151f15",
            "RERA21 v0.0.5-rc.1",
            "RERA21 v0.0.4+local",
        ] {
            assert!(Check::new(&cfg, build).is_none());
        }
        for args in [
            &["--external-updates"][..],
            &["--direct"],
            &["--frames", "1"],
            &["--frames", "1", "--offscreen"],
            &["--script", "script.txt"],
        ] {
            assert!(Check::new(&config(args), label).is_none(), "{args:?}");
        }
    }

    #[test]
    fn manifest_only_accepts_stable_versions() {
        for invalid in [
            "{}",
            "not JSON",
            r#"{"version":1}"#,
            r#"{"version":"1.0"}"#,
            r#"{"version":"01.0.1"}"#,
            r#"{"version":"1.0.1-alpha"}"#,
            r#"{"version":"1.0.1+dev"}"#,
            r#"{"version":"1.0.1","version":"1.0.2"}"#,
        ] {
            assert_eq!(decode(invalid.as_bytes()), None, "{invalid}");
        }
        assert_eq!(
            decode(br#"{"version":"0.0.10","url":"https://example.invalid"}"#),
            Some(Version::new(0, 0, 10))
        );
    }

    #[test]
    fn one_check_survives_menu_changes_and_never_offers_downgrades() {
        let now = Instant::now();
        for (version, delay) in [
            (Some(Version::new(0, 0, 8)), REFRESH),
            (Some(Version::new(0, 0, 9)), REFRESH),
            (None, RETRY),
        ] {
            let (tx, rx) = mpsc::channel();
            let mut check = Check {
                current: Version::new(0, 0, 9),
                state: State::Waiting(rx),
            };
            assert_eq!(check.poll(now), None);
            tx.send(version).unwrap();
            assert_eq!(check.poll(now), None);
            assert!(matches!(check.state,State::Idle(t) if t == now + delay));
        }
        let (tx, rx) = mpsc::channel();
        let mut check = Check {
            current: Version::new(0, 0, 9),
            state: State::Waiting(rx),
        };
        tx.send(Some(Version::new(0, 0, 10))).unwrap();
        assert_eq!(check.poll(now), Some("0.0.10"));
        assert_eq!(check.poll(now + RETRY), Some("0.0.10"));
    }
}
