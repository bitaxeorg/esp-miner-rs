//! Updates from a release on GitHub, which the device downloads itself: the Update page's
//! **Update** button, next to the newer release's firmware file, asks for one with the release's
//! tag (`POST /api/system/OTA/github`); `download_task` fetches this board's image of that release
//! from github.com over TLS, follows the redirection to the file's server, and writes the image as
//! an uploaded one is written (`ota::install`): checked, activated, then the device restarts.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_net::Stack;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use miner_core::http;

use crate::{ota, status, system, wlog};

/// The GitHub repository whose releases the device updates from.
pub const RELEASES_REPO: &str = "bitaxeorg/esp-miner-rs";

/// This board's firmware file in a release.
pub const ASSET: &str = concat!(
    "esp-miner-rs-",
    env!("BOARD_PREFIX"),
    "-",
    env!("BOARD_VERSION"),
    ".bin"
);

/// A download asked for, until it ends.
static PENDING: AtomicBool = AtomicBool::new(false);
static REQUEST: Signal<CriticalSectionRawMutex, heapless::String<32>> = Signal::new();

/// Whether a download is asked for or running.
pub fn pending() -> bool {
    PENDING.load(Ordering::Acquire)
}

/// Whether this build can download a release (over TLS).
pub const AVAILABLE: bool = cfg!(feature = "tls");

/// Asks for the release `tag` to be downloaded and installed.
pub fn start(tag: &str) -> Result<(), &'static str> {
    if !AVAILABLE {
        return Err("This build cannot download from github.com");
    }
    if !http::valid_tag(tag) {
        return Err("Invalid release tag");
    }
    let (ap, connected) = status::with(|s| (s.ap_enabled, s.ipv4.is_some()));
    if ap {
        return Err("Not allowed in AP mode");
    }
    if !connected {
        return Err("The device is not on the network");
    }
    if ota::updating() || PENDING.swap(true, Ordering::AcqRel) {
        return Err("Another update is in progress");
    }
    ota::begin();
    let mut request = heapless::String::new();
    let _ = request.push_str(tag);
    REQUEST.signal(request);
    Ok(())
}

/// Downloads and installs each release asked for, then restarts the device.
#[embassy_executor::task]
pub async fn download_task(stack: Stack<'static>) {
    loop {
        let tag = REQUEST.wait().await;
        wlog!(
            Info,
            "ota",
            "downloading {} of {} from github.com",
            ASSET,
            tag.as_str()
        );
        // the TLS session's state in PSRAM, so that the task's own future stays small
        let result = Box::into_pin(system::boxed_external(|| download::run(stack, tag))).await;
        // the outcome shown before `pending` turns false: the API never reports an update that
        // ended without one
        match result {
            Ok(()) => {
                wlog!(Info, "ota", "release installed: restarting");
                crate::web::restart_soon();
            }
            Err(reason) => {
                ota::failed(reason);
                wlog!(Warn, "ota", "the release was not installed: {}", reason);
            }
        }
        PENDING.store(false, Ordering::Release);
    }
}

#[cfg(feature = "tls")]
mod download {
    use alloc::string::String;
    use core::cell::RefCell;

    use embassy_time::{with_timeout, Duration};
    use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
    use miner_core::http::{self, Head, HeadError, Url};

    use super::*;
    use crate::pool::{self, tls};

    /// Redirections followed: github.com sends the file's own server.
    const MAX_REDIRECTS: usize = 5;
    /// The socket's buffers: room to receive while a flash sector is written.
    const SOCKET_RX: usize = 8 * 1024;
    const SOCKET_TX: usize = 2048;
    /// The longest wait for the server, at any moment of a download.
    const READ_TIMEOUT: Duration = Duration::from_secs(30);

    const NO_MEMORY: &str = "No memory left for the download";

    enum Answer {
        Installed,
        Redirect(String),
    }

