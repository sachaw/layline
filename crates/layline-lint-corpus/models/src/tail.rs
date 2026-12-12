use layline_codegen::emit::Module;
use layline_codegen::{
    Arm, ChoiceDef, Collection, Count, CoverFrom, CoverTo, Coverage, Discriminant, Endian, Expr,
    Field, Item, Kind, Len, MessageDef, Op, Param, Presence, Scalar, Segment,
};

fn bytes() -> Kind {
    Kind::Scalar(Scalar::U(8))
}

pub fn module() -> Module {
    let padded = || Presence::When(Expr::name("padded"));
    Module::new(vec![
        Item::Message(
            MessageDef::new(
                "Packet",
                vec![
                    Segment::Block(vec![
                        Field::new("padded", Kind::Scalar(Scalar::ByteBool)),
                        Field::new("kind", bytes()),
                    ]),
                    Segment::repeat(
                        "payload",
                        bytes(),
                        Count::Fill { cap: None },
                        None,
                        Collection::Vec,
                    ),
                ],
            )
            .with_tail(vec![
                Segment::repeat(
                    "padding",
                    bytes(),
                    Count::Field {
                        by: Expr::binary(Op::Sub, Expr::name("pad_count"), Expr::int(1)),
                        cap: None,
                    },
                    None,
                    Collection::Vec,
                )
                .with_presence(padded()),
                Segment::opt(padded(), Field::new("pad_count", bytes()).with_stated()),
            ])
            .with_endian(Endian::Be),
        ),
        Item::Message(
            MessageDef::new(
                "Sealed",
                vec![
                    Segment::Block(vec![Field::new("kind", bytes())]),
                    Segment::repeat(
                        "data",
                        bytes(),
                        Count::Fill { cap: None },
                        None,
                        Collection::Vec,
                    ),
                ],
            )
            .with_tail(vec![Segment::checksum(
                "crc",
                Scalar::U(32),
                "Crc32",
                Coverage::new(CoverFrom::Field("kind".into()), CoverTo::After("data".into())),
            )]),
        ),
        Item::Choice(
            ChoiceDef::new(
                "Body",
                vec![
                    Arm::new(1, "Level", vec![Segment::Block(vec![Field::new("inner", bytes())])]),
                    Arm::new(
                        128,
                        "Described",
                        vec![Segment::repeat(
                            "inner",
                            bytes(),
                            Count::Fill { cap: None },
                            None,
                            Collection::Vec,
                        )],
                    ),
                ],
            )
            .with_endian(Endian::Be),
        ),
        Item::Message(
            MessageDef::new(
                "Dw",
                vec![
                    Segment::Block(vec![
                        Field::new("kind", bytes()),
                        Field::new("profile", Kind::Scalar(Scalar::U(16))),
                    ]),
                    Segment::switch("body", Discriminant::Field(Expr::name("kind")), "Body", None),
                    Segment::valid("profile", Expr::parse("profile == 16").unwrap()),
                ],
            )
            .with_tail(vec![Segment::Block(vec![Field::new("foot", bytes())])])
            .with_endian(Endian::Be),
        ),
        Item::Message(
            MessageDef::new(
                "Marked",
                vec![
                    Segment::Block(vec![Field::new("markings_len", bytes()).with_stated()]),
                    Segment::value(
                        "markings",
                        Kind::Text {
                            len: Len::Field {
                                by: Expr::name("markings_len"),
                                cap: None,
                                align: None,
                            },
                            codec: None,
                        },
                    ),
                    Segment::repeat(
                        "padding",
                        bytes(),
                        Count::Window(Len::Field {
                            by: Expr::parse("extension_len * 4 - (1 + markings_len)").unwrap(),
                            cap: None,
                            align: None,
                        }),
                        None,
                        Collection::Vec,
                    ),
                ],
            )
            .with_needs(vec![Param::new("extension_len", Scalar::U(16))]),
        ),
    ])
    .with_uses(vec!["crate::derived::Crc32".into()])
}
