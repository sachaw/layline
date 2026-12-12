//! `#[derive(FieldCodec)]` on a struct of `#[bits(N)]` fields: a bit group narrower than a layout.

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};

use layline_codegen::{BitOrder, Root};

use super::access::{
    field_bits, fits_check, hex, placed, refuses_width, resize, signed_raw, win_ty,
};
use super::declared::reading_of;
use super::emit::{const_arg, must_use};
use super::field::word_field;
use super::{Packed, Reading};

/// The keys a group takes after `#[bits(N, ..)]`.
pub struct GroupKeys {
    /// Encode keeps the low bits of a value wider than its field, rather than refusing it.
    pub truncate: bool,
    /// With `msb`, the first field takes the most significant bits.
    pub order: BitOrder,
}

/// `FieldCodec` for a struct whose named fields each state `#[bits(N)]` and together cover `bits`.
pub fn group_codec(
    input: &syn::DeriveInput,
    named: &syn::FieldsNamed,
    bits: u32,
    bits_span: Span,
    keys: GroupKeys,
    root: &Root,
) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let mut fields = Vec::new();
    for f in &named.named {
        let field = word_field(f)?;
        let refused = |what: &str, span: Span| {
            Err(syn::Error::new(
                span,
                format!(
                    "field `{}`: {what} does not apply in a `FieldCodec` group. \
                     Declare the group as a `#[derive(Layout)]`",
                    field.ident
                ),
            ))
        };
        if let Some(ov) = field.overlays.first() {
            return refused("#[overlay]", ov.span);
        }
        if let Some(r) = &field.range {
            return refused("#[range]", r.span);
        }
        if let Some(at) = &field.at {
            return refused("#[at]", at.span);
        }
        fields.push(field);
    }
    if fields.is_empty() {
        return Err(syn::Error::new(
            ident.span(),
            format!("`{ident}`: a `FieldCodec` group needs at least one `#[bits(N)]` field"),
        ));
    }
    let covered: u32 = fields.iter().map(|f| f.bits).sum();
    if covered != bits {
        let fix = if covered < bits {
            format!("Declare the other {} bits as a field", bits - covered)
        } else {
            format!("Narrow the fields by {} bits, or widen the group", covered - bits)
        };
        return Err(syn::Error::new(
            bits_span,
            format!(
                "`{ident}`: the fields cover {covered} bits, but #[bits({bits})] states {bits}. {fix}"
            ),
        ));
    }

    let mut checks = Vec::new();
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    // What `try_raw` refuses: widths, and each codec field's own refusal.
    let mut refusals = Vec::new();
    let mut via = Vec::new();
    let mut own = false;
    let mut offset = 0u32;
    for f in fields {
        let start = match keys.order {
            BitOrder::Lsb => offset,
            BitOrder::Msb => bits - offset - f.bits,
        };
        offset += f.bits;
        let p =
            Packed { ty: f.ty, reading: reading_of(&f.kind), bits: f.bits, bits_span: f.bits_span };
        let (name, ty, width) = (&f.ident, &p.ty, p.bits);
        let mask = (width < 64).then(|| hex((1u128 << width) - 1, "u64"));

        let raw = field_bits(quote!(raw), start, mask.clone().filter(|_| start + width < 64));
        let read = match p.reading {
            Reading::Uint(prim) => resize(raw, 64, prim, root),
            Reading::Int => {
                quote! { <#ty as #root::__private::value::Raw>::from_raw(#raw, #width) }
            }
            Reading::Bool | Reading::Codec => quote! { <#ty as #root::FieldCodec>::from_raw(#raw) },
            Reading::Native(_) => unreachable!("a bit field is never native"),
        };
        reads.push(quote! { #name: #read, });

        let value = quote! { self.#name };
        if !keys.truncate {
            refusals.push(fits_check(&p, &value, name, root));
            if p.reading == Reading::Codec {
                let field = name.to_string();
                refusals.push(quote! {
                    <#ty as #root::FieldCodec>::try_raw(&#value)
                        .map_err(|__e| __e.named(#field))?;
                });
                via.push(quote!(<#ty as #root::FieldCodec>::ENCODE_FALLIBLE));
            }
        }
        own |= !keys.truncate && refuses_width(&p);
        let raw = match p.reading {
            Reading::Uint(prim) => resize(value.clone(), prim, 64, root),
            Reading::Int => signed_raw(&value, ty),
            Reading::Bool | Reading::Codec => {
                quote! { <#ty as #root::FieldCodec>::to_raw(&#value) }
            }
            Reading::Native(_) => unreachable!("a bit field is never native"),
        };
        let placed = placed(raw, mask, start);
        writes.push(quote! { __bits |= #placed; });

        if p.reading == Reading::Codec {
            let msg = crate::check::assert_msg(format!(
                "field `{name}`: #[bits({width})] disagrees with `<{} as FieldCodec>::BITS`",
                quote!(#ty),
            ));
            let spanned = layline_codegen::__derive::respan(root, p.bits_span);
            checks.push(quote_spanned! {p.bits_span=>
                const _: () = ::core::assert!(<#ty as #spanned::FieldCodec>::BITS == #width, #msg);
            });
        }
    }

    let width = match bits {
        0..=8 => 8,
        9..=16 => 16,
        17..=32 => 32,
        _ => 64,
    };
    let word = win_ty(width as usize / 8);
    let widen = resize(quote!(bits), width, 64, root);
    let narrow = resize(quote!(<Self as #root::FieldCodec>::to_raw(self)), 64, width, root);
    let from_doc = format!(
        "Decode from the low {bits} bits of `bits`. Higher bits are not part of the group, and \
         are ignored."
    );
    let fallible = layline_codegen::__derive::refusal(own, &via);
    let plain = !own && via.is_empty();
    let to_doc = if plain {
        format!("The group's {bits} bits, as `FieldCodec::to_raw` gives them.")
    } else {
        format!(
            "The group's {bits} bits, as `FieldCodec::try_raw` gives them.\n\n\
             # Errors\n\n\
             `EncodeError` if a field's value does not fit its width."
        )
    };
    let (to_ret, to_body, must_use) = if plain {
        (quote!(::core::primitive::#word), narrow, quote!(#[must_use]))
    } else {
        let tried = quote!(<Self as #root::FieldCodec>::try_raw(self));
        let narrowed = if width == 64 {
            tried
        } else {
            quote!(#tried.map(#root::__private::value::Low::<::core::primitive::#word>::low))
        };
        let known = const_arg(&fallible);
        (
            layline_codegen::__derive::signatures(
                &fallible,
                &quote!(::core::primitive::#word),
                root,
            )
            .1,
            quote! {
                <#root::__private::Fallibility<#known> as #root::__private::Encodes<
                    ::core::primitive::#word,
                >>::finish(#narrowed)
            },
            must_use(&fallible, "the bits, or why the value has none"),
        )
    };
    let try_raw = (!plain).then(|| {
        quote! {
            #[inline]
            fn try_raw(&self) -> ::core::result::Result<::core::primitive::u64, #root::EncodeError> {
                #(#refusals)*
                ::core::result::Result::Ok(<Self as #root::FieldCodec>::to_raw(self))
            }
        }
    });
    let words = quote! {
        #[automatically_derived]
        impl #ident {
            #[doc = #from_doc]
            #[inline]
            #[must_use]
            pub fn from_bits(bits: ::core::primitive::#word) -> Self {
                <Self as #root::FieldCodec>::from_raw(#widen)
            }

            #[doc = #to_doc]
            #[inline]
            #must_use
            pub fn to_bits(&self) -> #to_ret {
                #to_body
            }
        }
    };

    Ok(quote! {
        #words
        #(#checks)*

        #[automatically_derived]
        impl #root::FieldCodec for #ident {
            const BITS: ::core::primitive::u32 = #bits;

            const ENCODE_FALLIBLE: ::core::primitive::bool = #fallible;

            #[inline]
            fn from_raw(raw: ::core::primitive::u64) -> Self {
                Self { #(#reads)* }
            }

            #[inline]
            fn to_raw(&self) -> ::core::primitive::u64 {
                let mut __bits: ::core::primitive::u64 = 0;
                #(#writes)*
                __bits
            }

            #try_raw
        }
    })
}
