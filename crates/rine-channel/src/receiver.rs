use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::frame;
use crate::{DevEvent, QueryAnswer, QueryFrame, StateQuery};

/// One frame on the dev connection: an event row, or a query's answer
/// beside them (issue #73, roadmap R8b). Answer frames are additive: every
/// event frame keeps its shape.
#[derive(Debug)]
pub enum DevFrame {
    Event(DevEvent),
    Answer(QueryAnswer),
}

/// Receives DevEvents from the rine process over a Unix domain socket.
pub struct DevReceiver {
    stream: UnixStream,
    _listener: UnixListener,
    _socket_path: PathBuf,
}

impl DevReceiver {
    /// Bind a listening socket and wait for the rine process to connect.
    pub fn bind(socket_path: &Path) -> io::Result<Self> {
        // Remove stale socket if it exists.
        let _ = std::fs::remove_file(socket_path);

        let listener = UnixListener::bind(socket_path)?;
        let (stream, _addr) = listener.accept()?;

        Ok(Self {
            stream,
            _listener: listener,
            _socket_path: socket_path.to_path_buf(),
        })
    }

    /// Read a single event (length-prefixed JSON).
    ///
    /// A query's answer frame, if one lands mid-read, is skipped: a
    /// consumer that asks queries reads with `recv_frame` (issue #73,
    /// roadmap R8b).
    pub fn recv(&mut self) -> io::Result<DevEvent> {
        loop {
            match self.recv_frame()? {
                DevFrame::Event(event) => return Ok(event),
                DevFrame::Answer(_) => continue,
            }
        }
    }

    /// Read a single frame: an event row, or a query's answer beside them
    /// (issue #73, roadmap R8b).
    pub fn recv_frame(&mut self) -> io::Result<DevFrame> {
        loop {
            let bytes = match self.read_frame() {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    match self.accept_followup_stream()? {
                        Some(stream) => {
                            self.stream = stream;
                            continue;
                        }
                        None => {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "connection closed",
                            ));
                        }
                    }
                }
                Err(e) => return Err(e),
            };

            let value: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            let frame = match value.get("type").and_then(|tag| tag.as_str()) {
                Some("query_answer") | Some("query_refused") => {
                    serde_json::from_value(value).map(DevFrame::Answer)
                }
                _ => serde_json::from_value(value).map(DevFrame::Event),
            }
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(frame);
        }
    }

    /// Write one query frame on the connection the events ride, asking the
    /// run the typed `query`; its answer frame lands between the event
    /// rows, readable with `recv_frame` (issue #73, roadmap R8b).
    pub fn send_query(&mut self, id: u64, query: &StateQuery) -> io::Result<()> {
        self.send_raw(
            &serde_json::to_value(&QueryFrame {
                id,
                query: query.clone(),
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
        )
    }

    /// Write one already-encoded frame on the connection: a consumer that
    /// forges its query spells the frame here and watches the run refuse
    /// it typed, on the very connection that refused (issue #73).
    pub fn send_raw(&mut self, frame: &serde_json::Value) -> io::Result<()> {
        let json =
            serde_json::to_vec(frame).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        frame::write_frame(&mut self.stream, &json)
    }

    fn read_frame(&mut self) -> io::Result<Vec<u8>> {
        frame::read_frame(&mut self.stream)
    }

    /// Consume self into an iterator of events, ending when the connection drops.
    pub fn into_stream(mut self) -> impl Iterator<Item = io::Result<DevEvent>> {
        std::iter::from_fn(move || match self.recv() {
            Ok(ev) => Some(Ok(ev)),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                match self.accept_followup_stream() {
                    Ok(Some(stream)) => {
                        self.stream = stream;
                        self.recv().map(Ok).ok()
                    }
                    Ok(None) => None,
                    Err(e) => Some(Err(e)),
                }
            }
            Err(e) => Some(Err(e)),
        })
    }

    fn accept_followup_stream(&self) -> io::Result<Option<UnixStream>> {
        // x86 `--dev` dispatch uses two processes (`rine` then `rine32`) that may
        // connect one after another. Keep a brief window open to accept a queued
        // follow-up sender after the first stream reaches EOF.
        self._listener.set_nonblocking(true)?;
        for _ in 0..40 {
            match self._listener.accept() {
                Ok((stream, _addr)) => {
                    self._listener.set_nonblocking(false)?;
                    return Ok(Some(stream));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => {
                    self._listener.set_nonblocking(false)?;
                    return Err(e);
                }
            }
        }
        self._listener.set_nonblocking(false)?;
        Ok(None)
    }
}

impl Drop for DevReceiver {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self._socket_path);
    }
}
