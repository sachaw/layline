//! Generated code that reads and writes one field.

use std::cmp::Ordering;

use proc_macro2::{Literal, Span, TokenStream};
use quote::quote;

use layline_codegen::__derive::int_as;
use layline_codegen::{Endian, Root};

use super::{Body, Packed, Plan, Prim, Reading};

pub(super) enum Access {
    /// The whole layout loaded as one `u128` into `__raw` or built in `__bits`, indexed through
    /// `__LAYLINE_LENSES`. Only decode and encode load it whole.
    Container { idx: usize, wide: bool },
    /// The whole layout loaded as one native register of `reg` bytes, shifted and masked.
    Register { start: u32, width: u32, reg: usize },
    /// Only the bytes a field touches, for layouts too wide to load whole.
    Window {
        /// First wire byte.
        offset: usize,
        /// Byte count, `1..=16`.
        len: usize,
        /// Integer width in bytes: `len` rounded up to a power of two, or 16 for `u128`.
        reg: usize,
        /// The field's bit offset within its first byte.
        shift: u32,
        /// `width` ones.
        mask: u128,
        /// A 17th byte out of the integer's reach, as `(wire byte, field bits in it)`.
        tail: Option<(usize, u32)>,
    },
    /// A bit field inside one fixed-size word, shifted and masked.
    Region { ty: Prim, byte: usize, off: u32, mask: u64 },
    /// A whole scalar at a byte offset.
    Whole { ty: Prim, offset: usize },
}

/// How a whole scalar's bytes are ordered.
pub(super) enum Order {
    /// The layout's own `endian`.
    Fixed(Endian),
    /// The `__O: ByteOrder` a message's hidden block is called with.
    Held(TokenStream),
}

