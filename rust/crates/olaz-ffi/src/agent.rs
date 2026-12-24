//! `CoreAgents`: AI agents use the running app over MCP (`olaz-agent`, ADR-042).

use std::io::{stdin, stdout};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use olaz_agent::{Access, Agents, Host, News};
use olaz_core::composer::ComposerOutcome;
use olaz_net::{ReqwestTransport, SessionClient};

use crate::conversations::ConversationSummaryRecord;
use crate::core::{ComposerOutcomeRecord, CoreEngine};
use crate::error::CoreError;
use crate::runtime::runtime;

/// What the user allows agents.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AgentAccessRecord {
    /// The message store of the account, none before the login.
    pub store: Option<String>,
    pub locked: bool,
    /// Messages and reactions in one minute, of all agents together; 0: they only read.
    pub per_minute: u32,
    /// The chats the user picked, without the hidden ones.
    pub chats: Vec<ConversationSummaryRecord>,
}

impl From<AgentAccessRecord> for Access {
    fn from(a: AgentAccessRecord) -> Self {
        Self {
            store: a.store.map(Into::into),
            locked: a.locked,
            per_minute: a.per_minute as usize,
            chats: a.chats.into_iter().map(Into::into).collect(),
        }
    }
}

/// What the settings show of the agents. `guest` is the number of a connection.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum AgentNewsRecord {
    Came {
        guest: u64,
        name: String,
    },
    Went {
        guest: u64,
    },
    Did {
        guest: u64,
        agent: String,
        chat: Option<String>,
        what: String,
    },
    /// The socket could not be opened.
    Failed {
        text: String,
    },
}

impl From<News> for AgentNewsRecord {
    fn from(news: News) -> Self {
        match news {
            News::Came(guest, name) => Self::Came { guest, name },
            News::Went(guest) => Self::Went { guest },
            News::Did {
                guest,
                agent,
                chat,
                what,
            } => Self::Did {
                guest,
                agent,
                chat,
                what,
            },
            News::Failed(text) => Self::Failed { text },
        }
    }
}

/// The app's side. Called from the runtime's threads, never the main one.
#[uniffi::export(with_foreign)]
#[async_trait]
pub trait AgentScreenHost: Send + Sync {
    /// Must return quickly.
    fn agent_news(&self, news: AgentNewsRecord);
    /// The photo behind the address in a message: as a JPEG with at most `side` pixels on a side, or without one the
    /// bytes as they were sent.
    async fn agent_photo(&self, url: String, side: Option<u32>) -> Option<Vec<u8>>;
    /// Copies a received file into the Downloads folder under `name`, or the next free one, and says where. A `photo` in
    /// JPEG XL becomes a JPEG.
    async fn agent_keep(&self, path: String, name: String, photo: bool) -> Option<String>;
    /// Sends the file as the window would: a photo or a video as one, anything else as a file.
    async fn agent_file(&self, chat: String, path: String) -> ComposerOutcomeRecord;
}

struct Bridge {
    screen: Arc<dyn AgentScreenHost>,
    client: Arc<SessionClient<ReqwestTransport>>,
}

#[async_trait]
impl Host for Bridge {
    fn tell(&self, news: News) {
        self.screen.agent_news(news.into());
    }

    fn next_client_id(&self) -> i64 {
        self.client.next_client_id()
    }

    async fn photo(&self, url: String, side: Option<u32>) -> Option<Vec<u8>> {
        self.screen.agent_photo(url, side).await
    }

    async fn keep(&self, path: String, name: String, photo: bool) -> Option<String> {
        self.screen.agent_keep(path, name, photo).await
    }

    async fn send_file(&self, chat: String, path: String) -> ComposerOutcome {
        self.screen.agent_file(chat, path).await.into()
    }
}

/// The door agents come through. Shut until `allow`, and again when this is dropped.
#[derive(uniffi::Object)]
pub struct CoreAgents(Agents);

#[uniffi::export]
impl CoreAgents {
    /// `dir` is the data folder, where the socket goes; `own` is where else the app keeps files, there or not.
    // UniFFI hands objects over owned.
    #[expect(clippy::needless_pass_by_value)]
    #[uniffi::constructor]
    pub fn new(
        core: Arc<CoreEngine>,
        dir: String,
        own: Vec<String>,
        screen: Arc<dyn AgentScreenHost>,
    ) -> Result<Arc<Self>, CoreError> {
        let host = Bridge {
            screen,
            client: core.shared_client(),
        };
        let runtime = runtime()?.handle().clone();
        let agents = Agents::new(
            dir.into(),
            own.into_iter().map(Into::into).collect(),
            core.shared_handle(),
            Arc::new(host),
            runtime,
        );
        Ok(Arc::new(Self(agents)))
    }

    /// Says what agents may do now; `None` cuts them all off.
    pub fn allow(&self, access: Option<AgentAccessRecord>) {
        self.0.allow(access.map(Into::into));
    }
}

/// `Olaz --mcp`: joins an agent, on stdin and stdout, to the app running on the data folder `dir`. Returns when one side
/// ends; the text of the error when the app does not answer.
#[uniffi::export]
#[must_use]
pub fn agent_pipe(dir: &str) -> Option<String> {
    olaz_agent::pipe(Path::new(dir), stdin(), stdout())
        .err()
        .map(|e| e.to_string())
}