    pub(super) async fn run(
        stack: Stack<'static>,
        tag: heapless::String<32>,
    ) -> Result<(), &'static str> {
        let mut rx = system::zeroed_bytes(SOCKET_RX).ok_or(NO_MEMORY)?;
        let mut tx = system::zeroed_bytes(SOCKET_TX).ok_or(NO_MEMORY)?;
        let mut memory = system::zeroed_bytes(tls::BUFFERS).ok_or(NO_MEMORY)?;
        let mut url = String::new();
        http::release_asset_url(RELEASES_REPO, &tag, ASSET, &mut url);
        for _ in 0..=MAX_REDIRECTS {
            let target = Url::parse(&url).ok_or("Invalid download address")?;
            if !target.tls {
                return Err("The download address is not https");
            }
            match fetch(stack, &mut rx, &mut tx, &mut memory, &target).await? {
                Answer::Installed => return Ok(()),
                Answer::Redirect(location) => {
                    let mut next = String::new();
                    if !http::resolve(&target, &location, &mut next) {
                        return Err("Invalid redirection");
                    }
                    url = next;
                }
            }
        }
        Err("Too many redirections")
    }

    /// One request over its own connection.
    async fn fetch(
        stack: Stack<'static>,
        rx: &mut [u8],
        tx: &mut [u8],
        memory: &mut [u8],
        url: &Url<'_>,
    ) -> Result<Answer, &'static str> {
        let socket = pool::open(stack, rx, tx, url.host, url.port)
            .await
            .map_err(|e| {
                wlog!(Warn, "ota", "{}: {}", url.host, e);
                if e.is_name_lookup() {
                    "The download server's name could not be resolved"
                } else {
                    "The download server could not be reached"
                }
            })?;
        let shared = RefCell::new(socket);
        let answer = {
            let mut buffers = tls::Buffers::new(Some(memory));
            match tls::open(&shared, &mut buffers, url.host, &tls::ROOTS).await {
                Ok(mut stream) => exchange(&mut stream, url).await,
                Err(_) => Err("TLS with the download server failed"),
            }
        };
        let mut socket = shared.into_inner();
        socket.close();
        let _ = socket.flush().await;
        answer
    }

    /// Sends the request, reads the head of the answer, and installs its body or gives its
    /// redirection.
    async fn exchange<S: Read + Write>(
        stream: &mut S,
        url: &Url<'_>,
    ) -> Result<Answer, &'static str> {
        const SILENT: &str = "The download server did not answer";
        let mut request = String::new();
        http::get_request(url, &mut request);
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|_| "Sending the request failed")?;
        stream
            .flush()
            .await
            .map_err(|_| "Sending the request failed")?;
        let mut head = Head::new();
        let mut byte = [0u8];
        loop {
            match with_timeout(READ_TIMEOUT, stream.read(&mut byte)).await {
                Ok(Ok(1)) => {
                    if head.push(byte[0]).map_err(head_error)? {
                        break;
                    }
                }
                _ => return Err(SILENT),
            }
        }
        match head.status {
            200 => {
                let length = head
                    .content_length
                    .filter(|_| !head.chunked)
                    .ok_or("The download server gave no file length")?;
                let length = usize::try_from(length).map_err(|_| "The file is too large")?;
                let mut body = Body {
                    stream,
                    left: length,
                };
                ota::install(&mut body, length, ota::Source::Download).await?;
                Ok(Answer::Installed)
            }
            status if http::is_redirect(status) => head
                .location
                .map(Answer::Redirect)
                .ok_or("Redirection without an address"),
            404 => Err("This release has no firmware for this board"),
            status => {
                wlog!(Warn, "ota", "the download server answered HTTP {}", status);
                Err("The download server refused the download")
            }
        }
    }

    fn head_error(error: HeadError) -> &'static str {
        match error {
            HeadError::NotHttp => "The download server's answer is not HTTP",
            HeadError::TooLong | HeadError::BadLocation | HeadError::BadLength => {
                "The download server's answer is invalid"
            }
        }
    }

    /// The body of the answer: its announced length, each read bounded in time.
    struct Body<'s, S> {
        stream: &'s mut S,
        left: usize,
    }

    impl<S> ErrorType for Body<'_, S> {
        type Error = ErrorKind;
    }

    impl<S: Read> Read for Body<'_, S> {
        async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
            if self.left == 0 || buf.is_empty() {
                return Ok(0);
            }
            let n = self.left.min(buf.len());
            match with_timeout(READ_TIMEOUT, self.stream.read(&mut buf[..n])).await {
                Ok(Ok(n)) => {
                    self.left -= n;
                    Ok(n)
                }
                Ok(Err(_)) => Err(ErrorKind::Other),
                Err(_) => Err(ErrorKind::TimedOut),
            }
        }
    }
}

#[cfg(not(feature = "tls"))]
mod download {
    use super::*;

    pub(super) async fn run(
        _stack: Stack<'static>,
        _tag: heapless::String<32>,
    ) -> Result<(), &'static str> {
        Err("This build cannot download from github.com")
    }
}
