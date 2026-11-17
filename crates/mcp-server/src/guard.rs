use lomcp_job_store::{CanonicalJson, MAX_JSON_BYTES};
use std::io;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

/// Bound line growth before JSON allocation and validate before the SDK's
/// arbitrary_precision Value conversion. Malformed/ambiguous frames terminate
/// the connection; their contents are never logged or handed to the SDK.
pub(crate) async fn forward(
    mut source: impl AsyncBufRead + Unpin,
    mut target: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let mut frame = Vec::new();
    loop {
        let chunk = source.fill_buf().await?;
        if chunk.is_empty() {
            if !frame.is_empty() {
                return Err(invalid());
            }
            return Ok(());
        }
        let n = chunk
            .iter()
            .position(|c| *c == b'\n')
            .map_or(chunk.len(), |n| n + 1);
        if frame.len().saturating_add(n) > MAX_JSON_BYTES + 1 {
            return Err(invalid());
        }
        frame.extend_from_slice(&chunk[..n]);
        source.consume(n);
        if frame.last() != Some(&b'\n') {
            continue;
        }
        let text = std::str::from_utf8(&frame)
            .map_err(|_| invalid())?
            .trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() {
            frame.clear();
            continue;
        }
        let checked = CanonicalJson::parse_protocol(text).map_err(|_| invalid())?;
        target.write_all(checked.as_str().as_bytes()).await?;
        target.write_all(b"\n").await?;
        target.flush().await?;
        frame.clear();
    }
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "INVALID_MCP_FRAME")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn validate_before_sdk_rejects_spoof_and_duplicates_allows_literal_exact_decimal() {
        for raw in [
            r#"{"params":{"a":1,"a":2}}"#,
            r#"{"params":{"value":{"$serde_json::private::Number":"1"}}}"#,
        ] {
            let mut output = Vec::new();
            assert!(
                forward(format!("{raw}\n").as_bytes(), &mut output)
                    .await
                    .is_err()
            );
            assert!(output.is_empty());
        }
        let mut output = Vec::new();
        forward(
            b"{\"text\":\"$serde_json::private::Number\",\"value\":9007199254740993.005}\n"
                .as_slice(),
            &mut output,
        )
        .await
        .unwrap();
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("9007199254740993.005")
        );
    }
    #[tokio::test]
    async fn no_unbounded_line_or_truncated_frame() {
        let raw = vec![b'x'; MAX_JSON_BYTES + 2];
        assert!(forward(raw.as_slice(), &mut Vec::new()).await.is_err());
        assert!(forward(b"{}".as_slice(), &mut Vec::new()).await.is_err());
    }
}
