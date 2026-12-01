//! TCP proxy that imitates a real Internet path for benchmarks: one-way
//! latency (in both directions, so pipelining is rewarded like on a real
//! link), a bandwidth cap per connection and a cap for the whole line per
//! direction (shared by every connection, like a home connection).
//!
//! Each direction of each connection is a delay line: chunks are stamped on
//! arrival, released `one_way_delay` later and then paced by the caps. A
//! small bounded queue per direction plays the role of the TCP window.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct ShapeConfig {
    pub one_way_delay: Duration,
    /// Bytes/s per connection, client → server.
    pub conn_up_bps: Option<u64>,
    /// Bytes/s per connection, server → client.
    pub conn_down_bps: Option<u64>,
    /// Bytes/s for all connections together, client → server.
    pub line_up_bps: Option<u64>,
    /// Bytes/s for all connections together, server → client.
    pub line_down_bps: Option<u64>,
}

/// Reservation-based pacer: each chunk books the next free slot.
struct Pacer {
    bps: u64,
    next: Mutex<Instant>,
}

impl Pacer {
    fn new(bps: u64) -> Arc<Self> {
        Arc::new(Self {
            bps: bps.max(1),
            next: Mutex::new(Instant::now()),
        })
    }

    /// Time at which `len` bytes have finished going through.
    fn book(&self, len: usize, earliest: Instant) -> Instant {
        let mut next = self.next.lock().unwrap();
        let start = (*next).max(earliest);
        let done = start + Duration::from_secs_f64(len as f64 / self.bps as f64);
        *next = done;
        done
    }
}

pub struct ShapedProxy {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ShapedProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ShapedProxy {
    pub async fn start(target: SocketAddr, cfg: ShapeConfig) -> ShapedProxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
        let addr = listener.local_addr().unwrap();
        let line_up = cfg.line_up_bps.map(Pacer::new);
        let line_down = cfg.line_down_bps.map(Pacer::new);
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = TcpStream::connect(target).await else {
                    continue;
                };
                let _ = client.set_nodelay(true);
                let _ = server.set_nodelay(true);
                let (cr, cw) = client.into_split();
                let (sr, sw) = server.into_split();
                let up = [cfg.conn_up_bps.map(Pacer::new), line_up.clone()];
                let down = [cfg.conn_down_bps.map(Pacer::new), line_down.clone()];
                tokio::spawn(pump(cr, sw, cfg.one_way_delay, up));
                tokio::spawn(pump(sr, cw, cfg.one_way_delay, down));
            }
        });
        ShapedProxy { addr, task }
    }
}

async fn pump<R, W>(mut r: R, mut w: W, delay: Duration, pacers: [Option<Arc<Pacer>>; 2])
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    // ~1 MiB in flight per direction, like a TCP window.
    let (tx, mut rx) = mpsc::channel::<(Instant, Vec<u8>)>(16);
    let reader = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((Instant::now(), buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    while let Some((arrived, chunk)) = rx.recv().await {
        let mut release = arrived + delay;
        for p in pacers.iter().flatten() {
            release = p.book(chunk.len(), release);
        }
        tokio::time::sleep_until(release).await;
        if w.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let _ = w.shutdown().await;
    reader.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn adds_latency_and_caps_bandwidth() {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = echo.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = echo.accept().await.unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = s.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                s.write_all(&buf[..n]).await.unwrap();
            }
        });
        let proxy = ShapedProxy::start(
            target,
            ShapeConfig {
                one_way_delay: Duration::from_millis(50),
                conn_down_bps: Some(1_000_000),
                ..ShapeConfig::default()
            },
        )
        .await;
        let mut c = TcpStream::connect(proxy.addr).await.unwrap();
        let t = std::time::Instant::now();
        c.write_all(b"x").await.unwrap();
        let mut b = [0u8; 1];
        c.read_exact(&mut b).await.unwrap();
        assert!(t.elapsed() >= Duration::from_millis(100), "round trip");

        let t = std::time::Instant::now();
        let data = vec![7u8; 500_000];
        let (mut r, mut w) = c.into_split();
        let writer = tokio::spawn(async move { w.write_all(&data).await.unwrap() });
        let mut got = vec![0u8; 500_000];
        r.read_exact(&mut got).await.unwrap();
        writer.await.unwrap();
        assert!(
            t.elapsed() >= Duration::from_millis(450),
            "{:?}",
            t.elapsed()
        );
    }
}
