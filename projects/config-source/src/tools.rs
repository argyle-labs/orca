use crate::sync;

#[must_use]
pub fn actor(ctx: &contract::ToolCtx) -> String {
    ctx.caller()
        .map_or_else(|| sync::WATCHER.to_owned(), |c| c.username)
}

#[cfg(test)]
mod tests {}
