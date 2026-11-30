//! Keeps the TypeScript SDK's types (`sdk/typescript/index.d.ts`) in step
//! with the host API table: every served method has an entry in
//! `HostMethods`, and every event a plugin may subscribe to is a key of
//! `EventMap`.

use std::path::PathBuf;

use socode_plugins::contributions::EVENTS;
use socode_plugins::host_api::METHODS;

fn typings() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk/typescript/index.d.ts");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The body of `export interface <name> { ... }`, up to the first line that
/// closes it.
fn interface<'a>(source: &'a str, name: &str) -> &'a str {
    let head = format!("export interface {name} {{");
    let start = source
        .find(&head)
        .unwrap_or_else(|| panic!("index.d.ts has no `{head}`"))
        + head.len();
    let end = source[start..]
        .find("\n}")
        .unwrap_or_else(|| panic!("`{name}` in index.d.ts is not closed"));
    &source[start..start + end]
}

/// The quoted keys of an interface body (`"storage.get": ...`).
fn keys(body: &str) -> Vec<&str> {
    body.lines()
        .filter_map(|line| {
            let line = line.trim_start().strip_prefix('"')?;
            let (key, rest) = line.split_once('"')?;
            rest.starts_with(':').then_some(key)
        })
        .collect()
}

#[test]
fn every_served_method_is_typed() {
    let source = typings();
    let typed = keys(interface(&source, "HostMethods"));
    let missing: Vec<_> = METHODS
        .iter()
        .map(|m| m.name)
        .filter(|name| !typed.contains(name))
        .collect();
    assert!(missing.is_empty(), "HostMethods lacks {missing:?}");
    let extra: Vec<_> = typed
        .iter()
        .filter(|name| !METHODS.iter().any(|m| m.name == **name))
        .collect();
    assert!(
        extra.is_empty(),
        "HostMethods has methods SOCode does not serve: {extra:?}"
    );
}

#[test]
fn every_method_has_a_typed_member_in_its_namespace() {
    let source = typings();
    for method in METHODS {
        let member = method.name.rsplit_once('.').map_or(method.name, |(_, m)| m);
        let call = format!("{member}: HostCall<\"{}\">", method.name);
        let overload = format!("{member}(params");
        assert!(
            source.contains(&call) || source.contains(&overload),
            "no `socode` member for {} (expected `{call}`)",
            method.name
        );
    }
}

#[test]
fn every_event_is_in_the_event_map() {
    let source = typings();
    let typed = keys(interface(&source, "EventMap"));
    let missing: Vec<_> = EVENTS.iter().filter(|e| !typed.contains(e)).collect();
    assert!(missing.is_empty(), "EventMap lacks {missing:?}");
    let extra: Vec<_> = typed.iter().filter(|e| !EVENTS.contains(*e)).collect();
    assert!(
        extra.is_empty(),
        "EventMap has events SOCode does not send: {extra:?}"
    );
}
