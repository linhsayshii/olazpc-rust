//! [`MediaCore`]: image bytes, the files cache, header downloads and staged downloads (Swift
//! `MediaLoader` network + disk half, `DownloadManager.execute/finalize`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use olaz_client::headers::RequestKind;
use tokio::sync::Semaphore;
use url::Url;

use crate::error::MediaError;
use crate::files::{Cleanup, STALE_PART_AGE, part_file, sync_to_disk, touch, trim_files};
use crate::flight::{Flights, Output, ProgressFn, ProgressHub};
use crate::net::{MediaConfig, Net, Route, read_body, stream_to_file};
use crate::secure::SecureSpec;

/// Overall deadline for an image fetch (Swift `MediaLoader.imageDeadline`).
pub const IMAGE_DEADLINE: Duration = Duration::from_secs(25);
/// Inactivity bound of an image fetch (Swift `timeoutIntervalForRequest = 10`).
pub const IMAGE_IDLE: Duration = Duration::from_secs(10);
/// Files have no total deadline: a transfer fails only after this long without receiving bytes.
pub const FILE_IDLE: Duration = Duration::from_secs(30);
/// Largest file `local_file` will download (Zalo allows up to 1 GB).
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Size cap for `Caches/Olaz/files`.
pub const DEFAULT_FILES_CACHE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// In-memory bodies (photos) are capped; anything larger streams through files.
pub const PHOTO_BYTE_CAP: u64 = 64 << 20;
/// Called with a finished temporary file just before it gets its final name (Swift applies the
/// `com.apple.quarantine` attribute there, so the file is never visible without it).
pub trait MediaHooks: Send + Sync {
    fn before_publish(&self, path: &Path, origin_url: &str);
}

#[derive(Clone)]
pub struct MediaOptions {
    pub files_dir: PathBuf,
    pub files_cache_limit: u64,
    pub max_concurrent: usize,
    /// Allowed gap between image bytes (default [`IMAGE_IDLE`]).
    pub image_idle: Duration,
    /// Allowed gap between file bytes (default [`FILE_IDLE`]).
    pub file_idle: Duration,
}

impl MediaOptions {
    #[must_use]
    pub fn new(files_dir: PathBuf) -> Self {
        Self {
            files_dir,
            files_cache_limit: DEFAULT_FILES_CACHE_LIMIT,
            max_concurrent: 6,
            image_idle: IMAGE_IDLE,
            file_idle: FILE_IDLE,
        }
    }
}

#[derive(Clone)]
pub struct DataRequest {
    /// Clean network URL (Swift `ZaloMediaURL.networkURL`).
    pub url: String,
    /// `/jpg/` fallback for a `.jxl` URL.
    pub fallback_url: Option<String>,
    pub secure: Option<SecureSpec>,
    /// Original URL, the single-flight key of encrypted bodies.
    pub key_seed: String,
    pub deadline: Duration,
}

#[derive(Clone)]
pub struct FileRequest {
    pub url: String,
    pub fallback_url: Option<String>,
    /// Cache file name (`cached_file_name`).
    pub file_name: String,
    pub secure: Option<SecureSpec>,
    /// Origin URL recorded by the quarantine hook.
    pub origin_url: String,
}

enum Step<T> {
    Redirect(Url),
    Done(T),
}

pub struct MediaCore {
    net: Net,
    flights: Flights,
    slots: Semaphore,
    opts: MediaOptions,
    maintained: AtomicBool,
    hooks: Option<Arc<dyn MediaHooks>>,
}

fn parse_url(text: &str) -> Result<Url, MediaError> {
    Url::parse(text).map_err(|_| MediaError::BadUrl)
}

fn host_of(url: &Url) -> Result<String, MediaError> {
    url.host_str()
        .map(str::to_lowercase)
        .ok_or(MediaError::BadUrl)
}

impl MediaCore {
    pub fn new(
        cfg: MediaConfig,
        opts: MediaOptions,
        hooks: Option<Arc<dyn MediaHooks>>,
    ) -> Arc<Self> {
        let permits = opts.max_concurrent.max(1);
        Arc::new(Self {
            net: Net::new(cfg),
            flights: Flights::default(),
            slots: Semaphore::new(permits),
            opts,
            maintained: AtomicBool::new(false),
            hooks,
        })
    }

    #[must_use]
    pub fn files_dir(&self) -> &Path {
        &self.opts.files_dir
    }

    /// Test hook: has this host been switched to the DoH path?
    #[must_use]
    pub fn uses_doh(&self, host: &str) -> bool {
        self.net.uses_doh(host)
    }

