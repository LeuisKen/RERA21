//! A resource root serves maps/manifest.json. A full JSON URL resolves map
//! paths relative to the document. A sourceUrl can also refer to the server
//! root, but only the player chooses the origin.

use super::{
    Item, MAX_BYTES, MAX_ROWS, ProfileId, SOLO_MAX_SEATS, Source, display_title, safe_leaf,
    supported, valid_hash,
};
use serde::Deserialize;
use std::collections::HashSet;
use std::fmt::Write;
use std::time::Duration;
use ureq::{Agent, http::Uri};

const MAX_INDEX: u64 = 16 * 1024 * 1024;
const MAX_URL: usize = 4096;

fn address(s: &str) -> Result<Uri, String> {
    const BAD: &str = "Use an HTTPS map server or a loopback test address";
    if s.len() > MAX_URL || !s.is_ascii() || s.contains(['#', '\\']) {
        return Err(BAD.into());
    }
    let uri: Uri = s.parse().map_err(|_| BAD)?;
    let host = uri.host().ok_or(BAD)?;
    let local = matches!(host, "127.0.0.1" | "[::1]" | "localhost");
    if host.is_empty()
        || uri.authority().is_none_or(|a| a.as_str().contains('@'))
        || uri.port_u16() == Some(0)
        || !(uri.scheme_str() == Some("https") || (uri.scheme_str() == Some("http") && local))
    {
        return Err(BAD.into());
    }
    Ok(uri)
}

fn manifest_url(server: &str) -> Result<String, String> {
    let server = server.trim();
    let uri = address(server)?;
    if uri.path().ends_with(".json") || uri.path().ends_with("/v1/library/catalog") {
        return Ok(server.to_owned());
    }
    if uri.query().is_some() {
        return Err("Specify the full map manifest URL".into());
    }
    let base = server.trim_end_matches('/');
    if base.ends_with("/maps") {
        Ok(format!("{base}/manifest.json"))
    } else {
        Ok(format!("{base}/maps/manifest.json"))
    }
}

fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let uri = address(url)?;
    let mut builder = Agent::config_builder()
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_global(Some(Duration::from_secs(30)));
    if uri.scheme_str() == Some("http") {
        // Only loopback may use HTTP. Never route such requests through a proxy.
        builder = builder.proxy(None);
    }
    let agent: Agent = builder.build().into();
    let response = agent
        .get(url)
        .call()
        .map_err(|_| "Cannot reach the map server")?;
    if response.status() != 200 {
        return Err("Expected a direct map server response".into());
    }
    let mut body = response.into_body();
    if body.content_length().is_some_and(|n| n > limit || n == 0) {
        return Err("Unexpected map server response size".into());
    }
    body.with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| "Cannot read the map server response within the size limit".into())
}

#[derive(Deserialize)]
struct Catalog {
    #[serde(alias = "maps")]
    items: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    #[serde(alias = "file_name")]
    path: Option<String>,
    #[serde(rename = "sourceUrl")]
    source_url: Option<String>,
    #[serde(default, alias = "name")]
    title: String,
    #[serde(default, rename = "playerCount", alias = "players")]
    players: usize,
    #[serde(alias = "byte_length")]
    bytes: Option<u64>,
    sha256: Option<String>,
    profile: Option<String>,
}

fn relative(path: &str) -> Option<String> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains(['%', '?', '#'])
        || !path.split('/').all(safe_leaf)
    {
        return None;
    }
    // The manifest contains filenames, not escaped URLs.
    let mut result = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            result.push(char::from(byte));
        } else {
            write!(result, "%{byte:02X}").ok()?;
        }
    }
    Some(result)
}

fn entries(profile: ProfileId, manifest: &str, data: &[u8]) -> Result<Vec<Item>, String> {
    let catalog: Catalog = serde_json::from_slice(data).map_err(|_| "Invalid map manifest")?;
    if catalog.items.len() > MAX_ROWS {
        return Err("Map manifest exceeds the entry limit".into());
    }
    let path = manifest.split('?').next().unwrap_or_default();
    let uri = address(manifest)?;
    let origin = path
        .strip_suffix(uri.path())
        .ok_or("Invalid map server origin")?;
    let (base, _) = path
        .rsplit_once('/')
        .ok_or("Missing map server directory")?;
    let by_hash = path.ends_with("/v1/library/catalog");
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for row in catalog.items {
        if row
            .profile
            .as_deref()
            .is_some_and(|p| !p.eq_ignore_ascii_case(profile.name()))
        {
            continue;
        }
        let (parent, filename) = match (row.path.as_deref(), row.source_url.as_deref()) {
            (Some(filename), None) => (base, filename),
            (None, Some(url)) if !by_hash => {
                let path = url.strip_prefix(origin).unwrap_or(url);
                match path.strip_prefix('/') {
                    Some(filename) => (origin, filename),
                    None => (base, url),
                }
            }
            _ => continue,
        };
        let Some(name) = filename
            .rsplit('/')
            .next()
            .filter(|leaf| supported(profile, leaf))
        else {
            continue;
        };
        let Some(key) = relative(filename) else {
            continue;
        };
        if row.bytes.is_some_and(|n| !(1..=MAX_BYTES).contains(&n))
            || row.players == 1
            || row.players > SOLO_MAX_SEATS
            || row.sha256.as_deref().is_some_and(|s| !valid_hash(s))
        {
            continue;
        }
        let url = if by_hash {
            let Some(digest) = &row.sha256 else { continue };
            if filename != name || row.bytes.is_none() {
                continue;
            }
            format!("{base}/maps/{}", digest.to_ascii_lowercase())
        } else {
            format!("{parent}/{key}")
        };
        if address(&url).is_err() || !seen.insert(url.clone()) {
            continue;
        }
        rows.push(Item {
            name: name.to_owned(),
            title: display_title(&row.title, name),
            players: row.players,
            size: row.bytes.unwrap_or_default(),
            location: filename.to_owned(),
            source: Source::Download(url),
            expected_hash: row.sha256,
        });
    }
    Ok(rows)
}

