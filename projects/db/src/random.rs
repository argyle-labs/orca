use anyhow::Result;

pub fn bytes<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|e| anyhow::anyhow!("OS RNG failure: {e}"))?;
    Ok(out)
}

pub fn hex<const N: usize>() -> Result<String> {
    Ok(hex::encode(bytes::<N>()?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn two_draws_differ() {
        let (a, b) = (super::bytes::<32>().unwrap(), super::bytes::<32>().unwrap());
        assert_ne!(a, b);
    }

    #[test]
    fn hex_draws_are_twice_their_byte_length() {
        assert_eq!(super::hex::<8>().unwrap().len(), 16);
    }
}
