use plugin_toolkit::clap::ValueEnum;
use plugin_toolkit::prelude::*;

#[derive::orca_struct(args, copy, default, verbatim)]
#[derive(PartialEq)]
enum Flavor {
    #[default]
    Colima,
    Engine,
}

#[derive::orca_struct(args, verbatim, no_clone, no_debug)]
struct InstallArgs {
    flavor: Flavor,
    name: String,
}

#[test]
fn args_enum_is_clap_value_enum() {
    assert_eq!(Flavor::from_str("colima", true).unwrap(), Flavor::Colima);
    assert_eq!(Flavor::from_str("engine", true).unwrap(), Flavor::Engine);
    assert!(Flavor::from_str("nope", true).is_err());
}

#[test]
fn args_enum_serde_round_trips_through_the_toolkit_serde() {
    let j = serde_json::to_string(&Flavor::Engine).unwrap();
    let back: Flavor = serde_json::from_str(&j).unwrap();
    assert_eq!(back, Flavor::Engine);
}

#[test]
fn args_struct_embeds_the_args_enum_with_default() {
    let a = InstallArgs::default();
    assert_eq!(a.flavor, Flavor::Colima);
    assert_eq!(a.name, "");
}
