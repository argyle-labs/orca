#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("must not be empty")]
    Empty,
    #[error("'{0}' is not allowed")]
    InvalidChar(char),
}

fn check(text: &str, allowed: fn(char) -> bool) -> Result<(), NameError> {
    if text.is_empty() {
        return Err(NameError::Empty);
    }
    text.chars()
        .find(|c| !allowed(*c))
        .map_or(Ok(()), |c| Err(NameError::InvalidChar(c)))
}

macro_rules! validated_name {
    ($name:ident, $description:tt, $allowed:expr) => {
        #[orca_macros::object(eq, ord, verbatim, description = $description)]
        #[orca(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = NameError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                check(&text, $allowed).map(|()| Self(text))
            }
        }

        impl std::str::FromStr for $name {
            type Err = NameError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::try_from(text.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> Self {
                name.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

validated_name!(
    ToolDomain,
    "A tool domain, lowercase `[a-z0-9.-]`, e.g. `media`.",
    |c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-')
);

validated_name!(
    VaultName,
    "A vault a secrets source serves, the first segment of its refs.",
    |c| c != '/' && !c.is_whitespace()
);

