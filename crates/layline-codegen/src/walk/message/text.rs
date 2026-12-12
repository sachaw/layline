//! Text fields: codec lookup and encode.

use proc_macro2::{Literal, TokenStream};
use quote::quote;

use super::prefix::Prefix;
use crate::root::Prelude;
use crate::walk::path;
use crate::walk::tokens::int;
use crate::{Len, Root};

/// The `TextCodec` a text field names, or UTF-8 for a bare `#[text]`.
pub(super) fn text_codec(codec: &Option<String>, root: &Root) -> TokenStream {
    match codec {
        Some(ty) => {
            let p = path(ty);
            quote!(#p)
        }
        None => quote!(#root::__private::Utf8),
    }
}

/// The number of bytes `text` encodes to.
pub(super) fn text_wire_len(codec: &Option<String>, text: TokenStream, root: &Root) -> TokenStream {
    let codec = text_codec(codec, root);
    quote!(<#codec as #root::__private::TextCodec>::encoded_len(#text))
}

/// Encode text, refusing text that would not decode back.
pub(super) fn text_write(
    (field, value): (&str, TokenStream),
    len: &Len,
    codec: &Option<String>,
    root: &Root,
) -> TokenStream {
    let Prelude { some, err, .. } = root.prelude();
    let codec = text_codec(codec, root);
    let (refuse, close) = match len {
        Len::Until { terminator } => {
            let term = Literal::u8_unsuffixed(*terminator);
            (
                quote! {
                    if out.since(__mark).contains(&#term) {
                        return #err(#root::EncodeError::Delimiter { field: #field, byte: #term });
                    }
                },
                quote! { out.push(&[#term])?; },
            )
        }
        Len::Bytes(n) => {
            let lit = int(*n);
            (
                quote! {
                    #root::EncodeError::cap(#field, out.since(__mark).len(), #lit)?;
                    if out.since(__mark).last() == #some(&0) {
                        return #err(#root::EncodeError::Delimiter { field: #field, byte: 0 });
                    }
                },
                quote! {
                    out.pad(::core::primitive::usize::saturating_sub(
                        #lit,
                        out.since(__mark).len(),
                    ))?;
                },
            )
        }
        Len::Field { .. } | Len::Fill | Len::Prefix { .. } => (quote!(), quote!()),
    };
    let (reserve, stamp) = match Prefix::of_len(len) {
        Some(p) => p.reserve(field, root),
        None => (quote!(), quote!()),
    };
    quote! {
        {
            #reserve
            let __mark = out.len();
            for __c in #value.chars() {
                <#codec as #root::__private::TextCodec>::encode_char(__c, &mut *out)
                    .map_err(|__error| __error.named(#field))?;
            }
            #refuse
            #close
            #stamp
        }
    }
}
