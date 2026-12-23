//! What Claude Code, Claude Desktop, Codex and the like start: joins their stdin and stdout to the socket of the running
//! Olaz. It holds no login and no logic.

use tokio::io::{AsyncWriteExt, copy};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let path = std::env::args().nth(1).or_else(|| std::env::var("OLAZ_MCP_SOCKET").ok());
    let path = path.ok_or_else(|| std::io::Error::other("olaz-mcp <socket>"))?;
    let stream = tokio::net::UnixStream::connect(&path)
        .await
        .map_err(|e| std::io::Error::other(format!("Olaz chưa mở ({e})")))?;
    let (mut from_app, mut to_app) = stream.into_split();
    let (mut stdin, mut stdout) = (tokio::io::stdin(), tokio::io::stdout());
    let asks = async {
        copy(&mut stdin, &mut to_app).await?;
        to_app.shutdown().await
    };
    let answers = async {
        // Tokio's stdout keeps what is written until it is flushed.
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut from_app, &mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            stdout.write_all(&buf[..n]).await?;
            stdout.flush().await?;
        }
    };
    // The app went away: stop, although stdin is still open.
    tokio::select! {
        done = answers => done,
        failed = async { asks.await?; std::future::pending::<std::io::Result<()>>().await } => failed,
    }
}
