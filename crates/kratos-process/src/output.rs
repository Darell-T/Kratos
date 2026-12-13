use std::collections::VecDeque;
use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;

pub const MAX_LINE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Data(Vec<u8>),
    Oversized(usize),
    Eof,
}

pub async fn write_line(stdin: &mut ChildStdin, line: &str) -> io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await
}

pub async fn read_tail<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> Vec<u8> {
    let mut kept = VecDeque::new();
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if limit == 0 {
                    continue;
                }
                let bytes = &chunk[..n];
                if bytes.len() >= limit {
                    kept.clear();
                    kept.extend(&bytes[bytes.len() - limit..]);
                } else {
                    let overflow = kept.len().saturating_add(bytes.len()).saturating_sub(limit);
                    kept.drain(..overflow);
                    kept.extend(bytes);
                }
            }
        }
    }
    kept.into()
}

pub async fn read_tail_lines<R: AsyncRead + Unpin>(
    reader: R,
    max_bytes: usize,
    max_lines: usize,
) -> Vec<String> {
    let bytes = read_tail(reader, max_bytes).await;
    let mut lines: Vec<String> = String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .take(max_lines)
        .map(str::to_owned)
        .collect();
    lines.reverse();
    lines
}

pub async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    max_line_bytes: usize,
) -> io::Result<Line> {
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            break;
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let count = newline.unwrap_or(buffer.len());
        bytes = bytes.saturating_add(count);
        if bytes <= max_line_bytes {
            kept.extend_from_slice(&buffer[..count]);
        }
        reader.consume(count + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(ended(kept, bytes, max_line_bytes));
        }
    }
    Ok(if bytes == 0 {
        Line::Eof
    } else {
        ended(kept, bytes, max_line_bytes)
    })
}

fn ended(kept: Vec<u8>, bytes: usize, max_line_bytes: usize) -> Line {
    if bytes > max_line_bytes {
        Line::Oversized(bytes)
    } else {
        Line::Data(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_over_the_budget_is_reported_and_the_next_line_reads() {
        let input = format!("short\n{}\nafter\nlast", "x".repeat(40));
        let mut reader = tokio::io::BufReader::with_capacity(8, input.as_bytes());
        let mut lines = Vec::new();
        loop {
            let line = read_line(&mut reader, 16).await.unwrap();
            if line == Line::Eof {
                break;
            }
            lines.push(line);
        }
        assert_eq!(
            lines,
            [
                Line::Data(b"short".to_vec()),
                Line::Oversized(40),
                Line::Data(b"after".to_vec()),
                Line::Data(b"last".to_vec()),
            ]
        );
    }

    #[tokio::test]
    async fn read_tail_caps_large_output_and_keeps_exact_trailing_bytes() {
        let total = 200 * 1024;
        let data: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let limit = 64 * 1024;

        let kept = read_tail(std::io::Cursor::new(&data), limit).await;

        assert_eq!(kept.len(), limit);
        assert_eq!(kept, data[total - limit..]);
    }
}
