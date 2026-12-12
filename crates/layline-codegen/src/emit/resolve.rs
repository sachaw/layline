//! The closed world of a package: every type an item holds is one the package defines or one
//! the caller declares, so what each item can derive, how large it is and which allocating types
//! it names are known before any code is written.

use super::Module;
use quote::ToTokens;

use crate::model::split_ref;
use crate::{
    ChoiceDef, Collection, Derive, DispatchDef, Error, Field, Invalid, Item, Kind, Scalar, Segment,
};

/// The largest value, in bytes, a choice arm holds inline. A larger one is boxed, whatever its
/// kind, so the arms of a choice stay within a few words of each other.
pub const INLINE_ARM_MAX: usize = 32;

/// The traits a type can derive.
///
/// `PartialEq`, `Clone` and `Debug` are not listed: every type an item holds has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Caps {
    /// `Eq`.
    pub eq: bool,
    /// `Copy`.
    pub copy: bool,
    /// `Hash`.
    pub hash: bool,
    /// `Ord`.
    pub ord: bool,
}

impl Caps {
    /// Every trait.
    pub const ALL: Self = Self { eq: true, copy: true, hash: true, ord: true };

    /// No trait.
    pub const NONE: Self = Self { eq: false, copy: false, hash: false, ord: false };

    /// The traits both have.
    #[must_use]
    pub const fn meet(self, other: Self) -> Self {
        Self {
            eq: self.eq && other.eq,
            copy: self.copy && other.copy,
            hash: self.hash && other.hash,
            ord: self.ord && other.ord,
        }
    }

    /// These traits without `Copy`.
    #[must_use]
    pub const fn owned(self) -> Self {
        Self { copy: false, ..self }
    }

    /// These traits with `Eq` set to `eq`.
    #[must_use]
    pub const fn with_eq(self, eq: bool) -> Self {
        Self { eq, ..self }
    }

    fn has(self, derive: &str) -> Option<bool> {
        match derive {
            "Eq" => Some(self.eq),
            "Copy" => Some(self.copy),
            "Hash" => Some(self.hash),
            "Ord" => Some(self.ord),
            _ => None,
        }
    }
}

/// A type the items hold that the package does not define.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Extern {
    /// The path, as the items name it.
    pub path: String,
    /// The traits it implements.
    pub caps: Caps,
    /// An upper bound on its size in memory, in bytes, if one is known.
    pub inline_bytes: Option<usize>,
}

impl Extern {
    /// A type at `path` that implements none of [`Caps`] and has no known size.
    #[must_use]
    pub fn new(path: &str) -> Self {
        Self { path: String::from(path), caps: Caps::NONE, inline_bytes: None }
    }

    /// Sets [`caps`](Self::caps).
    #[must_use]
    pub fn with_caps(self, caps: Caps) -> Self {
        Self { caps, ..self }
    }

    /// Sets [`inline_bytes`](Self::inline_bytes).
    #[must_use]
    pub fn with_inline_bytes(self, bytes: usize) -> Self {
        Self { inline_bytes: Some(bytes), ..self }
    }
}

/// What a type path names.
#[derive(Clone, Copy)]
enum TyRef<'m> {
    /// The item at this index of the world.
    Def(usize),
    Extern(&'m Extern),
    /// A value type of the runtime, such as `layline::num::Uleb128`: a word, with every trait.
    Runtime,
    /// A lenient world knows nothing of it.
    Opaque,
}

/// One value an item holds.
struct Held<'m> {
    name: &'m str,
    ty: Ty,
    collection: Option<Collection>,
    optional: bool,
    /// The arm that holds it.
    arm: Option<usize>,
    /// The message's place among the item's [`messages`], if it is one.
    message: Option<usize>,
}

enum Ty {
    Scalar(Scalar, usize),
    Path(String, usize),
    /// `Stated<T>`: equal to every other, and `Copy` as `T` is.
    Stated(Scalar),
    Text,
    /// `&[u8]`, or a body of a type the model does not describe.
    Bytes,
}

