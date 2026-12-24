//! What [`olaz_agent`] needs of this app.

use std::sync::Arc;

use async_trait::async_trait;
use olaz_agent::{Host, News};
use olaz_media::MediaCore;
use olaz_net::{ReqwestTransport, SessionClient};
use tokio::sync::mpsc::UnboundedSender;

use crate::engine::Event;

pub struct AgentHost {
    pub client: Arc<SessionClient<ReqwestTransport>>,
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

    async fn photo(&self, url: String) -> Option<Vec<u8>> {
        let bytes = self.media.data(crate::ui::images::request(url)?).await.ok()?;
        tokio::task::spawn_blocking(move || crate::picture::for_agent(&bytes)).await.ok()?
    }
}
