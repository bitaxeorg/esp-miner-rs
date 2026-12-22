//! The custom web interface (`useCustomWWW`): the files of the SPIFFS image in the `www`
//! partition, served in place of the firmware's pages. A path ending in `/` serves its
//! `index.html`; a file's `.gz` is preferred, sent gzipped; a missing file redirects to `/`.

use core::cell::RefCell;

use alloc::vec::Vec;
use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};
use miner_core::spiffs::{self, File};
use picoserve::{
    io::{Read, Write},
    response::{Connection, Content, IntoResponse, Response, ResponseWriter, StatusCode},
    ResponseSent,
};

use super::http::Reply;
use crate::{flash, settings};

/// The files of the partition, read at boot, and the first line of its `/version.txt`.
static FILES: Mutex<CriticalSectionRawMutex, RefCell<Vec<File>>> =
    Mutex::new(RefCell::new(Vec::new()));
static VERSION: Mutex<CriticalSectionRawMutex, RefCell<Option<heapless::String<64>>>> =
    Mutex::new(RefCell::new(None));

/// The `www` partition, for the SPIFFS reader.
struct Partition<'a> {
    storage: &'a mut flash::Storage,
    region: flash::Region,
}

impl spiffs::Flash for Partition<'_> {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), spiffs::Error> {
        if offset + buf.len() as u32 > self.region.size {
            return Err(spiffs::Error);
        }
        embedded_storage::nor_flash::ReadNorFlash::read(
            self.storage,
            self.region.offset + offset,
            buf,
        )
        .map_err(|_| spiffs::Error)
    }
}

/// Reads the partition's file table.
pub async fn init() {
    let Some(region) = flash::www_partition() else {
        return;
    };
    let mut guard = flash::lock().await;
    let Some(storage) = guard.as_mut() else {
        return;
    };
    let mut partition = Partition { storage, region };
    let files = spiffs::files(&mut partition, region.size).unwrap_or_default();
    defmt::info!("www partition: {} files", files.len());
    let version = files
        .iter()
        .find(|f| f.name == "/version.txt")
        .and_then(|file| {
            let mut text = [0u8; 64];
            let n = spiffs::read(&mut partition, file, 0, &mut text).ok()?;
            let line = core::str::from_utf8(&text[..n]).ok()?.lines().next()?;
            heapless::String::try_from(line.trim()).ok()
        });
    FILES.lock(|f| *f.borrow_mut() = files);
    VERSION.lock(|v| *v.borrow_mut() = version);
}

/// The version of the web interface: the custom one's `/version.txt`, or `Unified` for the
/// firmware's own pages.
pub fn axeos_version() -> heapless::String<64> {
    if !active() {
        return heapless::String::try_from("Unified").unwrap_or_default();
    }
    VERSION
        .lock(|v| v.borrow().clone())
        .unwrap_or_else(|| heapless::String::try_from("Unknown").unwrap_or_default())
}

/// Whether the partition holds files.
pub fn has_files() -> bool {
    FILES.lock(|f| !f.borrow().is_empty())
}

/// Whether the custom web interface is on: chosen, and its files there.
pub fn active() -> bool {
    settings::with(|s| s.use_custom_www) && has_files()
}

fn find(name: &str) -> Option<File> {
    FILES.lock(|f| f.borrow().iter().find(|file| file.name == name).cloned())
}

fn content_type(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map_or("", |(_, e)| e);
    match extension {
        "html" => "text/html",
        "js" => "application/javascript",
        "css" => "text/css",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "woff2" => "font/woff2",
        "json" => "application/json",
        _ => "text/plain",
    }
}

/// The answer for `path`: its file, or a redirect to `/`.
pub enum Answer {
    File(WwwFile),
    /// To `/`.
    Redirect,
}

pub fn serve(path: &str) -> Answer {
    let mut name = heapless::String::<72>::new();
    let found = if path.ends_with('/') {
        let _ = name.push_str(path);
        let _ = name.push_str("index.html");
        true
    } else {
        name.push_str(path).is_ok()
    };
    let gz = {
        let mut gz = name.clone();
        gz.push_str(".gz").ok().and_then(|()| find(&gz))
    };
    let file = match (found, gz) {
        (true, Some(file)) => Some((file, true)),
        (true, None) => find(&name).map(|f| (f, false)),
        _ => None,
    };
    match file {
        Some((file, gzipped)) => Answer::File(WwwFile {
            file,
            gzipped,
            content_type: content_type(&name),
            cached: !path.ends_with('/'),
        }),
        None => Answer::Redirect,
    }
}

/// A file of the partition, read from the flash as it is sent.
pub struct WwwFile {
    file: File,
    gzipped: bool,
    content_type: &'static str,
    cached: bool,
}

struct Body(WwwFile);

impl Content for Body {
    fn content_type(&self) -> &'static str {
        self.0.content_type
    }

    fn content_length(&self) -> usize {
        self.0.file.size as usize
    }

    async fn write_content<W: Write>(self, mut writer: W) -> Result<(), W::Error> {
        let Some(region) = flash::www_partition() else {
            return Ok(());
        };
        // on the heap: the futures of the web tasks stay small
        let mut chunk = alloc::vec![0u8; 1024];
        let mut offset = 0u32;
        while offset < self.0.file.size {
            let n = {
                let mut guard = flash::lock().await;
                let Some(storage) = guard.as_mut() else {
                    return Ok(());
                };
                let mut partition = Partition { storage, region };
                let mut n = 0;
                while n < chunk.len() {
                    match spiffs::read(
                        &mut partition,
                        &self.0.file,
                        offset + n as u32,
                        &mut chunk[n..],
                    ) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => n += read,
                    }
                }
                n
            };
            if n == 0 {
                // a damaged file: the response stops short
                return Ok(());
            }
            writer.write_all(&chunk[..n]).await?;
            offset += n as u32;
        }
        Ok(())
    }
}

impl IntoResponse for Answer {
    async fn write_to<R: Read, W: ResponseWriter<Error = R::Error>>(
        self,
        connection: Connection<'_, R>,
        response_writer: W,
    ) -> Result<ResponseSent, W::Error> {
        match self {
            Answer::Redirect => {
                Reply::redirect("/")
                    .write_to(connection, response_writer)
                    .await
            }
            Answer::File(file) => {
                let headers: [(&str, &str); 2] = [
                    (
                        "Content-Encoding",
                        if file.gzipped { "gzip" } else { "identity" },
                    ),
                    (
                        "Cache-Control",
                        if file.cached {
                            "max-age=2592000"
                        } else {
                            "no-cache"
                        },
                    ),
                ];
                let response = Response::new(StatusCode::OK, Body(file)).with_headers(headers);
                response_writer.write_response(connection, response).await
            }
        }
    }
}
