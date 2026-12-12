//! Compile-time checks on types the derive cannot resolve.

use proc_macro2::{Group, Ident, Span, TokenStream, TokenTree};
use quote::quote_spanned;

use layline_codegen::Root;

pub(crate) fn respan(tokens: TokenStream, span: Span) -> TokenStream {
    tokens
        .into_iter()
        .map(|tree| match tree {
            TokenTree::Group(g) => {
                let mut re = Group::new(g.delimiter(), respan(g.stream(), span));
                re.set_span(span);
                TokenTree::Group(re)
            }
            mut other => {
                other.set_span(span);
                other
            }
        })
        .collect()
}

/// Escapes braces so `text` can be an `assert!` message.
pub(crate) fn assert_msg(text: String) -> String {
    text.replace('{', "{{").replace('}', "}}")
}

/// Emits a check that `ty` meets `must`, a requirement of the runtime's `__private::must`,
/// reported at `span`.
///
/// The trait's `on_unimplemented` words the error for an unmet one.
pub(crate) fn bound(must: &str, ty: &TokenStream, span: Span, root: &Root) -> TokenStream {
    let root = layline_codegen::__derive::respan(root, span);
    let must = Ident::new(must, span);
    quote_spanned! {span=>
        const _: () = #root::__private::must::#must::<#ty>();
    }
}
