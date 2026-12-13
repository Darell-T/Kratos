mod follower;
mod http;
mod socket;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kratos_protocol::{
    ACTING_THREAD_HEADER, CLIENT_TOKEN_FILE, CreateThread, CreateWorkspace, Seq, Thread, ThreadId,
    Workspace, routes,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use follower::{Followed, ThreadFollower};
pub use http::{ApiReply, ApiRequest};
pub use socket::{EventSocket, Incoming};

#[derive(Clone, Debug)]
pub struct Client {
    authority: String,
    token: Token,
    acting_for: Option<ThreadId>,
}

#[derive(Clone, Default)]
enum Token {
    #[default]
    None,
    File(PathBuf),
    Fixed(String),
}

impl std::fmt::Debug for Token {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Token::None => formatter.write_str("None"),
            Token::File(path) => formatter.debug_tuple("File").field(path).finish(),
            Token::Fixed(_) => formatter.write_str("Fixed([redacted])"),
        }
    }
}

impl Client {
    pub fn new(base_url: &str) -> Result<Client, ClientError> {
        match base_url
            .strip_prefix("http://")
            .map(|rest| rest.trim_end_matches('/'))
        {
            Some(authority) if !authority.is_empty() && !authority.contains('/') => Ok(Client {
                authority: authority.to_owned(),
                token: Token::None,
                acting_for: None,
            }),
            _ => Err(ClientError::Address(base_url.to_owned())),
        }
    }

    pub fn with_token_from(mut self, home: &Path) -> Client {
        self.token = Token::File(home.join(CLIENT_TOKEN_FILE));
        self
    }

    pub fn with_current_token(mut self) -> Result<Client, ClientError> {
        self.token = match self.bearer()? {
            Some(bearer) => Token::Fixed(bearer),
            None => Token::None,
        };
        Ok(self)
    }

    pub fn acting_for(mut self, thread_id: ThreadId) -> Client {
        self.acting_for = Some(thread_id);
        self
    }

    pub fn get(&self, path: &str) -> Result<ApiReply, ClientError> {
        self.send(&ApiRequest::new("GET", path))
    }

    pub fn post<T: Serialize>(&self, path: &str, body: &T) -> Result<ApiReply, ClientError> {
        self.send(&ApiRequest::json("POST", path, body))
    }

    pub fn delete(&self, path: &str) -> Result<ApiReply, ClientError> {
        self.send(&ApiRequest::new("DELETE", path))
    }

    pub fn put<T: Serialize>(&self, path: &str, body: &T) -> Result<ApiReply, ClientError> {
        self.send(&ApiRequest::json("PUT", path, body))
    }

    pub fn create_workspace(&self, request: &CreateWorkspace) -> Result<Workspace, ClientError> {
        self.post(routes::WORKSPACES, request)?.parse()
    }

    pub fn create_thread(&self, request: &CreateThread) -> Result<Thread, ClientError> {
        self.post(routes::THREADS, request)?.parse()
    }

    pub fn send(&self, request: &ApiRequest) -> Result<ApiReply, ClientError> {
        let bearer = self.bearer()?;
        let default_headers = [
            ("Authorization", bearer.as_deref()),
            (
                ACTING_THREAD_HEADER,
                self.acting_for.as_ref().map(ThreadId::as_str),
            ),
        ];
        self.send_raw(&request.encode(&self.authority, &default_headers))
    }

    fn bearer(&self) -> Result<Option<String>, ClientError> {
        let token = match &self.token {
            Token::File(path) => match std::fs::read_to_string(path) {
                Ok(token) => token,
                Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(source) => {
                    return Err(ClientError::TokenRead {
                        path: path.clone(),
                        source,
                    });
                }
            },
            Token::Fixed(bearer) => return Ok(Some(bearer.clone())),
            Token::None => return Ok(None),
        };
        let token = token.trim();
        Ok((!token.is_empty()).then(|| format!("Bearer {token}")))
    }

    pub fn send_raw(&self, bytes: &[u8]) -> Result<ApiReply, ClientError> {
        http::exchange(&self.authority, bytes)
    }

    pub(crate) fn authority(&self) -> &str {
        &self.authority
    }

    pub fn connect_events(&self, headers: &[(&str, &str)]) -> Result<EventSocket, ClientError> {
        let bearer = self.bearer()?;
        let mut headers = headers.to_vec();
        if let Some(bearer) = &bearer
            && !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("Authorization"))
        {
            headers.push(("Authorization", bearer.as_str()));
        }
        EventSocket::connect(&self.authority, &headers)
    }

    pub fn follow(&self, thread_id: ThreadId, after: Seq) -> ThreadFollower {
        ThreadFollower::new(self.clone(), thread_id, after)
    }
}

impl ApiReply {
    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, ClientError> {
        if !(200..300).contains(&self.status) {
            return Err(ClientError::Unexpected {
                status: self.status,
                body: self.body.clone(),
            });
        }
        serde_json::from_value(self.body.clone()).map_err(|source| ClientError::Json {
            what: "the reply body",
            source,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("not an http://host:port address: {0}")]
    Address(String),
    #[error("cannot read the client token at {path}: {source}")]
    TokenRead {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot reach the engine at {authority}: {source}")]
    Connect {
        authority: String,
        #[source]
        source: io::Error,
    },
    #[error("HTTP exchange failed: {0}")]
    Io(#[from] io::Error),
    #[error("the engine's reply is not HTTP: {0}")]
    Reply(String),
    #[error("the engine refused the socket with status {0}")]
    Handshake(u16),
    #[error("the socket failed: {0}")]
    Socket(#[from] tungstenite::Error),
    #[error("the engine answered {status}: {body}")]
    Unexpected {
        status: u16,
        body: serde_json::Value,
    },
    #[error("the engine sent an error message: {0}")]
    Engine(String),
    #[error("cannot parse {what}: {source}")]
    Json {
        what: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("nothing arrived within {0:?}")]
    TimedOut(Duration),
    #[error("the engine at {0} did not come back within the reconnect budget")]
    EngineGone(String),
}

impl ClientError {
    pub(crate) fn is_connection_loss(&self) -> bool {
        matches!(
            self,
            ClientError::Connect { .. } | ClientError::Io(_) | ClientError::Socket(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_does_not_reveal_a_fixed_client_token() {
        let mut client = Client::new("http://127.0.0.1:4200").unwrap();
        client.token = Token::Fixed("Bearer PRIVATE_TOKEN_FOR_TEST".to_owned());
        assert!(!format!("{client:?}").contains("PRIVATE_TOKEN_FOR_TEST"));
    }
}
