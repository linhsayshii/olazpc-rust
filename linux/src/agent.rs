//! What [`olaz_agent`] needs of this app.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use olaz_agent::{Host, News};
use olaz_core::CoreHandle;
use olaz_core::composer::ComposerOutcome;
use olaz_media::MediaCore;
use olaz_net::{ReqwestTransport, SessionClient};
use tokio::sync::mpsc::UnboundedSender;

use crate::engine::Event;

pub struct AgentHost {
    pub client: Arc<SessionClient<ReqwestTransport>>,
    pub core: Arc<CoreHandle>,
    pub media: Arc<MediaCore>,
    pub events: UnboundedSender<Event>,
}

#[async_trait]
impl Host for AgentHost {
    fn tell(&self, news: News) {
        drop(self.events.send(Event::Agent(news)));
    }

    fn next_client_id(&self) -> i64 {
        self.client.next_client_id()
    }

    async fn photo(&self, url: String, side: Option<u32>) -> Option<Vec<u8>> {
        let bytes = self.media.data(crate::ui::images::request(url)?).await.ok()?;
        let Some(side) = side else { return Some(bytes.to_vec()) };
        tokio::task::spawn_blocking(move || crate::picture::for_agent(&bytes, side)).await.ok()?
    }

    async fn keep(&self, path: String, name: String, photo: bool) -> Option<String> {
        let copy = move || crate::download::keep(path.as_ref(), &name, photo, &crate::download::folder());
        let kept = tokio::task::spawn_blocking(copy).await.ok()?.ok()?;
        kept.into_os_string().into_string().ok()
    }

    async fn send_file(&self, chat: String, path: String) -> ComposerOutcome {
        let file = PathBuf::from(path);
        let look = file.clone();
        let media = move || crate::picture::is_photo(&look) || crate::video::read(&look).is_some();
        let media = tokio::task::spawn_blocking(media).await.unwrap_or(false);
        crate::engine::send_file(&self.core, chat, &file, media, String::new()).await
    }
}
