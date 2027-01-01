//! A signed catalog supplies download defaults. Player-provided URLs are
//! separate from signed mirrors. The registry only receives local ZIP paths.
#[cfg(test)]
mod tests;

use super::store::{self, Progress, Result};
use crate::library::ProfileId;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use rera21_assets::install::LIMIT;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    sync::{LazyLock, atomic::Ordering::Relaxed},
    time::Duration,
};
use tempfile::NamedTempFile;
use ureq::{Agent, http::Uri};

const MAX_ENVELOPE: u64 = 64 * 1024;

struct Config<'a> {
    url: &'a str,
    key: [u8; 32],
    channel: &'a str,
}

pub(super) fn https(url: &str) -> bool {
    !url.contains(['#', '\\']) && store::valid_url(url)
}

impl<'a> Config<'a> {
    fn new(url: &'a str, key: &str, channel: &'a str) -> Option<Self> {
        let channel = if channel.is_empty() {
            "stable"
        } else {
            channel
        };
        if !https(url)
            || channel.len() > 64
            || !channel
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return None;
        }
        let key: [u8; 32] = STANDARD.decode(key).ok()?.try_into().ok()?;
        (key != [0; 32]).then_some(Self { url, key, channel })
    }

    fn fetch(&self, agent: &Agent, progress: &Progress) -> Result<Catalog> {
        progress.add(0)?;
        let mut response = get(agent, self.url)?;
        if response.content_length().is_some_and(|n| n > MAX_ENVELOPE) {
            return Err("Resource catalog is too large".into());
        }
        let bytes = response
            .with_config()
            .limit(MAX_ENVELOPE)
            .read_to_vec()
            .map_err(|_| "Cannot read resource catalog")?;
        progress.add(0)?;
        self.verify(&bytes, Utc::now().timestamp())
    }

    fn verify(&self, bytes: &[u8], now: i64) -> Result<Catalog> {
        // Sign the exact payload bytes, not a re-serialized JSON object.
        let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| "Invalid catalog")?;
        let raw = STANDARD.decode(envelope.payload)?;
        let signature = STANDARD.decode(envelope.signature)?;
        UnparsedPublicKey::new(&ED25519, self.key)
            .verify(&raw, &signature)
            .map_err(|_| "Invalid resource catalog signature")?;
        let data: Manifest = serde_json::from_slice(&raw).map_err(|_| "Invalid catalog data")?;
        if data.version != 1 || data.channel != self.channel {
            return Err("Unexpected catalog version or channel".into());
        }
        if data.expires <= now {
            return Err("Resource catalog expired".into());
        }
        if data.ra2.is_none() && data.yuri.is_none() {
            return Err("Empty resource catalog".into());
        }
        Ok(Catalog {
            ra2: data
                .ra2
                .map(|p| p.check(ProfileId::Ra2, data.expires))
                .transpose()?,
            yuri: data
                .yuri
                .map(|p| p.check(ProfileId::Yuri, data.expires))
                .transpose()?,
        })
    }
}

static CONFIG: LazyLock<Option<Config<'static>>> = LazyLock::new(|| {
    Config::new(
        option_env!("RERA21_RESOURCE_CATALOG_URL")?,
        option_env!("RERA21_RESOURCE_PUBLIC_KEY")?,
        option_env!("RERA21_RESOURCE_CHANNEL").unwrap_or_default(),
    )
});

pub(super) fn configured() -> bool {
    CONFIG.is_some()
}

pub(super) fn load(progress: &Progress) -> Result<Catalog> {
    CONFIG
        .as_ref()
        .ok_or("No resource catalog configured")?
        .fetch(&client(30), progress)
}

fn client(seconds: u64) -> Agent {
    let builder = Agent::config_builder();
    #[cfg(test)]
    let builder = if let Some(path) = std::env::var_os("RERA21_TEST_CA") {
        use ureq::tls::{Certificate, RootCerts, TlsConfig};
        let pem = std::fs::read(path).expect("fixture CA");
        let cert = Certificate::from_pem(&pem).unwrap();
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::from([cert]))
            .build();
        builder.tls_config(tls).proxy(None)
    } else {
        builder
    };
    builder
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into()
}

fn get(agent: &Agent, url: &str) -> Result<ureq::Body> {
    let response = agent.get(url).call().map_err(|_| "Resource unavailable")?;
    if response.status() != 200 {
        return Err("Expected a direct HTTPS download".into());
    }
    Ok(response.into_body())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    channel: String,
    expires: i64,
    ra2: Option<Archive>,
    yuri: Option<Archive>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    name: String,
    bytes: u64,
    sha256: String,
    mirrors: Vec<String>,
    #[serde(default)]
    includes_ra2: bool,
}

