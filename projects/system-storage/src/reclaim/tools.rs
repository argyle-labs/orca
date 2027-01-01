#[orca::object(eq, description = "A provider that could not answer.")]
pub struct ProviderError {
    pub provider: String,
    pub error: String,
}
