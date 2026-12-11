use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Path, Request},
    http::request::Parts,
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

/// Reads the query string like `axum::extract::Query`. A bad value is a 400
/// that names the parameter and leaves out the text of the library error.
pub struct AppQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for AppQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or_default();
        let deserializer =
            serde_urlencoded::Deserializer::new(form_urlencoded::parse(query.as_bytes()));

        serde_path_to_error::deserialize(deserializer)
            .map(AppQuery)
            .map_err(|err| AppError::BadRequest(query_error_detail(err.path())))
    }
}

fn query_error_detail(path: &serde_path_to_error::Path) -> String {
    let path = path.to_string();
    if path == "." {
        "invalid query string".to_owned()
    } else {
        format!("invalid value for query parameter `{path}`")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail<T: DeserializeOwned>(query: &str) -> String {
        let deserializer =
            serde_urlencoded::Deserializer::new(form_urlencoded::parse(query.as_bytes()));
        let err = serde_path_to_error::deserialize::<_, T>(deserializer)
            .err()
            .expect("the query is invalid");
        query_error_detail(err.path())
    }

    #[test]
    fn an_error_at_the_root_names_no_parameter() {
        assert_eq!(detail::<u32>("limit=abc"), "invalid query string");
    }
}