impl Archive {
    fn check(self, profile: ProfileId, expires: i64) -> Result<Package> {
        if (self.includes_ra2 && profile != ProfileId::Yuri)
            || self.name.trim().is_empty()
            || self.name.chars().count() > 80
            || self.name.chars().any(char::is_control)
            || !(1..=LIMIT).contains(&self.bytes)
            || self.sha256.len() != 64
            || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || !(1..=8).contains(&self.mirrors.len())
            || !self.mirrors.iter().all(|url| https(url))
        {
            return Err("Invalid resource catalog entry".into());
        }
        let uri = self.mirrors[0].parse::<Uri>()?;
        Ok(Package {
            name: self.name,
            bytes: self.bytes,
            includes_ra2: self.includes_ra2,
            profile,
            expires,
            host: uri.host().ok_or("Missing server name")?.to_owned(),
            sha256: self.sha256,
            mirrors: self.mirrors,
        })
    }
}

#[derive(Clone)]
pub(super) struct Catalog {
    ra2: Option<Package>,
    yuri: Option<Package>,
}

impl Catalog {
    pub(super) fn package(&self, profile: ProfileId) -> Option<&Package> {
        match profile {
            ProfileId::Ra2 => self.ra2.as_ref(),
            ProfileId::Yuri => self.yuri.as_ref(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Package {
    pub name: String,
    pub bytes: u64,
    pub includes_ra2: bool,
    profile: ProfileId,
    expires: i64,
    host: String,
    sha256: String,
    mirrors: Vec<String>,
}

impl Package {
    pub(super) fn host(&self) -> &str {
        &self.host
    }

    pub(super) fn has_fallback(&self) -> bool {
        self.mirrors.len() > 1
    }

    pub(super) fn default_url(&self) -> &str {
        &self.mirrors[0]
    }

    pub(super) fn is_custom(&self, url: &str) -> bool {
        let url = url.trim();
        !self.mirrors.iter().any(|mirror| mirror == url)
    }

    /// The flag reports whether this ZIP actually contains a complete base game.
    pub(super) fn download_from(
        &self,
        url: &str,
        progress: &Progress,
    ) -> Result<(NamedTempFile, bool)> {
        self.download_with(&client(1800), url.trim(), progress)
    }

    fn download_with(
        &self,
        agent: &Agent,
        preferred: &str,
        progress: &Progress,
    ) -> Result<(NamedTempFile, bool)> {
        let start = progress.bytes.load(Relaxed);
        // Choose the trust path before making any request. A signed mirror
        // failure must never retry the same bytes as a custom download.
        if self.is_custom(preferred) {
            if !https(preferred) {
                return Err("Use a direct HTTPS ZIP link without credentials".into());
            }
            progress.add(0)?;
            progress.downloading.store(true, Relaxed);
            let result =
                get(agent, preferred).and_then(|body| store::save_download(body, progress));
            progress.downloading.store(false, Relaxed);
            let result = result.and_then(|file| {
                let (ra2, yuri) = store::detect(file.path(), progress)?;
                let supported = match self.profile {
                    ProfileId::Ra2 => ra2,
                    ProfileId::Yuri => yuri,
                };
                if !supported {
                    return Err("ZIP does not match the requested game".into());
                }
                Ok((file, ra2))
            });
            if result.is_err() {
                progress.bytes.store(start, Relaxed);
            }
            return result;
        }
        let fallbacks = self
            .mirrors
            .iter()
            .map(String::as_str)
            .filter(|&url| url != preferred);
        for url in std::iter::once(preferred).chain(fallbacks) {
            progress.add(0)?;
            if self.expires <= Utc::now().timestamp() {
                return Err("Resource catalog expired".into());
            }
            progress.downloading.store(true, Relaxed);
            let result = self.fetch_zip(agent, url, progress);
            progress.downloading.store(false, Relaxed);
            if let Ok(file) = result {
                progress.add(0)?;
                let wanted = (
                    self.profile == ProfileId::Ra2 || self.includes_ra2,
                    self.profile == ProfileId::Yuri,
                );
                let contents = store::detect(file.path(), progress)?;
                if contents != wanted {
                    return Err("ZIP does not match the requested game".into());
                }
                return Ok((file, contents.0));
            }
            progress.bytes.store(start, Relaxed);
        }
        progress.add(0)?;
        Err("Cannot download or verify the requested ZIP".into())
    }

    fn fetch_zip(&self, agent: &Agent, url: &str, progress: &Progress) -> Result<NamedTempFile> {
        let mut body = get(agent, url)?;
        if body.content_length().is_some_and(|n| n != self.bytes) {
            return Err("Unexpected ZIP length".into());
        }
        let mut file = tempfile::Builder::new().suffix(".zip").tempfile()?;
        self.copy_verified(body.as_reader(), &mut file, progress)?;
        Ok(file)
    }

    fn copy_verified(
        &self,
        mut input: impl Read,
        mut output: impl Write,
        progress: &Progress,
    ) -> Result<()> {
        let mut buffer = [0; 64 * 1024];
        let mut hash = Sha256::new();
        let mut left = self.bytes;
        loop {
            progress.add(0)?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            left = left
                .checked_sub(n as u64)
                .ok_or("ZIP exceeds declared length")?;
            output.write_all(&buffer[..n])?;
            hash.update(&buffer[..n]);
            progress.add(n as u64)?;
        }
        if left != 0
            || !self
                .sha256
                .eq_ignore_ascii_case(&format!("{:x}", hash.finalize()))
        {
            return Err("ZIP integrity check failed".into());
        }
        Ok(())
    }
}
