//! The dev connection's frame shape, shared by its readers and writers:
//! a 4-byte little-endian length prefix ahead of a UTF-8 JSON payload.
//! Every reader caps a declared length at 16 MiB before spending it.

use std::io::{self, Read, Write};

/// The largest frame a reader agrees to read.
const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Write one frame: `payload` behind its 4-byte little-endian length.
pub(crate) fn write_frame(writer: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let len = (payload.len() as u32).to_le_bytes();
    writer.write_all(&len)?;
    writer.write_all(payload)
}

/// Read one frame's payload, refusing a declared length past 16 MiB.
pub(crate) fn read_frame(reader: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message too large: {len} bytes"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}
