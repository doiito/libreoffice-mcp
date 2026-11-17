use crate::Error;
use serde::{Serialize, de::DeserializeOwned};
use std::io::{Read, Write};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAGIC: &[u8; 8] = b"LOMCPW01";
pub(crate) const MAX_META: usize = 16 * 1024 * 1024;

fn prefix(meta: usize, data: usize) -> [u8; 24] {
    let mut header = [0; 24];
    header[..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(&(meta as u64).to_be_bytes());
    header[16..].copy_from_slice(&(data as u64).to_be_bytes());
    header
}
fn lengths(header: &[u8; 24], max_data: usize) -> Result<(usize, usize), Error> {
    let meta = u64::from_be_bytes(header[8..16].try_into().map_err(|_| Error::Protocol)?);
    let data = u64::from_be_bytes(header[16..].try_into().map_err(|_| Error::Protocol)?);
    if &header[..8] != MAGIC || meta == 0 || meta > MAX_META as u64 || data > max_data as u64 {
        return Err(Error::Protocol);
    }
    Ok((meta as usize, data as usize))
}
pub(crate) fn read<T: DeserializeOwned>(
    reader: &mut impl Read,
    max: usize,
) -> Result<(T, Vec<u8>), Error> {
    let mut header = [0; 24];
    reader.read_exact(&mut header)?;
    let (m, d) = lengths(&header, max)?;
    let mut meta = vec![0; m];
    reader.read_exact(&mut meta)?;
    let meta = serde_json::from_slice(&meta).map_err(|_| Error::Protocol)?;
    let mut data = vec![0; d];
    reader.read_exact(&mut data)?;
    Ok((meta, data))
}
pub(crate) fn write(
    writer: &mut impl Write,
    meta: &impl Serialize,
    data: &[u8],
) -> Result<(), Error> {
    let meta = serde_json::to_vec(meta).map_err(|_| Error::Protocol)?;
    if meta.is_empty() || meta.len() > MAX_META {
        return Err(Error::Protocol);
    }
    writer.write_all(&prefix(meta.len(), data.len()))?;
    writer.write_all(&meta)?;
    writer.write_all(data)?;
    writer.flush()?;
    Ok(())
}
pub(crate) async fn write_async(
    writer: &mut (impl AsyncWrite + Unpin),
    meta: &impl Serialize,
    data: &[u8],
) -> Result<(), Error> {
    let meta = serde_json::to_vec(meta).map_err(|_| Error::Protocol)?;
    if meta.is_empty() || meta.len() > MAX_META {
        return Err(Error::Protocol);
    }
    writer.write_all(&prefix(meta.len(), data.len())).await?;
    writer.write_all(&meta).await?;
    writer.write_all(data).await?;
    writer.flush().await?;
    Ok(())
}
pub(crate) async fn read_async<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
    max: usize,
) -> Result<(T, Vec<u8>), Error> {
    let mut header = [0; 24];
    reader.read_exact(&mut header).await?;
    let (m, d) = lengths(&header, max)?;
    let mut meta = vec![0; m];
    reader.read_exact(&mut meta).await?;
    let meta = serde_json::from_slice(&meta).map_err(|_| Error::Protocol)?;
    let mut data = vec![0; d];
    reader.read_exact(&mut data).await?;
    // A worker emits exactly one frame and exits. Extra output is a protocol
    // violation. This read remains covered by the parent's job deadline.
    let mut tail = [0];
    if reader.read(&mut tail).await? != 0 {
        return Err(Error::Protocol);
    }
    Ok((meta, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_lengths_before_allocating() {
        assert!(lengths(&prefix(MAX_META + 1, 0), 10).is_err());
        assert!(lengths(&prefix(2, 11), 10).is_err());
        let mut bad = prefix(2, 1);
        bad[0] = 0;
        assert!(lengths(&bad, 10).is_err());
    }
}
