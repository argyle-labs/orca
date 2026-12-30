use auth::secrets::{GrantHolder, GrantHolderSource, GrantPrincipal};

fn installed_plugins() -> anyhow::Result<Vec<GrantHolder>> {
    Ok(db::pool::Db::process()
        .read(db::plugins::installation_ids)?
        .into_iter()
        .map(|(holder, id)| GrantHolder {
            principal: GrantPrincipal::Plugin { id },
            holder,
        })
        .collect())
}

inventory::submit! {
    GrantHolderSource { holders: installed_plugins }
}
