use std::thread;
use std::time::Duration;

use kratos_protocol::{LiveUpdate, Seq, ServerMessage, ThreadEvent, ThreadId};

use crate::{Client, ClientError, EventSocket, Incoming};

const RECONNECT_ATTEMPTS: u32 = 100;
const RECONNECT_PAUSE: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Followed {
    Event(ThreadEvent),
    Live(LiveUpdate),
}

pub struct ThreadFollower {
    client: Client,
    thread_id: ThreadId,
    last_seq: Seq,
    socket: Option<EventSocket>,
}

impl ThreadFollower {
    pub(crate) fn new(client: Client, thread_id: ThreadId, after: Seq) -> ThreadFollower {
        ThreadFollower {
            client,
            thread_id,
            last_seq: after,
            socket: None,
        }
    }

    pub fn connect(&mut self) -> Result<(), ClientError> {
        self.socket().map(|_| ())
    }

    pub fn next_event(&mut self, wait: Duration) -> Result<ThreadEvent, ClientError> {
        loop {
            if let Followed::Event(event) = self.next(wait)? {
                return Ok(event);
            }
        }
    }

    pub fn next(&mut self, wait: Duration) -> Result<Followed, ClientError> {
        for _ in 0..=RECONNECT_ATTEMPTS {
            match self.read_message(wait) {
                Ok(Some(followed)) => return Ok(followed),
                Ok(None) => return Err(ClientError::TimedOut(wait)),
                Err(error) if error.is_connection_loss() => {
                    self.socket = None;
                    thread::sleep(RECONNECT_PAUSE);
                }
                Err(error) => return Err(error),
            }
        }
        Err(ClientError::EngineGone(self.client.authority().to_owned()))
    }

    fn read_message(&mut self, wait: Duration) -> Result<Option<Followed>, ClientError> {
        loop {
            let Some(message) = self.receive(wait)? else {
                return Ok(None);
            };
            match message {
                ServerMessage::Event { event } if event.seq > self.last_seq => {
                    self.last_seq = event.seq;
                    return Ok(Some(Followed::Event(event)));
                }
                ServerMessage::Event { .. } => {}
                ServerMessage::Error { message } => return Err(ClientError::Engine(message)),
                ServerMessage::Live { thread_id, update } if thread_id == self.thread_id => {
                    return Ok(Some(Followed::Live(update)));
                }
                ServerMessage::Live { .. } | ServerMessage::Usage { .. } => {}
            }
        }
    }

    fn receive(&mut self, wait: Duration) -> Result<Option<ServerMessage>, ClientError> {
        match self.socket()?.next_incoming(wait)? {
            None => Ok(None),
            Some(Incoming::Closed(_)) => {
                Err(ClientError::Socket(tungstenite::Error::ConnectionClosed))
            }
            Some(Incoming::Text(text)) => {
                serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|source| ClientError::Json {
                        what: "a socket message",
                        source,
                    })
            }
        }
    }

    fn socket(&mut self) -> Result<&mut EventSocket, ClientError> {
        match self.socket {
            Some(ref mut socket) => Ok(socket),
            None => {
                let mut socket = self.client.connect_events(&[])?;
                socket.subscribe(&self.thread_id, self.last_seq)?;
                Ok(self.socket.insert(socket))
            }
        }
    }
}
