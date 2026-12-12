//! The `layline` derives as a library: the modules of `layline-derive`, compiled here so that a
//! build script can write what they expand to as plain source. A linter passes over much of a
//! macro's expansion, and over none of this.

#[path = "../../../layline-derive/src/attr.rs"]
mod attr;
#[path = "../../../layline-derive/src/check.rs"]
mod check;
#[path = "../../../layline-derive/src/claim.rs"]
mod claim;
#[path = "../../../layline-derive/src/codec.rs"]
mod codec;
#[path = "../../../layline-derive/src/dispatch.rs"]
mod dispatch;
#[path = "../../../layline-derive/src/expand.rs"]
mod expand;
#[path = "../../../layline-derive/src/layout/mod.rs"]
mod layout;
#[path = "../../../layline-derive/src/message/mod.rs"]
mod message;
#[path = "../../../layline-derive/src/root.rs"]
mod root;
#[path = "../../../layline-derive/src/stub.rs"]
mod stub;
#[path = "../../../layline-derive/src/ty.rs"]
mod ty;
#[path = "../../../layline-derive/src/value.rs"]
mod value;
#[path = "../../../layline-derive/src/width.rs"]
mod width;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use syn::{Attribute, Data, DeriveInput, Fields, Item, Path};

/// The items of `source` with every `layline` derive written out: each declaration that has one
/// without the derive and the attributes it reads, then what the derive expands to, with the
/// derives that names written out in turn, and no `impl` marked `#[automatically_derived]`.
///
/// # Errors
///
/// A `source` that does not parse, or a `layline` derive on an item nested where this does not
/// reach it.
pub fn plain(source: &str) -> syn::Result<String> {
    let file: syn::File = syn::parse_str(source)?;
    let mut items = Vec::new();
    for item in file.items {
        write(item, &mut items)?;
    }
    let file = syn::File { attrs: Vec::new(), items, ..file };
    match nested(file.to_token_stream()) {
        Some(derive) => Err(syn::Error::new_spanned(&derive, "a nested derive is not written out")),
        None => Ok(prettyplease::unparse(&file)),
    }
}

fn write(item: Item, out: &mut Vec<Item>) -> syn::Result<()> {
    let mut input: DeriveInput = match item {
        Item::Struct(_) | Item::Enum(_) => syn::parse2(item.into_token_stream())?,
        Item::Impl(mut item) => {
            item.attrs.retain(|attr| !attr.path().is_ident("automatically_derived"));
            out.push(Item::Impl(item));
            return Ok(());
        }
        other => {
            out.push(other);
            return Ok(());
        }
    };
    let mut ours: Vec<fn(&DeriveInput) -> TokenStream> = Vec::new();
    let mut theirs: Vec<Path> = Vec::new();
    for attr in input.attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        attr.parse_nested_meta(|meta| {
            if !is_ours(&meta.path) {
                theirs.push(meta.path);
                return Ok(());
            }
            let name = meta.path.segments.last().map(|segment| segment.ident.to_string());
            ours.push(match name.as_deref() {
                Some("Layout") => expand::layout,
                Some("Message") => expand::message,
                Some("FieldCodec") => expand::field_codec,
                Some("Dispatch") => expand::dispatch,
                _ => return Err(meta.error("`layline` has no such derive")),
            });
            Ok(())
        })?;
    }
    if ours.is_empty() {
        out.push(syn::parse2(input.into_token_stream())?);
        return Ok(());
    }
    let expansions: Vec<TokenStream> = ours.into_iter().map(|derive| derive(&input)).collect();

    inert(&mut input.attrs);
    if !theirs.is_empty() {
        input.attrs.push(syn::parse_quote!(#[derive(#(#theirs),*)]));
    }
    let fields = match &mut input.data {
        Data::Struct(data) => vec![&mut data.fields],
        Data::Enum(data) => data
            .variants
            .iter_mut()
            .map(|variant| {
                inert(&mut variant.attrs);
                &mut variant.fields
            })
            .collect(),
        Data::Union(_) => Vec::new(),
    };
    for field in fields.into_iter().flat_map(Fields::iter_mut) {
        inert(&mut field.attrs);
    }
    out.push(syn::parse2(input.into_token_stream())?);

    for expansion in expansions {
        for item in syn::parse2::<syn::File>(expansion)?.items {
            write(item, out)?;
        }
    }
    Ok(())
}

fn is_ours(path: &Path) -> bool {
    path.segments.len() == 2 && path.segments.first().is_some_and(|s| s.ident == "layline")
}

/// Keep the documentation: a derive is written apart, and every other attribute is one a
/// derive reads.
fn inert(attrs: &mut Vec<Attribute>) {
    attrs.retain(|attr| attr.path().is_ident("doc"));
}

/// The first `layline` derive left in `tokens`.
fn nested(tokens: TokenStream) -> Option<TokenTree> {
    tokens.into_iter().find_map(|tree| match &tree {
        TokenTree::Group(group) => {
            let mut inner = group.stream().into_iter();
            let derives = group.delimiter() == Delimiter::Bracket
                && matches!(inner.next(), Some(TokenTree::Ident(name)) if name == "derive")
                && inner.any(|args| args.to_string().contains("layline"));
            if derives { Some(tree) } else { nested(group.stream()) }
        }
        _ => None,
    })
}