impl Order {
    fn reader(&self, ty: &TokenStream) -> TokenStream {
        match self {
            Order::Fixed(endian) => {
                let (from, _) = byte_fns(*endian);
                quote! { #ty::#from }
            }
            Order::Held(order) => quote! { <__O as #order>::read::<#ty> },
        }
    }

    /// The scalar `ty` read from the byte array `bytes`.
    pub(super) fn read(&self, ty: &TokenStream, bytes: TokenStream) -> TokenStream {
        let reader = self.reader(ty);
        quote! { #reader(#bytes) }
    }

    /// The bytes of the scalar `value`.
    pub(super) fn write(&self, value: TokenStream) -> TokenStream {
        match self {
            Order::Fixed(endian) => {
                let (_, to) = byte_fns(*endian);
                quote! { #value.#to() }
            }
            Order::Held(order) => quote! { <__O as #order>::write(#value) },
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Writing<'a> {
    pub(super) place: &'a Place,
    /// The field's index into `__LAYLINE_LENSES`.
    pub(super) idx: usize,
    pub(super) name: &'a syn::Ident,
    /// Refuse a value its field cannot hold, rather than keep its low bits: encode without
    /// `truncate`. A nested layout refuses as its own encode does either way.
    pub(super) fits_guard: bool,
    /// Whether the value written is behind a reference: a nested layout a view's setter or a
    /// block's `encode_in` borrows.
    pub(super) borrowed: bool,
    /// The `Encodes` a refusal returns through, in an encode whose return type only the held
    /// types settle. Any other refusal is a `?`.
    pub(super) finish: Option<&'a TokenStream>,
}

impl Writing<'_> {
    /// The value of the `Result` `tried`, or the refusal returned.
    fn pass(&self, tried: TokenStream) -> TokenStream {
        match self.finish {
            None => quote!(#tried?),
            Some(encodes) => quote! {
                match #tried {
                    ::core::result::Result::Ok(__held) => __held,
                    ::core::result::Result::Err(__err) => {
                        return #encodes::finish(::core::result::Result::Err(__err));
                    }
                }
            },
        }
    }

    /// The `Result<(), _>` `tried` as a statement, which returns the refusal.
    fn run(&self, tried: TokenStream) -> TokenStream {
        match self.finish {
            None => quote!(#tried?;),
            Some(encodes) => quote! {
                if let ::core::result::Result::Err(__err) = #tried {
                    return #encodes::finish(::core::result::Result::Err(__err));
                }
            },
        }
    }
}

pub(super) struct Place {
    /// The byte array: `wire`, `__out` or `self.0`.
    pub(super) buf: TokenStream,
    /// The same bytes as a reference to the whole array.
    pub(super) buf_ref: TokenStream,
    /// Decode and encode load the layout into a local once. View accessors load it on each call,
    /// and read a nested layout without its checks.
    pub(super) hoisted: bool,
}

impl Access {
    /// The width of the unsigned integer the access loads and stores.
    fn bits(&self) -> u32 {
        match self {
            Access::Container { wide: true, .. } => 128,
            Access::Container { .. } => 64,
            Access::Window { reg, .. } | Access::Register { reg, .. } => reg_bits(*reg),
            Access::Region { ty, .. } | Access::Whole { ty, .. } => reg_bits(ty.width()),
        }
    }
}

impl Plan<'_> {
    /// The order of whole scalars: the caller's for a message's hidden block, else `endian`.
    pub(super) fn order(&self) -> Order {
        if self.internal.0 {
            let root = self.root;
            Order::Held(quote!(#root::__private::ByteOrder))
        } else {
            Order::Fixed(self.endian)
        }
    }

    pub(super) fn hoisted(&self) -> bool {
        self.grid.is_bit_addressed() && self.grid.interior_boundary().is_none() && self.bits <= 128
    }

    /// The native register a word-sized `bits = N` layout loads into, in bytes: `N / 8` rounded
    /// up to 1, 2, 4 or 8. `None` for a layout wider than 64 bits, which loads into a `u128`.
    pub(super) fn register(&self) -> Option<usize> {
        (self.hoisted() && self.bits <= 64).then(|| (self.wire_bytes).next_power_of_two())
    }

    /// The register type, when the register is exactly the wire size and so has no unused bits.
    pub(super) fn word_ty(&self) -> Option<TokenStream> {
        let reg = self.register().filter(|&reg| reg == self.wire_bytes)?;
        let ty = win_ty(reg);
        Some(quote!(::core::primitive::#ty))
    }

    /// The register loaded from the wire bytes in `buf`.
    pub(super) fn register_load(&self, buf: &TokenStream) -> TokenStream {
        let reg = self.register().expect("a register layout");
        self.window_bytes(0, self.wire_bytes, reg, buf)
    }

    /// The wire bytes of the register in `__bits`.
    pub(super) fn register_store(&self) -> TokenStream {
        let reg = self.register().expect("a register layout");
        let n = self.wire_bytes;
        if reg == 1 {
            return quote!([__bits]);
        }
        let (_, to) = byte_fns(self.endian);
        if reg == n {
            return quote!(__bits.#to());
        }
        let first = match self.endian {
            Endian::Le => 0,
            Endian::Be => reg - n,
        };
        let picks = (first..first + n).map(|i| quote!(__b[#i]));
        quote! {{
            let __b = __bits.#to();
            [ #(#picks),* ]
        }}
    }

    pub(super) fn container_window(&self, at: u64, width: u64) -> (usize, usize) {
        let first = (at / 8) as usize;
        let last = ((at + width - 1) / 8) as usize;
        (first, last - first + 1)
    }

    pub(super) fn wire_offset(&self, c0: usize, len: usize) -> usize {
        match self.endian {
            Endian::Le => c0,
            Endian::Be => self.wire_bytes - c0 - len,
        }
    }

    fn window(&self, at: u64, p: &Packed) -> Access {
        let (c0, span) = self.container_window(at, u64::from(p.bits));
        let shift = (at % 8) as u32;
        let mask = wide_mask_of(p.bits);
        let reg = if p.wide() { 16 } else { span.next_power_of_two() };
        if span <= 16 {
            return Access::Window {
                offset: self.wire_offset(c0, span),
                len: span,
                reg,
                shift,
                mask,
                tail: None,
            };
        }
        ::core::assert!(span == 17 && p.wide(), "only a 122+-bit carry can span 17 bytes");
        Access::Window {
            offset: self.wire_offset(c0, 16),
            len: 16,
            reg: 16,
            shift,
            mask,
            tail: Some((self.wire_offset(c0 + 16, 1), p.bits - (128 - shift))),
        }
    }

    fn access(&self, at: u64, p: &Packed, idx: usize, place: &Place) -> Access {
        if let Reading::Native(ty) = p.reading {
            return Access::Whole { ty, offset: (at / 8) as usize };
        }
        match (self.grid.interior_boundary(), self.grid.is_bit_addressed()) {
            (Some(region), _) => {
                let ty = uint_scalar(region as u32);
                Access::Region {
                    ty,
                    byte: ((at - at % region) / 8) as usize,
                    off: (at % region) as u32,
                    mask: mask_of(p.bits),
                }
            }
            (None, true) if self.hoisted() && place.hoisted => match self.register() {
                Some(reg) => Access::Register { start: at as u32, width: p.bits, reg },
                None => Access::Container { idx, wide: p.wide() },
            },
            (None, true) => self.window(at, p),
            (None, false) => Access::Whole { ty: uint_scalar(p.bits), offset: (at / 8) as usize },
        }
    }

    pub(super) fn load_prologue(&self, place: &Place) -> TokenStream {
        let root = self.root;
        if self.register().is_some() {
            let load = self.register_load(&place.buf);
            quote! { let __raw = #load; }
        } else if self.hoisted() {
            let (from, _) = wire_fns(self.endian);
            let (bits, wire_bytes) = (self.bits, self.wire_bytes);
            let buf_ref = &place.buf_ref;
            quote! {
                let __raw = #root::__private::BitWord::<#bits, #wire_bytes>::#from(#buf_ref).raw();
            }
        } else {
            quote!()
        }
    }

    pub(super) fn window_bytes(
        &self,
        offset: usize,
        len: usize,
        reg: usize,
        buf: &TokenStream,
    ) -> TokenStream {
        if reg == 1 {
            let offset = size(offset);
            return quote! { #buf[#offset] };
        }
        let real = (0..len).map(|i| {
            let at = size(offset + i);
            quote! { #buf[#at] }
        });
        let ty = win_ty(reg);
        let ty = quote!(::core::primitive::#ty);
        let (from, _) = byte_fns(self.endian);
        let pad = (0..reg - len).map(|_| quote!(0u8));
        match self.endian {
            Endian::Le => quote! { #ty::#from([ #(#real,)* #(#pad),* ]) },
            Endian::Be => quote! { #ty::#from([ #(#pad,)* #(#real),* ]) },
        }
    }

    fn load(&self, a: &Access, place: &Place) -> TokenStream {
        match a {
            Access::Container { idx, wide } => {
                let extract = if *wide { quote!(extract_wide) } else { quote!(extract) };
                quote! { Self::__LAYLINE_LENSES[#idx].#extract(__raw) }
            }
            Access::Register { start, width, reg } => {
                let mask = (start + width < reg_bits(*reg))
                    .then(|| win_literal(*reg, wide_mask_of(*width)));
                field_bits(quote!(__raw), *start, mask)
            }
            Access::Window { offset, len, reg, shift, mask, tail } => {
                let bytes = self.window_bytes(*offset, *len, *reg, &place.buf);
                let mask = (*mask != reg_ones(*reg)).then(|| win_literal(*reg, *mask));
                let Some((byte, _)) = tail else {
                    return field_bits(bytes, *shift, mask);
                };
                let (up, buf, byte) = (128 - *shift, &place.buf, size(*byte));
                let read = quote! {
                    (#bytes >> #shift) | (::core::primitive::u128::from(#buf[#byte]) << #up)
                };
                match mask {
                    Some(mask) => quote! { (#read) & #mask },
                    None => read,
                }
            }
            Access::Region { ty, byte, off, mask } => {
                let load = scalar_read(*ty, *byte, &place.buf, &self.order());
                let mask = (*mask != mask_of(reg_bits(ty.width())))
                    .then(|| win_literal(ty.width(), u128::from(*mask)));
                field_bits(load, *off, mask)
            }
            Access::Whole { ty, offset } => scalar_read(*ty, *offset, &place.buf, &self.order()),
        }
    }

    /// Stores `new`, the value of the integer of `reg` bytes over the window at `offset`.
    fn window_write(
        &self,
        offset: usize,
        len: usize,
        reg: usize,
        buf: &TokenStream,
        new: &TokenStream,
    ) -> TokenStream {
        if reg == 1 {
            let offset = size(offset);
            return quote! { #buf[#offset] = #new; };
        }
        let (_, to) = byte_fns(self.endian);
        let bytes = if reg == len {
            quote!(__new.#to())
        } else {
            let first = match self.endian {
                Endian::Le => 0,
                Endian::Be => reg - len,
            };
            let picks = (first..first + len).map(|i| quote!(__b[#i]));
            quote! {{
                let __b = __new.#to();
                [ #(#picks),* ]
            }}
        };
        let put = put(buf, offset, len, &bytes);
        quote! {{
            let __new = #new;
            #put
        }}
    }

    /// Stores the prefix, if it has a value, over its bits of `place`.
    pub(super) fn prefix_store(&self, place: &Place) -> Option<TokenStream> {
        let value = self.prefix_value?;
        let Access::Window { offset, len, reg, shift, mask, .. } = self.prefix_window() else {
            unreachable!("prefix_window builds a window")
        };
        let keep = reg_ones(reg) & !(mask << shift);
        let value = win_literal(reg, (value & mask) << shift);
        let new = if keep == 0 {
            quote!(#value)
        } else {
            let (cur, keep) =
                (self.window_bytes(offset, len, reg, &place.buf), win_literal(reg, keep));
            quote! { (#cur & #keep) | #value }
        };
        Some(self.window_write(offset, len, reg, &place.buf, &new))
    }

    pub(super) fn store(&self, a: &Access, place: &Place, raw: TokenStream) -> TokenStream {
        let root = self.root;
        match a {
            Access::Container { idx, wide } => {
                let insert = if *wide { quote!(insert_wide) } else { quote!(insert) };
                quote! { __bits = Self::__LAYLINE_LENSES[#idx].#insert(__bits, #raw); }
            }
            Access::Register { start, width, reg } => {
                let mask =
                    (*width < reg_bits(*reg)).then(|| win_literal(*reg, wide_mask_of(*width)));
                let value = placed(raw, mask, *start);
                quote! { __bits |= #value; }
            }
            Access::Window { offset, len, reg, shift, mask, tail } => {
                let (offset, len, reg, shift) = (*offset, *len, *reg, *shift);
                let buf = &place.buf;
                let (bind, raw) = match tail {
                    Some(_) => (quote! { let __v = #raw; }, quote!(__v)),
                    None => (quote!(), raw),
                };
                let keep = reg_ones(reg) & !(*mask << shift);
                let new = merged(
                    self.window_bytes(offset, len, reg, buf),
                    (keep != 0).then(|| win_literal(reg, keep)),
                    raw.clone(),
                    (*mask != reg_ones(reg)).then(|| win_literal(reg, *mask)),
                    shift,
                );
                let write = self.window_write(offset, len, reg, buf, &new);
                let Some((byte, bits)) = *tail else {
                    return write;
                };
                let (down, ones) = (128 - shift, (1u128 << bits) - 1);
                let (keep, m) = (win_literal(1, !ones), win_literal(1, ones));
                let low = resize(quote!(#raw >> #down), 128, 8, root);
                let byte = size(byte);
                quote! {{
                    #bind
                    #write
                    #buf[#byte] = (#buf[#byte] & #keep) | (#low & #m);
                }}
            }
            Access::Region { ty, byte, off, mask } => {
                let order = self.order();
                let (reg, ones) = (ty.width(), mask_of(reg_bits(ty.width())));
                let keep = ones & !(*mask << off);
                let new = merged(
                    scalar_read(*ty, *byte, &place.buf, &order),
                    (keep != 0).then(|| win_literal(reg, u128::from(keep))),
                    raw,
                    (*mask != ones).then(|| win_literal(reg, u128::from(*mask))),
                    *off,
                );
                let put = put(&place.buf, *byte, reg, &order.write(quote!(__new)));
                quote! {{
                    let __new = #new;
                    #put
                }}
            }
            Access::Whole { ty, offset } => {
                scalar_write(*ty, *offset, &place.buf, raw, &self.order())
            }
        }
    }
}

fn reg_bits(reg: usize) -> u32 {
    reg as u32 * 8
}

fn uint(bits: u32) -> TokenStream {
    let ty = win_ty((bits / 8) as usize);
    quote!(::core::primitive::#ty)
}

/// The unsigned `raw` of `from` bits as an unsigned integer of `to` bits: widened, or its low
/// bits.
pub(super) fn resize(raw: TokenStream, from: u32, to: u32, root: &Root) -> TokenStream {
    let ty = uint(to);
    match from.cmp(&to) {
        Ordering::Equal => raw,
        Ordering::Less => quote! { #ty::from(#raw) },
        Ordering::Greater => quote! { #root::__private::value::Low::<#ty>::low(#raw) },
    }
}

/// The field of the register `raw` that starts at bit `shift`: the bits `mask` holds, or every
/// bit above for `None`.
pub(super) fn field_bits(raw: TokenStream, shift: u32, mask: Option<Literal>) -> TokenStream {
    match (shift, mask) {
        (0, None) => raw,
        (0, Some(mask)) => quote! { #raw & #mask },
        (_, None) => quote! { #raw >> #shift },
        (_, Some(mask)) => quote! { (#raw >> #shift) & #mask },
    }
}

/// The value `raw` as the field of a register that starts at bit `shift`, narrowed to the bits
/// `mask` holds.
pub(super) fn placed(raw: TokenStream, mask: Option<Literal>, shift: u32) -> TokenStream {
    match (mask, shift) {
        (None, 0) => raw,
        (Some(mask), 0) => quote! { #raw & #mask },
        (None, _) => quote! { #raw << #shift },
        (Some(mask), _) => quote! { (#raw & #mask) << #shift },
    }
}

/// The register `cur` with the field at `shift` set to `raw`. `keep` holds every bit the field
/// leaves, and is `None` for a field that fills the register.
fn merged(
    cur: TokenStream,
    keep: Option<Literal>,
    raw: TokenStream,
    mask: Option<Literal>,
    shift: u32,
) -> TokenStream {
    let value = placed(raw, mask, shift);
    match keep {
        Some(keep) => quote! { (#cur & #keep) | (#value) },
        None => value,
    }
}

/// The bits of the signed `value`, extended to 64.
pub(super) fn signed_raw(value: &TokenStream, ty: &syn::Type) -> TokenStream {
    if int_width(ty) == 64 {
        quote! { #value.cast_unsigned() }
    } else {
        quote! { ::core::primitive::i64::from(#value).cast_unsigned() }
    }
}

fn decode_value(p: &Packed, a: &Access, raw: TokenStream, root: &Root) -> TokenStream {
    let ty = &p.ty;
    match p.reading {
        Reading::Native(_) => raw,
        Reading::Uint(prim) => resize(raw, a.bits(), prim, root),
        Reading::Int => {
            let (raw, bits) = (resize(raw, a.bits(), 64, root), p.bits);
            quote! { <#ty as #root::__private::value::Raw>::from_raw(#raw, #bits) }
        }
        Reading::Bool | Reading::Codec => {
            let raw = resize(raw, a.bits(), 64, root);
            quote! { <#ty as #root::FieldCodec>::from_raw(#raw) }
        }
    }
}

fn encode_raw(
    p: &Packed,
    a: &Access,
    value: &TokenStream,
    w: &Writing<'_>,
    root: &Root,
) -> TokenStream {
    let ty = &p.ty;
    match p.reading {
        Reading::Native(_) => quote!(#value),
        Reading::Uint(prim) => resize(quote!(#value), prim, a.bits(), root),
        Reading::Int => resize(signed_raw(value, ty), 64, a.bits(), root),
        Reading::Bool | Reading::Codec => {
            let raw = match p.reading {
                // The codec refuses a value its bits cannot hold, naming this field.
                Reading::Codec if w.fits_guard => {
                    let name = w.name.to_string();
                    w.pass(quote! {
                        <#ty as #root::FieldCodec>::try_raw(&#value).map_err(|__e| __e.named(#name))
                    })
                }
                _ => quote! { <#ty as #root::FieldCodec>::to_raw(&#value) },
            };
            resize(raw, 64, a.bits(), root)
        }
    }
}

/// Whether a value can be too wide for the field: an integer narrower than its type.
///
/// A codec refuses its own values through `FieldCodec::try_raw`.
pub(super) fn refuses_width(p: &Packed) -> bool {
    match p.reading {
        Reading::Uint(prim) => p.bits < prim,
        Reading::Int => p.bits < int_width(&p.ty),
        Reading::Bool | Reading::Codec | Reading::Native(_) => false,
    }
}

/// The width of a signed integer type, or 64 if it is not one.
fn int_width(ty: &syn::Type) -> u32 {
    match quote!(#ty).to_string().as_str() {
        "i8" => 8,
        "i16" => 16,
        "i32" => 32,
        _ => 64,
    }
}

/// Refuses a value too wide for its field. Otherwise the mask would silently encode a different
/// value.
pub(super) fn fits_check(
    p: &Packed,
    value: &TokenStream,
    name: &syn::Ident,
    root: &Root,
) -> TokenStream {
    if !refuses_width(p) {
        return quote!();
    }
    let width = p.bits;
    let field = name.to_string();
    let i128 = quote!(::core::primitive::i128);
    let (unfit, wide) = match p.reading {
        Reading::Int => {
            let lo = int_as(-(1i64 << (width - 1)), "i64");
            let hi = int_as((1i64 << (width - 1)) - 1, "i64");
            let long = if int_width(&p.ty) == 64 {
                quote!(#value)
            } else {
                quote!(::core::primitive::i64::from(#value))
            };
            (quote! { !(#lo..=#hi).contains(&#long) }, quote! { #i128::from(#value) })
        }
        Reading::Uint(128) => (quote! { #value >> #width != 0 }, quote! { #value.cast_signed() }),
        Reading::Uint(_) => (quote! { #value >> #width != 0 }, quote! { #i128::from(#value) }),
        _ => return quote!(),
    };
    quote! {
        if #unfit {
            return ::core::result::Result::Err(#root::EncodeError::Unfit {
                field: #field,
                value: #wide,
                bits: #width,
            });
        }
    }
}

impl Plan<'_> {
    /// The body's value, as an expression that may be a binary one.
    pub(super) fn read(&self, body: &Body, at: u64, idx: usize, place: &Place) -> TokenStream {
        match body {
            Body::Packed(p) => {
                let access = self.access(at, p, idx, place);
                decode_value(p, &access, self.load(&access, place), self.root)
            }
            Body::Nested { ty, bytes, .. } => {
                let (buf, first) = (&place.buf, (at / 8) as usize);
                let (a, b) = (size(first), size(first + bytes));
                let root = self.root;
                if self.internal.0 {
                    quote! {
                        <#ty as #root::Layout>::decode_slice(&#buf[#a..#b])
                            .map_err(|__err| __err.rebased(#a))?
                    }
                } else {
                    let wire = (first..first + bytes).map(size);
                    let decode = quote! {
                        <#ty as #root::Layout>::decode(&[ #(#buf[#wire]),* ])
                    };
                    if !place.hoisted {
                        return decode;
                    }
                    let exit = self.decode_error(quote!(__err.rebased(#a)));
                    quote! {
                        match <#root::__private::Fallibility<
                            { <#ty as #root::Layout>::DECODE_FALLIBLE },
                        > as #root::__private::Decodes<#ty>>::result(#decode) {
                            ::core::result::Result::Ok(__nested) => __nested,
                            ::core::result::Result::Err(__err) => #exit,
                        }
                    }
                }
            }
            Body::Repeat { body: inner, len } => {
                let stride = inner.width();
                let elems = (0..*len).map(|i| self.read(inner, at + i as u64 * stride, idx, place));
                quote! { [ #(#elems),* ] }
            }
        }
    }

    /// Statements that write `value`, a place, as the body.
    pub(super) fn write(
        &self,
        body: &Body,
        at: u64,
        w: &Writing<'_>,
        value: &TokenStream,
    ) -> TokenStream {
        match body {
            Body::Packed(p) => {
                let access = self.access(at, p, w.idx, w.place);
                let raw = encode_raw(p, &access, value, w, self.root);
                let guard =
                    if w.fits_guard { fits_check(p, value, w.name, self.root) } else { quote!() };
                let store = self.store(&access, w.place, raw);
                quote! { #guard #store }
            }
            Body::Nested { ty, bytes, .. } => {
                // The child writes its own bytes, refusing what its own encode refuses.
                let (buf, a, root) = (&w.place.buf, (at / 8) as usize, self.root);
                let (a, b) = (size(a), size(a + bytes));
                let value = if w.borrowed { quote!(#value) } else { quote!(&#value) };
                w.run(quote! {
                    <#ty as #root::Layout>::encode_into(
                        #value,
                        &mut #root::Fixed::new(&mut #buf[#a..#b]),
                    )
                })
            }
            // An array with no element writes nothing, and still reads its value.
            Body::Repeat { len: 0, .. } => quote! { let _ = #value; },
            Body::Repeat { body: inner, len } => {
                let stride = inner.width();
                let element = Writing { borrowed: false, ..*w };
                let writes = (0..*len).map(|i| {
                    let index = size(i);
                    let elem = quote! { #value[#index] };
                    self.write(inner, at + i as u64 * stride, &element, &elem)
                });
                quote! { #(#writes)* }
            }
        }
    }
}

/// Stores the `[u8; n]` array `bytes` at byte `at` of `buf`, each byte to its own index.
pub(super) fn put(buf: &TokenStream, at: usize, n: usize, bytes: &TokenStream) -> TokenStream {
    let places = (at..at + n).map(size);
    quote! { [ #(#buf[#places]),* ] = #bytes; }
}

pub(super) fn wire_fns(endian: Endian) -> (TokenStream, TokenStream) {
    match endian {
        Endian::Le => (quote!(from_wire), quote!(to_wire)),
        Endian::Be => (quote!(from_wire_be), quote!(to_wire_be)),
    }
}

pub(super) fn byte_fns(endian: Endian) -> (TokenStream, TokenStream) {
    match endian {
        Endian::Le => (quote!(from_le_bytes), quote!(to_le_bytes)),
        Endian::Be => (quote!(from_be_bytes), quote!(to_be_bytes)),
    }
}

fn mask_of(bits: u32) -> u64 {
    if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 }
}

pub(super) fn wide_mask_of(bits: u32) -> u128 {
    if bits >= 128 { u128::MAX } else { (1u128 << bits) - 1 }
}

fn reg_ones(reg: usize) -> u128 {
    wide_mask_of(reg_bits(reg))
}

pub(super) fn win_name(reg: usize) -> &'static str {
    match reg {
        1 => "u8",
        2 => "u16",
        4 => "u32",
        8 => "u64",
        _ => "u128",
    }
}

pub(super) fn win_ty(reg: usize) -> syn::Ident {
    syn::Ident::new(win_name(reg), Span::call_site())
}

/// The low bits of `v` as a literal of the unsigned integer of `reg` bytes: a mask, or bits
/// to set.
pub(super) fn win_literal(reg: usize, v: u128) -> Literal {
    hex(v & reg_ones(reg), win_name(reg))
}

/// `v` as a hexadecimal literal of the type `ty`, a long one's digits grouped in fours.
pub(crate) fn hex(v: u128, ty: &str) -> Literal {
    let digits = format!("{v:X}");
    let mut out = String::from("0x");
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(4) {
            out.push('_');
        }
        out.push(digit);
    }
    out.push_str(ty);
    out.parse().expect("hexadecimal digits, grouped, are a literal")
}

pub(super) fn size(n: usize) -> Literal {
    int_as(n, "usize")
}

fn uint_scalar(bits: u32) -> Prim {
    match bits {
        8 => Prim::U8,
        16 => Prim::U16,
        32 => Prim::U32,
        _ => Prim::U64,
    }
}

fn scalar_read(s: Prim, offset: usize, buf: &TokenStream, order: &Order) -> TokenStream {
    let first = size(offset);
    match s {
        Prim::U8 => quote! { #buf[#first] },
        Prim::I8 => quote! { #buf[#first].cast_signed() },
        Prim::Bool => quote! { #buf[#first] != 0 },
        _ => {
            let ty = s.ident();
            let ty = quote!(::core::primitive::#ty);
            let bytes = (0..s.width()).map(|i| {
                let at = size(offset + i);
                quote! { #buf[#at] }
            });
            order.read(&ty, quote!([ #(#bytes),* ]))
        }
    }
}

fn scalar_write(
    s: Prim,
    offset: usize,
    buf: &TokenStream,
    value: TokenStream,
    order: &Order,
) -> TokenStream {
    let first = size(offset);
    match s {
        Prim::U8 => quote! { #buf[#first] = #value; },
        Prim::I8 => quote! { #buf[#first] = #value.cast_unsigned(); },
        Prim::Bool => quote! { #buf[#first] = ::core::primitive::u8::from(#value); },
        _ => put(buf, offset, s.width(), &order.write(value)),
    }
}
