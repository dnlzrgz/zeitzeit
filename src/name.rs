use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Name<const MAX: usize>(String);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidName {
    #[error("must not be blank")]
    Blank,
    #[error("must be at most {max} characters")]
    TooLong { max: usize },
    #[error("must not contain control characters")]
    ControlCharacter,
}

impl<const MAX: usize> Name<MAX> {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<const MAX: usize> TryFrom<String> for Name<MAX> {
    type Error = InvalidName;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        let name = raw.trim();

        if name.is_empty() {
            return Err(InvalidName::Blank);
        }
        // Characters, not bytes, to match Postgres `length()` on CHECK constraints.
        if name.chars().count() > MAX {
            return Err(InvalidName::TooLong { max: MAX });
        }
        if name.chars().any(char::is_control) {
            return Err(InvalidName::ControlCharacter);
        }

        Ok(Self(name.to_owned()))
    }
}
