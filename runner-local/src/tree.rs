use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use domain::ports::PortError;
use domain::repo::RepoRef;

#[derive(Debug, thiserror::Error)]
#[error("{0} cannot name a directory")]
pub struct UnsafeName(String);

fn safe(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `base/<forge>/<path>.git`, a directory of its own for every repository: refuses any name
/// that would climb out of `base`, or nest in another repository's directory.
pub fn repo_dir(base: &Path, repo: &RepoRef) -> Result<PathBuf, PortError> {
    let forge = repo.forge.directory();
    let segments: Vec<_> = std::iter::once(forge.as_str())
        .chain(repo.path.split('/'))
        .collect();
    let (last, parents) = segments
        .split_last()
        .expect("a name has one segment at least");
    if !safe(&forge.replace('%', ""))
        || !segments[1..].iter().all(|s| safe(s))
        || parents.iter().any(|s| {
            Path::new(s)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("git"))
        })
    {
        return Err(PortError::Other(Box::new(UnsafeName(repo.to_string()))));
    }
    let mut dir = base.to_owned();
    dir.extend(parents);
    dir.push(format!("{last}.git"));
    Ok(dir)
}

/// A run id becomes a directory name.
pub fn run_dir(base: &Path, run: &str) -> Result<PathBuf, PortError> {
    if safe(run) {
        Ok(base.join(run))
    } else {
        Err(PortError::Other(Box::new(UnsafeName(run.to_owned()))))
    }
}

/// Creates the run's home at `home`, as a copy of `template` when there is one.
pub async fn seed_home(template: Option<&Path>, home: &Path) -> io::Result<()> {
    let (template, home) = (template.map(Path::to_owned), home.to_owned());
    tokio::task::spawn_blocking(move || match template {
        Some(template) => copy(&template, &home),
        None => fs::create_dir_all(&home),
    })
    .await
    .map_err(io::Error::other)?
}

pub fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The regular files under `root`, relative to it; symbolic links are neither listed nor
/// followed.
pub fn files(root: &Path) -> io::Result<Vec<PathBuf>> {
    fn walk(root: &Path, relative: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs::read_dir(root.join(relative))? {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &path, found)?;
            } else if kind.is_file() {
                found.push(path);
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(root, Path::new(""), &mut found)?;
    Ok(found)
}

/// The directories under `root` that [`repo_dir`] gave a repository; none when `root` is missing.
pub fn repositories(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut directories = vec![root.to_owned()];
    while let Some(directory) = directories.pop() {
        let entries = match fs::read_dir(&directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "git") {
                found.push(path);
            } else {
                directories.push(path);
            }
        }
    }
    Ok(found)
}

/// Whether `path` only goes down from where it starts.
pub fn plain(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn set_writable(path: &Path, writable: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() && !writable {
        for entry in fs::read_dir(path)? {
            set_writable(&entry?.path(), writable)?;
        }
    }
    let mut permissions = meta.permissions();
    let mode = permissions.mode();
    permissions.set_mode(if writable && meta.is_dir() {
        mode | 0o700
    } else if writable {
        mode | 0o200
    } else {
        mode & !0o222
    });
    fs::set_permissions(path, permissions)?;
    if meta.is_dir() && writable {
        for entry in fs::read_dir(path)? {
            set_writable(&entry?.path(), writable)?;
        }
    }
    Ok(())
}

/// Takes the write permission away from everything under `path`.
pub fn make_read_only(path: &Path) -> io::Result<()> {
    set_writable(path, false)
}

/// Removes `path` and everything under it, read-only parts included; a missing `path` is
/// already removed.
pub fn remove(path: &Path) -> io::Result<()> {
    match set_writable(path, true) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    }
    fs::remove_dir_all(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lays_a_repository_out_under_its_forge_and_path() {
        let dir = repo_dir(
            Path::new("/cache"),
            &RepoRef::new("gitlab.corp.example:8443", "platform/libs/proto"),
        );

        assert_eq!(
            dir.unwrap(),
            PathBuf::from("/cache/gitlab.corp.example%3A8443/platform/libs/proto.git")
        );
    }

    #[test]
    fn gives_repositories_whose_names_differ_by_an_extension_directories_of_their_own() {
        let paths = ["acme/shop", "acme/shop.js", "acme/shop.v2", "acme/shop.git"];

        let dirs = paths.map(|p| repo_dir(Path::new("/cache"), &RepoRef::new("github.com", p)));

        assert_eq!(
            dirs.map(Result::unwrap),
            [
                "/cache/github.com/acme/shop.git",
                "/cache/github.com/acme/shop.js.git",
                "/cache/github.com/acme/shop.v2.git",
                "/cache/github.com/acme/shop.git.git",
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn refuses_a_namespace_that_would_nest_in_a_repository_s_directory() {
        let repo = RepoRef::new("gitlab.corp.example", "platform/libs.git/proto");

        let dir = repo_dir(Path::new("/cache"), &repo);

        assert!(dir.is_err(), "{dir:?}");
    }

    #[test]
    fn refuses_a_repository_path_that_climbs_out() {
        let repos = [
            RepoRef::new("gitlab.corp.example", "../../etc"),
            RepoRef::new("..", "acme/shop"),
            RepoRef::new("gitlab.corp.example", "/abs"),
            RepoRef::new("gitlab.corp.example", "a//b"),
        ];

        let dirs = repos.map(|r| repo_dir(Path::new("/cache"), &r));

        assert!(dirs.iter().all(Result::is_err), "{dirs:?}");
    }

    #[test]
    fn lists_the_files_of_a_tree_without_following_its_links() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir_all(outside.join("sub")).unwrap();
        fs::write(outside.join("secret"), "x").unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::write(tree.join("sub/file"), "x").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), tree.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("dir-link")).unwrap();

        let listed = files(&tree).unwrap();

        assert_eq!(listed, [PathBuf::from("sub/file")]);
    }

    #[test]
    fn takes_only_a_path_that_goes_down_for_plain() {
        let paths = [
            "sessions/w/t_s1.jsonl",
            "../escape",
            "a/../../b",
            "/etc/passwd",
        ];

        let plain = paths.map(|path| plain(Path::new(path)));

        assert_eq!(plain, [true, false, false, false]);
    }

    #[test]
    fn removes_a_tree_it_made_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::write(tree.join("sub/file"), "x").unwrap();
        make_read_only(&tree).unwrap();

        remove(&tree).unwrap();

        assert!(!tree.exists());
    }

    #[test]
    fn removes_a_tree_that_holds_a_directory_nobody_may_list() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("closed/sub")).unwrap();
        fs::set_permissions(tree.join("closed"), fs::Permissions::from_mode(0o000)).unwrap();

        remove(&tree).unwrap();

        assert!(!tree.exists());
    }

    #[test]
    fn leaves_nothing_writable_in_a_read_only_tree() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::write(tree.join("sub/file"), "x").unwrap();

        make_read_only(&tree).unwrap();

        let write = fs::write(tree.join("sub/file"), "y");
        let create = fs::write(tree.join("sub/new"), "y");
        remove(&tree).unwrap();
        assert!(write.is_err() && create.is_err());
    }
}
