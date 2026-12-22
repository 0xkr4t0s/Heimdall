//! Where the programs this helper uses are, and what they say when they fail.

use std::path::{Path, PathBuf};

/// Where Docker Desktop, Homebrew, OrbStack and Colima put programs. A helper started at login doesn't
/// get the PATH of a terminal.
const USUAL: [&str; 4] = ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", "/snap/bin"];
const USUAL_AT_HOME: [&str; 2] = [".docker/bin", ".orbstack/bin"];

/// `chosen`, or the first `name` in PATH or a usual place.
pub fn find(chosen: Option<&Path>, name: &str) -> PathBuf {
    let in_path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir().unwrap_or_default();
    let mut folders = std::env::split_paths(&in_path)
        .chain(USUAL.iter().map(PathBuf::from))
        .chain(USUAL_AT_HOME.iter().map(|f| home.join(f)));
    match chosen {
        Some(program) => program.to_owned(),
        None => folders
            .find(|f| f.is_absolute() && f.join(name).is_file())
            .map_or_else(|| name.into(), |f| f.join(name)),
    }
}

/// The last line that says something, cut to a readable length.
pub fn last_words(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it didn't say why");
    line.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_words_are_one_short_line() {
        assert_eq!(last_words(b"first\nsecond \n\n"), "second");
        assert_eq!(last_words(b""), "it didn't say why");
        assert_eq!(last_words("é".repeat(999).as_bytes()).chars().count(), 300);
    }

    #[test]
    fn a_chosen_program_is_taken_as_it_is() {
        assert_eq!(find(Some(Path::new("/nowhere/docker")), "docker"), Path::new("/nowhere/docker"));
        assert!(find(None, "sh").is_absolute());
        assert_eq!(find(None, "no-such-program"), Path::new("no-such-program"));
    }
}
