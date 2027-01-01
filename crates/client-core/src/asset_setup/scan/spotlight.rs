use super::{allowed_root, output};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

pub(super) fn indexed(home: Option<&Path>, cancel: &AtomicBool) -> Option<Vec<PathBuf>> {
    let root = home.filter(|d| allowed_root(d))?;
    let mut query = Command::new("/usr/bin/mdfind");
    query
        .args(["-0", "-onlyin"])
        .arg(root)
        .arg(r#"(kMDItemFSName == "ra2.mix"c || kMDItemFSName == "ra2md.mix"c)"#);
    output(query, cancel).map(|bytes| folders(&bytes, root))
}

fn folders(bytes: &[u8], root: &Path) -> Vec<PathBuf> {
    bytes
        .split(|&b| b == 0)
        .filter_map(|raw| {
            let file = Path::new(OsStr::from_bytes(raw));
            let relative = file.strip_prefix(root).ok()?;
            if relative
                .components()
                .any(|c| !matches!(c, Component::Normal(s) if !s.as_bytes().starts_with(b".")))
            {
                return None;
            }
            let name = file.file_name()?;
            (name.eq_ignore_ascii_case("ra2.mix") || name.eq_ignore_ascii_case("ra2md.mix"))
                .then(|| file.parent().map(Path::to_owned))?
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricts_results_to_exact_local_names_within_scope() {
        let data = b"/catalog/x/Game\nA/RA2.MIX\0/catalog/xy/ra2.mix\0/catalog/x/.other/ra2.mix\0/catalog/x/../ra2.mix\0/catalog/x/not-ra2.mix\0/catalog/x/Second/ra2md.mix\0";
        assert_eq!(
            folders(data, Path::new("/catalog/x")),
            [
                Path::new("/catalog/x/Game\nA"),
                Path::new("/catalog/x/Second")
            ]
        );
    }
}
