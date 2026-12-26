use super::MetricsRegistry;
#[cfg(test)]
use super::CONNECT_IDLE_TIMEOUT;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

/// 每次成功写入即时累计；计数器归结算守卫持有，取消复制 future 不丢用量。
#[derive(Default)]
pub(super) struct RelayUsage {
    to_upstream: AtomicU64,
    to_downstream: AtomicU64,
}

impl RelayUsage {
    pub(super) fn counts(&self) -> (u64, u64) {
        (
            self.to_upstream.load(Ordering::Relaxed),
            self.to_downstream.load(Ordering::Relaxed),
        )
    }

    pub(super) fn total(&self) -> u64 {
        let (up, down) = self.counts();
        up.saturating_add(down)
    }
}

/// 透传 AsyncRead/Write，记录成功写入并通知空闲监测；不将 HTTP 握手算作隧道用量。
struct MeteredIo<'a, T> {
    inner: &'a mut T,
    metrics: &'a MetricsRegistry,
    bytes: &'a AtomicU64,
    activity: &'a tokio::sync::watch::Sender<tokio::time::Instant>,
    direction: &'static str,
}

impl<T: AsyncRead + Unpin> AsyncRead for MeteredIo<'_, T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for MeteredIo<'_, T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let result = Pin::new(&mut *self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = result {
            if n > 0 {
                self.bytes.fetch_add(n as u64, Ordering::Relaxed);
                self.metrics.connect_bytes_written(self.direction, n as u64);
                self.activity.send_replace(tokio::time::Instant::now());
            }
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

/// 预读写入与双向复制并行运行，避免双方预读均超过缓冲容量时顺序写入互锁。
pub(super) async fn relay_metered<D, U>(
    downstream: &mut D,
    upstream: &mut U,
    downstream_prefetched: &[u8],
    upstream_prefetched: &[u8],
    usage: &RelayUsage,
    metrics: &MetricsRegistry,
    idle: Duration,
) -> std::io::Result<(u64, u64)>
where
    D: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    let (activity, mut changes) = tokio::sync::watch::channel(tokio::time::Instant::now());
    let mut downstream = MeteredIo {
        inner: downstream,
        metrics,
        bytes: &usage.to_downstream,
        activity: &activity,
        direction: "downstream",
    };
    let mut upstream = MeteredIo {
        inner: upstream,
        metrics,
        bytes: &usage.to_upstream,
        activity: &activity,
        direction: "upstream",
    };
    let (mut dr, mut dw) = tokio::io::split(&mut downstream);
    let (mut ur, mut uw) = tokio::io::split(&mut upstream);
    let copy = async {
        tokio::try_join!(
            copy_direction(&mut dr, &mut uw, downstream_prefetched),
            copy_direction(&mut ur, &mut dw, upstream_prefetched),
        )?;
        Ok(usage.counts())
    };
    tokio::pin!(copy);
    loop {
        let deadline = *changes.borrow_and_update() + idle;
        tokio::select! {
            biased;
            result = &mut copy => return result,
            _ = changes.changed() => {},
            _ = tokio::time::sleep_until(deadline) => {
                // 与最后一次写入并发触发时再核实，避免期限边界误断活跃连接。
                if changes.borrow().elapsed() >= idle {
                    return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "CONNECT tunnel idle"));
                }
            },
        }
    }
}

/// 半关闭只关闭对端写半部，另一方向仍能发送尾部数据；所有 flush 受空闲期限约束。
async fn copy_direction<R, W>(reader: &mut R, writer: &mut W, prefix: &[u8]) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    writer.write_all(prefix).await?;
    writer.flush().await?;
    tokio::io::copy(reader, writer).await?;
    writer.shutdown().await
}

/// 无租户依赖的可复用 relay core；与生产路径共用相同预读、半关闭及空闲机制。
#[cfg(test)]
pub(super) async fn relay_prefetched<D, U>(
    downstream: &mut D,
    upstream: &mut U,
    dp: &[u8],
    up: &[u8],
) -> std::io::Result<(u64, u64)>
where
    D: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    relay_metered(
        downstream,
        upstream,
        dp,
        up,
        &RelayUsage::default(),
        &MetricsRegistry::new(),
        CONNECT_IDLE_TIMEOUT,
    )
    .await
}
