use crate::doc_paths::{repo_root, source_files};
use anyhow::Context as _;

const BANNED_PATHS: [&str; 5] = [
    concat!("tracing", "_subscriber"),
    concat!("tracing::", "subscriber"),
    concat!("set_global", "_default"),
    concat!("dispatcher::", "set_default"),
    concat!("dispatcher::", "with_default"),
];

fn bypasses_the_sink(text: &str) -> bool {
    BANNED_PATHS.iter().any(|path| text.contains(path)) || imports_subscriber_from_braces(text)
}

fn imports_subscriber_from_braces(text: &str) -> bool {
    text.match_indices(concat!("tracing::", "{"))
        .filter_map(|(at, _)| text.get(at..))
        .filter_map(|rest| rest.split_once('}').map(|(group, _)| group))
        .any(|group| {
            group.contains("subscriber")
                || group.contains(concat!("dispatcher::", "set_default"))
                || group.contains(concat!("dispatcher::", "with_default"))
        })
}

#[test]
fn only_the_redacting_sink_builds_or_installs_a_subscriber() -> anyhow::Result<()> {
    let root = repo_root().context("repo root")?;
    let sink = root
        .join("projects")
        .join("scrub")
        .join("src")
        .join("sink.rs");
    let mut offenders = Vec::new();
    for source in source_files(&root)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "rs") && *p != sink)
    {
        if bypasses_the_sink(&std::fs::read_to_string(&source)?) {
            offenders.push(source.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "these build or install their own tracing subscriber; go through scrub::sink so every log is redacted: {offenders:?}"
    );
    Ok(())
}

#[test]
fn every_banned_subscriber_form_is_caught() {
    let banned = [
        concat!("let s = tracing_", "subscriber::FmtSubscriber::new();"),
        concat!("tracing_", "subscriber::Registry::default()"),
        concat!("let b: tracing_", "subscriber::fmt::SubscriberBuilder = x;"),
        concat!("use tracing_", "subscriber::{fmt, EnvFilter};"),
        concat!("use tracing_", "subscriber::fmt;\nfmt().init();"),
        concat!("tracing::", "subscriber::set_global", "_default(s)"),
        concat!("tracing::", "subscriber::set_default(s)"),
        concat!("tracing::", "subscriber::with_default(s, f)"),
        concat!("use tracing::", "{info, subscriber::set_default};"),
        concat!("use tracing::", "{\n    info,\n    subscriber,\n};"),
        concat!("tracing::", "dispatcher::set_global", "_default(d)"),
        concat!("tracing::", "dispatcher::", "with_default(&d, f)"),
        concat!("use tracing::", "{dispatcher::", "set_default};"),
    ];
    for form in banned {
        assert!(bypasses_the_sink(form), "not caught: {form}");
    }
}

#[test]
fn ordinary_tracing_use_is_allowed() {
    let allowed = [
        concat!("use tracing::", "{debug, info, warn};"),
        "impl tracing::Subscriber for X {}",
        "tracing::dispatcher::has_been_set()",
        "scrub::sink::within(scrub::sink::capture(&buffer), f)",
    ];
    for form in allowed {
        assert!(!bypasses_the_sink(form), "wrongly flagged: {form}");
    }
}
