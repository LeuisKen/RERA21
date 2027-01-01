//! Read installation hints from the local registry and Windows Search.
//! The fixed queries never execute or interpolate values from either source.
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 volume queries have no standard library equivalent"
)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
}

#[cfg(windows)]
fn drive_type(letter: u8) -> u32 {
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a live, nul-terminated Windows drive root.
    #[expect(unsafe_code, reason = "the volume root is terminated above")]
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    kind
}

#[cfg(windows)]
pub(super) fn local(letter: u8) -> bool {
    // A mapped network share can also have a drive letter.
    matches!(drive_type(letter), 2 | 3)
}

#[cfg(windows)]
pub(super) fn fixed_drives() -> impl Iterator<Item = PathBuf> {
    // SAFETY: no input arguments or caller-owned buffers.
    #[expect(unsafe_code, reason = "parameterless Win32 volume enumeration")]
    let mask = unsafe { GetLogicalDrives() };
    (b'A'..=b'Z')
        .filter(move |n| mask & (1 << (*n - b'A')) != 0 && drive_type(*n) == 3)
        .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
}

#[derive(Default)]
pub(super) struct Records {
    pub steam: Vec<PathBuf>,
    pub games: Vec<PathBuf>,
    pub user: Vec<PathBuf>,
}

// Keep paths as data, even for legacy InstallPath values pointing at an executable.
// Do not let a bad entry turn an installation hint into a drive-wide scan.
fn folder(raw: &str) -> Option<PathBuf> {
    let normalized = raw.trim().trim_matches('"').replace('/', "\\");
    let mut path = normalized.trim_end_matches('\\');
    let (drive, tail) = path.split_once(":\\")?;
    if drive.len() != 1
        || !drive.as_bytes()[0].is_ascii_alphabetic()
        || tail.to_ascii_lowercase().contains(".exe ")
        || tail.contains([':', '"', '*', '?', '<', '>', '|'])
        || tail.chars().any(char::is_control)
        || tail
            .split('\\')
            .any(|part| part.is_empty() || part.ends_with([' ', '.']))
    {
        return None;
    }
    if tail
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
    {
        path = path.rsplit_once('\\')?.0;
        if path.len() <= 3 {
            return None;
        }
    }
    Some(PathBuf::from(path))
}

fn parse(bytes: &[u8]) -> Records {
    let mut roots = Records::default();
    for line in bytes.split(|&b| b == b'\n') {
        let Ok(row) = std::str::from_utf8(line) else {
            continue;
        };
        let Some((kind, raw)) = row.split_once('\t') else {
            continue;
        };
        let items = match kind {
            "steam" => &mut roots.steam,
            "game" => &mut roots.games,
            "user" => &mut roots.user,
            _ => continue,
        };
        if let Some(path) = folder(raw) {
            items.push(path);
        }
    }
    for items in [&mut roots.steam, &mut roots.games, &mut roots.user] {
        items.sort_unstable();
        items.dedup();
    }
    roots
}

