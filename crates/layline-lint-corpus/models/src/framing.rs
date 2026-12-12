use layline_codegen::emit::Module;
use layline_codegen::{
    Collection, Count, Endian, Expr, Field, Item, Kind, Len, MessageDef, Op, Presence, Scalar,
    Segment,
};

pub fn module() -> Module {
    let text = |repr| Kind::Text { len: Len::Prefix { repr, cap: None }, codec: None };
    let bytes = Kind::Scalar(Scalar::U(8));
    Module::new(vec![Item::Message(
        MessageDef::new(
            "Record",
            vec![
                Segment::Block(vec![
                    Field::new("n", Kind::Scalar(Scalar::U(8))).with_stated(),
                    Field::new("tag", Kind::Scalar(Scalar::U(16))),
                    Field::new("flags", Kind::Scalar(Scalar::U(8))).with_stated(),
                ]),
                Segment::opt(
                    Presence::When(Expr::binary(Op::BitAnd, Expr::name("flags"), Expr::int(0x01))),
                    Field::new("a", Kind::Scalar(Scalar::U(8))),
                ),
                Segment::opt(
                    Presence::When(Expr::binary(Op::BitAnd, Expr::name("flags"), Expr::int(0x02))),
                    Field::new("b", Kind::Scalar(Scalar::U(8))),
                ),
                Segment::repeat(
                    "items",
                    Kind::Scalar(Scalar::U(16)),
                    Count::Field { by: Expr::name("n"), cap: None },
                    None,
                    Collection::Vec,
                ),
                Segment::value("name", text(Scalar::U(8))),
                Segment::repeat(
                    "blob",
                    bytes.clone(),
                    Count::Window(Len::Prefix { repr: Scalar::U(16), cap: Some(64) }),
                    None,
                    Collection::Vec,
                ),
                Segment::opt(Presence::Prefix, Field::new("note", text(Scalar::U(16)))),
                Segment::repeat(
                    "path",
                    bytes,
                    Count::Prefix { repr: Scalar::I(16), cap: None },
                    None,
                    Collection::Vec,
                )
                .with_presence(Presence::Prefix),
            ],
        )
        .with_endian(Endian::Be),
    )])
}
