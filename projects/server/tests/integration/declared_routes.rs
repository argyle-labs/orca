use crate::common::with_isolated_env;

#[test]
fn every_expected_route_is_linked_once() {
    orca_server::serve::verify_routes().unwrap();
    assert!(dispatch::routes::duplicates().is_empty());
}

#[test]
fn the_router_boots_with_every_declared_route() {
    let env = with_isolated_env().unwrap();
    assert!(env.router().is_ok());
    drop(env);
}
