//! Expressions: the one language every value-taking attribute is written in.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// A pure expression over earlier fields, parameters, constants and literals.
///
/// Counts, lengths, strides, presence conditions, switch selectors and seek offsets are all
/// expressions. The grammar, loosest-binding first, is Rust's:
///
/// | Operators | Operands |
/// |---|---|
/// | `\|\|` | conditions |
/// | `&&` | conditions |
/// | `==` `!=` `<` `<=` `>` `>=` | two integers or two reals, or two `bool`s for `==` and `!=`; not chained |
/// | `\|` | integers |
/// | `^` | integers |
/// | `&` | integers |
/// | `<<` `>>` | integers |
/// | `+` `-` | two integers or two reals |
/// | `*` `/` `%` | two integers or two reals |
/// | `as i64` `as f64` | an integer or a real |
/// | unary `!` `-` | a `bool`; an integer or a real |
/// | `if c { a } else { b }` | a condition, then two of a kind |
///
/// An operand is an integer literal (`12`, `0x0f`, `0b1010`, `1_000`), a real literal (`0.5`,
/// `276.0`, `1e-6`), a constant (a `SCREAMING_CASE` name or a path with `::`), an earlier field
/// (`n`, or `hdr.n` for a field of the nested layout `hdr`), a parameter, or a parenthesised
/// expression.
///
/// **Reals.** An `f32` or `f64` field or parameter, and a real literal, is a real. `+`, `-`, `*`,
/// `/`, `%`, unary `-` and the comparisons take two reals as they take two integers, in IEEE 754
/// `f64` as Rust computes them: a real operation always has a value, an infinity or NaN where
/// IEEE 754 gives one, and a comparison with NaN does not hold. An integer and a real do not mix,
/// as in Rust: `n as f64` makes an integer a real, and `x as i64` a real an integer, rounded
/// toward zero. `as i64` has no value for NaN, an infinity or a real outside `i64`, where Rust
/// saturates. A count, length, offset or discriminant is an integer, so a real reaches one only
/// through `as i64`; a condition may compare reals, and a parameter of type `f32` or `f64` takes
/// a real.
///
/// `if c { a } else { b }` is `a` where `c` holds and `b` where it does not, as in Rust: `b` may be
/// another `if`, and the two give the same type. It is an operand, so `if c { 1 } else { 2 } * 4`
/// scales either.
///
/// A condition is a `bool`, or the result of `&`, `|` or `^`, which holds when any bit is set.
/// `!` takes a `bool`: on an integer, Rust would flip its bits rather than test them.
///
/// Integer evaluation is in `i64` and total. An operation that overflows, divides by zero, or
/// shifts by a count outside `0..64` gives no number, and decode refuses the bytes with
/// `Malformed` rather than wrapping. `<<` is multiplication by a power of two, so a set bit
/// shifted out overflows. `/` and `%` round toward zero. `&&` and `||` short-circuit, and `if`
/// evaluates only the branch it takes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Expr {
    /// An integer literal.
    Int(i64),
    /// A real literal, as the bits of its `f64`, so that expressions compare and hash.
    Real(u64),
    /// `e as i64` or `e as f64`.
    Cast(Box<Expr>, Cast),
    /// A Rust constant, by path: `FLAG_EXT` or `proto::FLAG_EXT`.
    Const(String),
    /// An earlier field, a field of an earlier nested layout (`hdr.n`), or a parameter.
    Name(String),
    /// `!e`, on a `bool`.
    Not(Box<Expr>),
    /// `-e`.
    Neg(Box<Expr>),
    /// `a op b`.
    Binary(Op, Box<Expr>, Box<Expr>),
    /// `if c { a } else { b }`.
    If(Box<Expr>, Box<Expr>, Box<Expr>),
}

/// A binary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Op {
    /// `*`
    Mul,
    /// `/`, rounding toward zero.
    Div,
    /// `%`, with the sign of the dividend.
    Rem,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `<<`
    Shl,
    /// `>>`, rounding down.
    Shr,
    /// `&`
    BitAnd,
    /// `^`
    BitXor,
    /// `|`
    BitOr,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `&&`
    And,
    /// `||`
    Or,
}

const OPS: [(&str, Op); 18] = [
    ("<<", Op::Shl),
    (">>", Op::Shr),
    ("<=", Op::Le),
    (">=", Op::Ge),
    ("==", Op::Eq),
    ("!=", Op::Ne),
    ("&&", Op::And),
    ("||", Op::Or),
    ("*", Op::Mul),
    ("/", Op::Div),
    ("%", Op::Rem),
    ("+", Op::Add),
    ("-", Op::Sub),
    ("&", Op::BitAnd),
    ("^", Op::BitXor),
    ("|", Op::BitOr),
    ("<", Op::Lt),
    (">", Op::Gt),
];

