use contract::CallerIdentity;

pub(crate) fn caller_ctx(role: &str, second_factor: bool) -> contract::ToolCtx {
    db::consistent::testing::solo();
    let cfg = std::sync::Arc::new(contract::config::Config::sandboxed());
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.set_caller(Some(CallerIdentity {
        user_id: format!("u_{role}"),
        username: role.into(),
        role: role.into(),
        can_mutate: false,
        tool_domain: None,
    }));
    ctx.set_second_factor(second_factor);
    ctx
}
