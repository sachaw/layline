//! A package shaped as a BLUE file header is: fixed text and numbers, a union the file type
//! selects, and keywords that state their own length.

use layline_codegen::emit::{Module, Package};
use layline_codegen::{
    Arm, ChoiceDef, Collection, Count, Discriminant, Expr, Field, Item, Kind, Len, MessageDef,
    Scalar, Segment,
};

fn i(bits: u64) -> Kind {
    Kind::Scalar(Scalar::I(bits))
}

fn f64_() -> Kind {
    Kind::Scalar(Scalar::F64)
}

fn spare(n: usize) -> Field {
    Field::new("spare", Kind::bytes(n)).with_spare()
}

fn header() -> Vec<Item> {
    let adjunct = ChoiceDef::new(
        "Adjunct",
        vec![
            Arm::new(
                1000,
                "Type1000",
                vec![Segment::block(vec![
                    Field::new("xstart", f64_()),
                    Field::new("xdelta", f64_()),
                    Field::new("xunits", i(32)),
                    spare(236),
                ])],
            ),
            Arm::new(
                2000,
                "Type2000",
                vec![Segment::block(vec![
                    Field::new("xstart", f64_()),
                    Field::new("xdelta", f64_()),
                    Field::new("xunits", i(32)),
                    Field::new("subsize", i(32)),
                    Field::new("ystart", f64_()),
                    Field::new("ydelta", f64_()),
                    Field::new("yunits", i(32)),
                    spare(212),
                ])],
            ),
        ],
    )
    .with_other("Unknown")
    .with_other_bytes(256);
    let header = MessageDef::new(
        "BlueHeader",
        vec![
            Segment::block(vec![
                Field::new("version", Kind::bytes(4)).with_magic(b"BLUE"),
                Field::new("head_rep", Kind::bytes(4)),
                Field::new("data_rep", Kind::bytes(4)),
                Field::new("detached", i(32)),
                Field::new("protected", i(32)),
                Field::new("pipe", i(32)),
                Field::new("ext_start", i(32)),
                Field::new("ext_size", i(32)),
                Field::new("data_start", f64_()),
                Field::new("data_size", f64_()),
                Field::new("type_code", i(32)),
                Field::new("format", Kind::bytes(2)),
                Field::new("flagmask", i(16)),
                Field::new("timecode", f64_()),
            ]),
            Segment::switch(
                "adjunct",
                Discriminant::Field(Expr::name("type_code")),
                "Adjunct",
                Some(Len::Bytes(256)),
            ),
        ],
    );
    vec![Item::Message(header), Item::Choice(adjunct)]
}

fn keywords() -> Vec<Item> {
    let scalar = |value: u64, name: &str, kind: Kind| {
        Arm::new(value, name, vec![Segment::block(vec![Field::new("value", kind)])])
    };
    let wide = MessageDef::new(
        "StateVector",
        vec![Segment::block(vec![
            Field::new("position", Kind::array(Scalar::F64, 3)),
            Field::new("velocity", Kind::array(Scalar::F64, 3)),
            Field::new("epoch", f64_()),
        ])],
    );
    let value = ChoiceDef::new(
        "KeywordValue",
        vec![
            scalar(u64::from(b'B'), "Byte", i(8)),
            scalar(u64::from(b'I'), "Integer", i(16)),
            scalar(u64::from(b'L'), "Long", i(32)),
            scalar(u64::from(b'D'), "Double", f64_()),
            Arm::new(
                u64::from(b'A'),
                "Ascii",
                vec![Segment::value("text", Kind::Text { len: Len::Fill, codec: None })],
            ),
            Arm::new(
                u64::from(b'Z'),
                "State",
                vec![Segment::value(
                    "value",
                    Kind::Msg { ty: "StateVector".into(), boxed: false, with: Vec::new() },
                )],
            ),
        ],
    );
    let keyword = MessageDef::new(
        "Keyword",
        vec![
            Segment::block(vec![
                Field::new("lkey", i(32)),
                Field::new("lext", i(16)),
                Field::new("ltag", i(8)),
                Field::new("type_code", Kind::Scalar(Scalar::U(8))),
            ]),
            Segment::switch(
                "value",
                Discriminant::Field(Expr::name("type_code")),
                "KeywordValue",
                Some(Len::Field {
                    by: Expr::parse("lkey - 8").expect("an expression"),
                    cap: None,
                    align: None,
                }),
            ),
        ],
    );
    let list = MessageDef::new(
        "Keywords",
        vec![Segment::repeat(
            "keywords",
            Kind::Msg { ty: "Keyword".into(), boxed: false, with: Vec::new() },
            Count::Fill { cap: None },
            None,
            Collection::Vec,
        )],
    );
    vec![Item::Message(list), Item::Message(keyword), Item::Choice(value), Item::Message(wide)]
}

pub fn package() -> Package {
    let module = |items| Module::new(items);
    Package::new(vec![
        ("blue_header".into(), module(header())),
        ("blue_keywords".into(), module(keywords())),
    ])
}