pub(crate) fn remote(profile: ProfileId, server: &str) -> Result<Vec<Item>, String> {
    let url = manifest_url(server)?;
    entries(profile, &url, &get(&url, MAX_INDEX)?)
}

pub(super) fn download(url: &str) -> Result<Vec<u8>, String> {
    get(url, MAX_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_roots_json_documents_and_catalogs_have_distinct_resolution() {
        let root = "https://example.invalid/site";
        for url in [root.to_owned(), format!("{root}/"), format!("{root}/maps/")] {
            assert_eq!(
                manifest_url(&url).unwrap(),
                format!("{root}/maps/manifest.json")
            );
        }
        let url = format!("{root}/collections/spring.json?edition=4");
        assert_eq!(manifest_url(&url).unwrap(), url);
        let data = br#"{"items":[{"path":"p/a.map"}]}"#;
        let list = entries(ProfileId::Ra2, &url, data).unwrap();
        assert!(
            matches!(&list[0].source, Source::Download(s) if s == "https://example.invalid/site/collections/p/a.map")
        );
        let digest = "ba".repeat(32);
        let catalog = serde_json::json!({"maps":[
            {"name":"Oval", "file_name":"oval.yrm","players":4,"byte_length":987,"sha256":digest}
        ]})
        .to_string();
        let url = format!("{root}/v1/library/catalog");
        assert_eq!(manifest_url(&url).unwrap(), url);
        let list = entries(ProfileId::Yuri, &url, catalog.as_bytes()).unwrap();
        assert_eq!(list[0].players, 4);
        assert!(
            matches!(&list[0].source, Source::Download(s) if *s == format!("{root}/v1/library/maps/{digest}"))
        );
    }

    #[test]
    fn catalog_source_urls_keep_the_requested_origin_and_map_integrity() {
        let manifest = "https://example.invalid:8443/archive/index.json?revision=1";
        let digest = "a2".repeat(32);
        let data = serde_json::json!({"maps":[
            {"filename":"Example.mpr", "sourceUrl":"/maps/source/a.mpr", "title":"Arena",
             "players":2, "bytes":256, "sha256":digest},
            {"sourceUrl":"https://example.invalid:8443/maps/source/b.mpr"},
            {"sourceUrl":"local/c.map"},
            {"sourceUrl":"//example.invalid/maps/d.map"},
            {"sourceUrl":"https://example.invalid:8443.evil.invalid/maps/d.map"},
            {"sourceUrl":"https://example.invalid/maps/d.map"},
            {"sourceUrl":"https://example.invalid:8443@other.invalid/maps/d.map"},
            {"sourceUrl":"/maps/../d.map"},
            {"sourceUrl":"/maps/%2e%2e/d.map"},
            {"sourceUrl":"/maps/d.map","path":"file.map"},
            {"sourceUrl":"/maps/d.map","sha256":"not-a-hash"},
            {"sourceUrl":"/maps/d.map","players":1},
            {"sourceUrl":"/maps/d.map","bytes":MAX_BYTES+1},
            {"path":"/maps/d.map"}
        ]})
        .to_string();
        let rows = entries(ProfileId::Ra2, manifest, data.as_bytes()).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "a.mpr");
        assert_eq!(rows[0].title, "Arena");
        assert_eq!(rows[0].size, 256);
        assert_eq!(rows[0].players, 2);
        assert_eq!(rows[0].expected_hash.as_ref(), Some(&digest));
        assert!(rows[0].verify(&[0; 256]).is_err());
        for (item, suffix) in rows.iter().zip([
            "maps/source/a.mpr",
            "maps/source/b.mpr",
            "archive/local/c.map",
        ]) {
            assert!(
                matches!(&item.source, Source::Download(url) if *url == format!("https://example.invalid:8443/{suffix}"))
            );
        }
    }

    #[test]
    fn reject_credentials_nonlocal_insecure_origins_and_path_escapes() {
        for url in [
            "ftp://host/",
            "file:///etc",
            "https://x:y@host/",
            "http://example.invalid",
            "http://127.0.0.1.invalid",
            "https://test/#abc",
            "https://test:0/",
        ] {
            assert!(manifest_url(url).is_err(), "{url}");
        }
        for name in [
            "../x.map",
            "a/./b.map",
            "//host/x.map",
            "C:\\x.map",
            "a/%2F/b.map",
            "x.map?a=1",
            "a.map#hidden",
            "dir//a.map",
            "a\0.map",
        ] {
            assert!(relative(name).is_none(), "{name}");
        }
        assert_eq!(
            relative("地图/a b.map").unwrap(),
            "%E5%9C%B0%E5%9B%BE/a%20b.map"
        );
    }
}
