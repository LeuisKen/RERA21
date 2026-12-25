//! Folder for the settings the player changes in the client. It is separate from the mounted game data.
use std::ffi::OsString;
use std::path::PathBuf;

/// `None` when the system names no home folder. Settings then last for the session only.
pub(crate) fn directory() -> Option<PathBuf> {
    locate(|key| {
        // Tests must not read or change the settings of the person who runs them.
        (!cfg!(test) || key == "RERA21_CONFIG_DIR")
            .then(|| std::env::var_os(key))
            .flatten()
    })
}

/// Windows sets `USERPROFILE` for every process. Only Unix-style shells such as
/// Git Bash add `HOME`, normally with the same folder.
fn locate(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let folder = |key| var(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    folder("RERA21_CONFIG_DIR").or_else(|| {
        folder("HOME")
            .or_else(|| folder("USERPROFILE"))
            .map(|home| home.join(".config/rera21"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)]) -> Option<PathBuf> {
        locate(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(value))
        })
    }

    #[test]
    fn windows_profile_is_used_when_no_shell_sets_home() {
        let expected = PathBuf::from("profile").join(".config/rera21");
        let profile = ("USERPROFILE", "profile");
        assert_eq!(with(&[profile]), Some(expected.clone()));
        assert_eq!(with(&[("HOME", ""), profile]), Some(expected));
    }

    #[test]
    fn explicit_folder_and_home_keep_their_priority() {
        let home = [("USERPROFILE", "profile"), ("HOME", "home")];
        assert_eq!(
            with(&home),
            Some(PathBuf::from("home").join(".config/rera21"))
        );
        let [profile, home] = home;
        let explicit = ("RERA21_CONFIG_DIR", "chosen");
        assert_eq!(with(&[profile, home, explicit]), Some("chosen".into()));
    }

    #[test]
    fn missing_or_empty_variables_give_no_folder() {
        assert_eq!(with(&[]), None);
        let empty = [("RERA21_CONFIG_DIR", ""), ("HOME", ""), ("USERPROFILE", "")];
        assert_eq!(with(&empty), None);
    }
}
