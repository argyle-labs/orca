pub trait Apply<Spec> {
    fn apply(self, spec: &mut Spec);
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
}
