use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::event::LoggedEvent;

/// Where the reading of `events.jsonl` stands: the byte after the last whole line read.
#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    offset: u64,
    lines: u64,
}

/// What the log gained since the last read.
#[derive(Debug, Default)]
pub struct Gained {
    /// The file is shorter than what was read: it was replaced, and is read from its start.
    pub restarted: bool,
    pub events: Vec<LoggedEvent>,
}

impl LogFile {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            offset: 0,
            lines: 0,
        }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the whole lines appended since the last call. A last line with no newline yet is
    /// left for a later call: the writer is still appending it, or a crash cut it short and
    /// the writer ends it before the next event. A line that does not read is skipped.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read.
    pub fn read_new(&mut self) -> io::Result<Gained> {
        let mut file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Gained::default()),
            Err(e) => return Err(e),
        };
        let len = file.metadata()?.len();
        let restarted = len < self.offset;
        if restarted {
            tracing::warn!(path = %self.path.display(), len, read = self.offset, "the event log shrank, reading it again from its start");
            self.offset = 0;
            self.lines = 0;
        }
        if len == self.offset {
            return Ok(Gained {
                restarted,
                events: Vec::new(),
            });
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file);
        let mut events = Vec::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 || line.last() != Some(&b'\n') {
                break;
            }
            self.offset += read as u64;
            self.lines += 1;
            let text = line.trim_ascii();
            if text.is_empty() {
                continue;
            }
            match LoggedEvent::parse(text) {
                Ok(event) => events.push(event),
                Err(error) => {
                    tracing::warn!(path = %self.path.display(), line = self.lines, %error, "skipping a line of the event log that does not read");
                }
            }
        }
        tracing::debug!(path = %self.path.display(), events = events.len(), offset = self.offset, "event log read");
        Ok(Gained { restarted, events })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn line(id: &str) -> String {
        format!(
            r#"{{"specversion":"1.0","id":"{id}","source":"/fournil/scheduler","type":"tech.therealm.fournil.ticket.observed","subject":"ticket/github:acme/shop#1","time":"2026-12-13T10:00:00Z","correlationid":"c","causationid":"c","data":{{"forge":"github","repository":"acme/shop","issue":1,"version":1,"state":"ready"}}}}"#
        )
    }

    fn ids(gained: &Gained) -> Vec<&str> {
        gained.events.iter().map(|e| e.id.as_str()).collect()
    }

    fn append(path: &Path, text: &str) {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn reads_every_line_already_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        append(&path, &format!("{}\n{}\n", line("e1"), line("e2")));
        let mut log = LogFile::new(&path);

        let gained = log.read_new().unwrap();

        assert_eq!(ids(&gained), ["e1", "e2"]);
    }

    #[test]
    fn reads_only_the_lines_appended_since_the_last_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        append(&path, &format!("{}\n", line("e1")));
        let mut log = LogFile::new(&path);
        log.read_new().unwrap();
        append(&path, &format!("{}\n", line("e2")));

        let gained = log.read_new().unwrap();

        assert_eq!(ids(&gained), ["e2"]);
    }

    #[test]
    fn waits_for_the_end_of_a_partial_last_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let whole = line("e2");
        let (start, end) = whole.split_at(40);
        append(&path, &format!("{}\n{start}", line("e1")));
        let mut log = LogFile::new(&path);
        log.read_new().unwrap();
        append(&path, &format!("{end}\n"));

        let gained = log.read_new().unwrap();

        assert_eq!(ids(&gained), ["e2"]);
    }

    #[test]
    fn skips_a_line_a_crash_left_unfinished_once_the_writer_ended_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        append(&path, r#"{"specversion":"1.0","id"#);
        let mut log = LogFile::new(&path);
        log.read_new().unwrap();
        append(&path, &format!("\n{}\n", line("e1")));

        let gained = log.read_new().unwrap();

        assert_eq!(ids(&gained), ["e1"]);
    }

    #[test]
    fn reads_nothing_while_the_log_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = LogFile::new(dir.path().join("events.jsonl"));

        let gained = log.read_new().unwrap();

        assert_eq!(gained.events, []);
    }

    #[test]
    fn starts_again_from_the_start_of_a_log_that_shrank() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        append(&path, &format!("{}\n{}\n", line("e1"), line("e2")));
        let mut log = LogFile::new(&path);
        log.read_new().unwrap();
        std::fs::write(&path, format!("{}\n", line("e3"))).unwrap();

        let gained = log.read_new().unwrap();

        assert!(gained.restarted);
        assert_eq!(ids(&gained), ["e3"]);
    }
}
