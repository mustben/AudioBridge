//! Bounded local logs. Only exact application-owned filenames are retained/pruned.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
pub const MAX_BYTES: u64 = 1024 * 1024;
const SESSION_FILES: usize = 5;

/// Local folder for logs and diagnostic reports, shared by every binary.
/// Falls back to the temporary folder when `LOCALAPPDATA` is absent, so that
/// the tray, its worker and the console never disagree on where logs live.
pub fn log_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("AudioBridgeRust")
        .join("logs")
}

/// The single previous segment kept next to a rotated log: `<name>.1`.
pub fn previous_segment(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Reserve one slot for the active session, which must never be pruned.
/// With no active session, all five slots are available for retained logs.
pub fn prune_sessions(root: &Path, active: Option<&Path>) -> io::Result<()> {
    prune_owned(root, "session-", ".log", active)
}

/// Diagnostic reports follow the same bound as session logs: the newest five.
pub fn prune_diagnostics(root: &Path, active: Option<&Path>) -> io::Result<()> {
    prune_owned(root, "diagnostic-", ".txt", active)
}

/// Removes surplus or oversized `{prefix}{stamp}-{pid}{suffix}` files.
/// One undeletable or unreadable entry (for example a log held open by an
/// editor) never stops the others from being pruned; the first error is
/// returned once every candidate has been tried.
fn prune_owned(root: &Path, prefix: &str, suffix: &str, active: Option<&Path>) -> io::Result<()> {
    let mut first_error = None;
    let mut files = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                first_error.get_or_insert(e);
                continue;
            }
        };
        if active.is_some_and(|path| path == entry.path()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
        else {
            continue;
        };
        let Some((stamp, pid)) = stem.split_once('-') else {
            continue;
        };
        if stamp.is_empty()
            || pid.is_empty()
            || !stamp.bytes().all(|c| c.is_ascii_digit())
            || !pid.bytes().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(e) => {
                first_error.get_or_insert(e);
                continue;
            }
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        files.push((
            stamp.parse::<u128>().unwrap_or(0),
            entry.path(),
            metadata.len(),
        ));
    }
    files.sort_by_key(|(stamp, _, _)| std::cmp::Reverse(*stamp));
    let keep = SESSION_FILES - usize::from(active.is_some());
    for (index, (_, path, bytes)) in files.into_iter().enumerate() {
        if index < keep && bytes <= MAX_BYTES {
            continue;
        }
        // A retired log takes its previous segment with it.
        for file in [previous_segment(&path), path] {
            match fs::remove_file(file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    first_error.get_or_insert(e);
                }
                _ => (),
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// With `backup`, a full log keeps one previous segment (`<name>.1`); without
/// it, the log restarts empty. Oversized individual entries are truncated at a
/// UTF-8 boundary.
pub fn append(path: &Path, text: &str, backup: bool) -> io::Result<()> {
    let mut end = text.len().min(MAX_BYTES as usize - 1);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let bytes = end as u64 + 1;
    let current_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let previous = previous_segment(path);
    if backup && fs::metadata(&previous).is_ok_and(|m| m.len() > MAX_BYTES) {
        fs::remove_file(&previous)?;
    }
    if current_bytes + bytes > MAX_BYTES {
        if backup {
            match fs::remove_file(&previous) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            if current_bytes > MAX_BYTES {
                fs::remove_file(path)?;
            } else {
                fs::rename(path, previous)?;
            }
        } else {
            fs::File::create(path)?;
        }
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{}", &text[..end])
}

pub fn session_path(root: &Path, stamp: u128, pid: u32) -> PathBuf {
    root.join(format!("session-{stamp}-{pid}.log"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locked_log_does_not_stop_pruning_and_diagnostics_are_bounded() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!(
            "ab-prune-locked-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        for n in 0..8 {
            fs::write(session_path(&root, n, 7), "session").unwrap();
        }
        // Oldest file is held open without FILE_SHARE_DELETE: removal fails.
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .open(session_path(&root, 0, 7))
            .unwrap();
        assert!(prune_sessions(&root, None).is_err());
        let remaining = |prefix: &str| {
            fs::read_dir(&root)
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(prefix)
                })
                .count()
        };
        // The five newest survive, every other unlocked file was still removed.
        assert_eq!(remaining("session-"), 6);
        assert!(session_path(&root, 0, 7).exists());
        assert!(!session_path(&root, 1, 7).exists());
        drop(locked);
        for n in 0..9 {
            fs::write(root.join(format!("diagnostic-{n}-7.txt")), "report").unwrap();
        }
        let foreign = root.join("diagnostic-notes.txt");
        fs::write(&foreign, "preserve").unwrap();
        let active = root.join("diagnostic-8-7.txt");
        prune_diagnostics(&root, Some(&active)).unwrap();
        assert_eq!(
            remaining("diagnostic-"),
            6,
            "active, four newer reports, foreign"
        );
        assert!(active.exists());
        assert!(root.join("diagnostic-4-7.txt").exists());
        assert!(!root.join("diagnostic-3-7.txt").exists());
        assert_eq!(fs::read_to_string(foreign).unwrap(), "preserve");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn full_session_log_keeps_previous_segment_and_retention_removes_both() {
        let root = std::env::temp_dir().join(format!(
            "ab-session-segment-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let oldest = session_path(&root, 0, 7);
        append(&oldest, "earlier history", true).unwrap();
        append(&oldest, &"x".repeat(MAX_BYTES as usize), true).unwrap();
        append(&oldest, "latest", true).unwrap();
        assert_eq!(fs::read_to_string(&oldest).unwrap(), "latest\n");
        assert_eq!(previous_segment(&oldest), root.join("session-0-7.log.1"));
        assert!(
            fs::metadata(previous_segment(&oldest)).unwrap().len() <= MAX_BYTES,
            "previous segment is bounded"
        );
        for n in 1..=5 {
            fs::write(session_path(&root, n, 7), "session").unwrap();
        }
        prune_sessions(&root, None).unwrap();
        assert!(!oldest.exists());
        assert!(
            !previous_segment(&oldest).exists(),
            "segment must not outlive its session"
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), 5);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn rotation_retention_and_foreign_files() {
        let root = std::env::temp_dir().join(format!(
            "ab-retention-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        for n in 0..9 {
            fs::write(session_path(&root, n, 7), "session").unwrap();
        }
        let foreign = root.join("session-personal-notes.log");
        fs::write(&foreign, "preserve").unwrap();
        prune_sessions(&root, None).unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 6);
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "preserve");
        let tray = root.join("tray.log");
        for _ in 0..4 {
            append(&tray, &"é".repeat(MAX_BYTES as usize), true).unwrap();
        }
        assert!(fs::metadata(&tray).unwrap().len() <= MAX_BYTES);
        assert!(fs::metadata(tray.with_extension("log.1")).unwrap().len() <= MAX_BYTES);
        let session = session_path(&root, 8, 7);
        append(&session, &"x".repeat(MAX_BYTES as usize), false).unwrap();
        append(&session, "latest", false).unwrap();
        assert_eq!(fs::read_to_string(session).unwrap(), "latest\n");
        // Legacy oversized tray segments must not defeat the new bound.
        fs::write(&tray, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        fs::write(
            tray.with_extension("log.1"),
            vec![b'x'; MAX_BYTES as usize + 1],
        )
        .unwrap();
        append(&tray, "migrated", true).unwrap();
        assert_eq!(fs::read_to_string(&tray).unwrap(), "migrated\n");
        assert!(!tray.with_extension("log.1").exists());
        assert!(append(&root.join("absent/log"), "failure", false).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