impl Op {
    /// The operator as written.
    #[must_use]
    pub fn spelling(self) -> &'static str {
        OPS.iter().find(|(_, op)| *op == self).map_or("?", |(s, _)| s)
    }

    /// Binding strength: higher binds tighter.
    fn precedence(self) -> u8 {
        match self {
            Op::Mul | Op::Div | Op::Rem => 10,
            Op::Add | Op::Sub => 9,
            Op::Shl | Op::Shr => 8,
            Op::BitAnd => 7,
            Op::BitXor => 6,
            Op::BitOr => 5,
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => 4,
            Op::And => 3,
            Op::Or => 2,
        }
    }

    /// Whether the operator compares two operands.
    #[must_use]
    pub fn compares(self) -> bool {
        self.precedence() == 4
    }

    /// Whether the operator joins two conditions: `&&` or `||`.
    #[must_use]
    pub fn joins(self) -> bool {
        matches!(self, Op::And | Op::Or)
    }

    /// Whether the operator works on bits: `&`, `|` or `^`. Its result can be a condition.
    #[must_use]
    pub fn on_bits(self) -> bool {
        matches!(self, Op::BitAnd | Op::BitOr | Op::BitXor)
    }
}

/// What `as` converts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cast {
    /// `as i64`: a real rounded toward zero, with no value outside `i64`. An integer is itself.
    Int,
    /// `as f64`: an integer as the nearest real. A real is itself.
    Real,
}

impl Cast {
    /// The type named after `as`.
    #[must_use]
    pub fn spelling(self) -> &'static str {
        match self {
            Cast::Int => "i64",
            Cast::Real => "f64",
        }
    }
}

impl Expr {
    /// An integer literal.
    #[must_use]
    pub fn int(value: i64) -> Self {
        Expr::Int(value)
    }

    /// A real literal.
    ///
    /// # Panics
    ///
    /// If `value` is NaN or an infinity, which no literal spells.
    #[must_use]
    pub fn real(value: f64) -> Self {
        assert!(value.is_finite(), "a real literal is finite, not {value}");
        Expr::Real(value.to_bits())
    }

    /// `e as i64` or `e as f64`.
    #[must_use]
    pub fn cast(e: Expr, to: Cast) -> Self {
        Expr::Cast(Box::new(e), to)
    }

    /// An earlier field (`n`, `hdr.n`) or a parameter.
    #[must_use]
    pub fn name(name: &str) -> Self {
        Expr::Name(String::from(name))
    }

    /// A Rust constant, by path.
    #[must_use]
    pub fn constant(path: &str) -> Self {
        Expr::Const(String::from(path))
    }

    /// `a op b`.
    #[must_use]
    pub fn binary(op: Op, a: Expr, b: Expr) -> Self {
        Expr::Binary(op, Box::new(a), Box::new(b))
    }

    /// `if c { a } else { b }`.
    #[must_use]
    pub fn if_else(c: Expr, a: Expr, b: Expr) -> Self {
        Expr::If(Box::new(c), Box::new(a), Box::new(b))
    }

    /// Parses an expression, such as `ext_len * 4 - (13 + markings_len)`.
    ///
    /// # Errors
    ///
    /// Why the text is not an expression.
    pub fn parse(text: &str) -> Result<Self, String> {
        let tokens = lex(text)?;
        let mut p = Parser { tokens: &tokens, at: 0 };
        let e = p.expr(0)?;
        match p.tokens.get(p.at) {
            None => Ok(e),
            Some(t) => Err(format!("`{text}`: unexpected `{t}` after `{e}`")),
        }
    }

