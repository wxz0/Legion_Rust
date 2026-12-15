use std::io;

use legion_protocol::MAX_FRAME;
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn read<T: DeserializeOwned>(source: &mut (impl AsyncRead + Unpin)) -> io::Result<T> {
    let size = source.read_u32_le().await? as usize;
    validate_size(size)?;
    let mut body = vec![0; size];
    source.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub async fn write(
    destination: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    validate_size(body.len())?;
    destination.write_u32_le(body.len() as u32).await?;
    destination.write_all(&body).await?;
    destination.flush().await
}

fn validate_size(size: usize) -> io::Result<()> {
    if !(1..=MAX_FRAME).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid IPC frame length",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_oversized_header_before_reading_body() {
        let header = (MAX_FRAME as u32 + 1).to_le_bytes();
        let error = read::<String>(&mut &header[..]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
