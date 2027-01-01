use orca::clap::{Arg, ArgAction, Command};

use crate::render::yes_no;
use crate::schema::cell;
use crate::{INDEX_FILE, RenderedDocs, page_name};

const HELP_COMMAND: &str = "help";

fn listed(arg: &Arg) -> bool {
    !arg.is_hide_set()
        && !matches!(
            arg.get_action(),
            ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
        )
}

fn subcommands(command: &Command) -> Vec<&Command> {
    let mut found: Vec<&Command> = command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != HELP_COMMAND)
        .collect();
    found.sort_by_key(|sub| sub.get_name());
    found
}

fn about(command: &Command) -> String {
    command
        .get_about()
        .map(|about| cell(&about.to_string()))
        .unwrap_or_default()
}

fn takes_value(arg: &Arg) -> bool {
    !matches!(
        arg.get_action(),
        ArgAction::SetTrue
            | ArgAction::SetFalse
            | ArgAction::Count
            | ArgAction::Help
            | ArgAction::HelpShort
            | ArgAction::HelpLong
            | ArgAction::Version
    )
}

fn value_name(arg: &Arg) -> String {
    arg.get_value_names()
        .and_then(|names| names.first())
        .map_or_else(|| arg.get_id().as_str().to_uppercase(), ToString::to_string)
}

fn arg_name(arg: &Arg) -> String {
    match (arg.get_long(), arg.get_short()) {
        (Some(long), Some(short)) => format!("-{short}, --{long}"),
        (Some(long), None) => format!("--{long}"),
        (None, Some(short)) => format!("-{short}"),
        (None, None) => format!("<{}>", value_name(arg)),
    }
}

fn arg_type(arg: &Arg) -> String {
    if !takes_value(arg) {
        return if matches!(arg.get_action(), ArgAction::Count) {
            "count".to_owned()
        } else {
            "flag".to_owned()
        };
    }
    let values: Vec<String> = arg
        .get_possible_values()
        .iter()
        .filter(|value| !value.is_hide_set())
        .map(|value| value.get_name().to_owned())
        .collect();
    let mut kind = if values.is_empty() {
        value_name(arg)
    } else {
        values.join(" \\| ")
    };
    if matches!(arg.get_action(), ArgAction::Append) {
        kind.push_str("...");
    }
    kind
}

fn defaults(arg: &Arg) -> String {
    let values: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    if values.is_empty() {
        String::new()
    } else {
        format!("`{}`", values.join(","))
    }
}

fn arg_table(args: &[&Arg], lines: &mut Vec<String>) {
    lines.push("| Arg | Type | Required | Default | Help |".to_owned());
    lines.push("|---|---|---|---|---|".to_owned());
    for arg in args {
        lines.push(format!(
            "| `{}` | `{}` | {} | {} | {} |",
            arg_name(arg),
            arg_type(arg),
            yes_no(arg.is_required_set()),
            defaults(arg),
            arg.get_help()
                .map(|help| cell(&help.to_string()))
                .unwrap_or_default()
        ));
    }
}

fn own_args(command: &Command) -> Vec<&Arg> {
    command
        .get_arguments()
        .filter(|arg| listed(arg) && !arg.is_global_set())
        .collect()
}

fn example(path: &str, command: &Command) -> String {
    let mut words = vec![path.to_owned()];
    for arg in own_args(command)
        .into_iter()
        .filter(|arg| arg.is_required_set())
    {
        let value = format!("<{}>", value_name(arg));
        match arg.get_long() {
            Some(long) => words.push(format!("--{long} {value}")),
            None => words.push(value),
        }
    }
    words.join(" ")
}

fn command_section(
    path: &str,
    command: &Command,
    leaf: &mut Option<String>,
    lines: &mut Vec<String>,
) {
    let depth = path.matches(' ').count().clamp(1, 6);
    lines.push(format!("{} `{path}`", "#".repeat(depth)));
    lines.push(String::new());
    let summary = about(command);
    if !summary.is_empty() {
        lines.push(summary);
        lines.push(String::new());
    }
    let args = own_args(command);
    if !args.is_empty() {
        arg_table(&args, lines);
        lines.push(String::new());
    }
    let children = subcommands(command);
    if children.is_empty() && leaf.is_none() {
        *leaf = Some(example(path, command));
    }
    for child in children {
        command_section(&format!("{path} {}", child.get_name()), child, leaf, lines);
    }
}

fn command_page(root: &str, command: &Command) -> String {
    let mut lines = Vec::new();
    let mut leaf = None;
    command_section(
        &format!("{root} {}", command.get_name()),
        command,
        &mut leaf,
        &mut lines,
    );
    if let Some(example) = leaf {
        lines.push("## Example".to_owned());
        lines.push(String::new());
        lines.push("```sh".to_owned());
        lines.push(example);
        lines.push("```".to_owned());
        lines.push(String::new());
    }
    lines.join("\n")
}

const INDEX_HEAD: &str = include_str!("cli_index.md");

#[must_use]
pub fn render(root: &Command) -> RenderedDocs {
    let root_name = root.get_name().to_owned();
    let mut index = vec![INDEX_HEAD.trim_end().to_owned(), String::new()];
    let globals: Vec<&Arg> = root
        .get_arguments()
        .filter(|arg| !arg.is_hide_set())
        .collect();
    if !globals.is_empty() {
        index.push("## Global flags".to_owned());
        index.push(String::new());
        arg_table(&globals, &mut index);
        index.push(String::new());
    }
    index.push("## Commands".to_owned());
    index.push(String::new());
    index.push("| Command | Description |".to_owned());
    index.push("|---|---|".to_owned());
    let mut files = RenderedDocs::new();
    for sub in subcommands(root) {
        index.push(format!(
            "| [`{root_name} {0}`]({1}) | {2} |",
            sub.get_name(),
            page_name(sub.get_name()),
            about(sub)
        ));
        files.insert(page_name(sub.get_name()), command_page(&root_name, sub));
    }
    index.push(String::new());
    files.insert(INDEX_FILE.to_owned(), index.join("\n"));
    files
}