    /// The bare field or parameter this is, if it is one.
    #[must_use]
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Expr::Name(n) => Some(n),
            _ => None,
        }
    }

    /// The fields and parameters the expression reads, once each, in the order written.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        self.visit(&mut |e| {
            if let Expr::Name(n) = e
                && !out.contains(&n.as_str())
            {
                out.push(n);
            }
        });
        out
    }

    /// Whether the expression reads `name`.
    #[must_use]
    pub fn reads(&self, name: &str) -> bool {
        self.names().contains(&name)
    }

    /// The value, if the expression reads only literals.
    #[must_use]
    pub fn fold(&self) -> Option<i64> {
        use layline_core::__private::value as v;
        match self {
            Expr::Int(n) => Some(*n),
            Expr::Const(_)
            | Expr::Name(_)
            | Expr::Not(_)
            | Expr::If(..)
            | Expr::Real(_)
            | Expr::Cast(..) => None,
            Expr::Neg(e) => v::neg(e.fold()),
            Expr::Binary(op, a, b) => {
                let (a, b) = (a.fold(), b.fold());
                match op {
                    Op::Mul => v::mul(a, b),
                    Op::Div => v::div(a, b),
                    Op::Rem => v::rem(a, b),
                    Op::Add => v::add(a, b),
                    Op::Sub => v::sub(a, b),
                    Op::Shl => v::shl(a, b),
                    Op::Shr => v::shr(a, b),
                    Op::BitAnd => v::bit_and(a, b),
                    Op::BitXor => v::bit_xor(a, b),
                    Op::BitOr => v::bit_or(a, b),
                    _ => None,
                }
            }
        }
    }

    fn visit<'a>(&'a self, f: &mut impl FnMut(&'a Expr)) {
        f(self);
        match self {
            Expr::Not(e) | Expr::Neg(e) | Expr::Cast(e, _) => e.visit(f),
            Expr::Binary(_, a, b) => {
                a.visit(f);
                b.visit(f);
            }
            Expr::If(c, a, b) => {
                c.visit(f);
                a.visit(f);
                b.visit(f);
            }
            Expr::Int(_) | Expr::Real(_) | Expr::Const(_) | Expr::Name(_) => {}
        }
    }

    /// The one field encode can work this expression back to, so that encode can write that
    /// field: `None` unless the expression is invertible in exactly one field.
    ///
    /// `is_field` tells a field from a parameter. A parameter is stated by the holder, so it is
    /// part of the expression's constant side.
    ///
    /// `if c { a } else { b }` is invertible where `a` and `b` both are, in the same field, and
    /// `c` does not read it: encode tests `c`, then works back through the branch it takes.
    ///
    /// Encode works back through integer arithmetic only: an expression with a real in it, a
    /// literal or an `as`, is checked instead.
    pub(crate) fn solves(&self, is_field: &dyn Fn(&str) -> bool) -> Option<&str> {
        let mut real = false;
        self.visit(&mut |e| real |= matches!(e, Expr::Real(_) | Expr::Cast(..)));
        if real {
            return None;
        }
        let fields: Vec<&str> = self.names().into_iter().filter(|n| is_field(n)).collect();
        let [field] = fields[..] else { return None };
        self.undo::<()>(field).map(|_| field)
    }

    /// [`solves`](Self::solves), with the steps that take the expression's value to the
    /// field's, outermost first: `n * 4 + 1` is `- 1`, then `/ 4` exactly.
    #[cfg(feature = "walk")]
    pub(crate) fn inverse(&self, is_field: &dyn Fn(&str) -> bool) -> Option<Inverse<'_>> {
        let field = self.solves(is_field)?;
        Some(Inverse { field, steps: self.undo(field)? })
    }

    /// The steps from this expression's value back to `field`'s, outermost first.
    fn undo<'a, S: Step<'a>>(&'a self, field: &str) -> Option<Vec<S>> {
        let mut steps = Vec::new();
        let mut e = self;
        loop {
            match e {
                Expr::Name(n) if n == field => return Some(steps),
                Expr::Neg(x) => {
                    steps.push(S::neg());
                    e = x;
                }
                Expr::If(c, a, b) if !c.reads(field) => {
                    steps.push(S::pick(c, a.undo(field)?, b.undo(field)?));
                    return Some(steps);
                }
                Expr::Binary(Op::Mul, a, b) if a == b => {
                    steps.push(S::root());
                    e = a;
                }
                Expr::Binary(op, a, b) => {
                    let (at, other) = match (a.reads(field), b.reads(field)) {
                        (true, false) => (&**a, &**b),
                        (false, true) => (&**b, &**a),
                        _ => return None,
                    };
                    let left = core::ptr::eq(at, &**a);
                    steps.push(match (op, left) {
                        (Op::Add, _) => S::sub(other),
                        (Op::Sub, true) => S::add(other),
                        (Op::Sub, false) => S::sub_from(other),
                        (Op::Mul, _) => S::exactly(other),
                        (Op::Div, true) => S::times(other),
                        (Op::Shl, true) => S::unshift(other),
                        (Op::Shr, true) => S::shift(other),
                        _ => return None,
                    });
                    e = at;
                }
                _ => return None,
            }
        }
    }

    /// The test of one name this condition is, which encode can set or clear for an optional
    /// field: `f` for a `bool`, `f & MASK` for bits with a literal or constant mask, and `!` or
    /// `== 0` for their absence.
    ///
    /// `None` for any other condition, which encode checks instead.
    #[must_use]
    pub fn test(&self) -> Option<Test<'_>> {
        match self {
            Expr::Name(field) => Some(Test { field, mask: None, set: true }),
            Expr::Not(e) => e.test().filter(|t| t.mask.is_none()).map(Test::flipped),
            Expr::Binary(Op::BitAnd, a, b) => match (&**a, &**b) {
                (Expr::Name(field), k) | (k, Expr::Name(field))
                    if k.fold().is_some() || matches!(k, Expr::Const(_)) =>
                {
                    Some(Test { field, mask: Some(k), set: true })
                }
                _ => None,
            },
            Expr::Binary(op @ (Op::Eq | Op::Ne), a, b) => {
                let bits = match (&**a, &**b) {
                    (Expr::Int(0), e) | (e, Expr::Int(0)) => e.test().filter(|t| t.mask.is_some()),
                    _ => None,
                }?;
                Some(if *op == Op::Eq { bits.flipped() } else { bits })
            }
            _ => None,
        }
    }
}

/// What an expression gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ty {
    /// An integer.
    Int,
    /// A `bool`.
    Bool,
    /// A real: an `f64`.
    Real,
}

impl core::ops::Not for Expr {
    type Output = Expr;

    /// `!e`.
    fn not(self) -> Expr {
        Expr::Not(Box::new(self))
    }
}

impl core::ops::Neg for Expr {
    type Output = Expr;

    /// `-e`.
    fn neg(self) -> Expr {
        Expr::Neg(Box::new(self))
    }
}

