use axum::body::Body;
use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use serde_json::error::Category;

use super::{ApiError, MAX_BODY_BYTES};

impl JsonError {
    pub(crate) fn message(self, invalid: &str) -> String {
        match self {
            JsonError::Invalid => invalid.to_owned(),
            JsonError::Shape(message) => message,
        }
    }
}

pub(crate) async fn read_json<T: DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = read_capped(body).await?;
    parse_json(&bytes)
        .map_err(|error| ApiError::bad_request(error.message("Request body must be valid JSON")))
}

pub(super) async fn discard(body: Body) {
    let mut chunks = body.into_data_stream();
    while let Some(Ok(_)) = chunks.next().await {}
}

async fn read_capped(body: Body) -> Result<Vec<u8>, ApiError> {
    let mut chunks = body.into_data_stream();
    let mut kept = Vec::new();
    let mut total = 0usize;
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| ApiError::bad_request("Request body could not be read"))?;
        total += chunk.len();
        if total <= MAX_BODY_BYTES {
            kept.extend_from_slice(&chunk);
        }
    }
    if total > MAX_BODY_BYTES {
        return Err(ApiError::body_too_large());
    }
    Ok(kept)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum JsonError {
    Invalid,
    Shape(String),
}

pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, JsonError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let value = serde_path_to_error::deserialize(&mut deserializer).map_err(json_error)?;
    deserializer.end().map_err(|_| JsonError::Invalid)?;
    Ok(value)
}

fn json_error(error: serde_path_to_error::Error<serde_json::Error>) -> JsonError {
    match error.inner().classify() {
        Category::Data => JsonError::Shape(describe(&error)),
        Category::Io | Category::Syntax | Category::Eof => JsonError::Invalid,
    }
}

fn describe(error: &serde_path_to_error::Error<serde_json::Error>) -> String {
    let message = error.inner().to_string();
    let message = message
        .rsplit_once(" at line ")
        .map_or(message.as_str(), |(text, _position)| text);
    let path = error.path().to_string();
    if path == "." {
        message.to_owned()
    } else {
        format!("{path}: {message}")
    }
}
