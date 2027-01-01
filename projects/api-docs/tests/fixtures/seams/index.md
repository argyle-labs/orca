# orca seam reference

Generated from the `#[orca::seam]` registrations by `orca docs generate`. Do not edit by hand.

## Seams

A seam is a trait core calls to reach a provider. A plugin registers a backend
under the seam's domain and answers its ops over the plugin protocol; core
wraps it in a proxy that implements the trait.

Declare one with `#[orca::seam]` from `orca::prelude`:

```rust
use orca::prelude::*;

#[seam(domain = "gadget", register = register_gadget, deregister = deregister_gadget, description = "Turns gadgets on.")]
pub trait Gadget: Send + Sync {
    fn name(&self) -> &str;

    #[orca(named)]
    fn power<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<bool>>;
}
```

Each proxied method is one op. Its args are a JSON object keyed by the
camel-cased parameter names; a single unnamed argument is sent as the value
itself. The reply is the method's success type.

## Versioning

Each seam carries a `version`, 1 by default. A change that breaks an op's args
or reply bumps it; adding an op does not.

## Reference

| Seam | Domain | Version | Feeds | Description |
|---|---|---|---|---|
| [`Gadget`](Gadget.md) | `gadget` | 2 | `devices` | Turns gadgets on and off. |