/// One step of working an expression back, as whoever asks for the steps takes it. Validation
/// asks only whether every step exists, and takes none of them.
pub(crate) trait Step<'a>: Sized {
    fn sub(k: &'a Expr) -> Self;
    fn add(k: &'a Expr) -> Self;
    fn sub_from(k: &'a Expr) -> Self;
    fn exactly(k: &'a Expr) -> Self;
    fn times(k: &'a Expr) -> Self;
    fn unshift(k: &'a Expr) -> Self;
    fn shift(k: &'a Expr) -> Self;
    fn neg() -> Self;
    fn root() -> Self;
    fn pick(c: &'a Expr, then: Vec<Self>, otherwise: Vec<Self>) -> Self;
}

impl<'a> Step<'a> for () {
    fn sub(_: &'a Expr) {}
    fn add(_: &'a Expr) {}
    fn sub_from(_: &'a Expr) {}
    fn exactly(_: &'a Expr) {}
    fn times(_: &'a Expr) {}
    fn unshift(_: &'a Expr) {}
    fn shift(_: &'a Expr) {}
    fn neg() {}
    fn root() {}
    fn pick(_: &'a Expr, _: Vec<Self>, _: Vec<Self>) {}
}

#[cfg(feature = "walk")]
impl<'a> Step<'a> for Undo<'a> {
    fn sub(k: &'a Expr) -> Self {
        Undo::Sub(k)
    }

    fn add(k: &'a Expr) -> Self {
        Undo::Add(k)
    }

    fn sub_from(k: &'a Expr) -> Self {
        Undo::SubFrom(k)
    }

    fn exactly(k: &'a Expr) -> Self {
        Undo::Exactly(k)
    }

    fn times(k: &'a Expr) -> Self {
        Undo::Times(k)
    }

    fn unshift(k: &'a Expr) -> Self {
        Undo::Unshift(k)
    }

    fn shift(k: &'a Expr) -> Self {
        Undo::Shift(k)
    }

    fn neg() -> Self {
        Undo::Neg
    }

    fn root() -> Self {
        Undo::Root
    }

    fn pick(c: &'a Expr, then: Vec<Self>, otherwise: Vec<Self>) -> Self {
        Undo::Pick(c, then, otherwise)
    }
}

/// One step of working an expression's value back to its field's: see [`Expr::inverse`].
#[derive(Debug, Clone)]
#[cfg(feature = "walk")]
pub(crate) enum Undo<'a> {
    /// `t - k`, undoing `+ k`.
    Sub(&'a Expr),
    /// `t + k`, undoing `- k`.
    Add(&'a Expr),
    /// `k - t`, undoing `k - f`.
    SubFrom(&'a Expr),
    /// `t / k`, exactly, undoing `* k`.
    Exactly(&'a Expr),
    /// `t * k`, undoing `/ k`.
    Times(&'a Expr),
    /// `t >> k`, exactly, undoing `<< k`.
    Unshift(&'a Expr),
    /// `t << k`, undoing `>> k`.
    Shift(&'a Expr),
    /// `-t`, undoing `-f`.
    Neg,
    /// The square root, exactly, undoing `f * f`.
    Root,
    /// The steps of the branch the condition takes, undoing `if c { a } else { b }`.
    Pick(&'a Expr, Vec<Undo<'a>>, Vec<Undo<'a>>),
}

/// The field an invertible expression reads, and how to work back to it.
#[derive(Debug, Clone)]
#[cfg(feature = "walk")]
pub(crate) struct Inverse<'a> {
    pub(crate) field: &'a str,
    pub(crate) steps: Vec<Undo<'a>>,
}

/// A condition that tests one name: see [`Expr::test`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Test<'a> {
    /// The field or parameter tested.
    pub field: &'a str,
    /// The bits tested, or `None` for a `bool`.
    pub mask: Option<&'a Expr>,
    /// Whether the test holds when the bits are set, or the `bool` is true.
    pub set: bool,
}

impl Test<'_> {
    fn flipped(self) -> Self {
        Self { set: !self.set, ..self }
    }
}

impl fmt::Display for Expr {
    /// The canonical spelling, as `parse` reads it back. `{:#}` leaves out the spaces.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let compact = f.alternate();
        write_expr(f, self, None, compact)
    }
}

fn write_expr(
    f: &mut fmt::Formatter<'_>,
    e: &Expr,
    parent: Option<Op>,
    compact: bool,
) -> fmt::Result {
    match e {
        Expr::Int(n) if *n >= 0 && parent.is_some_and(Op::on_bits) => write!(f, "{n:#x}"),
        Expr::Int(n) if *n < 0 && parent.is_some() => write!(f, "({n})"),
        Expr::Int(n) => write!(f, "{n}"),
        // `{:?}` always writes a point or an exponent, so the literal reads back as a real.
        Expr::Real(bits) => {
            let r = f64::from_bits(*bits);
            if r.is_sign_negative() && parent.is_some() {
                write!(f, "({r:?})")
            } else {
                write!(f, "{r:?}")
            }
        }
        Expr::Cast(x, to) => {
            if matches!(&**x, Expr::Binary(..) | Expr::If(..)) {
                f.write_str("(")?;
                write_expr(f, x, None, compact)?;
                f.write_str(")")?;
            } else {
                write_expr(f, x, None, compact)?;
            }
            write!(f, " as {}", to.spelling())
        }
        Expr::Const(c) | Expr::Name(c) => f.write_str(c),
        Expr::If(c, a, b) => {
            let (open, close) = if compact { ("{", "}") } else { (" { ", " }") };
            f.write_str("if ")?;
            write_expr(f, c, None, compact)?;
            f.write_str(open)?;
            write_expr(f, a, None, compact)?;
            f.write_str(close)?;
            f.write_str(if compact { "else" } else { " else" })?;
            if let Expr::If(..) = &**b {
                f.write_str(" ")?;
                write_expr(f, b, None, compact)
            } else {
                f.write_str(open)?;
                write_expr(f, b, None, compact)?;
                f.write_str(close)
            }
        }
        Expr::Not(x) | Expr::Neg(x) => {
            f.write_str(if matches!(e, Expr::Not(_)) { "!" } else { "-" })?;
            match &**x {
                Expr::Binary(..) | Expr::Neg(_) | Expr::Int(_) | Expr::Real(_) | Expr::Cast(..) => {
                    f.write_str("(")?;
                    write_expr(f, x, None, compact)?;
                    f.write_str(")")
                }
                _ => write_expr(f, x, None, compact),
            }
        }
        Expr::Binary(op, a, b) => {
            let side = |child: &Expr, right: bool| match child {
                Expr::Binary(inner, ..) => {
                    let (p, q) = (inner.precedence(), op.precedence());
                    p < q || (p == q && (right || op.compares()))
                }
                _ => false,
            };
            let operand = |f: &mut fmt::Formatter<'_>, child: &Expr, right: bool| {
                if side(child, right) {
                    f.write_str("(")?;
                    write_expr(f, child, None, compact)?;
                    f.write_str(")")
                } else {
                    write_expr(f, child, Some(*op), compact)
                }
            };
            operand(f, a, false)?;
            if compact {
                f.write_str(op.spelling())?;
            } else {
                write!(f, " {} ", op.spelling())?;
            }
            operand(f, b, true)
        }
    }
}

/// A token of an expression.
#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Int(i64),
    Real(f64),
    /// A name, constant or path, with any `.field`.
    Word(String),
    Op(Op),
    Not,
    Open,
    Close,
    /// `if`.
    If,
    /// `else`.
    Else,
    /// `{`.
    Begin,
    /// `}`.
    End,
    /// `as`.
    As,
}

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tok::Int(n) => write!(f, "{n}"),
            Tok::Real(r) => write!(f, "{r:?}"),
            Tok::Word(w) => f.write_str(w),
            Tok::Op(op) => f.write_str(op.spelling()),
            Tok::Not => f.write_str("!"),
            Tok::Open => f.write_str("("),
            Tok::Close => f.write_str(")"),
            Tok::If => f.write_str("if"),
            Tok::Else => f.write_str("else"),
            Tok::Begin => f.write_str("{"),
            Tok::End => f.write_str("}"),
            Tok::As => f.write_str("as"),
        }
    }
}

fn lex(text: &str) -> Result<Vec<Tok>, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let ident_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    while i < bytes.len() {
        let c = bytes[i];
        let rest = &text[i..];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            if let Some(len) = real_len(rest) {
                out.push(Tok::Real(real_literal(&rest[..len])?));
                i += len;
                continue;
            }
            let start = i;
            while i < bytes.len() && ident_char(bytes[i]) {
                i += 1;
            }
            out.push(Tok::Int(literal(&text[start..i])?));
        } else if let Some((k, len)) = keyword(rest) {
            out.push(k);
            i += len;
        } else if ident_char(c) {
            if rest.starts_with("r#") {
                i += 2;
            }
            let mut word = String::new();
            loop {
                let from = i;
                while i < bytes.len() && ident_char(bytes[i]) {
                    i += 1;
                }
                word.push_str(text[from..i].trim_start_matches("r#"));
                let after = text[i..].trim_start();
                let skipped = text.len() - i - after.len();
                let sep = if after.starts_with("::") {
                    "::"
                } else if after.starts_with('.') {
                    "."
                } else {
                    break;
                };
                word.push_str(sep);
                i += skipped + sep.len();
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if text[i..].starts_with("r#") {
                    i += 2;
                }
                if i >= bytes.len() || !ident_char(bytes[i]) {
                    return Err(format!("`{text}`: `{word}` must be followed by a name"));
                }
            }
            out.push(Tok::Word(word));
        } else if c == b'(' {
            out.push(Tok::Open);
            i += 1;
        } else if c == b'{' {
            out.push(Tok::Begin);
            i += 1;
        } else if c == b'}' {
            out.push(Tok::End);
            i += 1;
        } else if c == b')' {
            out.push(Tok::Close);
            i += 1;
        } else if let Some((s, op)) = OPS.iter().find(|(s, _)| rest.starts_with(s)) {
            out.push(Tok::Op(*op));
            i += s.len();
        } else if c == b'!' {
            out.push(Tok::Not);
            i += 1;
        } else {
            let ch = rest.chars().next().unwrap_or('?');
            return Err(format!("`{text}`: `{ch}` is not part of an expression"));
        }
    }
    Ok(out)
}

/// `if`, `else` or `as` at the start of `rest`, as a whole word, and its length. `r#if` is a
/// name.
fn keyword(rest: &str) -> Option<(Tok, usize)> {
    [("if", Tok::If), ("else", Tok::Else), ("as", Tok::As)].into_iter().find_map(|(word, tok)| {
        let after = rest.as_bytes().get(word.len());
        (rest.starts_with(word) && !after.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_'))
            .then_some((tok, word.len()))
    })
}

/// The length of the real literal at the start of `rest`, if one is: decimal digits, then a
/// point and a digit, or an exponent, or both, then an optional `f32` or `f64` suffix, as Rust
/// spells one. `1.5`, `0.0`, `1e-6`, `2.5E3f64`.
fn real_len(rest: &str) -> Option<usize> {
    let b = rest.as_bytes();
    let digits = |mut i: usize| {
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
            i += 1;
        }
        i
    };
    if b.len() > 1 && b[0] == b'0' && b[1].is_ascii_alphabetic() && !matches!(b[1], b'e' | b'E') {
        return None;
    }
    let mut i = digits(0);
    let mut real = false;
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = digits(i + 1);
        real = true;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        if b.get(i + 1 + sign).is_some_and(u8::is_ascii_digit) {
            i = digits(i + 1 + sign);
            real = true;
        }
    }
    if !real {
        return None;
    }
    if rest[i..].starts_with("f64") || rest[i..].starts_with("f32") {
        i += 3;
    }
    Some(i)
}

/// A real literal [`real_len`] found: a finite `f64`.
fn real_literal(text: &str) -> Result<f64, String> {
    let clean: String = text.trim_end_matches("f64").trim_end_matches("f32").replace('_', "");
    match clean.parse::<f64>() {
        Ok(r) if r.is_finite() => Ok(r),
        _ => Err(format!("`{text}` is not a real literal that fits an `f64`")),
    }
}

/// An integer literal, with Rust's prefixes, `_` separators and type suffixes.
///
/// A hexadecimal, octal or binary literal may run to `u64::MAX`, read as the `i64` of the same
/// bits, so a mask can name the top bit.
fn literal(text: &str) -> Result<i64, String> {
    let (radix, digits) = match text.get(..2) {
        Some("0x" | "0X") => (16, &text[2..]),
        Some("0o" | "0O") => (8, &text[2..]),
        Some("0b" | "0B") => (2, &text[2..]),
        _ => (10, text),
    };
    let suffixes = ["u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "usize", "isize"];
    let digits = suffixes
        .iter()
        .find_map(|s| digits.strip_suffix(s).filter(|_| radix != 16 || s.starts_with('u')))
        .unwrap_or(digits);
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    let bad = || format!("`{text}` is not an integer literal that fits 64 bits");
    if radix == 10 {
        clean.parse::<i64>().map_err(|_| bad())
    } else {
        u64::from_str_radix(&clean, radix).map(|n| n as i64).map_err(|_| bad())
    }
}

struct Parser<'t> {
    tokens: &'t [Tok],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at)
    }

    /// Precedence climbing: operators that bind at least as tightly as `min`.
    fn expr(&mut self, min: u8) -> Result<Expr, String> {
        let mut left = self.cast()?;
        while let Some(Tok::Op(op)) = self.peek() {
            let op = *op;
            if op.precedence() < min {
                break;
            }
            self.at += 1;
            let right = self.expr(op.precedence() + 1)?;
            if op.compares()
                && let Some(Tok::Op(next)) = self.peek()
                && next.compares()
            {
                return Err(format!(
                    "`{left} {} {right} {} ..` chains comparisons. Join them with `&&`",
                    op.spelling(),
                    next.spelling()
                ));
            }
            left = Expr::binary(op, left, right);
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        let Some(t) = self.peek().cloned() else {
            return Err(String::from("an expression ends where an operand should be"));
        };
        self.at += 1;
        match t {
            Tok::Int(n) => Ok(Expr::Int(n)),
            Tok::Real(r) => Ok(Expr::Real(r.to_bits())),
            Tok::Word(w) => word(w),
            Tok::Not => Ok(!self.unary()?),
            Tok::Op(Op::Sub) => match self.unary()? {
                Expr::Int(n) => Ok(Expr::Int(n.wrapping_neg())),
                Expr::Real(r) => Ok(Expr::Real((-f64::from_bits(r)).to_bits())),
                e => Ok(-e),
            },
            Tok::Open => {
                let e = self.expr(0)?;
                match self.peek() {
                    Some(Tok::Close) => {
                        self.at += 1;
                        Ok(e)
                    }
                    _ => Err(format!("`({e}` is missing its `)`")),
                }
            }
            Tok::If => {
                let c = self.expr(0)?;
                let a = self.block(&c)?;
                if self.peek() != Some(&Tok::Else) {
                    return Err(format!(
                        "`if {c} {{ {a} }}` has no `else`. An expression has a value either way"
                    ));
                }
                self.at += 1;
                let b = if self.peek() == Some(&Tok::If) { self.unary()? } else { self.block(&c)? };
                Ok(Expr::if_else(c, a, b))
            }
            other => Err(format!("`{other}` where an operand should be")),
        }
    }

    /// An operand and any `as` after it, which binds tighter than every binary operator and
    /// looser than unary `-` and `!`, as in Rust: `-x as i64` is `(-x) as i64`.
    fn cast(&mut self) -> Result<Expr, String> {
        let mut e = self.unary()?;
        while self.peek() == Some(&Tok::As) {
            self.at += 1;
            let to = match self.peek() {
                Some(Tok::Word(w)) if w == "i64" => Cast::Int,
                Some(Tok::Word(w)) if w == "f64" => Cast::Real,
                other => {
                    let other = other.map_or_else(String::new, |t| format!(" `{t}`"));
                    return Err(format!(
                        "`{e} as`{other}: `as` makes an integer of a real (`as i64`) or a real of \
                         an integer (`as f64`)"
                    ));
                }
            };
            self.at += 1;
            e = Expr::cast(e, to);
        }
        Ok(e)
    }
}

impl Parser<'_> {
    /// `{ e }`, a branch of `if c`.
    fn block(&mut self, c: &Expr) -> Result<Expr, String> {
        if self.peek() != Some(&Tok::Begin) {
            return Err(format!("`if {c}` needs `{{` before its branch"));
        }
        self.at += 1;
        let e = self.expr(0)?;
        if self.peek() != Some(&Tok::End) {
            return Err(format!("`{{ {e}` is missing its `}}`"));
        }
        self.at += 1;
        Ok(e)
    }
}

/// A name: a constant if it is a path or `SCREAMING_CASE`, else a field or parameter.
fn word(w: String) -> Result<Expr, String> {
    if w.contains("::") {
        return Ok(Expr::Const(w));
    }
    if w.split('.').count() > 2 {
        let reach: Vec<&str> = w.split('.').take(2).collect();
        return Err(format!(
            "`{}.…` reaches more than one level deep. \
             Name a field of this struct, or a field of one of its nested layouts",
            reach.join(".")
        ));
    }
    let screaming = w.chars().any(|c| c.is_ascii_uppercase())
        && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    Ok(if screaming { Expr::Const(w) } else { Expr::Name(w) })
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    fn p(s: &str) -> Expr {
        Expr::parse(s).unwrap()
    }

    #[test]
    fn precedence_is_rusts() {
        assert_eq!(p("flags & 4 == 0").to_string(), "flags & 0x4 == 0");
        assert_eq!(p("a + b * c").to_string(), "a + b * c");
        assert_eq!(p("(a + b) * c").to_string(), "(a + b) * c");
        assert_eq!(p("a - (b - c)").to_string(), "a - (b - c)");
        assert_eq!(p("a - b - c"), p("(a - b) - c"));
        assert_eq!(p("x && y || z"), p("(x && y) || z"));
        assert_eq!(
            p("ext_len*4 - (13+markings_len)").to_string(),
            "ext_len * 4 - (13 + markings_len)"
        );
        assert_eq!(format!("{:#}", p("has_ext && kind != 3")), "has_ext&&kind!=3");
    }

    #[test]
    fn names_constants_and_literals() {
        assert_eq!(p("hdr.n * 2").names(), ["hdr.n"]);
        assert_eq!(p("r#type + 1").names(), ["type"]);
        assert_eq!(
            p("flags & FLAG_EXT"),
            Expr::binary(Op::BitAnd, Expr::name("flags"), Expr::constant("FLAG_EXT"))
        );
        assert_eq!(p("proto::K"), Expr::constant("proto::K"));
        assert_eq!(p("0xffff_ffff_ffff_ffff"), Expr::Int(-1));
        assert_eq!(p("0x10u8"), Expr::Int(16));
        assert_eq!(p("-5"), Expr::Int(-5));
        assert!(Expr::parse("a.b.c").is_err());
        assert!(Expr::parse("a < b < c").is_err());
        assert!(Expr::parse("(a").is_err());
        assert!(Expr::parse("a $ b").is_err());
        assert!(Expr::parse("99999999999999999999").is_err());
    }

    #[test]
    fn every_spelling_reads_back() {
        for s in
            ["-(a + 1)", "!(a && b)", "a % 3 << 2", "a | b ^ c & d", "a * (-3)", "!x", "-a * b"]
        {
            let e = p(s);
            assert_eq!(p(&e.to_string()), e, "{s} -> {e}");
            assert_eq!(p(&format!("{e:#}")), e, "{s} -> {e:#}");
        }
    }

    #[test]
    #[cfg(feature = "walk")]
    fn one_field_works_back() {
        let field = |n: &str| n != "p";
        let steps = |s: &str| {
            let e = p(s);
            let inv = e.inverse(&field).unwrap();
            assert_eq!(inv.field, "n");
            format!("{:?}", inv.steps.iter().map(core::mem::discriminant).collect::<Vec<_>>())
        };
        let like = |steps: &[Undo<'_>]| {
            format!("{:?}", steps.iter().map(core::mem::discriminant).collect::<Vec<_>>())
        };
        let k = Expr::int(1);
        assert_eq!(steps("n * 4 + 1"), like(&[Undo::Sub(&k), Undo::Exactly(&k)]));
        assert_eq!(steps("n * n"), like(&[Undo::Root]));
        assert_eq!(steps("n * p"), like(&[Undo::Exactly(&k)]));
        assert_eq!(steps("10 - n"), like(&[Undo::SubFrom(&k)]));
        assert!(p("a * b").inverse(&field).is_none());
        assert!(p("n % 4").inverse(&field).is_none());
        assert!(p("n + n").inverse(&field).is_none());
        assert!(p("p * 2").inverse(&field).is_none());
    }

    #[test]
    fn a_conditional_is_an_operand_with_rusts_spelling() {
        let e = p("if marker || pt == 127 { DESCRIBED } else { pt }");
        assert_eq!(
            e,
            Expr::if_else(p("marker || pt == 127"), Expr::constant("DESCRIBED"), Expr::name("pt"))
        );
        assert_eq!(e.names(), ["marker", "pt"]);
        assert_eq!(p("if a { 1 } else { 2 } * 4"), p("(if a { 1 } else { 2 }) * 4"));
        assert_eq!(p("r#if + 1").names(), ["if"]);
        assert_eq!(p("iffy + elsewhere").names(), ["iffy", "elsewhere"]);
        for s in [
            "if a { n } else { n * 2 }",
            "if a { 1 } else if b { 2 } else { 3 }",
            "-if a && !b { x } else { y } + 1",
            "if if a { b } else { c } { 1 } else { 2 }",
        ] {
            let e = p(s);
            assert_eq!(e.to_string(), s);
            assert_eq!(p(&format!("{e:#}")), e, "{e:#}");
        }
        assert!(Expr::parse("if a { 1 }").is_err(), "no else");
        assert!(Expr::parse("if a 1 else 2").is_err(), "no braces");
        assert!(Expr::parse("if a { 1 else { 2 }").is_err(), "unclosed");
        assert!(Expr::parse("a ? 1 : 2").is_err(), "C's spelling");
    }

    #[test]
    #[cfg(feature = "walk")]
    fn a_conditional_works_back_through_the_branch_it_takes() {
        let field = |n: &str| n != "p";
        let e = p("if p { n * 2 } else { n } + 1");
        let inv = e.inverse(&field).unwrap();
        assert_eq!(inv.field, "n");
        let [Undo::Sub(_), Undo::Pick(c, then, otherwise)] = &inv.steps[..] else {
            panic!("{:?}", inv.steps)
        };
        assert_eq!(**c, Expr::name("p"));
        assert!(matches!(then[..], [Undo::Exactly(_)]));
        assert!(otherwise.is_empty());
        assert!(p("if p { n } else { 0 }").inverse(&field).is_none(), "one branch reads no field");
        assert!(p("if n > 1 { n } else { n * 2 }").inverse(&field).is_none(), "the test reads it");
        assert!(p("if p { n } else { m }").inverse(&field).is_none(), "two fields");
        assert!(p("if m > 0 { n } else { n }").inverse(&field).is_none(), "the test reads a field");
        assert!(p("if p { n } else { 1 }").test().is_none());
        assert_eq!(p("if p { 1 } else { 2 }").fold(), None);
    }

    #[test]
    fn a_test_of_one_field() {
        let cleared = p("flags & 0x4 == 0");
        let t = cleared.test().unwrap();
        assert_eq!((t.field, t.set), ("flags", false));
        assert_eq!(t.mask.and_then(Expr::fold), Some(4));
        let off = p("!on");
        let t = off.test().unwrap();
        assert_eq!((t.field, t.mask, t.set), ("on", None, false));
        assert!(p("!(f & 1)").test().is_none());
        assert!(p("a && b").test().is_none());
        assert!(p("n > 0").test().is_none());
    }

    #[test]
    fn reals_and_casts_spell_as_rust_does() {
        assert_eq!(p("0.0"), Expr::real(0.0));
        assert_eq!(p("1e-6"), Expr::real(1e-6));
        assert_eq!(p("2.5E3f64"), Expr::real(2500.0));
        assert_eq!(p("1_000.5"), Expr::real(1000.5));
        assert_eq!(p("-276.0"), Expr::real(-276.0));
        assert_eq!(p("0x1e5"), Expr::int(0x1e5), "hex, not a real");
        assert_eq!(p("12u8"), Expr::int(12));
        assert_eq!(p("x as i64"), Expr::cast(Expr::name("x"), Cast::Int));
        assert_eq!(p("-x as i64"), Expr::cast(-Expr::name("x"), Cast::Int), "`as` after unary");
        assert_eq!(
            p("a * n as f64"),
            Expr::binary(Op::Mul, Expr::name("a"), Expr::cast(Expr::name("n"), Cast::Real)),
            "`as` before binary"
        );
        assert_eq!(p("hdr.x as i64").names(), ["hdr.x"]);
        assert_eq!(p("r#as + asking").names(), ["as", "asking"]);
        for s in [
            "data_start as i64",
            "(data_start - 276.0) as i64",
            "(if a < (b * 512) as f64 { a } else { (b * 512) as f64 }) as i64",
            "x > 0.0 && y <= 1e-6",
            "-(x as i64)",
            "n as f64 * (-0.5)",
            "x as i64 as f64",
        ] {
            let e = p(s);
            assert_eq!(e.to_string(), s);
            assert_eq!(p(&format!("{e:#}")), e, "{e:#}");
        }
        assert!(p("x as i64 + 1").solves(&|_| true).is_none(), "a cast does not work back");
        assert_eq!(p("1.5").fold(), None);
        assert!(Expr::parse("x as u8").is_err());
        assert!(Expr::parse("x as").is_err());
        assert!(Expr::parse("1e999").is_err());
    }
}
