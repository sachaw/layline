use layline_codegen::emit::Module;
use layline_codegen::{
    Arm, ChoiceDef, Collection, Count, Discriminant, Expr, Field, Item, Kind, MessageDef, Param,
    Scalar, Segment,
};

fn u8_() -> Kind {
    Kind::Scalar(Scalar::U(8))
}

fn parse(e: &str) -> Expr {
    Expr::parse(e).expect("an expression")
}

/// A message of `n` elements, `n` its holder's.
fn counted(name: &str, element: Kind, needs: Vec<Param>) -> MessageDef {
    MessageDef::new(
        name,
        vec![Segment::repeat(
            "items",
            element,
            Count::Field { by: Expr::name("n"), cap: None },
            None,
            Collection::Vec,
        )],
    )
    .with_needs(needs)
}

pub fn module() -> Module {
    Module::new(vec![
        Item::Message(MessageDef::new(
            "Extension",
            vec![
                Segment::Block(vec![Field::new("extension_len", u8_()), Field::new("len", u8_())]),
                Segment::value(
                    "compound",
                    Kind::Msg {
                        ty: "Compound".into(),
                        boxed: false,
                        with: vec![parse("extension_len - 1 - len")],
                    },
                ),
            ],
        )),
        Item::Message(counted("Compound", u8_(), vec![Param::new("n", Scalar::U(8))])),
        Item::Message(MessageDef::new(
            "Frame",
            vec![
                Segment::Block(vec![
                    Field::new("kind", u8_()),
                    Field::new("flags", u8_()),
                    Field::new("words", u8_()),
                ]),
                Segment::switch("body", Discriminant::Field(Expr::name("kind")), "Body", None)
                    .with_context(vec![parse("words * 4"), parse("flags & 0x80 != 0")]),
            ],
        )),
        Item::Choice(
            ChoiceDef::new(
                "Body",
                vec![Arm::new(
                    1,
                    "Samples",
                    vec![Segment::value(
                        "inner",
                        Kind::Msg {
                            ty: "Samples".into(),
                            boxed: false,
                            with: vec![parse("bytes / 2"), Expr::name("big")],
                        },
                    )],
                )],
            )
            .with_needs(vec![Param::new("bytes", Scalar::U(16)), Param::new("big", Scalar::Bool)])
            .with_endian_from("big"),
        ),
        Item::Message(
            counted(
                "Samples",
                Kind::Scalar(Scalar::U(16)),
                vec![Param::new("n", Scalar::U(16)), Param::new("big", Scalar::Bool)],
            )
            .with_endian_from("big"),
        ),
    ])
}