/// Every item of a package, with what each path resolves to.
pub(super) struct World<'m> {
    items: Vec<(usize, &'m Item)>,
    modules: Vec<(&'m str, String)>,
    externs: &'m [Extern],
    strict: bool,
}

/// What the world knows of each item, in the world's order.
pub(super) struct Facts {
    pub(super) caps: Vec<Caps>,
    /// Whether each message an item holds is boxed for want of a size, in [`messages`] order.
    pub(super) boxed: Vec<Vec<bool>>,
    /// The values a choice boxes as too large for an arm, each by its arm and field.
    pub(super) large: Vec<Vec<(usize, String)>>,
    pub(super) names: Vec<Names>,
}

/// The allocating types the source of an item names: those the item holds.
#[derive(Clone, Copy, Default)]
pub(super) struct Names {
    pub(super) boxed: bool,
    pub(super) string: bool,
    pub(super) vec: bool,
}

impl Names {
    pub(super) const fn join(self, other: Self) -> Self {
        Self {
            boxed: self.boxed || other.boxed,
            string: self.string || other.string,
            vec: self.vec || other.vec,
        }
    }
}

fn name_of(item: &Item) -> Option<&str> {
    match item {
        Item::Enum(e) => Some(&e.name),
        Item::Layout(l) => Some(&l.name),
        Item::Choice(c) => Some(&c.name),
        Item::Dispatch(d) => Some(&d.name),
        Item::Message(m) => Some(&m.name),
        Item::Verbatim(_) => None,
    }
}

/// The bodies of an item: a message's segments, or each arm's.
fn bodies(item: &Item) -> Vec<&[Segment]> {
    match item {
        Item::Message(m) => vec![&m.segments[..], &m.tail[..]],
        Item::Choice(c) => c.arms.iter().map(|arm| &arm.body[..]).collect(),
        _ => Vec::new(),
    }
}

/// The messages an item holds, in the order [`held`] numbers them.
pub(super) fn messages(item: &mut Item) -> Vec<&mut Kind> {
    let bodies: Vec<&mut Vec<Segment>> = match item {
        Item::Message(m) => vec![&mut m.segments, &mut m.tail],
        Item::Choice(c) => c.arms.iter_mut().map(|arm| &mut arm.body).collect(),
        _ => Vec::new(),
    };
    bodies
        .into_iter()
        .flatten()
        .flat_map(|segment| -> Vec<&mut Kind> {
            match segment {
                Segment::Block(fields) => fields.iter_mut().map(|f| &mut f.kind).collect(),
                Segment::Value { kind, .. }
                | Segment::Placed { kind, .. }
                | Segment::Repeat { element: kind, .. }
                | Segment::Opt { field: Field { kind, .. }, .. } => vec![kind],
                _ => Vec::new(),
            }
        })
        .filter(|kind| matches!(kind, Kind::Msg { .. }))
        .collect()
}

fn held_kind(kind: &Kind, stated: bool) -> Ty {
    match kind {
        Kind::Scalar(s) if stated => Ty::Stated(*s),
        Kind::Scalar(s) | Kind::Checksum { repr: s, .. } => Ty::Scalar(*s, 1),
        Kind::Array(s, dims) => Ty::Scalar(*s, dims.iter().product()),
        Kind::Codec { ty, .. } | Kind::Nested { ty, .. } | Kind::Var { ty } => {
            Ty::Path(ty.clone(), 1)
        }
        Kind::NestedArray { ty, len, .. } => Ty::Path(ty.clone(), *len),
        Kind::Msg { ty, .. } => Ty::Path(ty.clone(), 1),
        Kind::Text { .. } => Ty::Text,
    }
}

/// Everything `item` holds.
fn held<'m>(item: &'m Item) -> Vec<Held<'m>> {
    let plain =
        |name, ty| Held { name, ty, collection: None, optional: false, arm: None, message: None };
    let mut out = Vec::new();
    let mut message = 0;
    let mut hold = |(name, kind): (&'m str, &Kind),
                    stated: bool,
                    collection: Option<Collection>,
                    optional: bool,
                    arm: Option<usize>| {
        let is_message = matches!(kind, Kind::Msg { .. });
        let held = Held {
            name,
            ty: held_kind(kind, stated),
            collection,
            optional,
            arm,
            message: is_message.then_some(message),
        };
        message += usize::from(is_message);
        held
    };
    let in_arms = matches!(item, Item::Choice(_));
    for (at, segments) in bodies(item).into_iter().enumerate() {
        let arm = in_arms.then_some(at);
        for segment in segments {
            match segment {
                Segment::Block(fields) => {
                    out.extend(
                        fields.iter().map(|f| hold((&f.name, &f.kind), f.stated, None, false, arm)),
                    );
                }
                Segment::Value { name, kind, .. } => {
                    out.push(hold((name, kind), false, None, false, arm));
                }
                Segment::Placed { name, kind, absent, .. } => {
                    out.push(hold((name, kind), false, None, absent.is_some(), arm));
                }
                Segment::Repeat { name, element, collection, when, .. } => {
                    out.push(match collection {
                        Collection::Borrowed | Collection::BorrowedArray => {
                            Held { arm, ..plain(name, Ty::Bytes) }
                        }
                        _ => hold((name, element), false, Some(*collection), when.is_some(), arm),
                    });
                }
                Segment::Opt { field, .. } => {
                    let of = (field.name.as_str(), &field.kind);
                    out.push(hold(of, field.stated, None, !field.stated, arm));
                }
                Segment::Switch { name, choice, .. } => {
                    out.push(Held { arm, ..plain(name, Ty::Path(choice.clone(), 1)) });
                }
                Segment::Checksum { name, repr, .. } => {
                    out.push(Held { arm, ..plain(name, Ty::Scalar(*repr, 1)) });
                }
                Segment::Valid { .. } => {}
            }
        }
    }
    match item {
        Item::Enum(e) => out.push(plain(&e.name, Ty::Scalar(e.repr, 2))),
        Item::Layout(l) => {
            out.extend(l.fields.iter().map(|f| plain(&f.name, held_kind(&f.kind, false))));
        }
        Item::Choice(ChoiceDef { arms, other: Some(other), other_bytes, .. }) => out.push(Held {
            collection: other_bytes.is_none().then_some(Collection::Vec),
            arm: Some(arms.len()),
            ..plain(other, Ty::Scalar(Scalar::U(8), other_bytes.unwrap_or(1)))
        }),
        Item::Dispatch(DispatchDef { arms, id, other_body, .. }) => {
            out.extend(arms.iter().enumerate().map(|(at, arm)| Held {
                arm: Some(at),
                ..plain(&arm.name, Ty::Path(arm.ty.clone(), 1))
            }));
            let other = Some(arms.len());
            out.push(Held { arm: other, ..plain("id", Ty::Scalar(*id, 1)) });
            out.push(match other_body {
                Some(_) => Held { arm: other, ..plain("body", Ty::Bytes) },
                None => Held {
                    collection: Some(Collection::Vec),
                    arm: other,
                    ..plain("body", Ty::Scalar(Scalar::U(8), 1))
                },
            });
        }
        _ => {}
    }
    out
}

