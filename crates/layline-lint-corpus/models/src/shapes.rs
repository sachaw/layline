//! One item for each shape of the model the other corpus modules do not hold.

use layline_codegen::emit::Module;
use layline_codegen::{
    Absence, Arm, BitOrder, ChoiceDef, Collection, Container, Count, Derive, DispatchArm,
    DispatchDef, Endian, EnumDef, Expr, Field, Item, Kind, LayoutDef, Len, MessageDef, Presence,
    Range, Scalar, Segment, Variant,
};

fn u(bits: u64) -> Kind {
    Kind::Scalar(Scalar::U(bits))
}

fn parse(e: &str) -> Expr {
    Expr::parse(e).expect("an expression")
}

fn var() -> Kind {
    Kind::Var { ty: "::layline::num::Uleb128".into() }
}

fn text(len: Len) -> Kind {
    Kind::Text { len, codec: None }
}

fn repeat(name: &str, element: Kind, count: Count) -> Segment {
    Segment::repeat(name, element, count, None, Collection::Vec)
}

fn layouts() -> Vec<Item> {
    let mode = EnumDef::new(
        "Mode",
        Scalar::U(8),
        vec![Variant::new(0, "Idle"), Variant::new(1, "Active"), Variant::new(200, "Fault")],
    )
    .with_other("Other")
    .with_derives(vec![Derive::new("Copy"), Derive::new("Hash")]);
    let pair = LayoutDef::new(
        "Pair",
        Container::Bytes { bytes: 4, endian: Endian::Le },
        vec![Field::new("left", u(16)), Field::new("right", Kind::Scalar(Scalar::I(16)))],
    );
    let record = LayoutDef::new(
        "Record",
        Container::Bytes { bytes: 36, endian: Endian::Be },
        vec![
            Field::new("sync", Kind::bytes(4)).with_magic(b"SYNC"),
            Field::new("mode", Kind::Codec { ty: "Mode".into(), bits: 8 }),
            Field::new("hour", u(8)).with_range(Range::new(Some(0), Some(23))),
            Field::new("serial", u(16)),
            Field::new("pairs", Kind::NestedArray { ty: "Pair".into(), bytes: 4, len: 2 }),
            Field::new("gain", Kind::Scalar(Scalar::F32)),
            Field::new("samples", Kind::array(Scalar::I(16), 4)),
            Field::new("ticks", u(64)),
        ],
    );
    let status = LayoutDef::new(
        "Status",
        Container::word(32, Endian::Le, BitOrder::Lsb),
        vec![
            Field::new("version", u(3)),
            Field::new("urgent", Kind::Scalar(Scalar::Bool)),
            Field::new("sequence", u(12)),
            Field::new("mode", Kind::Codec { ty: "Mode".into(), bits: 8 }),
            Field::new("length", u(8)),
        ],
    );
    vec![Item::Enum(mode), Item::Layout(pair), Item::Layout(record), Item::Layout(status)]
}

fn collections() -> Vec<Item> {
    let counted = MessageDef::new(
        "Counted",
        vec![
            Segment::block(vec![Field::new("count", u(8)), Field::new("big", u(32))]),
            repeat("words", u(16), Count::Field { by: Expr::name("count"), cap: Some(1000) }),
            repeat(
                "pairs",
                Kind::Nested { ty: "Pair".into(), bytes: 4 },
                Count::Prefix { repr: Scalar::U(8), cap: Some(16) },
            ),
            repeat("ids", var(), Count::Prefix { repr: Scalar::U(16), cap: None }),
        ],
    );
    let windowed = MessageDef::new(
        "Windowed",
        vec![
            Segment::block(vec![Field::new("len", u(16))]),
            repeat(
                "ids",
                var(),
                Count::Window(Len::Field {
                    by: Expr::name("len"),
                    cap: Some(100_000),
                    align: None,
                }),
            ),
            repeat("names", text(Len::Until { terminator: 0 }), Count::Window(Len::Bytes(16))),
            repeat("tail", u(8), Count::Window(Len::Prefix { repr: Scalar::U(8), cap: None })),
        ],
    );
    let ended = MessageDef::new(
        "Ended",
        vec![
            repeat("until", u(8), Count::Window(Len::Until { terminator: 0xFF })),
            repeat("masked", u(8), Count::Terminated { mask: 0x80 }),
            repeat("rest", var(), Count::Fill { cap: Some(64) }),
        ],
    );
    let strided = MessageDef::new(
        "Strided",
        vec![
            Segment::block(vec![Field::new("n", u(8)), Field::new("step", u(8))]),
            repeat(
                "pairs",
                Kind::Nested { ty: "Pair".into(), bytes: 4 },
                Count::Strided { by: Expr::name("n"), cap: None, stride: Expr::name("step") },
            ),
        ],
    );
    vec![
        Item::Message(counted),
        Item::Message(windowed),
        Item::Message(ended),
        Item::Message(strided),
    ]
}

