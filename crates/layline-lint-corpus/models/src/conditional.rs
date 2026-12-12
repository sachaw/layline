use layline_codegen::emit::Module;
use layline_codegen::{
    Arm, ChoiceDef, Collection, Count, Discriminant, Endian, Expr, Field, Item, Kind, MessageDef,
    Op, Param, Scalar, Segment,
};

fn u8_() -> Kind {
    Kind::Scalar(Scalar::U(8))
}

fn flag() -> Kind {
    Kind::Scalar(Scalar::ByteBool)
}

pub fn module() -> Module {
    let selector = Expr::if_else(
        Expr::binary(
            Op::Or,
            Expr::name("marker"),
            Expr::binary(Op::Eq, Expr::name("pt"), Expr::int(127)),
        ),
        Expr::constant("DESCRIBED"),
        Expr::name("pt"),
    );
    let count = Expr::if_else(
        Expr::name("wide"),
        Expr::binary(Op::Mul, Expr::name("n"), Expr::int(2)),
        Expr::name("n"),
    );
    Module::new(vec![
        Item::Message(
            MessageDef::new(
                "Packet",
                vec![
                    Segment::Block(vec![
                        Field::new("marker", flag()),
                        Field::new("pt", u8_()),
                        Field::new("wide", flag()),
                    ]),
                    Segment::switch("payload", Discriminant::Field(selector), "Payload", None)
                        .with_context(vec![Expr::name("wide")]),
                ],
            )
            .with_endian(Endian::Be),
        ),
        Item::Choice(
            ChoiceDef::new(
                "Payload",
                vec![
                    Arm::new(
                        1,
                        "Words",
                        vec![
                            Segment::Block(vec![Field::new("n", u8_()).with_stated()]),
                            Segment::repeat(
                                "bytes",
                                u8_(),
                                Count::Field { by: count, cap: None },
                                None,
                                Collection::Vec,
                            ),
                        ],
                    ),
                    Arm::new(
                        128,
                        "Described",
                        vec![Segment::repeat(
                            "bytes",
                            u8_(),
                            Count::Fill { cap: None },
                            None,
                            Collection::Vec,
                        )],
                    ),
                ],
            )
            .with_needs(vec![Param::new("wide", Scalar::Bool)])
            .with_endian(Endian::Be),
        ),
    ])
    .with_uses(vec!["crate::derived::DESCRIBED".into()])
}
