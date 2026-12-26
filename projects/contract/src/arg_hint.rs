pub trait ArgRefusalHint: Send + Sync {
    fn hint(&self, ctx: &crate::ToolCtx, message: &str) -> Option<String>;
}
