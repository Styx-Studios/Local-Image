//! Writing a file whole or not at all.

use std::fs::{self, File};
use std::io::{Error, ErrorKind, Result, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// Writes `path` through a temporary file in the same folder, which takes its place only once it is whole and on the
/// disk: a failure halfway leaves the file that was there as it was, and no other. `write` gets the temporary path.
pub fn replace(path: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    // Through a link, the file it names is written, not the link.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    // A rename would pass over the protection of the file, depending on the system.
    if fs::metadata(&path).is_ok_and(|file| file.permissions().readonly()) {
        return Err(Error::new(ErrorKind::PermissionDenied, "the file is read-only"));
    }
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!(".local-image-{}-{count}.tmp", std::process::id()));
    let written =
        write(&temporary).and_then(|()| File::options().write(true).open(&temporary)?.sync_all()).and_then(|()| fs::rename(&temporary, &path));
    if written.is_err()
        && let Err(left) = fs::remove_file(&temporary)
        && left.kind() != ErrorKind::NotFound
    {
        // Not `eprintln!`: it panics when the write fails.
        let _ = writeln!(std::io::stderr(), "local-image: {} was left behind: {left}", temporary.display());
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_failure_halfway_leaves_the_file_that_was_there_and_nothing_else() {
        let folder = crate::scratch::folder("replace");
        let file = folder.join("a.txt");
        replace(&file, |to| fs::write(to, "first")).unwrap();
        let failed = replace(&file, |to| {
            fs::write(to, "sec")?;
            Err(Error::other("the disk is full"))
        });
        assert!(failed.unwrap_err().to_string().contains("the disk is full"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "first");
        assert_eq!(names(&folder), ["a.txt"]);
        replace(&file, |to| fs::write(to, "second")).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "second");
        assert_eq!(names(&folder), ["a.txt"]);
    }

    #[test]
    fn a_read_only_file_is_not_replaced() {
        let folder = crate::scratch::folder("read-only");
        let file = folder.join("a.txt");
        fs::write(&file, "kept").unwrap();
        let writable = fs::metadata(&file).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&file, read_only).unwrap();
        let refused = replace(&file, |to| fs::write(to, "new"));
        fs::set_permissions(&file, writable).unwrap();
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&file).unwrap(), "kept");
        assert_eq!(names(&folder), ["a.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link() {
        let folder = crate::scratch::folder("link");
        let (file, link) = (folder.join("a.txt"), folder.join("link.txt"));
        fs::write(&file, "old").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        replace(&link, |to| fs::write(to, "new")).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    }
}
