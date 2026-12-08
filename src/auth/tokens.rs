use anyhow::anyhow;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::error::AppError;

const TOKEN_BYTES: usize = 32;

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
