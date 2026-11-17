//! `Content-Length` framing, as in the Language Server Protocol.
//!
//! ```text
//! Content-Length: 42\r\n
//! \r\n
//! {"jsonrpc":"2.0",...}
//! ```

use std::io::{self, BufRead, Read, Write};

use thiserror::Error;

use crate::limits::MAX_MESSAGE_BYTES;

const HEADER: &str = "content-length:";
/// Longest header line accepted; real headers are a few dozen bytes.
const MAX_HEADER_LINE: usize = 1024;

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("stream closed")]
    Closed,
    #[error("invalid frame header: {0}")]
    Header(String),
    #[error("message of {0} bytes exceeds the {MAX_MESSAGE_BYTES} byte limit")]
    TooLarge(usize),
}

/// Reads one frame body. Returns [`FrameError::Closed`] on a clean EOF
/// between frames.
///
/// # Errors
///
/// Fails on I/O errors, malformed or missing headers, a truncated body, or a
/// body larger than [`MAX_MESSAGE_BYTES`].
pub fn read_frame(reader: &mut impl BufRead) -> Result<Vec<u8>, FrameError> {
    let mut length = None;
    let mut first = true;
    loop {
        let mut line = Vec::new();
        let read =
            Read::take(&mut *reader, MAX_HEADER_LINE as u64 + 1).read_until(b'\n', &mut line)?;
        if read == 0 {
            return Err(if first {
                FrameError::Closed
            } else {
                FrameError::Header("stream ended inside the header".to_owned())
            });
        }
        first = false;
        if !line.ends_with(b"\n") {
            return Err(FrameError::Header("header line too long".to_owned()));
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some(value) = line
            .get(..HEADER.len())
            .filter(|name| name.eq_ignore_ascii_case(HEADER))
            .map(|_| line[HEADER.len()..].trim())
        {
            let value: usize = value
                .parse()
                .map_err(|_| FrameError::Header(format!("bad Content-Length {value:?}")))?;
            length = Some(value);
        }
        // Other headers (Content-Type) are ignored.
    }
    let length = length.ok_or_else(|| FrameError::Header("missing Content-Length".to_owned()))?;
    if length > MAX_MESSAGE_BYTES {
        return Err(FrameError::TooLarge(length));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(body)
}

/// Writes one frame and flushes.
///
/// # Errors
///
/// Fails on I/O errors or a body larger than [`MAX_MESSAGE_BYTES`].
pub fn write_frame(writer: &mut impl Write, body: &[u8]) -> Result<(), FrameError> {
    if body.len() > MAX_MESSAGE_BYTES {
        return Err(FrameError::TooLarge(body.len()));
    }
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor, Read};

    use super::{FrameError, read_frame, write_frame};
    use crate::limits::MAX_MESSAGE_BYTES;

    /// Delivers at most `chunk` bytes per read, like a pipe under load.
    struct Trickle<R> {
        inner: R,
        chunk: usize,
    }

    impl<R: Read> Read for Trickle<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let len = buf.len().min(self.chunk);
            self.inner.read(&mut buf[..len])
        }
    }

    #[test]
    fn round_trips_several_frames_through_partial_reads() {
        let mut stream = Vec::new();
        write_frame(&mut stream, br#"{"a":1}"#).unwrap();
        write_frame(&mut stream, "{\"text\":\"中文\"}".as_bytes()).unwrap();
        let mut reader = BufReader::new(Trickle {
            inner: Cursor::new(stream),
            chunk: 3,
        });
        assert_eq!(read_frame(&mut reader).unwrap(), br#"{"a":1}"#);
        assert_eq!(
            read_frame(&mut reader).unwrap(),
            "{\"text\":\"中文\"}".as_bytes()
        );
        assert!(matches!(read_frame(&mut reader), Err(FrameError::Closed)));
    }

    #[test]
    fn accepts_lf_only_headers_and_ignores_content_type() {
        let mut reader = Cursor::new(&b"content-length: 2\nContent-Type: x\n\n{}"[..]);
        assert_eq!(read_frame(&mut reader).unwrap(), b"{}");
    }

    #[test]
    fn rejects_bad_headers_truncation_and_oversized_frames() {
        let cases: [&[u8]; 4] = [
            b"Content-Type: x\r\n\r\n{}",
            b"Content-Length: two\r\n\r\n{}",
            b"Content-Length: 10\r\n\r\n{}",
            b"Content-Length: 2\r\n",
        ];
        for case in cases {
            assert!(read_frame(&mut Cursor::new(case)).is_err(), "{case:?}");
        }
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE_BYTES + 1);
        assert!(matches!(
            read_frame(&mut Cursor::new(huge.into_bytes())),
            Err(FrameError::TooLarge(_))
        ));
        let long_header = vec![b'x'; 4096];
        assert!(matches!(
            read_frame(&mut Cursor::new(long_header)),
            Err(FrameError::Header(_))
        ));
    }
}
