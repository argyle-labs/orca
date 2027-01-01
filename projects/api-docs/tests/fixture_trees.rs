use std::path::Path;
use std::sync::Arc;

use contract::seam::seam_docs;
use orca::clap::{Arg, ArgAction, Command};
use orca::prelude::{BoxFuture, Result};

#[orca::seam(
    path = contract::seam,
    domain = "gadget",
    register = register_gadget,
    deregister = deregister_gadget,
    description = "Turns gadgets on and off.",
    version = 2,
    feeds = "devices",
)]
pub trait Gadget: Send + Sync {
    fn name(&self) -> &str;

    #[orca(description = "Switch one gadget.")]
    fn power<'a>(&'a self, id: &'a str, on: bool) -> BoxFuture<'a, Result<bool>>;

    #[orca(named)]
    fn reset<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;
}

fn register_gadget(gadget: Arc<dyn Gadget>) {
    drop(gadget);
}

const fn deregister_gadget(_name: &str) -> bool {
    false
}

fn fixtures(tree: &str) -> std::path::PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures")).join(tree)
}

fn assert_tree(rendered: &api_docs::RenderedDocs, tree: &str) -> Result<()> {
    let expected = api_docs::read(&fixtures(tree))?;
    assert_eq!(
        rendered.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (name, content) in rendered {
        assert_eq!(Some(content), expected.get(name), "{name}");
    }
    Ok(())
}

#[test]
fn fixture_seam_renders_the_expected_markdown() -> Result<()> {
    let seams = seam_docs()
        .filter(|doc| doc.name == "Gadget")
        .map(api_docs::seams::Seam::from_doc)
        .collect::<Result<Vec<_>>>()?;
    assert_tree(&api_docs::seams::render(&seams), "seams")
}

#[test]
fn fixture_cli_renders_the_expected_markdown() -> Result<()> {
    let widget = Command::new("widget")
        .about("Manage widgets")
        .subcommand(
            Command::new("add")
                .about("Add a widget")
                .arg(Arg::new("name").required(true).help("The widget name"))
                .arg(
                    Arg::new("size")
                        .long("size")
                        .default_value("3")
                        .help("The widget size"),
                ),
        )
        .subcommand(
            Command::new("list").about("List widgets").arg(
                Arg::new("all")
                    .long("all")
                    .action(ArgAction::SetTrue)
                    .help("Include retired widgets"),
            ),
        );
    let root = Command::new("tool").subcommand(widget).arg(
        Arg::new("peer")
            .long("peer")
            .value_name("HOST")
            .global(true)
            .help("Run on a peer"),
    );
    assert_tree(&api_docs::cli::render(&root), "cli")
}
