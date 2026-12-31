use orca_macros_impl::{object, orca_async, orca_route, orca_seam, sql_row, tool};
use proc_macro::TokenStream;
use syn::{DeriveInput, parse_macro_input};

#[proc_macro_attribute]
pub fn object(attr: TokenStream, item: TokenStream) -> TokenStream {
    object::expand(attr.into(), item.into()).into()
}

#[proc_macro_attribute]
pub fn tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    tool::expand_tool(attr.into(), item.into()).into()
}

#[proc_macro_attribute]
pub fn seam(attr: TokenStream, item: TokenStream) -> TokenStream {
    if attr.is_empty() {
        orca_async::expand(item.into()).into()
    } else {
        orca_seam::expand(attr.into(), item.into()).into()
    }
}

#[proc_macro_attribute]
pub fn route(attr: TokenStream, item: TokenStream) -> TokenStream {
    orca_route::expand(attr.into(), item.into()).into()
}

#[proc_macro_derive(SqlRow, attributes(sql))]
pub fn sql_row(item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as DeriveInput);
    sql_row::expand(&item)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
