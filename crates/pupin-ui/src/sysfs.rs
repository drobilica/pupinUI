//! Small reads from /sys and /proc.

use std::path::{Path, PathBuf};
use std::str::FromStr;

/// A file's trimmed text.
pub fn text(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// A file holding one value, such as `brightness` or `capacity`.
pub fn read<T: FromStr>(path: impl AsRef<Path>) -> Option<T> {
    text(path)?.parse().ok()
}

/// Entries of a folder such as `/sys/class/backlight` or `/dev/input`, in the kernel's order.
pub fn entries(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

pub fn class(name: &str) -> Vec<PathBuf> {
    entries(Path::new("/sys/class").join(name))
}

pub fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// Every running process id; None when /proc cannot be read.
pub fn pids() -> Option<Vec<i32>> {
    let rd = std::fs::read_dir("/proc").ok()?;
    Some(rd.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
}

/// Fields of `/proc/<pid>/stat` after the command name: state, parent pid, ...
pub fn stat_fields(pid: i32) -> Option<Vec<String>> {
    stat_after_comm(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

fn stat_after_comm(stat: &str) -> Option<Vec<String>> {
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    Some(rest.split_whitespace().map(str::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_fields_skip_a_command_name_with_spaces_and_parens() {
        let f = stat_after_comm("42 (my (odd) app) S 7 42 42 0").unwrap();
        assert_eq!(&f[..2], ["S", "7"]);
        assert_eq!(stat_after_comm("42 (cut)"), Some(vec![]));
        assert_eq!(stat_after_comm("no parens"), None);
    }
}
