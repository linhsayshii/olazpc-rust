//! Starts `olaz-core` on its own threads and carries its changes to the GTK thread.

use std::io;
use std::path::Path;
use std::sync::Arc;

use olaz_agent::Agents;
use olaz_api::{GifRow, LinkCard, ZaloApi};
use olaz_call::CallEngine;
use olaz_call_devices::{CallDevices, V4lCamera};
use olaz_core::composer::ComposerOutcome;
use olaz_core::features::{self, ActionOutcome};
use olaz_core::media::FileResolution;
use olaz_core::runner::SharedStoreSlot;
use olaz_core::{
    Command, CoreChanges, CoreHandle, EffectRunner, SessionEffectRunner, StickerEntry, StickerSource, WsDriver,
};
use olaz_e2ee::LiveServer;
use olaz_media::{MediaConfig, MediaCore, MediaOptions};
use olaz_net::{ReqwestTransport, SessionClient};
use olaz_wire::{Mention, TextStyle};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::agent::AgentHost;
use crate::call::{CallNews, Faces, Film, Screen};
use crate::host::{HostEvent, LinuxHost, PhoneSync};
use crate::secret::Vault;
use crate::upload::Uploader;

pub enum Event {
    Changes(Box<CoreChanges>),
    Host(HostEvent),
    Call(CallNews),
    Agent(olaz_agent::News),
}

/// A text message as the composer hands it over.
#[derive(Default)]
pub struct Outgoing {
    pub text: String,
    pub styles: Vec<TextStyle>,
    pub mentions: Vec<Mention>,
    pub quote_id: Option<String>,
    pub urgency: i64,
    pub link: Option<LinkCard>,
}

pub struct Engine {
    pub core: Arc<CoreHandle>,
    pub media: Arc<MediaCore>,
    pub calls: CallEngine,
    pub devices: Arc<CallDevices>,
    /// The peer's camera and our own.
    pub films: [Film; 2],
    pub faces: Faces,
    /// The server, for what the core does not keep in its state (`olaz_core::features` and friends). Use [`Self::ask`].
    pub api: Arc<ZaloApi<ReqwestTransport>>,
    /// The account's open store, empty before the login.
    pub store: SharedStoreSlot,
    pub client: Arc<SessionClient<ReqwestTransport>>,
    pub sync: Arc<PhoneSync>,
    /// Asks the server about the backup, and carries it there.
    pub ws: Arc<dyn WsDriver>,
    pub vault: Arc<Vault>,
    pub agents: Agents,
    host: Arc<LinuxHost>,
    runtime: Runtime,
}

pub async fn send_file(
    core: &CoreHandle,
    conv_id: String,
    path: &Path,
    media: bool,
    caption: String,
) -> ComposerOutcome {
    // shortcut: the core takes paths as text, so a name that is not UTF-8 is reported as missing; rename it first.
    let (paths, now_ms) = (vec![path.to_string_lossy().into_owned()], crate::now_ms());
    core.request_composer_outcome(if media {
        Command::SendMedia { conv_id, paths, caption, now_ms }
    } else {
        Command::SendFiles { conv_id, paths, now_ms }
    })
    .await
}

impl Engine {
    pub fn start(dir: std::path::PathBuf) -> io::Result<(Self, UnboundedReceiver<Event>)> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let (host_tx, mut host_rx) = unbounded_channel();
        let host = Arc::new(LinuxHost::new(dir.clone(), host_tx)?);
        let languages = vec!["vi-VN".to_owned(), "vi".to_owned()];
        let transport = ReqwestTransport::with_preferred_languages(languages).map_err(io::Error::other)?;
        // The name other devices show for this login; the machine's own name stays private.
        let client = Arc::new(SessionClient::new(transport, olaz_net::generate_imei(), "Olaz Linux".to_owned()));
        let runner =
            Arc::new(SessionEffectRunner::new(Arc::clone(&client), Arc::clone(&host) as _, runtime.handle().clone()));
        let core = Arc::new(CoreHandle::start(Arc::clone(&runner) as Arc<dyn EffectRunner>, runtime.handle().clone()));
        let server = LiveServer { ws: Arc::clone(runner.ws_driver()), api: Arc::clone(runner.api()) };
        let media = MediaCore::new(MediaConfig::default(), MediaOptions::new(dir.join("files")), None);
        let uploader = Uploader { api: Arc::clone(runner.api()), ws: Arc::clone(runner.ws_driver()) };
        host.attach_transfers(uploader, Arc::clone(&media));
        host.attach(runner.shared_store_slot(), Arc::downgrade(&core), Arc::new(server));

