use axum::{
    extract::FromRequestParts,
    http::{HeaderMap, header, request::Parts},
};
use uuid::Uuid;

use super::{
    repo,
    tokens::{self, TokenKind},
};
use crate::{error::AppError, state::AppState};

/// The user of a valid bearer token of any kind.
#[derive(sqlx::FromRow)]
pub struct AuthUser {
    pub user_id: Uuid,
    pub token_id: Uuid,
    #[sqlx(try_from = "String")]
    pub kind: TokenKind,
}

/// Like `AuthUser`, but rejects API tokens with a 403. For routes that change
/// credentials or tokens.
pub struct SessionUser {
    pub user_id: Uuid,
    pub token_id: Uuid,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer_token(&parts.headers).ok_or(AppError::Unauthorized)?;
        repo::find_active_token(&state.pool, &tokens::token_hash(token))
            .await?
            .ok_or(AppError::Unauthorized)
    }
}

impl FromRequestParts<AppState> for SessionUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth = AuthUser::from_request_parts(parts, state).await?;
        match auth.kind {
            TokenKind::Session => Ok(SessionUser {
                user_id: auth.user_id,
                token_id: auth.token_id,
            }),
            TokenKind::Api => Err(AppError::Forbidden(
                "this action needs a session token".to_owned(),
            )),
        }
    }
}

/// Rejects the request with a 403 when registration is closed.
///
/// Put it before the body extractor, so a closed instance reads no body and
/// hashes no password.
pub struct RegistrationOpen;

impl FromRequestParts<AppState> for RegistrationOpen {
    type Rejection = AppError;

    async fn from_request_parts(_: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        if state.config.registration_open {
            Ok(RegistrationOpen)
        } else {
            Err(AppError::Forbidden("registration is closed".to_owned()))
        }
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
}