    /// Number of downloads currently running (diagnostics and tests).
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.flights.len()
    }

    /// Removes the cached file `file_name` (an explicit retry must really download again).
    pub fn evict(&self, file_name: &str) {
        let name = Path::new(file_name).file_name();
        if let Some(name) = name {
            let _ = fs::remove_file(self.opts.files_dir.join(name));
        }
    }

    // MARK: Image bytes

    /// Bytes for the request (de-duplicated, concurrency-capped, with an overall deadline).
    pub async fn data(self: &Arc<Self>, req: DataRequest) -> Result<Arc<Vec<u8>>, MediaError> {
        let key = if req.secure.is_some() {
            format!("d:dec:{}", req.key_seed)
        } else {
            format!("d:{}", req.url)
        };
        let this = Arc::clone(self);
        let out = self
            .flights
            .join(&key, None, move |_hub| async move {
                this.data_flight(req).await.map(Output::Bytes)
            })
            .await?;
        match out {
            Output::Bytes(bytes) => Ok(bytes),
            Output::Path(_) => Err(MediaError::Cancelled),
        }
    }

    async fn data_flight(self: Arc<Self>, req: DataRequest) -> Result<Arc<Vec<u8>>, MediaError> {
        let url = parse_url(&req.url)?;
        let fallback = req.fallback_url.as_deref().map(parse_url).transpose()?;
        let _permit = self
            .slots
            .acquire()
            .await
            .map_err(|_| MediaError::Cancelled)?;
        let work = async {
            let body = match self.fetch_bytes(url).await {
                Ok(body) => body,
                Err(e) if e != MediaError::Cancelled && req.secure.is_none() => match fallback {
                    Some(jpg) => self.fetch_bytes(jpg).await?,
                    None => return Err(e),
                },
                Err(e) => return Err(e),
            };
            match req.secure {
                Some(spec) => {
                    let plain = tokio::task::spawn_blocking(move || spec.decrypt(&body))
                        .await
                        .map_err(|_| MediaError::Cancelled)?
                        .map_err(|_| MediaError::Undecodable)?;
                    Ok(Arc::new(plain))
                }
                None => Ok(Arc::new(body)),
            }
        };
        tokio::time::timeout(req.deadline, work)
            .await
            .map_err(|_| MediaError::TimedOut)?
    }

    async fn fetch_bytes(&self, start: Url) -> Result<Vec<u8>, MediaError> {
        let mut url = start;
        let mut hops_left = Net::max_redirects();
        let idle = self.opts.image_idle;
        loop {
            let host = host_of(&url)?;
            self.net.fail_if_dead(&host)?;
            let hops = hops_left;
            let target = &url;
            let step = self
                .net
                .with_dns_fallback(&host, false, |route| async move {
                    let head = self
                        .net
                        .send(route, target, &[], RequestKind::MediaImage, idle)
                        .await?;
                    if let Some(next) = self.net.redirect_target(&head, target, hops) {
                        return Ok(Step::Redirect(next));
                    }
                    if !(200..300).contains(&head.status) {
                        return Err(MediaError::Http(head.status));
                    }
                    let body =
                        read_body(head.response, idle, PHOTO_BYTE_CAP, head.content_length).await?;
                    Ok(Step::Done(body))
                })
                .await?;
            match step {
                Step::Redirect(next) => {
                    url = next;
                    hops_left -= 1;
                }
                Step::Done(body) => return Ok(body),
            }
        }
    }

    // MARK: Files cache

    /// Downloads into `files_dir/<file_name>` (reused when present) and returns the path. The body
    /// streams to a temporary file (no in-memory buffering), is decrypted on disk when the request
    /// carries a cipher, and only renamed to its final name once complete.
    pub async fn local_file(
        self: &Arc<Self>,
        req: FileRequest,
        progress: Option<ProgressFn>,
    ) -> Result<PathBuf, MediaError> {
        self.start_maintenance();
        let file = self.opts.files_dir.join(&req.file_name);
        if file.exists() {
            touch(&file); // LRU use
            if let Some(p) = &progress {
                p(1.0);
            }
            return Ok(file);
        }
        let key = format!("f:{}", file.display());
        let this = Arc::clone(self);
        let flight_file = file.clone();
        let out = self
            .flights
            .join(&key, progress.clone(), move |hub| async move {
                this.file_flight(req, flight_file, hub)
                    .await
                    .map(Output::Path)
            })
            .await?;
        if let Some(p) = &progress {
            p(1.0);
        }
        self.schedule_trim(Some(file.clone()));
        match out {
            Output::Path(path) => Ok(path),
            Output::Bytes(_) => Err(MediaError::Cancelled),
        }
    }

    async fn file_flight(
        self: Arc<Self>,
        req: FileRequest,
        file: PathBuf,
        hub: Arc<ProgressHub>,
    ) -> Result<PathBuf, MediaError> {
        let dir = self.opts.files_dir.clone();
        tokio::fs::create_dir_all(&dir).await?;
        let url = parse_url(&req.url)?;
        let raw = match self.fetch_file_to_temp(url, &dir, &hub).await {
            Ok(path) => path,
            Err(e) if e != MediaError::Cancelled => match &req.fallback_url {
                Some(jpg) => self.fetch_file_to_temp(parse_url(jpg)?, &dir, &hub).await?,
                None => return Err(e),
            },
            Err(e) => return Err(e),
        };
        let mut cleanup = Cleanup::new();
        cleanup.add(&raw);
        let mut temp = raw.clone();
        if let Some(spec) = req.secure {
            let decrypted = part_file(&dir);
            cleanup.add(&decrypted);
            let (src, dst) = (raw.clone(), decrypted.clone());
            tokio::task::spawn_blocking(move || spec.decrypt_file(&src, &dst))
                .await
                .map_err(|_| MediaError::Cancelled)?
                .map_err(|_| MediaError::Undecodable)?;
            let _ = fs::remove_file(&raw);
            temp = decrypted;
        }
        if file.exists() {
            return Ok(file); // lost a race: the other copy is complete
        }
        let hooks = self.hooks.clone();
        let (publish_src, publish_dst, origin) = (temp.clone(), file.clone(), req.origin_url);
        tokio::task::spawn_blocking(move || {
            // Quarantine before the final name appears, so the file is never visible without it.
            if let Some(hooks) = hooks {
                hooks.before_publish(&publish_src, &origin);
            }
            sync_to_disk(&publish_src);
            match fs::rename(&publish_src, &publish_dst) {
                Ok(()) => Ok(()),
                Err(e) if publish_dst.exists() => {
                    let _ = e;
                    Ok(())
                }
                Err(e) => Err(MediaError::io(&e)),
            }
        })
        .await
        .map_err(|_| MediaError::Cancelled)??;
        Ok(file)
    }

    /// Downloads `start` into a fresh `.part` file in `dir`; leaves no file on failure.
    async fn fetch_file_to_temp(
        &self,
        start: Url,
        dir: &Path,
        hub: &Arc<ProgressHub>,
    ) -> Result<PathBuf, MediaError> {
        let mut url = start;
        let mut hops_left = Net::max_redirects();
        let idle = self.opts.file_idle;
        loop {
            let host = host_of(&url)?;
            self.net.fail_if_dead(&host)?;
            let hops = hops_left;
            let target = &url;
            let step = self
                .net
                .with_dns_fallback(&host, true, |route| async move {
                    hub.reset();
                    let head = self
                        .net
                        .send(route, target, &[], RequestKind::MediaOther, idle)
                        .await
                        .map_err(|e| stall_for(route, e))?;
                    if let Some(next) = self.net.redirect_target(&head, target, hops) {
                        return Ok(Step::Redirect(next));
                    }
                    if !(200..300).contains(&head.status) {
                        return Err(MediaError::Http(head.status));
                    }
                    let temp = part_file(dir);
                    let mut guard = Cleanup::new();
                    guard.add(&temp);
                    let stall = if route == Route::Doh {
                        MediaError::TimedOut
                    } else {
                        MediaError::Net(crate::error::NetKind::TimedOut)
                    };
                    stream_to_file(head.response, &temp, idle, MAX_FILE_BYTES, stall, |r, t| {
                        hub.report(r, t)
                    })
                    .await?;
                    guard.forget(&temp);
                    Ok(Step::Done(temp))
                })
                .await?;
            match step {
                Step::Redirect(next) => {
                    url = next;
                    hops_left -= 1;
                }
                Step::Done(path) => return Ok(path),
            }
        }
    }

    fn start_maintenance(self: &Arc<Self>) {
        if !self.maintained.swap(true, Ordering::AcqRel) {
            self.schedule_trim(None);
        }
    }

    fn schedule_trim(&self, keep: Option<PathBuf>) {
        let (dir, limit) = (self.opts.files_dir.clone(), self.opts.files_cache_limit);
        tokio::task::spawn_blocking(move || {
            trim_files(
                &dir,
                limit,
                keep.as_deref(),
                STALE_PART_AGE,
                SystemTime::now(),
            );
        });
    }
}

fn stall_for(route: Route, error: MediaError) -> MediaError {
    // The pinned (DoH) client reported a header-phase stall as `LoadError.timedOut` for files.
    if route == Route::Doh && error == MediaError::Net(crate::error::NetKind::TimedOut) {
        MediaError::TimedOut
    } else {
        error
    }
}
