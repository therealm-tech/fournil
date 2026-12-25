//! pi's binary: the one `[engines.pi]` names, found and checked once, when fournil starts.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, thiserror::Error)]
pub enum BinaryError {
    #[error("`runner.local.pi.program` is `{}`, which is not found on the PATH", .0.display())]
    NotFound(PathBuf),
    #[error("`runner.local.pi.program` is `{}`, which cannot be run", program.display())]
    Run {
        program: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "`runner.local.pi.program` is `{}`, which fails to start with an empty home: {reason}",
        program.display()
    )]
    Fails { program: PathBuf, reason: String },
}

/// The absolute path of `program`, looked up on the `PATH` when it is a bare name.
pub(crate) fn resolve(program: &Path) -> Result<PathBuf, BinaryError> {
    let not_found = || BinaryError::NotFound(program.to_owned());
    if program.components().count() > 1 || program.is_absolute() {
        return std::path::absolute(program).map_err(|_| not_found());
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable(candidate))
        .and_then(|found| std::path::absolute(found).ok())
        .ok_or_else(not_found)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Runs `program --version` the way a run starts it, with the `PATH` and a home of its own and
/// nothing else: a launcher that reads its configuration from `HOME` fails here, not in the
/// first run.
pub(crate) fn check(program: &Path) -> Result<(), BinaryError> {
    let run_error = |source| BinaryError::Run {
        program: program.to_owned(),
        source,
    };
    let home = tempfile::tempdir().map_err(run_error)?;
    let output = Command::new(program)
        .arg("--version")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::null())
        .output()
        .map_err(run_error)?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(BinaryError::Fails {
        program: program.to_owned(),
        reason: stderr
            .trim()
            .lines()
            .last()
            .unwrap_or("no output")
            .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        // Written by a child process: a descriptor open for writing here would be inherited by
        // a `fork` on another test thread, and running the script fails with `ETXTBSY` until
        // that fork reaches its `exec`. Renaming the file into place keeps its inode, so the
        // failure too.
        let written = Command::new("sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#,
                "sh",
            ])
            .arg(&path)
            .arg(body)
            .status()
            .unwrap();
        assert!(written.success(), "{written}");
        path
    }

    #[test]
    fn keeps_an_absolute_path_as_it_is() {
        let resolved = resolve(Path::new("/opt/pi/bin/pi")).unwrap();

        assert_eq!(resolved, PathBuf::from("/opt/pi/bin/pi"));
    }

    #[test]
    fn resolves_a_name_that_is_nowhere_on_the_path_to_an_error() {
        let error = resolve(Path::new("pi-that-nobody-installed")).unwrap_err();

        assert!(matches!(error, BinaryError::NotFound(_)), "{error:?}");
        assert!(error.to_string().contains("runner.local.pi.program"));
    }

    #[test]
    fn accepts_a_binary_that_starts_with_an_empty_home() {
        let dir = tempfile::tempdir().unwrap();
        let pi = script(dir.path(), "pi", "echo 1.0.0");

        check(&pi).unwrap();
    }

    #[test]
    fn refuses_a_launcher_that_needs_the_home_it_is_not_given() {
        let dir = tempfile::tempdir().unwrap();
        let pi = script(
            dir.path(),
            "pi",
            r#"[ -f "$HOME/.launcher" ] || { echo "no launcher config" >&2; exit 1; }"#,
        );

        let error = check(&pi).unwrap_err();

        assert!(matches!(error, BinaryError::Fails { .. }), "{error:?}");
        assert!(error.to_string().contains("no launcher config"));
    }

    #[test]
    fn refuses_a_file_that_is_not_a_program() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pi");
        std::fs::write(&path, "").unwrap();

        let error = check(&path).unwrap_err();

        assert!(matches!(error, BinaryError::Run { .. }), "{error:?}");
    }
}
