use std::fmt;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Timestamp {
    text: String,
    instant: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimestampError {
    InvalidText { text: String },
    OutOfRange { time: SystemTime },
}

impl fmt::Display for TimestampError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidText { text } => write!(formatter, "{text:?} is not a timestamp"),
            Self::OutOfRange { time } => {
                write!(formatter, "the time {time:?} is outside 1970 to 9999")
            }
        }
    }
}

impl std::error::Error for TimestampError {}

impl Timestamp {
    pub fn now() -> Result<Timestamp, TimestampError> {
        Timestamp::at(SystemTime::now())
    }

    pub fn at(time: SystemTime) -> Result<Timestamp, TimestampError> {
        if time < SystemTime::UNIX_EPOCH {
            return Err(TimestampError::OutOfRange { time });
        }
        let mut text = String::new();
        fmt::write(
            &mut text,
            format_args!("{}", humantime::format_rfc3339_millis(time)),
        )
        .map_err(|_| TimestampError::OutOfRange { time })?;
        Self::try_from(text)
    }

    pub fn instant(&self) -> SystemTime {
        self.instant
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl TryFrom<String> for Timestamp {
    type Error = TimestampError;

    fn try_from(text: String) -> Result<Timestamp, TimestampError> {
        match humantime::parse_rfc3339(&text) {
            Ok(instant) => Ok(Timestamp { text, instant }),
            Err(_) => Err(TimestampError::InvalidText { text }),
        }
    }
}

impl From<Timestamp> for String {
    fn from(timestamp: Timestamp) -> String {
        timestamp.text
    }
}
