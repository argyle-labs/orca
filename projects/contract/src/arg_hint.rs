//! Extra context for a refused tool argument.

pub trait ArgRefusalHint: Send + Sync {
    /// Text to append to the refusal `message`, or `None` when there is none.
    fn hint(&self, ctx: &crate::ToolCtx, message: &str) -> Option<String>;
}
