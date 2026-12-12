use layline_codegen::emit::Module;
use layline_codegen::{EnumDef, Item, Scalar, Variant};

pub fn module() -> Module {
    Module::new(vec![Item::Enum(
        EnumDef::new("Kind", Scalar::U(8), vec![Variant::new(1, "Ping"), Variant::new(2, "Pong")])
            .with_other("Unknown"),
    )])
}