fn scalar_caps(s: Scalar) -> Caps {
    match s {
        Scalar::F32 | Scalar::F64 => Caps { copy: true, ..Caps::NONE },
        _ => Caps::ALL,
    }
}

fn scalar_bytes(s: Scalar) -> usize {
    (s.bits() as usize).div_ceil(8).next_power_of_two()
}

const WORD: usize = 8;

/// An upper bound on the alignment of a type `bytes` long, which divides its size.
fn align_bound(bytes: usize) -> usize {
    1 << bytes.max(1).trailing_zeros().min(4)
}

impl<'m> World<'m> {
    pub(super) fn new(
        modules: &'m [(String, Module)],
        externs: &'m [Extern],
        strict: bool,
    ) -> Self {
        let items = modules
            .iter()
            .enumerate()
            .flat_map(|(at, (_, module))| module.items.iter().map(move |item| (at, item)))
            .collect();
        let modules = modules
            .iter()
            .map(|(name, module)| {
                (name.as_str(), spelled(&module.root.to_token_stream().to_string()))
            })
            .collect();
        Self { items, modules, externs, strict }
    }

    /// What `path` names, as an item of module `from` writes it.
    fn resolve(&self, path: &str, from: usize, owner: &str) -> Result<TyRef<'m>, Error> {
        if let Some(e) = self.externs.iter().find(|e| e.path == path) {
            return Ok(TyRef::Extern(e));
        }
        let bare = spelled(path.split('<').next().unwrap_or(path));
        if bare.strip_prefix(&self.modules[from].1).is_some_and(|rest| rest.starts_with("::")) {
            return Ok(TyRef::Runtime);
        }
        let mut segments = bare.rsplit("::");
        let name = match segments.next() {
            Some("Self") => owner,
            Some(name) => name,
            None => &bare,
        };
        let module = segments.next();
        let named = |want: Option<usize>| {
            self.items.iter().position(|(at, item)| {
                name_of(item) == Some(name) && want.is_none_or(|want| want == *at)
            })
        };
        let qualified = module.and_then(|m| self.modules.iter().position(|(have, _)| *have == m));
        let found = match qualified {
            Some(at) => named(Some(at)),
            None => named(Some(from)).or_else(|| named(None)),
        };
        match found {
            Some(at) => Ok(TyRef::Def(at)),
            None if self.strict => Err(Error::Invalid(
                String::from(owner),
                Invalid::Other(format!(
                    "`{path}` is neither an item of the package nor a declared type. \
                     Add the item, or declare `Extern::new(\"{path}\")` with what it implements"
                )),
            )),
            None => Ok(TyRef::Opaque),
        }
    }

    fn owner(&self, at: usize) -> (usize, &'m str) {
        let (module, item) = self.items[at];
        (module, name_of(item).unwrap_or_default())
    }

    /// An upper bound on the size in memory of item `at`, or `None` where it is not known: the
    /// item is on the path being measured, or holds a type of unknown size. Measuring decides
    /// what the item boxes: a message of unknown size as `boxed`, in [`messages`] order, and a
    /// value too large for a choice arm as `large`, in [`held`] order.
    fn size(
        &self,
        at: usize,
        sizes: &mut [Option<Option<usize>>],
        open: &mut Vec<usize>,
        (boxed, large): (&mut [Vec<bool>], &mut [Vec<bool>]),
    ) -> Result<Option<usize>, Error> {
        if let Some(known) = sizes[at] {
            return Ok(known);
        }
        if open.contains(&at) {
            return Ok(None);
        }
        open.push(at);
        let (module, owner) = self.owner(at);
        let item = self.items[at].1;
        // The fields of a fixed type pack, and any other value takes whole words.
        let packed = matches!(item, Item::Enum(_) | Item::Layout(_));
        let in_choice = matches!(item, Item::Choice(_));
        let mut align = 1;
        // One total for a struct, and one for each arm of an enum.
        let mut totals: Vec<Option<usize>> = vec![Some(0)];
        for (k, h) in held(item).into_iter().enumerate() {
            let inner = match &h.ty {
                Ty::Scalar(s, n) => Some(scalar_bytes(*s) * n),
                Ty::Stated(s) => Some(scalar_bytes(*s)),
                Ty::Text => Some(3 * WORD),
                Ty::Bytes => Some(2 * WORD),
                Ty::Path(path, n) => match self.resolve(path, module, owner)? {
                    TyRef::Def(to) => {
                        self.size(to, sizes, open, (boxed, large))?.map(|bytes| bytes * n)
                    }
                    TyRef::Extern(e) => e.inline_bytes.map(|bytes| bytes * n),
                    TyRef::Runtime => Some(WORD * n),
                    TyRef::Opaque => None,
                },
            };
            let inner = match h.message {
                Some(i) if h.collection.is_none() => {
                    boxed[at][i] = inner.is_none();
                    if boxed[at][i] { Some(WORD) } else { inner }
                }
                _ => inner,
            };
            let bytes = if h.collection.is_some() { Some(3 * WORD) } else { inner };
            let slot = if packed {
                align = align.max(match h.ty {
                    Ty::Scalar(s, _) | Ty::Stated(s) => scalar_bytes(s),
                    _ => bytes.map_or(1, align_bound),
                });
                bytes
            } else {
                // A box holds the value itself, inside an `Option` of it.
                large[at][k] = in_choice && bytes.is_some_and(|bytes| bytes > INLINE_ARM_MAX);
                let bytes = if large[at][k] { Some(WORD) } else { bytes };
                bytes.map(|b| b.next_multiple_of(WORD) + if h.optional { WORD } else { 0 })
            };
            let group = h.arm.unwrap_or(0);
            totals.resize(totals.len().max(group + 1), Some(0));
            totals[group] = totals[group].zip(slot).map(|(a, b)| a + b);
        }
        open.pop();
        let tag = match item {
            Item::Choice(_) | Item::Dispatch(_) => WORD,
            _ => 0,
        };
        let bound = totals
            .into_iter()
            .try_fold(0, |most, total| total.map(|total| most.max(total)))
            .map(|widest| widest.next_multiple_of(align) + tag);
        // A size cut short by an item still being measured is not the item's own.
        if bound.is_some() || open.is_empty() {
            sizes[at] = Some(bound);
        }
        Ok(bound)
    }

    fn caps_of(
        &self,
        at: usize,
        caps: &[Caps],
        (boxed, large): (&[Vec<bool>], &[Vec<bool>]),
    ) -> Result<Caps, Error> {
        let (module, owner) = self.owner(at);
        held(self.items[at].1).iter().zip(&large[at]).try_fold(Caps::ALL, |all, (h, large)| {
            let own = match &h.ty {
                Ty::Scalar(s, _) => scalar_caps(*s),
                Ty::Stated(s) => Caps { copy: scalar_caps(*s).copy, ..Caps::ALL },
                Ty::Text => Caps::ALL.owned(),
                Ty::Bytes => Caps::ALL,
                Ty::Path(path, _) => match self.resolve(path, module, owner)? {
                    TyRef::Def(to) => caps[to],
                    TyRef::Extern(e) => e.caps,
                    TyRef::Runtime => Caps::ALL,
                    TyRef::Opaque => Caps::NONE,
                },
            };
            let indirect =
                h.collection.is_some() || h.message.is_some_and(|i| boxed[at][i]) || *large;
            Ok(all.meet(if indirect { own.owned() } else { own }))
        })
    }

    /// The allocating types item `at` holds. A boxed slice is collected in a `Vec`.
    fn names_of(&self, at: usize, (boxed, large): (&[Vec<bool>], &[Vec<bool>])) -> Names {
        held(self.items[at].1).iter().zip(&large[at]).fold(Names::default(), |names, (h, large)| {
            names.join(Names {
                boxed: h.collection == Some(Collection::Boxed)
                    || h.message.is_some_and(|i| boxed[at][i])
                    || *large,
                string: matches!(h.ty, Ty::Text),
                vec: h.collection.is_some(),
            })
        })
    }

    /// Refuse a reference into a nested layout of the package that names no field of it.
    fn nested_fields(&self, at: usize) -> Result<(), Error> {
        let (module, owner) = self.owner(at);
        for segments in bodies(self.items[at].1) {
            let exprs = crate::walk::expressions(segments);
            let read = exprs.iter().map(|(e, _)| e).chain(crate::walk::arguments(segments));
            for name in read.flat_map(|e| e.names()) {
                let (outer, Some(inner)) = split_ref(name) else { continue };
                let nested = segments.iter().find_map(|segment| match segment {
                    Segment::Block(fields) => fields.iter().find_map(|f| match &f.kind {
                        Kind::Nested { ty, .. } if f.name == outer => Some(ty),
                        _ => None,
                    }),
                    _ => None,
                });
                let Some(ty) = nested else { continue };
                let TyRef::Def(to) = self.resolve(ty, module, owner)? else { continue };
                let Item::Layout(layout) = self.items[to].1 else { continue };
                let Some(field) = layout.fields.iter().find(|f| f.name == inner) else {
                    return Err(Error::Invalid(
                        String::from(owner),
                        Invalid::Other(format!(
                            "`{outer}.{inner}` names no field of nested layout `{ty}`. \
                             Check the spelling"
                        )),
                    ));
                };
                if !matches!(field.kind, Kind::Scalar(_) | Kind::Codec { .. }) {
                    return Err(Error::Invalid(
                        String::from(owner),
                        Invalid::Other(format!(
                            "`{outer}.{inner}` is {}. Name an integer, `bool` or real field of `{ty}`",
                            field.kind.describe(),
                        )),
                    ));
                }
            }
        }
        Ok(())
    }

    /// The facts of every item.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a path a strict world cannot resolve, or a reference into a nested
    /// layout that names no field of it.
    pub(super) fn facts(&self) -> Result<Facts, Error> {
        let n = self.items.len();
        let (mut boxed, mut large): (Vec<_>, Vec<_>) = self
            .items
            .iter()
            .map(|(_, item)| {
                let held = held(item);
                let messages = held.iter().filter(|h| h.message.is_some()).count();
                (vec![false; messages], vec![false; held.len()])
            })
            .unzip();
        let mut sizes = vec![None; n];
        for at in 0..n {
            self.nested_fields(at)?;
            self.size(at, &mut sizes, &mut Vec::new(), (&mut boxed, &mut large))?;
        }
        // The greatest fixpoint: a cycle of items derives what nothing on it rules out.
        let mut caps = vec![Caps::ALL; n];
        loop {
            let mut changed = false;
            for at in 0..n {
                let now = self.caps_of(at, &caps, (&boxed, &large))?;
                changed |= now != caps[at];
                caps[at] = now;
            }
            if !changed {
                let names = (0..n).map(|at| self.names_of(at, (&boxed, &large))).collect();
                let large = (self.items.iter().zip(&large))
                    .map(|((_, item), large)| {
                        (held(item).iter().zip(large))
                            .filter(|(_, large)| **large)
                            .filter_map(|(h, _)| Some((h.arm?, String::from(h.name))))
                            .collect()
                    })
                    .collect();
                return Ok(Facts { caps, boxed, large, names });
            }
        }
    }
}

/// A path as written without spaces or a leading `::`.
fn spelled(path: &str) -> String {
    path.replace(' ', "").trim_start_matches("::").to_owned()
}

/// Refuse a derive the item's fields cannot have.
///
/// # Errors
///
/// [`Error::Invalid`], naming the item and the derive.
pub(super) fn derivable(name: &str, derives: &[&Derive], caps: Caps) -> Result<(), Error> {
    for derive in derives {
        let last = derive.path.rsplit("::").next().unwrap_or_default().trim();
        if caps.has(last) == Some(false) {
            return Err(Error::Invalid(
                String::from(name),
                Invalid::Other(format!(
                    "`{}` is derived, and a type `{name}` holds is not `{last}`. \
                     Drop the derive, or declare what the type implements",
                    derive.path
                )),
            ));
        }
    }
    Ok(())
}
