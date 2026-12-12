use layline_codegen::emit::Module;
use layline_codegen::{
    Arm, ChoiceDef, Collection, Count, Discriminant, Endian, Expr, Field, Item, Kind, MessageDef,
    Presence, Scalar, Segment,
};

fn held(ty: &str, boxed: bool) -> Kind {
    Kind::Msg { ty: ty.into(), boxed, with: Vec::new() }
}

pub fn module() -> Module {
    let be = |m: MessageDef| Item::Message(m.with_endian(Endian::Be));
    Module::new(vec![
        be(MessageDef::new(
            "Object",
            vec![
                Segment::Block(vec![Field::new("kind", Kind::Scalar(Scalar::U(8))).with_stated()]),
                Segment::switch("body", Discriminant::Field(Expr::name("kind")), "Body", None),
            ],
        )
        .with_depth(16)),
        Item::Choice(
            ChoiceDef::new(
                "Body",
                vec![
                    Arm::new(
                        110,
                        "MessageId",
                        vec![Segment::value("inner", held("MessageId", true))],
                    ),
                    Arm::new(
                        120,
                        "ConnectionId",
                        vec![Segment::Block(vec![Field::new(
                            "value",
                            Kind::Scalar(Scalar::I(64)),
                        )])],
                    ),
                ],
            )
            .with_endian(Endian::Be),
        ),
        be(MessageDef::new(
            "Nested",
            vec![Segment::opt(Presence::Prefix, Field::new("object", held("Object", true)))],
        )),
        be(MessageDef::new(
            "NullArray",
            vec![
                Segment::repeat(
                    "items",
                    held("Nested", false),
                    Count::Prefix { repr: Scalar::I(16), cap: None },
                    None,
                    Collection::Vec,
                )
                .with_presence(Presence::Prefix),
            ],
        )),
        be(MessageDef::new(
            "MessageId",
            vec![
                Segment::value("path", held("NullArray", false)),
                Segment::value("producer_id", held("Nested", false)),
            ],
        )),
    ])
}