        let (tx, rx) = unbounded_channel();
        let (screen, films, faces) = Screen::new(tx.clone());
        let devices = Arc::new(CallDevices::new(Arc::new(screen), V4lCamera));
        let calls = CallEngine::new(Arc::clone(runner.api()) as _, Arc::clone(&devices) as _, runtime.handle().clone());
        host.attach_calls(calls.clone());
        let agent_host = AgentHost {
            client: Arc::clone(&client),
            core: Arc::clone(&core),
            media: Arc::clone(&media),
            events: tx.clone(),
        };
        // Everything this app keeps is in `dir`.
        let agents = Agents::new(dir, Vec::new(), Arc::clone(&core), Arc::new(agent_host), runtime.handle().clone());
        let (changes, changes_tx, sync_tx) = (Arc::clone(&core), tx.clone(), tx.clone());
        runtime.spawn(async move {
            while let Some(batch) = changes.next_changes().await {
                if changes_tx.send(Event::Changes(Box::new(batch))).is_err() {
                    break;
                }
            }
        });
        runtime.spawn(async move {
            while let Some(event) = host_rx.recv().await {
                if tx.send(Event::Host(event)).is_err() {
                    break;
                }
            }
        });
        let sync = PhoneSync::new(
            Arc::clone(runner.api()),
            Arc::clone(runner.ws_driver()),
            runner.shared_store_slot(),
            Arc::clone(&core),
            runtime.handle().clone(),
            |line| eprintln!("olaz: {line}"),
        );
        host.attach_sync(Arc::downgrade(&sync));
        let mut states = sync.watch();
        runtime.spawn(async move {
            while states.changed().await.is_ok() {
                let state = states.borrow_and_update().clone();
                if sync_tx.send(Event::Host(HostEvent::Sync(state))).is_err() {
                    break;
                }
            }
        });
        core.send(Command::Start);
        let (ws, vault) = (Arc::clone(runner.ws_driver()), Arc::clone(&host.vault));
        let (api, store) = (Arc::clone(runner.api()), runner.shared_store_slot());
        let engine = Self {
            core,
            media,
            calls,
            devices,
            films,
            faces,
            api,
            store,
            client,
            host,
            sync,
            ws,
            vault,
            agents,
            runtime,
        };
        Ok((engine, rx))
    }

    pub fn handle(&self) -> Handle {
        self.runtime.handle().clone()
    }

    /// Runs `work` on the engine's threads and gives its answer to the GTK thread. Everything that uses the network or
    /// the store outside the core goes through here. `None` when it panicked.
    pub async fn ask<T: Send + 'static>(&self, work: impl Future<Output = T> + Send + 'static) -> Option<T> {
        self.runtime.spawn(work).await.ok()
    }

    /// False when nothing was sent.
    pub async fn send_text(&self, conv_id: String, message: Outgoing) -> bool {
        let Outgoing { text, styles, mentions, quote_id, urgency, link } = message;
        let command = Command::SendText {
            conv_id,
            text,
            quote_id,
            mentions,
            styles,
            urgency,
            client_id: self.client.next_client_id(),
            now_ms: crate::now_ms(),
            is_e2ee: None,
            ttl_ms: None,
            link,
        };
        self.core.request_bool(command).await
    }

    /// The GIF comes back over the socket like any message of mine; an encrypted one is recorded by the host.
    pub fn send_gif(&self, conv_id: String, gif: GifRow) -> impl Future<Output = ActionOutcome> + Send + 'static {
        let (host, api) = (Arc::clone(&self.host), Arc::clone(&self.api));
        async move {
            match host.send_secret_gif(&conv_id, &gif).await {
                Ok(true) => ActionOutcome { ok: true, ..ActionOutcome::default() },
                Ok(false) => features::send_gif(&*api, &conv_id, &gif, host.ttl(&conv_id).await).await,
                Err(_) => {
                    ActionOutcome { text: Some("Không gửi được GIF".to_owned()), ..ActionOutcome::default() }
                }
            }
        }
    }

    pub fn cancel_upload(&self, client_id: &str) {
        self.host.cancel_upload(client_id);
    }

    pub fn sticker_command(&self, conv_id: String, sticker: StickerEntry, source: StickerSource) -> Command {
        let (client_id, now_ms) = (self.client.next_client_id(), crate::now_ms());
        Command::SendSticker { conv_id, sticker, source, client_id, now_ms, is_e2ee: None }
    }

    pub async fn send_file(&self, conv_id: String, path: &Path, media: bool, caption: String) -> ComposerOutcome {
        send_file(&self.core, conv_id, path, media, caption).await
    }

    /// Downloads the file of a message into the cache.
    pub async fn fetch_file(&self, conv_id: String, msg_id: String, url: Option<String>) -> FileResolution {
        let (name, force, request_token) = (String::new(), false, 0);
        self.core.request_resolve_file(Command::ResolveFile { conv_id, msg_id, name, url, force, request_token }).await
    }
}
