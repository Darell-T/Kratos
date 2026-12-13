use std::thread;
use std::time::{Duration, Instant};

use kratos_protocol::{LiveUpdate, Seq, ServerMessage, ThreadEvent, ThreadId};

use crate::{Client, ClientError, EventSocket};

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
        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|remaining| !remaining.is_zero())
                .ok_or(ClientError::TimedOut(wait))?;
            match self.next(remaining) {
                Ok(Followed::Event(event)) => return Ok(event),
                Ok(Followed::Live(_)) => {}
                Err(ClientError::TimedOut(_)) => return Err(ClientError::TimedOut(wait)),
                Err(error) => return Err(error),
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
        let deadline = Instant::now() + wait;
        while let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
        {
            let Some(message) = self.socket()?.read_server_message(remaining)? else {
                return Ok(None);
            };
            if let Some(followed) = self.accept(message)? {
                return Ok(Some(followed));
            }
        }
        Ok(None)
    }

    fn accept(&mut self, message: ServerMessage) -> Result<Option<Followed>, ClientError> {
        match message {
            ServerMessage::Event { event } if event.seq > self.last_seq => {
                self.last_seq = event.seq;
                Ok(Some(Followed::Event(event)))
            }
            ServerMessage::Live { thread_id, update } if thread_id == self.thread_id => {
                Ok(Some(Followed::Live(update)))
            }
            ServerMessage::Error { message } => Err(ClientError::Engine(message)),
            ServerMessage::Event { .. }
            | ServerMessage::Live { .. }
            | ServerMessage::Usage { .. } => Ok(None),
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
