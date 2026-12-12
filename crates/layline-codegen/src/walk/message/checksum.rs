//! Checksums: the positions a range needs, the decode check, and the encode stamp.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use super::body::{Bind, Item, Own, Walk};
use super::patch::{Slot, SlotWrite, derived_value, fill_reserved};
use super::table::Row;
use crate::root::Prelude;
use crate::walk::tokens::{ident, int};
use crate::walk::{
    SlotOf, back_patched, block_decode, block_encode, doc_attr, hidden_block, row, scalar_ty,
};
use crate::{CoverFrom, CoverTo, Coverage, Error, Field, Kind, Root, Segment};

impl Coverage {
    /// Whether the range ends after the checksum field's own bytes start.
    ///
    /// `order` gives a name's position in wire order.
    fn runs_past(&self, field: &str, order: impl Fn(&str) -> Option<usize>) -> bool {
        let Some(ck) = order(field) else { return false };
        match &self.to {
            CoverTo::Here => false,
            CoverTo::Before(f) => order(f).is_some_and(|i| i > ck),
            CoverTo::After(f) => order(f).is_some_and(|i| i >= ck),
        }
    }

    /// Whether the range skips the checksum field's own bytes.
    ///
    /// `order` gives a name's position in wire order.
    pub(crate) fn excises(
        &self,
        field: &str,
        order: impl Fn(&str) -> Option<usize> + Copy,
    ) -> bool {
        let Some(ck) = order(field) else { return false };
        let at = |n: &str| order(n).map(|i| (i as u64, i as u64 + 1));
        self.resolve((ck as u64, ck as u64 + 1), at).is_some_and(|c| c.excises())
    }

    /// Whether the range includes a byte that a later segment still overwrites.
    ///
    /// So a range entirely before the field may still not be final when the field is reached.
    fn covers_a_later_patch(
        &self,
        field: &str,
        order: impl Fn(&str) -> Option<usize> + Copy,
        patches: &[(String, String)],
    ) -> bool {
        let Some(ck) = order(field) else { return false };
        let at = |n: &str| order(n).map(|i| (i as u64, i as u64 + 1));
        let Some(c) = self.resolve((ck as u64, ck as u64 + 1), at) else { return false };
        patches.iter().any(|(slot, filler)| match (order(slot), order(filler)) {
            (Some(s), Some(g)) => c.from <= s as u64 && (s as u64) < c.to && g > ck,
            _ => false,
        })
    }
}

/// The local name prefixes for a range's ends, for decode or encode.
#[derive(Clone)]
struct Marks {
    at: &'static str,
    end: &'static str,
    /// This body's first byte, in the same coordinates as the range.
    start: TokenStream,
}

/// One run of covered bytes: its start, and its end unless it runs to the end.
type Run = (TokenStream, Option<TokenStream>);

impl Marks {
    fn decode() -> Self {
        Self { at: "__at_", end: "__end_", start: quote!(0) }
    }

    fn encode() -> Self {
        Self { at: "__out_", end: "__outend_", start: quote!(__base) }
    }

