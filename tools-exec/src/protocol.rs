//! What the client and the server say to each other. Whatever an agent started can take the
//! server's place on the socket, so neither end believes the other: lengths are bounded, and the
//! client only ever prints and exits.

use std::io::{self, Read, Write};

/// The longest directory or command: more than the kernel lets one argument hold.
const MAX_FIELD: usize = 1 << 20;
/// The most output one frame carries.
pub const MAX_CHUNK: usize = 64 * 1024;

/// A command to run, and the directory to run it in.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub directory: Vec<u8>,
    pub command: Vec<u8>,
}

/// What the server answers a command with, the last frame being any but the output's.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    /// The command's exit status, as a shell gives it.
    Exited(u8),
    /// The command could not be started.
    Refused(Vec<u8>),
}

fn too_long(length: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{length} bytes are more than the protocol allows"),
    )
}

fn write_field(to: &mut impl Write, field: &[u8], max: usize) -> io::Result<()> {
    let length = u32::try_from(field.len())
        .ok()
        .filter(|_| field.len() <= max)
        .ok_or_else(|| too_long(field.len()))?;
    to.write_all(&length.to_be_bytes())?;
    to.write_all(field)
}

fn read_field(from: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if length > max {
        return Err(too_long(length));
    }
    let mut field = vec![0; length];
    from.read_exact(&mut field)?;
    Ok(field)
}

impl Request {
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        write_field(to, &self.directory, MAX_FIELD)?;
        write_field(to, &self.command, MAX_FIELD)
    }

    pub fn read(from: &mut impl Read) -> io::Result<Self> {
        Ok(Self {
            directory: read_field(from, MAX_FIELD)?,
            command: read_field(from, MAX_FIELD)?,
        })
    }
}

impl Frame {
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let (kind, payload): (u8, &[u8]) = match self {
            Self::Stdout(output) => (1, output),
            Self::Stderr(output) => (2, output),
            Self::Exited(status) => (3, std::slice::from_ref(status)),
            Self::Refused(reason) => (4, reason),
        };
        to.write_all(&[kind])?;
        write_field(to, payload, MAX_CHUNK)
    }

    pub fn read(from: &mut impl Read) -> io::Result<Self> {
        let mut kind = [0];
        from.read_exact(&mut kind)?;
        let payload = read_field(from, MAX_CHUNK)?;
        match (kind[0], payload.as_slice()) {
            (1, _) => Ok(Self::Stdout(payload)),
            (2, _) => Ok(Self::Stderr(payload)),
            (3, [status]) => Ok(Self::Exited(*status)),
            (4, _) => Ok(Self::Refused(payload)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "an unknown frame",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_the_request_it_wrote() {
        let request = Request {
            directory: b"/work".to_vec(),
            command: b"printf 'a\\nb'".to_vec(),
        };
        let mut wire = Vec::new();
        request.write(&mut wire).unwrap();

        let read = Request::read(&mut wire.as_slice()).unwrap();

        assert_eq!(read, request);
    }

    #[test]
    fn reads_back_every_frame_it_wrote() {
        let frames = [
            Frame::Stdout(b"out".to_vec()),
            Frame::Stderr(vec![]),
            Frame::Exited(137),
            Frame::Refused(b"no bash".to_vec()),
        ];
        let mut wire = Vec::new();
        for frame in &frames {
            frame.write(&mut wire).unwrap();
        }

        let mut from = wire.as_slice();
        let read = frames.each_ref().map(|_| Frame::read(&mut from).unwrap());

        assert_eq!(read, frames);
    }

    #[test]
    fn refuses_a_length_over_the_bound_before_reading_it() {
        let wire = [1, 0xff, 0xff, 0xff, 0xff];

        let read = Frame::read(&mut wire.as_slice());

        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn refuses_a_frame_of_an_unknown_kind() {
        let wire = [9, 0, 0, 0, 0];

        let read = Frame::read(&mut wire.as_slice());

        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
