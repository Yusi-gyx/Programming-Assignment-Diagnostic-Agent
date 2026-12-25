//! HTTP Server-Sent Events (SSE) 事件环形缓冲与长连接推送。
//!
//! - 线程安全的有界环形缓冲（默认 2048 条事件），支持 `Last-Event-ID` 断线重连补发
//! - `Condvar` 阻塞等待新事件，彻底替代 100ms 轮询
//! - 每 15 秒发送 `: heartbeat\n\n` 保活并及时检测客户端断连

use crate::app::events::{EventSink, SessionEvent, SessionEventEnvelope};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const RING_CAPACITY: usize = 2048;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Default)]
struct RingInner {
    next_id: u64,
    events: VecDeque<SessionEventEnvelope>,
    closed: bool,
}

/// 单会话的线程安全 SSE 事件总线。
pub struct EventRingBuffer {
    inner: Mutex<RingInner>,
    notify: Condvar,
}

impl Default for EventRingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl EventRingBuffer {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(RingInner {
                next_id: 1,
                events: VecDeque::with_capacity(64),
                closed: false,
            }),
            notify: Condvar::new(),
        }
    }

    pub fn push(&self, event: SessionEvent) -> u64 {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = inner.next_id;
        inner.next_id += 1;
        if inner.events.len() >= RING_CAPACITY {
            inner.events.pop_front();
        }
        inner.events.push_back(SessionEventEnvelope::new(id, event));
        self.notify.notify_all();
        id
    }

    pub fn close(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.closed = true;
        self.notify.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.closed
    }

    pub fn latest_id(&self) -> u64 {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.next_id.saturating_sub(1)
    }

    /// 获取序号严格大于 `after_id` 的所有缓冲事件；若暂无则等待至超时或流关闭。
    pub fn wait_after(
        &self,
        after_id: u64,
        timeout: Duration,
    ) -> (Vec<SessionEventEnvelope>, bool) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let collect = |state: &RingInner| -> Vec<SessionEventEnvelope> {
            state
                .events
                .iter()
                .filter(|env| env.id > after_id)
                .cloned()
                .collect()
        };
        let immediate = collect(&inner);
        if !immediate.is_empty() || inner.closed {
            return (immediate, inner.closed);
        }
        let (guard, _) = self
            .notify
            .wait_timeout(inner, timeout)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner = guard;
        (collect(&inner), inner.closed)
    }
}

type EventObserver = Box<dyn FnMut(&SessionEvent) + Send>;

/// 将 `TutorSession` 的 `EventSink` 桥接到 `EventRingBuffer`。
pub struct RingEventSink {
    ring: Arc<EventRingBuffer>,
    on_event: Option<EventObserver>,
}

impl RingEventSink {
    pub fn new(ring: Arc<EventRingBuffer>) -> Self {
        Self {
            ring,
            on_event: None,
        }
    }

    pub fn with_observer(
        ring: Arc<EventRingBuffer>,
        observer: impl FnMut(&SessionEvent) + Send + 'static,
    ) -> Self {
        Self {
            ring,
            on_event: Some(Box::new(observer)),
        }
    }
}

impl EventSink for RingEventSink {
    fn emit(&mut self, event: SessionEvent) {
        if let Some(observer) = self.on_event.as_mut() {
            observer(&event);
        }
        self.ring.push(event);
    }
}

/// 将事件格式化为标准 SSE 帧（`id` / `event` / `data`）。
pub fn format_sse_frame(envelope: &SessionEventEnvelope) -> String {
    let payload = serde_json::to_string(envelope).unwrap_or_else(|_| "{}".into());
    format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        envelope.id,
        envelope.event.event_name(),
        payload
    )
}

/// 在已建立的 HTTP 连接上持续推送 SSE 事件流，直至会话关闭或客户端断开。
pub fn serve_sse_stream(
    mut stream: TcpStream,
    ring: Arc<EventRingBuffer>,
    last_event_id: u64,
) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Cache-Control: no-cache, no-store\r\n\
         Connection: keep-alive\r\n\
         X-Accel-Buffering: no\r\n\
         X-Content-Type-Options: nosniff\r\n\r\n"
    )?;
    stream.write_all(b": connected\n\n")?;
    stream.flush()?;

    let mut cursor = last_event_id;
    loop {
        let (batch, closed) = ring.wait_after(cursor, HEARTBEAT_INTERVAL);
        if batch.is_empty() {
            if closed {
                break;
            }
            if stream.write_all(b": heartbeat\n\n").is_err() || stream.flush().is_err() {
                break;
            }
            continue;
        }
        for envelope in batch {
            cursor = envelope.id;
            let frame = format_sse_frame(&envelope);
            if stream.write_all(frame.as_bytes()).is_err() {
                return Ok(());
            }
        }
        if stream.flush().is_err() {
            return Ok(());
        }
        if closed {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::events::NoticeLevel;

    #[test]
    fn ring_buffer_replays_events_after_last_event_id() {
        let ring = EventRingBuffer::new();
        let id1 = ring.push(SessionEvent::Notice {
            level: NoticeLevel::Info,
            message: "one".into(),
        });
        let id2 = ring.push(SessionEvent::Notice {
            level: NoticeLevel::Success,
            message: "two".into(),
        });
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);

        let (replayed, closed) = ring.wait_after(1, Duration::from_millis(10));
        assert!(!closed);
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].id, 2);
        let frame = format_sse_frame(&replayed[0]);
        assert!(frame.starts_with("id: 2\nevent: notice\ndata: "));
        assert!(frame.ends_with("\n\n"));
    }
}
