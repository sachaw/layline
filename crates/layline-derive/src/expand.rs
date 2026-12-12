//! What each derive writes for a declaration: its expansion, or its refusal beside a stub.

use proc_macro2::TokenStream;
use syn::DeriveInput;

use crate::stub;

fn written(
    input: &DeriveInput,
    derive: fn(&DeriveInput) -> syn::Result<TokenStream>,
    stub: fn(&DeriveInput) -> TokenStream,
) -> TokenStream {
    derive(input).unwrap_or_else(|refusal| {
        let mut out = refusal.to_compile_error();
        out.extend(stub(input));
        out
    })
}

pub fn layout(input: &DeriveInput) -> TokenStream {
    written(input, crate::layout::derive, stub::layout)
}

pub fn dispatch(input: &DeriveInput) -> TokenStream {
    written(input, crate::dispatch::derive, stub::dispatch)
}

pub fn field_codec(input: &DeriveInput) -> TokenStream {
    written(input, crate::codec::derive, stub::field_codec)
}

pub fn message(input: &DeriveInput) -> TokenStream {
    written(input, crate::message::derive, stub::message)
}
