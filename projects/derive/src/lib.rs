#[cfg(not(test))]
use derive_support::{deprecation_shim, plugin_error, plugin_struct, snake_aliases};
#[cfg(not(test))]
use proc_macro::TokenStream;
#[cfg(not(test))]
use syn::DeriveInput;
#[cfg(not(test))]
use syn::parse_macro_input;

mod orca_async;

/// `#[orca_async]` — orca's native sugar for async traits.
///
/// The one attribute a plugin (or core) writes to make an async trait or impl
/// `dyn`-compatible: annotate it, write plain `async fn` methods, and orca owns
/// the boxing, pinning, lifetimes, and runtime behind it. Used on the core
/// domain traits (`StorageBackend`, `RuntimeAdapter`, notifications `Backend`,
/// …) and every plugin's impl of them.
///
/// ```text
/// #[orca_async]
/// pub trait StorageBackend: Send + Sync {
///     async fn mount(&self, id: &str) -> Result<MountOutcome, StorageError>;
/// }
///
/// #[orca_async]
/// impl StorageBackend for NfsBackend {
///     async fn mount(&self, id: &str) -> Result<MountOutcome, StorageError> { /* just await */ }
/// }
/// ```
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_async(_attr: TokenStream, item: TokenStream) -> TokenStream {
    orca_async::expand(item.into()).into()
}

/// `#[snake_aliases]` — on a `rename_all = "camelCase"` struct (or an enum with
/// `rename_all_fields = "camelCase"`), also accept every multi-word field's
/// snake_case spelling on decode. Place it ABOVE
/// `#[derive(...)]`. See `snake_aliases.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn snake_aliases(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as DeriveInput);
    snake_aliases::expand(item, snake_aliases::Case::Snake).into()
}

/// `#[camel_aliases]` — on a type whose wire form stays snake_case for one
/// more release, also accept every multi-word field's camelCase spelling.
/// Place it ABOVE `#[derive(...)]`. See `snake_aliases.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn camel_aliases(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as DeriveInput);
    snake_aliases::expand(item, snake_aliases::Case::Camel).into()
}

/// `#[orca_struct]` — inject the standard plugin-author derive set with
/// crate paths anchored to `#crate_path::*`, so plugins do not need
/// direct deps on serde/schemars/clap. Field-level tuning rides on
/// `#[orca(rename_all = ..., skip_if_none, ...)]`. See `plugin_struct.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_struct(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as plugin_struct::PluginStructAttr);
    let item = parse_macro_input!(item as DeriveInput);
    plugin_struct::expand(attr, item).into()
}

/// `#[orca_error]` — the orca-native error abstraction. Applied to an enum
/// whose variants carry `#[orca(display = "...")]` (and optional
/// `#[orca(from)]`), it emits `Display` + `std::error::Error` (+ `From`)
/// without the plugin ever naming `thiserror`. See `plugin_error.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_error(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as DeriveInput);
    plugin_error::expand(item).into()
}

#[cfg(not(test))]
#[proc_macro_attribute]
pub fn plugin_struct(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as plugin_struct::PluginStructAttr);
    let item = parse_macro_input!(item as DeriveInput);
    let span = item.ident.span();
    let mut out = plugin_struct::expand(attr, item);
    out.extend(deprecation_shim(
        span,
        "`#[plugin_struct]` is deprecated — rename it to `#[orca_struct]` (and any `#[plugin(...)]` field attributes to `#[orca(...)]`) as soon as possible as this will go away in a near-term release.",
    ));
    out.into()
}

#[cfg(not(test))]
#[proc_macro_attribute]
pub fn plugin_error(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as DeriveInput);
    let span = item.ident.span();
    let mut out = plugin_error::expand(item);
    out.extend(deprecation_shim(
        span,
        "`#[plugin_error]` is deprecated — rename it to `#[orca_error]` (and any `#[plugin(...)]` variant attributes to `#[orca(...)]`) as soon as possible as this will go away in a near-term release.",
    ));
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn orca_async_rewrites_trait_required_and_provided_methods() {
        let out = orca_async::expand(quote! {
            pub trait Backend: Send + Sync {
                fn name(&self) -> &str;
                async fn emit(&self, event: &Event) -> Result<Msg, Err>;
                async fn ping(&self) -> bool { true }
            }
        })
        .to_string();
        // The sync method is untouched.
        assert!(out.contains("fn name"));
        // async fns lose `async` and gain a boxed Send future return.
        assert!(!out.contains("async fn"));
        assert!(out.contains("Pin") && out.contains("dyn") && out.contains("Future"));
        assert!(out.contains("Send"));
        // Borrowed params/receiver get lifetimes tied to 'async_trait.
        assert!(out.contains("'async_trait"));
        assert!(out.contains("Self : 'async_trait") || out.contains("Self: 'async_trait"));
        // The provided method's body is wrapped in a pinned async block.
        assert!(out.contains("Box :: pin") || out.contains("Box::pin"));
    }

    #[test]
    fn orca_async_wraps_impl_bodies_and_leaves_sync_alone() {
        let out = orca_async::expand(quote! {
            impl Backend for NtfyBackend {
                fn name(&self) -> &str { &self.name }
                async fn emit(&self, event: &Event) -> Result<Msg, Err> { send(event).await }
            }
        })
        .to_string();
        assert!(!out.contains("async fn"));
        assert!(out.contains("Box :: pin") || out.contains("Box::pin"));
        // The non-async accessor body is unchanged (not wrapped).
        assert!(out.contains("& self . name"));
    }

    #[test]
    fn orca_async_threads_elided_refs_in_generic_args_only() {
        let out = orca_async::expand(quote! {
            impl<'a> Backend for B<'a> {
                async fn rm(&self, src: Option<&str>, named: Option<&'a str>) -> bool { true }
            }
        })
        .to_string();
        assert!(out.contains("Option < & 'life1 str >"));
        assert!(out.contains("Option < & 'a str >"));
        assert!(!out.contains("'a : 'async_trait"), "{out}");
        assert!(
            out.contains("fn rm < 'life0 , 'life1 , 'async_trait >"),
            "{out}"
        );
    }

    #[test]
    fn orca_async_rejects_non_trait_non_impl() {
        let out = orca_async::expand(quote! {
            struct S;
        })
        .to_string();
        assert!(out.contains("compile_error"));
    }
}
