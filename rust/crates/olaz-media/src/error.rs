//! Error types and the official-client failure codes (Swift `MediaLoader.LoadError`,
//! `DoHResolver.ResolveError`, `URLError`, `DownloadManager.Failure`).
//!
//! Messages never carry URLs, headers or paths (ADR-008).

/// DoH resolution failure (Swift `DoHResolver.ResolveError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// Authoritative NXDOMAIN.
    #[error("DoH: no A record")]
    NotFound,
    #[error("DoH: all resolvers failed")]
    AllEndpointsFailed,
}

/// Class of a transport failure (the `URLError` codes the Swift code treated specially).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetKind {
    CannotFindHost,
    TimedOut,
    /// `notConnectedToInternet` (also what macOS reports for some DNS failures).
    NotConnected,
    ConnectionLost,
    CannotConnect,
    SecureFailed,
    Other,
}

/// Every way a media operation can fail.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("unsupported media url")]
    BadUrl,
    #[error("media request failed with HTTP {0}")]
    Http(u16),
    #[error("media data is not decodable")]
    Undecodable,
    /// Deadline / time-to-first-byte / DoH stall (Swift `LoadError.timedOut`).
    #[error("media download timed out")]
    TimedOut,
    #[error("media file is too large")]
    TooLarge,
    #[error("media host no longer exists")]
    HostNotFound,
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Resolve(#[from] ResolveError),
    #[error("network failure ({0:?})")]
    Net(NetKind),
    /// Local file-system failure (kind only, the path is user data).
    #[error("io: {0}")]
    Io(String),
}

impl MediaError {
    /// Swift `LoadError`: reached the server (or decided locally) and must not be retried elsewhere.
    pub(crate) fn is_load_error(&self) -> bool {
        matches!(
            self,
            Self::BadUrl
                | Self::Http(_)
                | Self::Undecodable
                | Self::TimedOut
                | Self::TooLarge
                | Self::HostNotFound
        )
    }

    /// Swift `isDNSFailure(URLError)`: errors that justify a DoH retry.
    pub(crate) fn is_dns_failure(&self) -> bool {
        matches!(
            self,
            Self::Net(NetKind::CannotFindHost | NetKind::NotConnected | NetKind::TimedOut)
        )
    }

    pub(crate) fn io(e: &std::io::Error) -> Self {
        Self::Io(format!("{:?}", e.kind()))
    }
}

impl From<std::io::Error> for MediaError {
    fn from(e: std::io::Error) -> Self {
        Self::io(&e)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn dns_failure_classification_matches_swift() {
        assert!(MediaError::Net(NetKind::CannotFindHost).is_dns_failure());
        assert!(MediaError::Net(NetKind::NotConnected).is_dns_failure());
        assert!(MediaError::Net(NetKind::TimedOut).is_dns_failure());
        assert!(!MediaError::Net(NetKind::CannotConnect).is_dns_failure());
        assert!(!MediaError::Cancelled.is_dns_failure());
        assert!(MediaError::Http(404).is_load_error());
        assert!(!MediaError::Net(NetKind::Other).is_load_error());
    }
}
