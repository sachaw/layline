//! A record at an offset read from an earlier field, optionally absent, optionally in a window of
//! its own.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use super::body::{Bind, Item, Own, Walk};
use super::cursor::{seek_to, windowed, windowed_padded, write_padding};
use super::eval::blamed;

use super::repeat::element_step;
use super::table::{Row, deferred_type, span_of_kind, span_of_len};
use crate::root::Prelude;
use crate::walk::tokens::{ident, int};
use crate::walk::{SlotOf, doc_attr, kind_ty, row};
use crate::{Absence, Error, Expr, Len, Segment};

/// `write`, the bytes of a record in a window that starts at `out.len() == #start`: a stream of
/// its own, so a record it places from the stream counts from the window's first byte.
pub(super) fn in_window(write: TokenStream, start: TokenStream) -> TokenStream {
    super::substitute(write, "__stream", &start)
}

impl Walk<'_> {
    pub(super) fn placed(
        &mut self,
        item: &mut Item<'_>,
        own: Own<'_>,
        seg: &Segment,
        last: bool,
    ) -> Result<(), Error> {
        let Prelude { some, none, option, err, .. } = self.root.prelude();
        let (root, owner) = (self.root, self.owner);
        let Segment::Placed { name: field, kind, at, from, absent, window, doc, .. } = seg else {
            unreachable!("just matched")
        };
        let ident = ident(field);
        let inner = kind_ty(kind, root);
        let ty = if absent.is_some() { quote!(#option<#inner>) } else { inner.clone() };
        let d = doc_attr(doc);
        self.public_fields.extend(quote! { #d pub #ident: #ty, });
        let within = absent.is_some().then(|| inner.clone());
        self.binds.push(Bind { name: ident.clone(), ty, value: quote!(#ident), within });

        item.hold(super::refuse::held_refusal(kind, owner, root));
        let ctx = self.with_ctx(kind, field, own)?;
        let step = element_step(kind, (field, owner), ctx.as_ref(), root)?;
        let span = match window {
            Some(len) => span_of_len(len, field),
            None => span_of_kind(kind, field),
        };
        let mut row = Row::new(field, span).decoded_by(deferred_type(kind)).seek(at);
        if let Some(absent) = absent {
            row = row.when(match absent {
                Absence::ZeroOffset => row::Presence::Offset,
                Absence::ZeroLength { by, .. } => row::Presence::Length { by: by.clone() },
            });
        }
        self.rows.push(row);
        // A record in a window ends where the window does, however far it would read.
        let bounded = window.is_some() || matches!(absent, Some(Absence::ZeroLength { .. }));
        self.held_message(item, field, kind, last || bounded)?;

        let read = step.read_one(true);
        let parse = match (absent, window) {
            // `walk_segments` has already seeked.
            (None, None) => {
                let read = step.read();
                quote! { let #ident = #read; }
            }
            (None, Some(len)) => {
                let n = self.window_len(len, "record", field)?;
                let stated = matches!(len, Len::Field { .. });
                let window = windowed(field, stated, read);
                quote! {
                    let #ident = {
                        #n
                        #window
                        __e
                    };
                }
            }
            (Some(absent), _) => {
                let start = self.env.number(owner, "#[seek]", at)?;
                let seek = seek_to(&quote!(__start), blamed(at, field), *from);
                let (test, read) = match absent {
                    Absence::ZeroOffset => (quote!(__start), read),
                    Absence::ZeroLength { by, align } => {
                        let len = Expr::name(by);
                        let n = self.env.size_n(owner, "#[when]", &len, None)?;
                        let window = match align {
                            Some(align) => windowed_padded(by, *align, read),
                            None => windowed(by, true, read),
                        };
                        (self.env.number(owner, "#[when]", &len)?, quote!(#n #window))
                    }
                };
                quote! {
                    let #ident = {
                        let __start = #start;
                        if #test == 0 {
                            #none
                        } else {
                            #seek
                            #read
                            #some(__e)
                        }
                    };
                }
            }
        };
        self.parse_steps.extend(parse);

        let here = self.here_from(*from);
        let stamp = |of: SlotOf, by: &Expr, value: TokenStream| {
            self.stamp_or_agree(own, field, (of, true), by, value, None)
        };
        let write_one = step.write_one();
        let held = own.by_ref(field);
        let start = format_ident!("__start_{}", field);
        let written = quote!(out.since(#start).len());
        match (absent, window) {
            (None, None) => {
                let stamp = stamp(SlotOf::Position, at, here)?;
                self.byte_steps.extend(quote! {
                    #stamp
                    {
                        let __e = #held;
                        #write_one
                    }
                });
            }
            (None, Some(len)) => {
                let at_stamp = stamp(SlotOf::Position, at, here)?;
                let len_stamp = match len {
                    Len::Field { by, .. } => stamp(SlotOf::Length, by, written)?,
                    Len::Bytes(n) => {
                        let lit = int(*n);
                        quote! {
                            #root::EncodeError::agree(
                                #field,
                                #root::__private::value::Wide::wide(#written),
                                #lit,
                            )?;
                        }
                    }
                    other => {
                        return Err(Error::Refused(format!(
                            "{owner}: record `{field}` has window {other:?}. \
                             Use a fixed byte count or an earlier field"
                        )));
                    }
                };
                let write = in_window(write_one, quote!(#start));
                self.byte_steps.extend(quote! {
                    #at_stamp
                    let #start = out.len();
                    {
                        let __e = #held;
                        #write
                    }
                    #len_stamp
                });
            }
            (Some(Absence::ZeroOffset), _) => {
                let present = stamp(SlotOf::Position, at, here)?;
                let absent = stamp(SlotOf::Position, at, quote!(0i64))?;
                self.byte_steps.extend(quote! {
                    if let #some(__e) = #held {
                        #present
                        #write_one
                    } else {
                        #absent
                    }
                });
            }
            (Some(Absence::ZeroLength { by, align }), _) => {
                let pad = align.map(|align| write_padding(&quote!(#start), align));
                let len = Expr::name(by);
                let at_present = stamp(SlotOf::Position, at, here.clone())?;
                let at_absent = stamp(SlotOf::Position, at, quote!(0i64))?;
                let len_present = stamp(SlotOf::Length, &len, written)?;
                let len_absent = stamp(SlotOf::Length, &len, quote!(0i64))?;
                let write = in_window(write_one, quote!(#start));
                self.byte_steps.extend(quote! {
                    if let #some(__e) = #held {
                        #at_present
                        let #start = out.len();
                        #write
                        if out.len() == #start {
                            return #err(#root::EncodeError::Empty { field: #field });
                        }
                        #len_present
                        #pad
                    } else {
                        #at_absent
                        #len_absent
                    }
                });
            }
        }
        Ok(())
    }
}
