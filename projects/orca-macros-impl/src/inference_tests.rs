use super::infer;
use syn::DeriveInput;

fn attrs_of(input: &DeriveInput, field: &str) -> String {
    let syn::Data::Struct(data) = &input.data else {
        return String::new();
    };
    let f = data
        .fields
        .iter()
        .find(|f| f.ident.as_ref().is_some_and(|i| i == field))
        .unwrap();
    f.attrs
        .iter()
        .map(|a| quote::quote!(#a).to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn conventions() {
    let mut input: DeriveInput = syn::parse_quote! {
        struct Book {
            id: Id,
            shelf_id: Id,
            name: String,
            archived: bool,
            created_at: Timestamp,
            note: String,
        }
    };
    let inferred = infer(&mut input, false).unwrap();
    assert_eq!(inferred.len(), 5);
    assert!(attrs_of(&input, "id").contains("key"));
    assert!(attrs_of(&input, "shelf_id").contains("references = Shelf"));
    assert!(attrs_of(&input, "name").contains("unique"));
    assert!(attrs_of(&input, "archived").contains("index"));
    assert!(attrs_of(&input, "created_at").contains("now"));
    assert!(attrs_of(&input, "note").is_empty());
}

#[test]
fn overrides_win() {
    let mut input: DeriveInput = syn::parse_quote! {
        struct Tag {
            #[orca(key)]
            slug: String,
            id: Id,
            #[orca(not_unique, not_searchable)]
            name: String,
            #[orca(index)]
            title: String,
        }
    };
    infer(&mut input, false).unwrap();
    assert!(!attrs_of(&input, "id").contains("key"));
    let name = attrs_of(&input, "name");
    assert!(name.contains("index") && !name.contains("unique") && !name.contains("search"));
    assert_eq!(attrs_of(&input, "title"), "# [orca (index)]");
}
