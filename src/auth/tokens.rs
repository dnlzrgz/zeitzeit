use anyhow::anyhow;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::error::AppError;

const TOKEN_BYTES: usize = 32;

/// The `auth_tokens.kind` of a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Created by login. Expires after the session TTL.
    Session,
    /// Created by the user for scripts and other clients.
    Api,
}

#[derive(Debug, thiserror::Error)]
#[error("unknown token kind")]
pub struct InvalidTokenKind;

impl TokenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Session => "session",
            TokenKind::Api => "api",
        }
    }
}

impl TryFrom<String> for TokenKind {
    type Error = InvalidTokenKind;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "session" => Ok(TokenKind::Session),
            "api" => Ok(TokenKind::Api),
            _ => Err(InvalidTokenKind),
        }
    }
}

pub struct NewToken {
    /// Sent to the client once, never stored.
    pub plaintext: String,
    /// Stored in `auth_tokens.token_hash`.
    pub hash: [u8; 32],
}

pub fn generate() -> Result<NewToken, AppError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|err| anyhow!("OS randomness unavailable: {err}"))?;

    let plaintext = URL_SAFE_NO_PAD.encode(bytes);
    let hash = token_hash(&plaintext);

    Ok(NewToken { plaintext, hash })
}

/// Hashes the token string as the client sends it, so the extractor never
/// decodes base64.
pub fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_encodes_32_random_bytes() {
        // 32 bytes are 43 base64 characters without padding.
        assert_eq!(generate().unwrap().plaintext.len(), 43);
    }
}