#[cfg(windows)]
fn query(script: &'static str, cancel: &AtomicBool) -> Option<Records> {
    // A tab-delimited UTF-8 stream avoids quoting and locale-dependent table output.
    const HEADER: &str = r#"
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$ErrorActionPreference = 'SilentlyContinue'
function Emit($kind, $path) {
    if ($path -isnot [string] -or $path -match '[\x00-\x1f]') { return }
    $p = $path.Trim().Trim([char]34)
    if ($p -notmatch '^[a-z]:[\\/]') { return }
    $drive = [IO.DriveInfo]::new($p.Substring(0,1))
    if ([string]$drive.DriveType -in 'Fixed','Removable') {
        [Console]::WriteLine($kind + [char]9 + $p)
    }
}
"#;
    let root = std::env::var("SystemRoot").ok().and_then(|s| folder(&s))?;
    let mut cmd =
        std::process::Command::new(root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg([HEADER, script].concat());
    super::output(cmd, cancel).as_deref().map(parse)
}

#[cfg(windows)]
pub(super) fn records(cancel: &AtomicBool) -> Records {
    query(
        r#"
$folders = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders')
if ($folders) {
    foreach ($name in 'Desktop','Personal','{374DE290-123F-4565-9164-39C4925E467B}') {
        Emit 'user' ($folders.GetValue($name))
    }
    $folders.Close()
}
$product = 'Red[ _-]*Alert[ _-]*(2|II)|^Yuri$|\bYuri.?s[ _-]*Revenge\b|^RA2(MD)?$|红色警戒|紅色警戒|红警|紅警'
foreach ($hive in 'LocalMachine','CurrentUser') {
    foreach ($view in 'Registry32','Registry64') {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive, $view)
        $steam = $base.OpenSubKey('SOFTWARE\Valve\Steam')
        if ($steam) {
            Emit 'steam' ($steam.GetValue('SteamPath'))
            Emit 'steam' ($steam.GetValue('InstallPath'))
            $steam.Close()
        }
        foreach ($branch in 'Westwood','EA Games','Electronic Arts\EA Games','Electronic Arts','Microsoft\Windows\CurrentVersion\Uninstall') {
            $parent = $base.OpenSubKey('SOFTWARE\' + $branch)
            if (!$parent) { continue }
            foreach ($name in $parent.GetSubKeyNames()) {
                $key = $parent.OpenSubKey($name)
                if (!$key) { continue }
                if ($name -match $product -or $key.GetValue('DisplayName') -match $product) {
                    foreach ($field in 'Install Dir','InstallDir','InstallPath','InstallLocation','Path','Folder') {
                        Emit 'game' ($key.GetValue($field))
                    }
                }
                $key.Close()
            }
            $parent.Close()
        }
        $base.Close()
    }
}
"#,
        cancel,
    ).unwrap_or_default()
}

#[cfg(windows)]
pub(super) fn indexed(cancel: &AtomicBool) -> Option<Vec<PathBuf>> {
    query(r#"
$ErrorActionPreference = 'Stop'
$db = [System.Data.OleDb.OleDbConnection]::new('Provider=Search.CollatorDSO.1;Extended Properties=''Application=Windows'';')
try {
    $db.Open()
    $cmd = $db.CreateCommand()
    $cmd.CommandText = 'SELECT System.ItemPathDisplay FROM SYSTEMINDEX WHERE SCOPE=''file:'' AND (System.FileName=''ra2.mix'' OR System.FileName=''ra2md.mix'')'
    $rows = $cmd.ExecuteReader()
    while ($rows.Read()) {
        Emit 'game' ([IO.Path]::GetDirectoryName($rows.GetString(0)))
    }
} finally {
    $db.Dispose()
}
"#, cancel).map(|r| r.games)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_steam_and_legacy_paths_are_separate_and_deduplicated() {
        let records = parse(
            concat!(
                "steam\tD:/Steam Library/\r\n",
                "steam\tD:\\Steam Library\n",
                "game\t\"C:\\游戏\\RA2.EXE\"\n",
                "user\tE:\\Folders\\我的文档\r\n",
                "ignored\tD:\\Other\n"
            )
            .as_bytes(),
        );
        assert_eq!(records.steam, [PathBuf::from(r"D:\Steam Library")]);
        assert_eq!(records.games, [PathBuf::from(r"C:\游戏")]);
        assert_eq!(records.user, [PathBuf::from(r"E:\Folders\我的文档")]);
    }

    #[test]
    fn invalid_hints_do_not_expand_the_search() {
        for path in [
            r"\\host\share",
            r"\\?\C:\Game",
            "C:/",
            "C:relative",
            "A:/game.exe",
            "D:/games/../other",
            "E:/./path",
            "F:/file:stream",
            "C:/Uninstall.exe /S",
            "C:/RA2/Setup.EXE -launch",
            r#""C:\RA2\game.exe" -d"#,
            "C:/folder\0file",
        ] {
            assert!(folder(path).is_none(), "{path}");
        }
        assert!(parse(b"game\tC:/\xff\n").games.is_empty());
    }
}
