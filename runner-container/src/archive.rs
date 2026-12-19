//! The tar archives a run's files cross into its container in: the run's directories going in,
//! and the engine's state coming back out, which the agent may have written anything into.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// The most a container may send back: past it, what it sends is dropped.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The most entries an archive from a container may hold.
const MAX_ENTRIES: usize = 100_000;

/// What goes into a container under a name of the archive.
pub enum Source<'a> {
    Dir(&'a Path),
    EmptyDir,
    File(&'a [u8]),
}

/// Writes the archive of `entries` to `into`; returns its size. Links are stored as links, never followed: a
/// repository's symbolic link to a file of the operator's machine stays a link.
///
/// # Errors
///
/// A source cannot be read, or the archive written.
pub fn pack(entries: &[(&str, Source<'_>)], into: &Path) -> io::Result<u64> {
    let file = fs::File::create(into)?;
    let mut builder = tar::Builder::new(file);
    builder.follow_symlinks(false);
    builder.mode(tar::HeaderMode::Complete);
    for (name, source) in entries {
        match source {
            Source::Dir(path) => builder.append_dir_all(name, path)?,
            Source::EmptyDir => {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(0o755);
                header.set_size(0);
                builder.append_data(&mut header, name, io::empty())?;
            }
            Source::File(content) => {
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o644);
                header.set_size(content.len() as u64);
                builder.append_data(&mut header, name, *content)?;
            }
        }
    }
    builder.into_inner()?.sync_all()?;
    Ok(fs::metadata(into)?.len())
}

#[derive(Debug, thiserror::Error)]
pub enum UnpackError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("the archive holds more than {MAX_ENTRIES} entries")]
    TooManyEntries,
}

/// A path of the archive as a relative path of plain names, or `None` for any other.
fn plain(path: &Path) -> Option<PathBuf> {
    let mut plain = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => plain.push(name),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!plain.as_os_str().is_empty()).then_some(plain)
}

/// Extracts the regular files and directories of `archive` into `into`, skipping `keep` at its
/// top and anything else: links, devices, and any path leaving `into`. Nothing it writes
/// follows a link.
///
/// # Errors
///
/// The archive cannot be read, holds too many entries, or a file cannot be written.
pub fn unpack(archive: impl Read, into: &Path, keep: &[&str]) -> Result<usize, UnpackError> {
    let mut archive = tar::Archive::new(archive);
    let mut files = 0;
    for (count, entry) in archive.entries()?.enumerate() {
        if count >= MAX_ENTRIES {
            return Err(UnpackError::TooManyEntries);
        }
        let mut entry = entry?;
        let Some(path) = plain(&entry.path()?) else {
            continue;
        };
        if path.components().count() == 1 && keep.iter().any(|k| path.as_os_str() == *k) {
            continue;
        }
        let target = into.join(&path);
        match entry.header().entry_type() {
            tar::EntryType::Directory => create_dirs(into, &path)?,
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                if let Some(parent) = path.parent() {
                    create_dirs(into, parent)?;
                }
                let mut file = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o644)
                    .custom_flags(nix::libc::O_NOFOLLOW)
                    .open(&target)?;
                io::copy(&mut entry, &mut file)?;
                files += 1;
            }
            _ => {}
        }
    }
    Ok(files)
}

/// Creates `relative` under `base` one directory at a time, refusing to go through a link.
fn create_dirs(base: &Path, relative: &Path) -> io::Result<()> {
    let mut dir = base.to_owned();
    for name in relative.components() {
        dir.push(name);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{} is not a directory",
                    dir.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(&dir)?,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An archive holding `entries`, each a path, a type and content, written as is.
    fn archive(entries: &[(&str, tar::EntryType, &str)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, kind, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_mode(0o644);
            if *kind == tar::EntryType::Symlink {
                header.set_size(0);
                header.set_link_name(content).unwrap();
                builder.append_data(&mut header, path, io::empty()).unwrap();
            } else {
                header.set_size(content.len() as u64);
                builder
                    .append_data(&mut header, path, content.as_bytes())
                    .unwrap();
            }
        }
        builder.into_inner().unwrap()
    }

    /// An archive whose single file entry has `path` as its raw name, which the tar crate's
    /// writer refuses to write.
    fn archive_with_raw_name(path: &str) -> Vec<u8> {
        let mut header = tar::Header::new_old();
        header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(1);
        header.set_cksum();
        let mut bytes = header.as_bytes().to_vec();
        let mut block = vec![0; 512];
        block[0] = b'x';
        bytes.extend(block);
        bytes.extend(vec![0; 1024]);
        bytes
    }

    #[test]
    fn extracts_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let tar = archive(&[
            ("sessions", tar::EntryType::Directory, ""),
            ("sessions/s1.jsonl", tar::EntryType::Regular, "{}\n"),
        ]);

        let files = unpack(tar.as_slice(), dir.path(), &[]).unwrap();

        assert_eq!(files, 1);
        assert_eq!(
            fs::read_to_string(dir.path().join("sessions/s1.jsonl")).unwrap(),
            "{}\n"
        );
    }

    #[test]
    fn skips_a_path_that_climbs_out() {
        let root = tempfile::tempdir().unwrap();
        let into = root.path().join("into");
        fs::create_dir(&into).unwrap();
        let tar = archive_with_raw_name("../escaped");

        unpack(tar.as_slice(), &into, &[]).unwrap();

        assert!(!root.path().join("escaped").exists());
    }

    #[test]
    fn skips_an_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("absolute");
        let tar = archive_with_raw_name(&target.display().to_string());
        let into = tempfile::tempdir().unwrap();

        unpack(tar.as_slice(), into.path(), &[]).unwrap();

        assert!(!target.exists());
    }

    #[test]
    fn writes_nothing_through_a_link_the_archive_holds() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let into = root.path().join("into");
        fs::create_dir(&into).unwrap();
        let tar = archive(&[
            (
                "link",
                tar::EntryType::Symlink,
                &outside.display().to_string(),
            ),
            ("link/planted", tar::EntryType::Regular, "x"),
        ]);

        let _ = unpack(tar.as_slice(), &into, &[]);

        assert!(!outside.join("planted").exists());
        assert!(!into.join("link").is_symlink());
    }

    #[test]
    fn keeps_the_files_it_is_told_to_keep() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("fournil-stdout.jsonl"), "kept").unwrap();
        let tar = archive(&[("fournil-stdout.jsonl", tar::EntryType::Regular, "forged")]);

        unpack(tar.as_slice(), dir.path(), &["fournil-stdout.jsonl"]).unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("fournil-stdout.jsonl")).unwrap(),
            "kept"
        );
    }

    #[test]
    fn packs_a_link_as_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir(&tree).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", tree.join("hosts")).unwrap();
        let into = dir.path().join("packed.tar");

        pack(&[("workspace", Source::Dir(&tree))], &into).unwrap();

        let mut archive = tar::Archive::new(fs::File::open(&into).unwrap());
        let kinds: Vec<_> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().header().entry_type())
            .collect();
        assert!(kinds.contains(&tar::EntryType::Symlink), "{kinds:?}");
        assert!(!kinds.contains(&tar::EntryType::Regular), "{kinds:?}");
    }
}
