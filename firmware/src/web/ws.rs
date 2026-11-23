//! The WebSockets of the AxeOS API: `/api/ws` sends the log lines as they come, `/api/ws/live`
//! the `/api/system/info` document when it connects, then every 500 ms its members that
//! changed, as `{"event":"update","data":...}`.

use alloc::string::String;
use core::sync::atomic::{AtomicU8, Ordering};

use embassy_time::{Duration, Instant, Timer};
use miner_core::json_diff::diff;
use picoserve::{
    futures::Either,
    io::{Read, Write},
    response::ws::{Message, SocketRx, SocketTx, WebSocketCallback},
};

use super::api;
use crate::weblog;

/// WebSockets open at once at most: each holds a connection task for its whole life.
pub const MAX_SOCKETS: u8 = 2;
const LIVE_PERIOD: Duration = Duration::from_millis(500);
const LOG_PERIOD: Duration = Duration::from_millis(250);

static OPEN: AtomicU8 = AtomicU8::new(0);

/// A place among the open WebSockets, given back when the socket ends.
pub struct Slot(());

impl Slot {
    /// A place, if one is free.
    pub fn take() -> Option<Self> {
        OPEN.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_SOCKETS).then_some(n + 1)
        })
        .ok()
        .map(|_| Self(()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Answers the client for `period`: pings, and its close. `false` once it is gone.
async fn wait<R: Read, W: Write<Error = R::Error>>(
    rx: &mut SocketRx<R>,
    tx: &mut SocketTx<W>,
    period: Duration,
) -> Result<bool, W::Error> {
    let mut buffer = [0u8; 128];
    let until = Instant::now() + period;
    loop {
        match rx.next_message(&mut buffer, Timer::at(until)).await? {
            Either::Second(()) => return Ok(true),
            Either::First(Ok(Message::Ping(data))) => tx.send_pong(data).await?,
            Either::First(Ok(Message::Close(_)) | Err(_)) => return Ok(false),
            Either::First(Ok(_)) => {}
        }
    }
}

/// `/api/ws/live`.
pub struct Live(pub Slot);

impl WebSocketCallback for Live {
    async fn run<R: Read, W: Write<Error = R::Error>>(
        self,
        mut rx: SocketRx<R>,
        mut tx: SocketTx<W>,
    ) -> Result<(), W::Error> {
        let mut last: Option<String> = None;
        loop {
            let current = api::info_json().await;
            let mut message = String::with_capacity(current.len() + 32);
            message.push_str(r#"{"event":"update","data":"#);
            if let Ok(true) = diff(last.as_deref(), &current, &mut message) {
                message.push('}');
                tx.send_text(&message).await?;
            }
            drop(message);
            last = Some(current);
            if !wait(&mut rx, &mut tx, LIVE_PERIOD).await? {
                break;
            }
        }
        tx.close(None).await
    }
}

/// `/api/ws`: the lines logged from its connection on.
pub struct Logs(pub Slot);

impl WebSocketCallback for Logs {
    async fn run<R: Read, W: Write<Error = R::Error>>(
        self,
        mut rx: SocketRx<R>,
        mut tx: SocketTx<W>,
    ) -> Result<(), W::Error> {
        let mut seen = weblog::for_each_after(u32::MAX, |_, _| {});
        loop {
            let mut lines = String::new();
            seen = weblog::for_each_after(seen, |_, line| {
                lines.push_str(line);
                lines.push('\n');
            });
            if !lines.is_empty() {
                tx.send_text(&lines).await?;
            }
            if !wait(&mut rx, &mut tx, LOG_PERIOD).await? {
                break;
            }
        }
        tx.close(None).await
    }
}