fn values() -> Vec<Item> {
    let texts = MessageDef::new(
        "Texts",
        vec![
            Segment::block(vec![Field::new("len", u(8))]),
            Segment::value(
                "counted",
                text(Len::Field { by: Expr::name("len"), cap: None, align: None }),
            ),
            Segment::value("prefixed", text(Len::Prefix { repr: Scalar::U(16), cap: Some(255) })),
            Segment::value("padded", text(Len::Bytes(8))),
            Segment::value("ended", text(Len::Until { terminator: 0 })),
            Segment::value("id", var()),
            Segment::value("rest", text(Len::Fill)),
        ],
    );
    let optional = MessageDef::new(
        "Optional",
        vec![
            Segment::block(vec![
                Field::new("flags", u(8)),
                Field::new("on", Kind::Scalar(Scalar::ByteBool)),
            ]),
            Segment::opt(Presence::when(parse("flags & 0x01")), Field::new("first", u(32))),
            Segment::opt(Presence::when(parse("flags & 0x02 == 0")), Field::new("second", var())),
            Segment::opt(
                Presence::when(Expr::name("on")),
                Field::new("third", text(Len::Bytes(4))),
            ),
            Segment::opt(Presence::Prefix, Field::new("fourth", u(16))),
            repeat("items", u(16), Count::Prefix { repr: Scalar::U(8), cap: None })
                .with_presence(Presence::Prefix),
            Segment::opt(Presence::Remaining, Field::new("last", u(16))),
        ],
    );
    let placed = MessageDef::new(
        "Placed",
        vec![
            Segment::block(vec![
                Field::new("at", u(16)),
                Field::new("extra_at", u(16)),
                Field::new("table_at", u(16)),
                Field::new("table_len", u(16)),
            ]),
            Segment::placed(
                "record",
                Kind::Nested { ty: "Pair".into(), bytes: 4 },
                Expr::name("at"),
                None,
            ),
            Segment::placed(
                "extra",
                Kind::Nested { ty: "Pair".into(), bytes: 4 },
                Expr::name("extra_at"),
                Some(Absence::ZeroOffset),
            ),
            Segment::repeat(
                "table",
                u(8),
                Count::Window(Len::Field { by: Expr::name("table_len"), cap: None, align: None }),
                Some(Expr::name("table_at")),
                Collection::Vec,
            ),
        ],
    );
    vec![Item::Message(texts), Item::Message(optional), Item::Message(placed)]
}

fn others() -> Vec<Item> {
    let packed = MessageDef::new(
        "Packed",
        vec![
            Segment::block(vec![
                Field::new("version", u(3)),
                Field::new("extended", Kind::Scalar(Scalar::Bool)),
                Field::new("sequence", u(12)),
                Field::new("offset", Kind::Scalar(Scalar::I(10))),
                Field::new("mode", Kind::Codec { ty: "Mode".into(), bits: 8 }),
                Field::new("ratio", Kind::Scalar(Scalar::F32)),
            ]),
            Segment::opt(Presence::when(Expr::name("extended")), Field::new("extension", u(16))),
            Segment::opt(Presence::Prefix, Field::new("spare", u(6))),
        ],
    )
    .with_bits(BitOrder::Msb);
    let borrowed = MessageDef::new(
        "Borrowed",
        vec![
            Segment::block(vec![Field::new("len", u(8))]),
            Segment::repeat(
                "key",
                u(8),
                Count::Window(Len::Bytes(4)),
                None,
                Collection::BorrowedArray,
            ),
            Segment::repeat(
                "head",
                u(8),
                Count::Field { by: Expr::name("len"), cap: None },
                None,
                Collection::Borrowed,
            ),
            Segment::repeat("body", u(8), Count::Fill { cap: None }, None, Collection::Borrowed),
        ],
    )
    .with_lifetime("a");
    let boxed = MessageDef::new(
        "Samples",
        vec![Segment::repeat(
            "values",
            Kind::Scalar(Scalar::F64),
            Count::Fill { cap: None },
            None,
            Collection::Boxed,
        )],
    );
    let catalogue = DispatchDef::new(
        "Payload",
        Scalar::U(8),
        vec![DispatchArm::new(1, "Pair", "Pair"), DispatchArm::new(2, "Record", "Record")],
    );
    vec![
        Item::Message(packed),
        Item::Message(borrowed),
        Item::Message(boxed),
        Item::Dispatch(catalogue),
    ]
}

/// One arm far larger than the others.
fn uneven() -> Vec<Item> {
    let wide = LayoutDef::new(
        "Wide",
        Container::Bytes { bytes: 256, endian: Endian::Be },
        vec![Field::new("raw", Kind::bytes(256))],
    );
    let arm = |value, name: &str, kind| {
        Arm::new(value, name, vec![Segment::block(vec![Field::new("value", kind)])])
    };
    let keyword = ChoiceDef::new(
        "Keyword",
        vec![
            arm(1, "Byte", u(8)),
            arm(2, "Long", u(64)),
            arm(3, "Pair", Kind::Nested { ty: "Pair".into(), bytes: 4 }),
            arm(4, "Wide", Kind::Nested { ty: "Wide".into(), bytes: 256 }),
            Arm::new(
                5,
                "Maybe",
                vec![Segment::opt(
                    Presence::Prefix,
                    Field::new("value", Kind::Nested { ty: "Wide".into(), bytes: 256 }),
                )],
            ),
        ],
    );
    vec![Item::Layout(wide), Item::Choice(keyword)]
}

pub fn module() -> Module {
    Module::new([layouts(), collections(), values(), others(), uneven()].concat())
}
