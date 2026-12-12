//! Collections: one element type, repeated by a count, a window, a terminator or to the end.

use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote};

use super::body::{Bind, Item, Own, Walk};
use super::cursor::{moving, windowed};
use super::eval::blamed;
use super::prefix::Prefix;
use super::table::{Row, deferred_type, span_of_count};
use super::value::{WithCtx, discovered_read, value_write};
use crate::root::Prelude;
use crate::walk::tokens::{ident, int};
use crate::walk::{Derived, SlotOf, doc_attr, kind_ty, path, scalar_ty};
use crate::{Collection, Count, Error, Kind, Len, Root, Segment};

/// How one element is read and written, and how far it moves the cursor.
pub(super) enum Step {
    /// A fixed number of bytes.
    Fixed {
        len: usize,
        /// An expression reading one element at the cursor.
        read: TokenStream,
        /// Statements appending `__e: &Elem` to `out`.
        write: TokenStream,
    },
    /// As many bytes as the element reports consuming.
    Discovered {
        /// An expression reading one element at the cursor.
        read: TokenStream,
        /// Statements appending `__e: &Elem` to `out`.
        write: TokenStream,
        /// The name a malformed element is reported under.
        what: String,
    },
}

impl Step {
    /// `let __e = ..;`: read one element at the cursor.
    ///
    /// A zero-byte element is an error unless a count bounds the run (`bounded`).
    pub(super) fn read_one(&self, bounded: bool) -> TokenStream {
        match self {
            Step::Fixed { read, .. } => quote! { let __e = #read; },
            Step::Discovered { read, .. } if bounded => quote! { let __e = #read; },
            Step::Discovered { read, what, .. } => moving(&quote! { let __e = #read; }, what),
        }
    }

    /// The most elements the remaining bytes can hold. Caps the capacity reserved for a count.
    fn room(&self) -> TokenStream {
        let len = match self {
            Step::Fixed { len, .. } => int(*len),
            Step::Discovered { .. } => int(1),
        };
        quote!(__r.room(#len))
    }

    /// One element read at the cursor, as an expression.
    pub(super) fn read(&self) -> &TokenStream {
        match self {
            Step::Fixed { read, .. } | Step::Discovered { read, .. } => read,
        }
    }

    pub(super) fn write_one(&self) -> TokenStream {
        match self {
            Step::Fixed { write, .. } | Step::Discovered { write, .. } => write.clone(),
        }
    }
}

/// One element's wire width in bytes, as a `usize` expression.
pub(super) fn element_width(elem: &Kind, root: &Root) -> TokenStream {
    match elem {
        Kind::Nested { ty, .. } => {
            let p = path(ty);
            quote!(<#p as #root::Layout>::WIRE_BYTES)
        }
        other => {
            let n = int((other.width() / 8) as usize);
            quote!(#n)
        }
    }
}

/// The step for one `element` of collection `coll`.
pub(super) fn element_step(
    element: &Kind,
    (coll, owner): (&str, &str),
    ctx: Option<&WithCtx>,
    root: &Root,
) -> Result<Step, Error> {
    match element {
        Kind::Nested { ty, bytes } => {
            if *bytes == 0 {
                return Err(Error::Refused(format!(
                    "collection element `{ty}` is zero bytes. Give it a nonzero width"
                )));
            }
            let p = path(ty);
            let len = int(*bytes);
            Ok(Step::Fixed {
                len: *bytes,
                read: quote!(__r.read(#len, <#p as #root::Layout>::decode_slice)?),
                write: quote! { <#p as #root::Layout>::encode_into(__e, out)?; },
            })
        }
        Kind::Scalar(s) => {
            let width = (s.bits() / 8) as usize;
            if width == 0 {
                return Err(Error::Refused(format!(
                    "collection element {s:?} is narrower than a byte. Use a whole-byte type"
                )));
            }
            let ty = scalar_ty(*s);
            let order = quote!(<__O as #root::__private::ByteOrder>);
            Ok(Step::Fixed {
                len: width,
                read: quote!(#order::read::<#ty>(__r.array()?)),
                write: quote! { out.push(&#order::write(*__e))?; },
            })
        }
        Kind::Var { .. } | Kind::Msg { .. } | Kind::Text { .. } => {
            let what = match element {
                Kind::Var { ty } | Kind::Msg { ty, .. } => ty.as_str(),
                _ => coll,
            };
            Ok(Step::Discovered {
                read: discovered_read(element, (what, owner), ctx, root)?,
                write: value_write((coll, owner), element, quote!(__e), quote!(__e), ctx, root)?,
                what: String::from(what),
            })
        }
        other => Err(Error::Refused(format!("unsupported collection element {other:?}"))),
    }
}

impl Walk<'_> {
    pub(super) fn repeat(
        &mut self,
        item: &mut Item<'_>,
        own: Own<'_>,
        seg: &Segment,
    ) -> Result<(), Error> {
        let Prelude { err, some, none, vec, boxed, .. } = self.root.prelude();
        let (root, owner) = (self.root, self.owner);
        let Segment::Repeat { name: coll, element, count, at, from, collection, doc, when, .. } =
            seg
        else {
            unreachable!("just matched")
        };
        if collection.borrows() {
            return self.borrowed(item, own, seg);
        }
        // An optional collection is read and written in place of the field, inside its test.
        let outer = own;
        let (own, outer_parse, outer_bytes) = match when {
            Some(_) => (
                own.bound(),
                core::mem::take(&mut self.parse_steps),
                core::mem::take(&mut self.byte_steps),
            ),
            None => (own, TokenStream::new(), TokenStream::new()),
        };
        let prefix = Prefix::of_count(count);
        item.hold(super::refuse::held_refusal(element, owner, root));
        let coll_ident = ident(coll);
        let elem_ty = kind_ty(element, root);
        let (coll_ty, coll_val) = match collection {
            Collection::Boxed => {
                (quote!(#boxed<[#elem_ty]>), quote!(#coll_ident.into_boxed_slice()))
            }
            _ => (quote!(#vec<#elem_ty>), quote!(#coll_ident)),
        };
        let d = doc_attr(doc);
        let within = when.is_some().then(|| coll_ty.clone());
        let (coll_ty, coll_val, inner_val) = match when {
            Some(_) => {
                let option = root.prelude().option;
                (quote!(#option<#coll_ty>), quote!(#coll_ident), coll_val)
            }
            None => (coll_ty, coll_val.clone(), coll_val),
        };
        self.public_fields.extend(quote! { #d pub #coll_ident: #coll_ty, });
        self.binds.push(Bind { name: coll_ident.clone(), ty: coll_ty, value: coll_val, within });

        let ctx = self.with_ctx(element, coll, own)?;
        let step = element_step(element, (coll, owner), ctx.as_ref(), root)?;

        let each = match &step {
            Step::Fixed { len, .. } => Some(*len as u64 * 8),
            Step::Discovered { .. } => None,
        };
        let gate = when.as_ref().map(|when| self.presence_rows(when, coll));
        if let Some(p) = prefix {
            let name = p.row_name(coll);
            let mut row = p.row(&name);
            if let Some(gate) = &gate {
                row = row.when(gate.clone());
            }
            self.rows.push(row);
            self.rows.advance(Some(p.repr.bits()));
        }
        let mut row =
            Row::new(coll, span_of_count(count, each, coll)).decoded_by(deferred_type(element));
        if let Some(at) = at {
            row = row.seek(at);
        }
        if let Some(gate) = gate {
            row = row.when(gate);
        }
        self.rows.push(row);

        let mut stamp = TokenStream::new();
        if let Some(at) = at {
            let here = self.here_from(*from);
            stamp = self.stamp_or_agree(own, coll, (SlotOf::Position, false), at, here, None)?;
        }
        let empty = quote! { let mut __v: #vec<#elem_ty> = #vec::new(); };
        let read_n = |n: TokenStream| {
            let one = step.read_one(true);
            let room = step.room();
            quote! {
                #n
                let mut __v: #vec<#elem_ty> = #vec::with_capacity(__n.min(#room));
                for _ in 0..__n {
                    #one
                    __v.push(__e);
                }
                __v
            }
        };

        let elements = match count {
            Count::Field { by, cap } => read_n(self.env.size_n(owner, "#[count]", by, *cap)?),
            Count::Prefix { .. } => {
                let n = prefix.expect("a prefix count").read(coll, root);
                read_n(quote! { let __n = #n; })
            }
            Count::Strided { by, cap, stride } => {
                let Step::Fixed { read, .. } = &step else {
                    return Err(Error::Refused(format!(
                        "{owner}: collection `{coll}` has a stride, but its elements are self-delimiting. \
                         Use a count without a stride"
                    )));
                };
                let elem_len = element_width(element, root);
                let n = self.env.size_n(owner, "#[count]", by, *cap)?;
                let sfield = blamed(stride, coll);
                let stride = self.env.size(owner, "#[stride]", stride)?;
                quote! {
                    #n
                    let __stride = #stride;
                    if __stride < #elem_len {
                        return #err(__r.malformed(#sfield));
                    }
                    let mut __v: #vec<#elem_ty> = #vec::with_capacity(__n.min(__r.room(__stride)));
                    for _ in 0..__n {
                        let __window = __r.open(__stride, #sfield)?;
                        let __e = #read;
                        __r.skip(__r.remaining())?;
                        __r.close(__window)?;
                        __v.push(__e);
                    }
                    __v
                }
            }
            Count::Window(Len::Until { terminator }) => {
                let t = Literal::u8_unsuffixed(*terminator);
                let one = step.read_one(false);
                // Test for the terminator before each element. It is not an element.
                quote! {
                    #empty
                    while !__r.eat(#t)? {
                        #one
                        __v.push(__e);
                    }
                    __v
                }
            }
            Count::Window(len) => {
                let bound = match prefix {
                    Some(p) => {
                        let n = p.read(coll, root);
                        quote! { let __n = #n; }
                    }
                    None => self.window_len(len, "collection", coll)?,
                };
                let one = step.read_one(false);
                let stated = matches!(len, Len::Field { .. } | Len::Prefix { .. });
                let window = windowed(
                    coll,
                    stated,
                    quote! {
                        #empty
                        while !__r.is_empty() {
                            #one
                            __v.push(__e);
                        }
                    },
                );
                quote! {
                    #bound
                    #window
                    __v
                }
            }
            Count::Terminated { mask } => {
                let mask_lit = Literal::u8_unsuffixed(*mask);
                let one = step.read_one(false);
                // Test the mask before the read moves the cursor past it.
                quote! {
                    #empty
                    loop {
                        let __last = __r.peek()? & #mask_lit == #mask_lit;
                        #one
                        __v.push(__e);
                        if __last {
                            break;
                        }
                    }
                    __v
                }
            }
            Count::Fill { cap } => match &step {
                Step::Fixed { len, .. } => {
                    let n = if *len == 1 {
                        quote! { let __n = __r.remaining(); }
                    } else {
                        let elem_len = int(*len);
                        quote! { let __n = __r.whole(#elem_len, #coll)?; }
                    };
                    let bound = super::cursor::cap_guard(*cap, coll, root);
                    read_n(quote! { #n #bound })
                }
                Step::Discovered { .. } => {
                    let one = step.read_one(false);
                    let bound = cap.map(|c| {
                        let c = int(c);
                        quote! {
                            if __v.len() == #c {
                                return #err(__r.malformed(#coll));
                            }
                        }
                    });
                    quote! {
                        #empty
                        while !__r.is_empty() {
                            #bound
                            #one
                            __v.push(__e);
                        }
                        __v
                    }
                }
            },
        };
        self.parse_steps.extend(quote! { let #coll_ident = { #elements }; });

        let held = own.by_ref(coll);
        let plain = own.get(coll);
        let len = quote!(#plain.len());
        let start = format_ident!("__start_{}", coll);
        let last = format_ident!("__last_{}", coll);
        let mut each = TokenStream::new();
        if matches!(count, Count::Window(_) | Count::Terminated { .. } | Count::Fill { .. })
            && matches!(step, Step::Discovered { .. })
        {
            each.extend(quote! {
                if out.len() == __elem {
                    return #err(#root::EncodeError::Empty { field: #coll });
                }
            });
        }
        let (before, after) = match count {
            Count::Prefix { .. } => {
                let p = prefix.expect("a prefix count");
                (p.write(coll, len.clone(), root), quote!())
            }
            Count::Window(Len::Prefix { .. }) => {
                prefix.expect("a prefix length").reserve(coll, root)
            }
            Count::Window(Len::Field { by, cap, .. }) => (
                quote! { let #start = out.len(); },
                self.stamp_or_agree(
                    own,
                    coll,
                    (SlotOf::Length, false),
                    by,
                    quote!(out.since(#start).len()),
                    *cap,
                )?,
            ),
            Count::Field { by, .. } | Count::Strided { by, .. } => {
                let mut checks = TokenStream::new();
                let counts = |d: &Derived| matches!(d, Derived::Count { of, .. } if of == coll);
                if !self.writes(counts) {
                    checks.extend(self.agree(own, coll, len.clone(), by)?);
                }
                if let Count::Strided { stride, .. } = count {
                    let widths = |d: &Derived| matches!(d, Derived::Stride { elem, by } if elem == element && by == stride);
                    if !self.writes(widths) {
                        let width = element_width(element, root);
                        checks.extend(self.agree(own, coll, width, stride)?);
                    }
                }
                (checks, quote!())
            }
            Count::Window(Len::Bytes(n)) => {
                let lit = int(*n);
                (
                    quote! { let #start = out.len(); },
                    quote! {
                        #root::EncodeError::agree(
                            #coll,
                            #root::__private::value::Wide::wide(out.since(#start).len()),
                            #lit,
                        )?;
                    },
                )
            }
            Count::Window(Len::Until { terminator }) => {
                let t = Literal::u8_unsuffixed(*terminator);
                each.extend(quote! {
                    if out.since(__elem).first() == #some(&#t) {
                        return #err(#root::EncodeError::Delimiter { field: #coll, byte: #t });
                    }
                });
                (quote!(), quote! { out.push(&[#t])?; })
            }
            // The last element sets the mask, and every element before it must leave the mask clear.
            Count::Terminated { mask } => {
                let m = Literal::u8_unsuffixed(*mask);
                each.extend(quote! {
                    if let #some(__prev) = #last
                        && out.since(__prev).first().is_some_and(|__b| __b & #m == #m)
                    {
                        return #err(#root::EncodeError::Delimiter { field: #coll, byte: #m });
                    }
                    #last = #some(__elem);
                });
                (
                    quote! {
                        if #plain.is_empty() {
                            return #err(#root::EncodeError::Empty { field: #coll });
                        }
                        let mut #last = #none;
                    },
                    quote! {
                        if let #some(__prev) = #last {
                            let [__b] = out.slot(#root::Mark::<1>::at(__prev))?;
                            *__b |= #m;
                        }
                    },
                )
            }
            Count::Fill { cap: Some(cap) } => {
                let lit = int(*cap);
                (quote! { #root::EncodeError::cap(#coll, #len, #lit)?; }, quote!())
            }
            _ => (quote!(), quote!()),
        };
        let write_one = step.write_one();
        // A window is a stream of its own, which starts where the elements do.
        let (window, write_one) = match count {
            Count::Window(_) if super::mentions(&write_one, "__stream") => {
                let window = format_ident!("__window_{}", coll);
                (
                    quote! { let #window = out.len(); },
                    super::placed::in_window(write_one, quote!(#window)),
                )
            }
            _ => (quote!(), write_one),
        };
        self.byte_steps.extend(quote! {
            #stamp
            #before
            #window
            for __e in #held {
                let __elem = out.len();
                #write_one
                #each
            }
            #after
        });
        if let Some(when) = when {
            let (parse, bytes) = (
                core::mem::replace(&mut self.parse_steps, outer_parse),
                core::mem::replace(&mut self.byte_steps, outer_bytes),
            );
            let Prelude { some, none, .. } = root.prelude();
            let present = self.presence_read(when, coll)?;
            self.parse_steps.extend(quote! {
                let #coll_ident = if #present {
                    #parse
                    #some(#inner_val)
                } else {
                    #none
                };
            });
            self.optional_write(outer, when, (coll, quote!(#coll_ident)), bytes)?;
        }
        Ok(())
    }
}

impl Walk<'_> {
    /// A `&'a [u8]` or `&'a [u8; N]` run: a view of the input, written back in one piece.
    fn borrowed(&mut self, item: &mut Item<'_>, own: Own<'_>, seg: &Segment) -> Result<(), Error> {
        let Prelude { u8, .. } = self.root.prelude();
        let (root, owner) = (self.root, self.owner);
        let Segment::Repeat { name: coll, count, at, from, collection, doc, .. } = seg else {
            unreachable!("just matched")
        };
        let Some(lifetime) = item.lifetime else {
            return Err(Error::Refused(format!(
                "{owner}: `{coll}` borrows the input, and only a message with a lifetime can"
            )));
        };
        let lifetime = syn::Lifetime::new(&format!("'{lifetime}"), proc_macro2::Span::call_site());
        let coll_ident = ident(coll);
        let array = match (collection, count) {
            (Collection::BorrowedArray, Count::Window(Len::Bytes(n))) => Some(int(*n)),
            _ => None,
        };
        let coll_ty = match &array {
            Some(n) => quote!(&#lifetime [#u8; #n]),
            None => quote!(&#lifetime [#u8]),
        };
        let d = doc_attr(doc);
        self.public_fields.extend(quote! { #d pub #coll_ident: #coll_ty, });
        self.binds.push(Bind {
            name: coll_ident.clone(),
            ty: coll_ty.clone(),
            value: quote!(#coll_ident),
            within: None,
        });

        let prefix = Prefix::of_count(count);
        if let Some(p) = prefix {
            let name = p.row_name(coll);
            self.rows.push(p.row(&name));
            self.rows.advance(Some(p.repr.bits()));
        }
        let mut row = Row::new(coll, span_of_count(count, Some(8), coll));
        if let Some(at) = at {
            row = row.seek(at);
        }
        self.rows.push(row);

        let n = match count {
            Count::Field { by, cap } => self.env.size_n(owner, "#[count]", by, *cap)?,
            Count::Prefix { .. } | Count::Window(Len::Prefix { .. }) => {
                let n = prefix.expect("a prefix").read(coll, root);
                quote! { let __n = #n; }
            }
            Count::Window(len @ (Len::Field { .. } | Len::Bytes(_))) => {
                self.window_len(len, "collection", coll)?
            }
            Count::Fill { cap } => {
                let bound = super::cursor::cap_guard(*cap, coll, root);
                quote! {
                    let __n = __r.remaining();
                    #bound
                }
            }
            other => {
                return Err(Error::Refused(format!(
                    "{owner}: `{coll}` borrows {other:?} bytes. \
                     Size it by a count, a length, a fixed number of bytes, or the rest of the body"
                )));
            }
        };
        self.parse_steps.extend(match array {
            Some(_) => quote! { let #coll_ident = __r.array_ref()?; },
            None => quote! {
                let #coll_ident = {
                    #n
                    __r.take(__n)?
                };
            },
        });

        let mut stamp = TokenStream::new();
        if let Some(at) = at {
            let here = self.here_from(*from);
            stamp = self.stamp_or_agree(own, coll, (SlotOf::Position, false), at, here, None)?;
        }
        let held = own.get(coll);
        let start = format_ident!("__start_{}", coll);
        let (before, after) = match count {
            Count::Prefix { .. } | Count::Window(Len::Prefix { .. }) => {
                (prefix.expect("a prefix").write(coll, quote!(#held.len()), root), quote!())
            }
            Count::Window(Len::Field { by, cap, .. }) => (
                quote! { let #start = out.len(); },
                self.stamp_or_agree(
                    own,
                    coll,
                    (SlotOf::Length, false),
                    by,
                    quote!(out.since(#start).len()),
                    *cap,
                )?,
            ),
            Count::Field { by, .. }
                if !self.writes(|d| matches!(d, Derived::Count { of, .. } if of == coll)) =>
            {
                (self.agree(own, coll, quote!(#held.len()), by)?, quote!())
            }
            Count::Window(Len::Bytes(n)) if *collection == Collection::Borrowed => {
                let lit = int(*n);
                (
                    quote!(),
                    quote! {
                        #root::EncodeError::agree(
                            #coll,
                            #root::__private::value::Wide::wide(#held.len()),
                            #lit,
                        )?;
                    },
                )
            }
            Count::Fill { cap: Some(cap) } => {
                let lit = int(*cap);
                (quote! { #root::EncodeError::cap(#coll, #held.len(), #lit)?; }, quote!())
            }
            _ => (quote!(), quote!()),
        };
        self.byte_steps.extend(quote! {
            #stamp
            #before
            out.push(#held)?;
            #after
        });
        Ok(())
    }
}
