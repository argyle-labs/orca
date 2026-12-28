#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Datum {
    Null,
    Int(i64),
    Text(String),
}

pub type DatumRow = Vec<Datum>;

impl Datum {
    #[must_use]
    pub const fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Null | Self::Text(_) => None,
        }
    }

    #[must_use]
    pub const fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value.as_str()),
            Self::Null | Self::Int(_) => None,
        }
    }
}
