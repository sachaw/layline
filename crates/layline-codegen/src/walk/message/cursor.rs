//! Decode's cursor: the `Reader` calls for reads, seeks, windows and padding.

use proc_macro2::{Ident, Literal, TokenStream};
use quote::quote;

use crate::walk::tokens::int;
use crate::{Origin, Root};

/// Refuse a value nested past its type's `MAX_DEPTH`, in its impl of the trait `of`.
pub(super) fn too_deep(of: &TokenStream, root: &Root) -> TokenStream {
    let err = root.prelude().err;
    quote! {
        if __depth > <Self as #of>::MAX_DEPTH {
            return #err(#root::ParseError::TooDeep {
                limit: <Self as #of>::MAX_DEPTH,
            });
        }
    }
}

/// Move the cursor to `start`, the offset read from `field`, counted from the body's first byte
/// or the stream's.
pub(super) fn seek_to(start: &TokenStream, field: &str, from: Origin) -> TokenStream {
    match from {
        Origin::Message => quote! { __r.seek(#start, #field)?; },
        Origin::Stream => quote! { __r.seek_stream(#start, #field)?; },
    }
}

/// Refuse an `__n` read from the wire that is above its cap, if it has one.
pub(super) fn cap_guard(cap: Option<usize>, field: &str, root: &Root) -> TokenStream {
    let err = root.prelude().err;
    match cap.map(int) {
        Some(c) => quote! {
            if __n > #c {
                return #err(__r.malformed(#field));
            }
        },
        None => quote!(),
    }
}

/// `read`, a self-delimiting read binding `__e`, refused if it takes no bytes.
pub(super) fn moving(read: &TokenStream, what: &str) -> TokenStream {
    quote! {
        let __mark = __r.at();
        #read
        __r.moved(__mark, #what)?;
    }
}

/// `let #bind = ..;`: read one hidden layout at the cursor, in the order `__O`.
pub(super) fn read_layout(bind: &Ident, sub: &Ident, len: &Literal, root: &Root) -> TokenStream {
    let decode = crate::walk::block_decode(root, sub);
    quote! { let #bind = __r.read(#len, #decode)?; }
}

/// `inner`, read from the next `__n` bytes as if they were the body.
///
/// `inner` binds `__e`. If it does not fill the window, decode fails `Malformed` on `field`. When
/// `stated` (the length came from a field), a `Short` inside the window is also `Malformed`,
/// because the length was wrong.
pub(super) fn windowed(field: &str, stated: bool, inner: TokenStream) -> TokenStream {
    let open = if stated { quote!(open_stated) } else { quote!(open) };
    quote! {
        let __window = __r.#open(__n, #field)?;
        #inner
        __r.close(__window)?;
    }
}

/// As [`windowed`] with a stated length, over `__n` rounded up to a multiple of `align`.
///
/// `inner` may end anywhere from `__n` to that bound, since a record that states its own size can
/// count the padding. The cursor moves to the bound.
pub(super) fn windowed_padded(field: &str, align: u64, inner: TokenStream) -> TokenStream {
    let align = int(align);
    quote! {
        let __window = __r.open_padded(__n, #align, #field)?;
        #inner
        __r.close(__window)?;
    }
}

/// Skip the padding after a value that began at `from`, up to the next multiple of `align` bytes
/// from there.
pub(super) fn skip_padding(from: &Ident, align: u64) -> TokenStream {
    let align = int(align);
    quote! { __r.align(#from, #align)?; }
}

/// Write zeros after a value that began at `out` position `from`, up to the next multiple of
/// `align` bytes from there.
pub(super) fn write_padding(from: &TokenStream, align: u64) -> TokenStream {
    let align = int(align);
    quote! { out.align(#from, #align)?; }
}
