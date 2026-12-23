//! What the E2EE state needs from Zalo: the socket's request frames and the message API.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use olaz_api::{SendMessageResult, ZaloApi};
use olaz_core::runner::WsDriver;
use olaz_net::Transport;

use crate::wire::JsonObject;

#[async_trait]
pub trait Server: Send + Sync {
    async fn is_authed(&self) -> bool;
    /// One request frame and its answer; `None` when it was not sent or not answered in time.
    async fn request(&self, cmd: u16, body: JsonObject, seconds: u64) -> Option<JsonObject>;
    /// Posts an encrypted 1-1 message; the error is the text to show.
    async fn send(
        &self,
        endpoint: &str,
        peer: &str,
        client_id: i64,
        entries: Vec<JsonObject>,
        dest_type: i64,
        msg_type: Option<i64>,
    ) -> Result<SendMessageResult, String>;
    /// uid -> global id, cached.
    async fn global_id(&self, uid: &str) -> Option<String>;
    /// Global id -> uid, cached.
    async fn uid_of_global(&self, gid: &str) -> Option<String>;
    fn imei(&self) -> String;
    fn next_client_id(&self) -> i64;
    fn now_ms(&self) -> i64;
}

/// The real server, over the core's own socket and API client.
pub struct LiveServer<T: Transport> {
    pub ws: Arc<dyn WsDriver>,
    pub api: Arc<ZaloApi<T>>,
}

#[async_trait]
impl<T: Transport + 'static> Server for LiveServer<T> {
    async fn is_authed(&self) -> bool {
        self.ws.is_authed().await
    }

    async fn request(&self, cmd: u16, body: JsonObject, seconds: u64) -> Option<JsonObject> {
        self.ws
            .send_request(cmd, 0, 1, None, body, Duration::from_secs(seconds))
            .await
    }

    async fn send(
        &self,
        endpoint: &str,
        peer: &str,
        client_id: i64,
        entries: Vec<JsonObject>,
        dest_type: i64,
        msg_type: Option<i64>,
    ) -> Result<SendMessageResult, String> {
        self.api
            .send_e2ee_message(
                endpoint, peer, false, client_id, &entries, dest_type, msg_type,
            )
            .await
            .map_err(|e| e.display_without_url())
    }

    async fn global_id(&self, uid: &str) -> Option<String> {
        self.api
            .encrypt_global_ids(&[uid.to_owned()])
            .await
            .ok()?
            .remove(uid)
    }

    async fn uid_of_global(&self, gid: &str) -> Option<String> {
        self.api
            .decrypt_global_ids(&[gid.to_owned()])
            .await
            .ok()?
            .remove(gid)
    }

    fn imei(&self) -> String {
        self.api.client().imei()
    }

    fn next_client_id(&self) -> i64 {
        self.api.client().next_client_id()
    }

    fn now_ms(&self) -> i64 {
        self.api.client().now_ms()
    }
}
