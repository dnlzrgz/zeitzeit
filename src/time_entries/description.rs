use serde::Deserialize;

pub const MAX_CHARS: usize = 3000;

/// Free text of a time entry, parsed on deserialize. Unlike `Name`, it may be
/// empty and span several lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Description(String);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidDescription {
    #[error("must be at most {MAX_CHARS} characters")]
    TooLong,
    #[error("must not contain control characters other than tab and newline")]
    ControlCharacter,
}

impl Description {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Description {
    type Error = InvalidDescription;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let description = normalized.trim();

        // Characters, not bytes, to match Postgres `length()` on the CHECK.
        if description.chars().count() > MAX_CHARS {
            return Err(InvalidDescription::TooLong);
        }
        if description
            .chars()
            .any(|c| c.is_control() && c != '\t' && c != '\n')
        {
            return Err(InvalidDescription::ControlCharacter);
        }

        Ok(Self(description.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<String, InvalidDescription> {
        Description::try_from(raw.to_owned()).map(|d| d.0)
    }

    #[test]
    fn line_endings_become_newlines_and_the_ends_are_trimmed() {
        assert_eq!(
            parse("\r\n first\r\nsecond\rthird \t\r\n").unwrap(),
            "first\nsecond\nthird"
        );
        assert_eq!(parse(" \n\t ").unwrap(), "");
    }

    #[test]
    fn tabs_and_newlines_inside_are_kept_but_other_control_characters_are_not() {
        assert_eq!(parse("a\tb\n\nc").unwrap(), "a\tb\n\nc");
        for raw in ["a\0b", "a\u{7}b", "a\u{b}b", "a\u{7f}b", "a\u{85}b"] {
            assert_eq!(
                parse(raw),
                Err(InvalidDescription::ControlCharacter),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn length_is_counted_in_characters_after_trimming() {
        let max = "é".repeat(MAX_CHARS);
        assert_eq!(parse(&format!("  {max}\n")).unwrap(), max);
        assert_eq!(parse(&format!("{max}é")), Err(InvalidDescription::TooLong));
    }
}
