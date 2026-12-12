//! Adjacent framing: a length, count or presence flag immediately before what it describes.
//!
//! It is no field of the struct. Decode reads it into a local, and encode writes it from the
//! value it describes.

use proc_macro2::{Ident, Literal, TokenStream};
use quote::{format_ident, quote};

use super::table::Row;
use crate::root::Prelude;
use crate::walk::tokens::int;
use crate::walk::{row, scalar_ty};
use crate::{Count, Len, Root, Scalar};

/// The integer before a collection or text, and its cap: a [`Count::Prefix`] or a
/// [`Len::Prefix`] window.
#[derive(Clone, Copy)]
pub(super) struct Prefix {
    pub(super) repr: Scalar,
    pub(super) cap: Option<usize>,
    /// Whether it counts bytes, rather than elements.
    pub(super) bytes: bool,
}

impl Prefix {
    /// The prefix of a collection, if it has one.
    pub(super) fn of_count(count: &Count) -> Option<Self> {
        match count {
            Count::Prefix { repr, cap } => Some(Self { repr: *repr, cap: *cap, bytes: false }),
            Count::Window(len) => Self::of_len(len),
            _ => None,
        }
    }

    /// The prefix of a length, if it is one.
    pub(super) fn of_len(len: &Len) -> Option<Self> {
        match len {
            Len::Prefix { repr, cap } => Some(Self { repr: *repr, cap: *cap, bytes: true }),
            _ => None,
        }
    }

    /// The `SEGMENTS` row's name: `<field>.len` or `<field>.count`.
    pub(super) fn row_name(self, field: &str) -> alloc::string::String {
        let what = if self.bytes { "len" } else { "count" };
        alloc::format!("{field}.{what}")
    }

    /// Its own row in the `SEGMENTS` table.
    pub(super) fn row(self, name: &str) -> Row<'_> {
        Row::new(name, row::Span::Fixed(self.repr.bits()))
    }

    fn width(self) -> Literal {
        int((self.repr.bits() / 8) as usize)
    }

    /// The prefix at the cursor, as a `usize`, moving past it. A negative number, or one past
    /// the cap, is `Malformed` naming `field`.
    pub(super) fn read(self, field: &str, root: &Root) -> TokenStream {
        let Prelude { some, err, .. } = root.prelude();
        let ty = scalar_ty(self.repr);
        let cap = self.cap.map(int).map(|cap| {
            quote! {
                if __p > #cap {
                    return #err(__r.malformed(#field));
                }
            }
        });
        let size = quote! {
            __r.need(
                #root::__private::value::size(#some(#root::WireInt::to_i64(&__raw))),
                #field,
            )?
        };
        let checked = match cap {
            Some(cap) => quote! {
                let __p = #size;
                #cap
                __p
            },
            None => size,
        };
        quote! {
            {
                let __raw = <__O as #root::__private::ByteOrder>::read::<#ty>(__r.array()?);
                #checked
            }
        }
    }

    /// Write `n`, a `usize` known before the value is written. Refuses a number past the cap
    /// with `OverCap`, and one the prefix cannot hold with `Unfit`, both naming `field`.
    pub(super) fn write(self, field: &str, n: TokenStream, root: &Root) -> TokenStream {
        let checked = self.checked(field, root);
        quote! {
            {
                let __len: ::core::primitive::usize = #n;
                out.push(&#checked)?;
            }
        }
    }

    /// Reserve the prefix's bytes before a value whose length is known only once it is written,
    /// and fill them in after: the statements before, and the statements after.
    pub(super) fn reserve(self, field: &str, root: &Root) -> (TokenStream, TokenStream) {
        let width = self.width();
        let mark = mark(field);
        let checked = self.checked(field, root);
        (
            quote! { let #mark = out.hole::<#width>()?; },
            quote! {
                {
                    let __len = out.since(#mark.end()).len();
                    out.fill(#mark, #checked)?;
                }
            },
        )
    }

    /// `__len` as the prefix's bytes, refused past the cap or the integer.
    fn checked(self, field: &str, root: &Root) -> TokenStream {
        let ty = scalar_ty(self.repr);
        let cap = self.cap.map(|cap| {
            let cap = int(cap);
            quote! { #root::EncodeError::cap(#field, __len, #cap)?; }
        });
        quote! {
            {
                #cap
                let __wide = #root::__private::value::Wide::wide(__len);
                #root::EncodeError::fit::<#ty>(#field, __wide, 0)?;
                <__O as #root::__private::ByteOrder>::write(<#ty as #root::WireInt>::from_i64(__wide))
            }
        }
    }
}

/// The local holding the place of `field`'s reserved prefix.
fn mark(field: &str) -> Ident {
    format_ident!("__prefix_{}", field)
}

/// A byte-addressed `#[present]` flag: one byte, 0 or 1, immediately before the value.
pub(super) mod flag {
    use super::*;

    /// Its row in the `SEGMENTS` table, named `<field>.present`.
    pub(in super::super) fn row_name(field: &str) -> alloc::string::String {
        alloc::format!("{field}.present")
    }

    /// The row the value it gates takes: present when the flag's bit is set.
    pub(in super::super) fn gates(field: &str) -> row::Presence {
        row::Presence::Flag { field: row_name(field), mask: 1 }
    }

    /// The flag at the cursor, moving past it, refusing any byte but 0 or 1 with `Malformed`
    /// naming `field`.
    pub(in super::super) fn read(field: &str) -> TokenStream {
        quote!(__r.flag(#field)?)
    }

    /// Write the flag from `present`, a `bool` expression.
    pub(in super::super) fn write(present: TokenStream) -> TokenStream {
        quote! { out.push(&[::core::primitive::u8::from(#present)])?; }
    }
}
