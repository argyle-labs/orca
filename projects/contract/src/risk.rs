#[orca_macros::object(
    copy,
    eq,
    hash,
    default,
    ord,
    rename_all = "lowercase",
    description = "Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it."
)]
pub enum Risk {
    Low,
    #[default]
    Medium,
    High,
}

impl Risk {
    #[must_use]
    pub const fn derived(read_shaped: bool) -> Self {
        if read_shaped { Self::Low } else { Self::Medium }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordered_low_to_high() {
        assert!(Risk::Low < Risk::Medium && Risk::Medium < Risk::High);
        assert_eq!(Risk::Low.max(Risk::High), Risk::High);
    }

    #[test]
    fn serde_is_lowercase_and_round_trips() {
        for r in [Risk::Low, Risk::Medium, Risk::High] {
            let s = serde_json::to_string(&r).unwrap();
            assert_eq!(s, format!("\"{}\"", r.as_str()));
            assert_eq!(serde_json::from_str::<Risk>(&s).unwrap(), r);
            assert_eq!(Risk::parse(r.as_str()), Ok(r));
        }
        assert!(serde_json::from_str::<Risk>("\"High\"").is_err());
        assert!(Risk::parse("critical").is_err());
    }

    #[test]
    fn derivation_never_yields_high() {
        assert_eq!(Risk::derived(true), Risk::Low);
        assert_eq!(Risk::derived(false), Risk::Medium);
    }
}
