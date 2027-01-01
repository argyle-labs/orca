pub trait Apply<Spec> {
    fn apply(self, spec: &mut Spec);
}

pub fn present<'de, D, T>(value: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    <Option<T> as serde::Deserialize>::deserialize(value).map(Some)
}

pub trait Blank {
    #[must_use]
    fn is_blank(&self) -> bool;
}

pub trait Trim {
    #[must_use]
    fn trimmed(self) -> Self;
}

impl Blank for String {
    fn is_blank(&self) -> bool {
        self.trim().is_empty()
    }
}

impl Blank for u16 {
    fn is_blank(&self) -> bool {
        *self == 0
    }
}

impl Trim for String {
    fn trimmed(self) -> Self {
        self.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_means_whitespace_or_zero_and_trim_strips_whitespace() {
        assert!(" ".to_owned().is_blank());
        assert!(0_u16.is_blank());
        assert!(!7_u16.is_blank());
        assert_eq!(" a ".to_owned().trimmed(), "a");
    }

    #[derive(serde::Deserialize)]
    struct Cleared {
        #[serde(default, deserialize_with = "present")]
        note: Option<Option<u16>>,
    }

    #[test]
    fn present_tells_a_null_from_an_absent_field() {
        let null: Cleared = serde_json::from_str(r#"{"note":null}"#).unwrap();
        let absent: Cleared = serde_json::from_str("{}").unwrap();
        let set: Cleared = serde_json::from_str(r#"{"note":7}"#).unwrap();
        assert_eq!(null.note, Some(None));
        assert_eq!(absent.note, None);
        assert_eq!(set.note, Some(Some(7)));
    }
}
