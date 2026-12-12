use layline_codegen::emit::Module;
use layline_codegen::{
    Arm, ChoiceDef, Collection, Count, Discriminant, Endian, Expr, Field, Item, Kind, MessageDef,
    Op, Param, Presence, Scalar, Segment,
};

fn u(bits: u64) -> Kind {
    Kind::Scalar(Scalar::U(bits))
}

fn params() -> Vec<Param> {
    vec![
        Param::new("mask", Scalar::U(32)),
        Param::new("count", Scalar::U(16)),
        Param::new("big", Scalar::Bool),
    ]
}

fn masked(bit: i64, name: &str, kind: Kind) -> Segment {
    Segment::opt(
        Presence::When(Expr::binary(Op::BitAnd, Expr::name("mask"), Expr::int(bit))),
        Field::new(name, kind),
    )
}

pub fn module() -> Module {
    let msg = |ty: &str, with: &[&str]| Kind::Msg {
        ty: ty.into(),
        boxed: false,
        with: with.iter().map(|w| Expr::name(w)).collect(),
    };
    Module::new(vec![
        Item::Message(
            MessageDef::new(
                "Packet",
                vec![
                    Segment::Block(vec![
                        Field::new("payload_type", u(8)),
                        Field::new("mask", u(32)),
                        Field::new("num_elements", u(16)),
                        Field::new("big_endian", Kind::Scalar(Scalar::ByteBool)),
                    ]),
                    Segment::switch(
                        "payload",
                        Discriminant::Field(Expr::name("payload_type")),
                        "Payload",
                        None,
                    )
                    .with_context(vec![
                        Expr::name("mask"),
                        Expr::name("num_elements"),
                        Expr::name("big_endian"),
                    ]),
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
                        "Pdw",
                        vec![Segment::value("inner", msg("Pdws", &["mask", "count", "big"]))],
                    ),
                    Arm::new(
                        3,
                        "Tagged",
                        vec![
                            Segment::Block(vec![Field::new("tag", u(16))]),
                            masked(0x01, "extra", u(32)),
                        ],
                    ),
                ],
            )
            .with_needs(params())
            .with_endian_from("big"),
        ),
        Item::Message(
            MessageDef::new(
                "Pdws",
                vec![Segment::repeat(
                    "elements",
                    msg("Pdw", &["mask", "big"]),
                    Count::Field { by: Expr::name("count"), cap: None },
                    None,
                    Collection::Vec,
                )],
            )
            .with_needs(params())
            .with_endian_from("big"),
        ),
        Item::Message(
            MessageDef::new(
                "Pdw",
                vec![
                    masked(0x01, "toa", Kind::Scalar(Scalar::I(64))),
                    masked(0x02, "pw", Kind::Scalar(Scalar::F32)),
                ],
            )
            .with_needs(vec![Param::new("mask", Scalar::U(32)), Param::new("big", Scalar::Bool)])
            .with_endian_from("big"),
        ),
    ])
}