    fn edge_at(&self, prefix: &str, row: &str) -> TokenStream {
        let id = format_ident!("{}{}", prefix, row);
        quote!(#id)
    }

    fn from(&self, over: &Coverage) -> TokenStream {
        match &over.from {
            CoverFrom::Start => self.start.clone(),
            CoverFrom::Field(row) => self.edge_at(self.at, row),
        }
    }

    fn to(&self, over: &Coverage, here: Option<TokenStream>) -> Option<TokenStream> {
        match &over.to {
            CoverTo::Here => here,
            CoverTo::Before(row) => Some(self.edge_at(self.at, row)),
            CoverTo::After(row) => Some(self.edge_at(self.end, row)),
        }
    }

    fn runs(&self, over: &Coverage, here: Option<TokenStream>, hole: Option<Run>) -> Vec<Run> {
        let from = self.from(over);
        let to = self.to(over, here);
        match hole {
            None => vec![(from, to)],
            Some((at, past)) => vec![(from, Some(at)), (past.expect("a hole ends"), to)],
        }
    }
}

/// The runs as slices of encode's output.
fn out_slices(runs: &[Run]) -> Vec<TokenStream> {
    runs.iter()
        .map(|(from, to)| match to {
            Some(to) => quote!(out.span(#from, #to)),
            None => quote!(out.since(#from)),
        })
        .collect()
}

/// The runs as slices of decode's input: the `let`s and the names they bind.
fn body_slices(runs: &[Run], field: &str) -> (TokenStream, Vec<TokenStream>) {
    let mut lets = TokenStream::new();
    let mut names = Vec::new();
    for (i, (from, to)) in runs.iter().enumerate() {
        let name = if runs.len() == 1 {
            format_ident!("__covered")
        } else {
            format_ident!("__covered{}", i)
        };
        let span = match to {
            Some(to) => quote!(__r.span(#from, #to, #field)?),
            None => quote!(__r.span_from(#from, #field)?),
        };
        lets.extend(quote! { let #name = #span; });
        names.push(quote!(#name));
    }
    (lets, names)
}

/// The checksum over the runs: one `compute`, or `init`/`update`/`finish` across a hole.
pub(super) fn check_value(algo: &syn::Path, runs: &[TokenStream], root: &Root) -> TokenStream {
    match runs {
        [one] => quote!(<#algo as #root::Checksum>::compute(#one)),
        many => {
            let folded = many.iter().fold(
                quote!(<#algo as #root::Checksum>::init()),
                |acc, run| quote!(<#algo as #root::Checksum>::update(#acc, #run)),
            );
            quote!(<#algo as #root::Checksum>::finish(#folded))
        }
    }
}

/// Refuse a range bounded by a name with no position in this body.
fn covered(owner: &str, field: &str, over: &Coverage, places: &[&str]) -> Result<(), Error> {
    let from = match &over.from {
        CoverFrom::Start => None,
        CoverFrom::Field(row) => Some((row.as_str(), "starts at")),
    };
    let to = match &over.to {
        CoverTo::Here => None,
        CoverTo::Before(row) => Some((row.as_str(), "ends at")),
        CoverTo::After(row) => Some((row.as_str(), "runs through")),
    };
    for (row, bound) in from.into_iter().chain(to) {
        if places.contains(&row) {
            continue;
        }
        return Err(Error::Refused(format!(
            "{owner}: the range of checksum `{field}` {bound} `{row}`, which has no position of its own. \
             Name a field of this message"
        )));
    }
    Ok(())
}

/// The rows whose edges this body's checksums need.
pub(super) struct Marked<'a> {
    /// Rows whose first byte a range needs.
    pub(super) starts: Vec<&'a str>,
    /// Rows whose last byte a range needs.
    pub(super) ends: Vec<&'a str>,
}

impl<'a> Marked<'a> {
    pub(super) fn of(segments: &'a [Segment]) -> Self {
        let mut marked = Self { starts: Vec::new(), ends: Vec::new() };
        for seg in segments {
            let Segment::Checksum { name, over, .. } = seg else { continue };
            match &over.from {
                CoverFrom::Start => {}
                CoverFrom::Field(row) => marked.starts.push(row),
            }
            match &over.to {
                CoverTo::Here => {}
                CoverTo::Before(row) => marked.starts.push(row),
                CoverTo::After(row) => marked.ends.push(row),
            }
            let order = |row: &str| position_in(segments, row);
            if over.runs_past(name, order)
                || over.covers_a_later_patch(name, order, &back_patched(segments))
            {
                marked.starts.push(name);
            }
        }
        marked
    }

    /// `let __at_<name>` and `let __out_<name>`, where a range wants `name`'s first byte.
    pub(super) fn start(&self, name: &str, parse: &mut TokenStream, bytes: &mut TokenStream) {
        bind(&self.starts, ("__at_", "__out_"), name, parse, bytes);
    }

    /// `let __end_<name>` and `let __outend_<name>`, where a range wants `name`'s last byte.
    pub(super) fn end(&self, name: &str, parse: &mut TokenStream, bytes: &mut TokenStream) {
        bind(&self.ends, ("__end_", "__outend_"), name, parse, bytes);
    }
}

fn bind(
    wanted: &[&str],
    (decode, encode): (&str, &str),
    name: &str,
    parse: &mut TokenStream,
    bytes: &mut TokenStream,
) {
    if !wanted.contains(&name) {
        return;
    }
    let decode = format_ident!("{}{}", decode, name);
    let encode = format_ident!("{}{}", encode, name);
    parse.extend(quote! { let #decode = __r.at(); });
    bytes.extend(quote! { let #encode = out.len(); });
}

fn position_in(segments: &[Segment], row: &str) -> Option<usize> {
    segments.iter().flat_map(Segment::places).position(|p| p == row)
}

/// Require the algorithm's output to fit the field's type.
fn checksum_fits(algorithm: &syn::Path, ty: &TokenStream, root: &Root) -> TokenStream {
    quote! {
        const _: () = #root::__private::must::checksum_fits::<#algorithm, #ty>();
    }
}

impl Walk<'_> {
    pub(super) fn checksum(
        &mut self,
        item: &mut Item<'_>,
        segments: &[Segment],
        own: Own<'_>,
        seg: &Segment,
    ) -> Result<(), Error> {
        let Prelude { err, .. } = self.root.prelude();
        let (root, owner) = (self.root, self.owner);
        let Segment::Checksum { name: field, repr, algorithm, over, doc, position: _ } = seg else {
            unreachable!("just matched")
        };
        let ident = ident(field);
        let ty = scalar_ty(*repr);
        let bits = repr.bits();
        if bits == 0 || !bits.is_multiple_of(8) {
            return Err(Error::Refused(format!(
                "{owner}: checksum field `{field}` is {bits} bits. Use a whole-byte integer type"
            )));
        }
        let len = int((bits / 8) as usize);
        let algo: syn::Path = syn::parse_str(algorithm).map_err(|_| {
            Error::Refused(format!("{owner}: checksum `{algorithm}` is not a valid type path"))
        })?;

        let d = doc_attr(doc);
        self.public_fields.extend(quote! { #d pub #ident: #ty, });
        self.binds.push(Bind {
            name: ident.clone(),
            ty: ty.clone(),
            value: quote!(#ident),
            within: None,
        });

        let sub = format_ident!("__{}Ck{}", self.owner, item.ck_n);
        item.ck_n += 1;
        item.items.extend(hidden_block(root, &sub, &len, &self.endian, quote! { #ident: #ty, }));
        item.items.extend(checksum_fits(&algo, &ty, root));
        item.via.push(quote!(<#sub as #root::__private::Block>::ENCODE_FALLIBLE));
        let order = |row: &str| position_in(segments, row);
        let excludes_self = over.excises(field, order);
        self.rows.push(
            Row::new(field, row::Span::Fixed(bits))
                .decoded_by(Some(algorithm))
                .table(
                    &sub,
                    core::slice::from_ref(&Field::new(field, Kind::Scalar(*repr))),
                    bits,
                    item.endian,
                )
                .covers(row::CoverDef::new(field, over, excludes_self)),
        );

        covered(self.owner, field, over, &self.places)?;
        let Some((_, d)) = self.derived.iter().find(|(df, _)| df == field) else {
            return Err(Error::Refused(format!(
                "{owner}: checksum field `{field}` is missing from the derived table"
            )));
        };
        let forward = over.runs_past(field, order);
        let late = forward || over.covers_a_later_patch(field, order, &back_patched(segments));
        let decode = block_decode(root, &sub);
        let read = quote! {
            let #ident = __r.read(#len, #decode)?.#ident;
        };
        let to = format_ident!("__ck_to_{}", field);
        let verify = |runs: &[Run]| {
            let (lets, names) = body_slices(runs, field);
            let want = check_value(&algo, &names, root);
            quote! {
                {
                    #lets
                    let __want = #root::WireInt::to_i64(&#want);
                    let __got = #root::WireInt::to_i64(&#ident);
                    if __want != __got {
                        return #err(#root::ParseError::Checksum {
                            field: #field,
                            expected: __want,
                            actual: __got,
                        });
                    }
                }
            }
        };
        if forward {
            let hole = excludes_self.then(|| {
                let at = format_ident!("__at_{}", field);
                (quote!(#at), Some(quote!(#at.saturating_add(#len))))
            });
            self.parse_steps.extend(read);
            self.late_checks.extend(verify(&Marks::decode().runs(over, None, hole)));
        } else if self.in_tail {
            // Decode reads the tail before the bytes it covers, so the check waits for them.
            let runs = Marks::decode().runs(over, Some(quote!(#to)), None);
            self.parse_steps.extend(quote! {
                let #to = __r.at();
                #read
            });
            self.late_checks.extend(verify(&runs));
        } else {
            let runs = Marks::decode().runs(over, Some(quote!(#to)), None);
            let check = verify(&runs);
            self.parse_steps.extend(quote! {
                let #to = __r.at();
                #read
                #check
            });
        }

        if late {
            let mark = format_ident!("__out_{}", field);
            let bytes = block_encode(root, &sub, &[quote!(0)]);
            self.byte_steps.extend(quote! {
                out.push(&#bytes)?;
            });
            let hole =
                excludes_self.then(|| (quote!(#mark), Some(quote!(#mark.saturating_add(#len)))));
            let runs = Marks::encode().runs(over, Some(quote!(#mark)), hole);
            let value = check_value(&algo, &out_slices(&runs), root);
            let slot = Slot {
                coll: String::from(field),
                of: SlotOf::Position,
                mark,
                width_bytes: (bits / 8) as usize,
                write: SlotWrite::Check { sub: sub.clone(), ty: ty.clone() },
            };
            self.late_stamps.extend(fill_reserved(
                &slot,
                field,
                &quote!(#root::WireInt::to_i64(&#value)),
                root,
            ));
        } else {
            let n = derived_value(d, own, field, root)?;
            let bytes = block_encode(root, &sub, &[quote!(<#ty as #root::WireInt>::from_i64(#n))]);
            self.byte_steps.extend(quote! {
                out.push(&#bytes)?;
            });
        }
        Ok(())
    }
}

/// Encode's checksum over the bytes written so far, for [`patch`](super::patch).
pub(super) fn written_check(algo: &syn::Path, over: &Coverage, root: &Root) -> TokenStream {
    check_value(algo, &out_slices(&Marks::encode().runs(over, None, None)), root)
}
