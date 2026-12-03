use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Path, Query, Request},
};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::value::RawValue;

use crate::error::AppError;

pub struct AppJson<T>(pub T);

impl<S, T> FromRequest<S> for AppJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        // Content type, size and syntax are checked here, with the usual
        // 415, 413 and 400 rejections.
        let Json(raw) = Json::<Box<RawValue>>::from_request(req, state).await?;
        let raw = raw.get();

        if !raw.trim_start().starts_with('{') {
            return Err(AppError::Validation(
                "request body must be a JSON object".to_owned(),
            ));
        }

        let mut deserializer = serde_json::Deserializer::from_str(raw);
        serde_path_to_error::deserialize(&mut deserializer)
            .map(AppJson)
            .map_err(|err| AppError::Validation(json_error_detail(&err)))
    }
}

fn json_error_detail(err: &serde_path_to_error::Error<serde_json::Error>) -> String {
    let inner = err.inner();
    let mut message = inner.to_string();
    if inner.line() != 0 {
        let suffix = format!(" at line {} column {}", inner.line(), inner.column());
        if let Some(stripped) = message.strip_suffix(&suffix) {
            message.truncate(stripped.len());
        }
    }

    let path = err.path().to_string();
    if path == "." {
        message
    } else {
        format!("{path}: {message}")
    }
}

/// Tells a missing PATCH field apart from `null`. Use it with
/// `#[serde(default, deserialize_with = "present")]`. A missing field is
/// `None` (unchanged). `null` is rejected for an `Option<T>` field and is
/// `Some(None)` (clear) for an `Option<Option<T>>` field.
pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(FromRequestParts)]
#[from_request(via(Path), rejection(AppError))]
pub struct AppPath<T>(pub T);

#[derive(FromRequestParts)]
#[from_request(via(Query), rejection(AppError))]
pub struct AppQuery<T>(pub T);
