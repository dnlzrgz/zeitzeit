//! Pagination shared by every list endpoint.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::error::AppError;

const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 100;

/// The sort key of a row, which a cursor carries to start the next page.
///
/// A client can forge a cursor, so every decoded key is checked with
/// `is_valid` before it reaches a query.
pub trait CursorKey: Serialize + DeserializeOwned {
    /// Returns whether the key holds values the database can store and compare.
    fn is_valid(&self) -> bool;
}

impl CursorKey for Uuid {
    fn is_valid(&self) -> bool {
        true
    }
}

/// A name and an id. Postgres can't store NUL in text.
impl CursorKey for (String, Uuid) {
    fn is_valid(&self) -> bool {
        !self.0.contains('\0')
    }
}

/// One page of a list.
#[derive(Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Pass as `?cursor=` to get the next page. `null` on the last page.
    pub next_cursor: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageParams {
    /// Opaque cursor from a previous page's `next_cursor`. Omit it for the
    /// first page. An empty value is a 400.
    cursor: Option<String>,
    /// Page size, 1 to 100 (default 20). 0 and values above 100 are clamped.
    limit: Option<u32>,
}

impl PageParams {
    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }

    /// Decodes the cursor into the key of the last row of the previous page.
    pub fn after<K: CursorKey>(&self) -> Result<Option<K>, AppError> {
        self.cursor.as_deref().map(decode).transpose()
    }
}

impl<T> Page<T> {
    /// Builds a page from up to `limit + 1` rows. The extra row only signals that
    /// a next page exists.
    pub fn from_rows<R, K: CursorKey>(mut rows: Vec<R>, limit: u32, key: impl Fn(&R) -> K) -> Self
    where
        T: From<R>,
    {
        let limit = limit as usize;
        let next_cursor = if rows.len() > limit {
            rows.truncate(limit);
            rows.last().map(|row| encode(&key(row)))
        } else {
            None
        };

        Self {
            items: rows.into_iter().map(T::from).collect(),
            next_cursor,
        }
    }
}

fn encode<K: CursorKey>(key: &K) -> String {
    debug_assert!(key.is_valid(), "a stored row has a valid cursor key");
    let json = serde_json::to_vec(key).expect("cursor key serializes");
    URL_SAFE_NO_PAD.encode(json)
}

fn decode<K: CursorKey>(cursor: &str) -> Result<K, AppError> {
    URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()
        .and_then(|json| serde_json::from_slice::<K>(&json).ok())
        .filter(K::is_valid)
        .ok_or(AppError::InvalidCursor)
}
