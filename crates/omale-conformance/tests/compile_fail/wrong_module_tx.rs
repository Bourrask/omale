// A handler holding module A's transaction cannot use it to act as module B.

use omale::{Event, Module, ModuleTx};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema)]
struct Ev {
    x: i32,
}
impl Event for Ev {
    const SUBJECT: &'static str = "x.ev";
}

struct A;
impl Module for A {
    type Config = ();
    fn name(&self) -> &'static str {
        "a"
    }
}

struct B;
impl Module for B {
    type Config = ();
    fn name(&self) -> &'static str {
        "b"
    }
}
impl omale::Produces<Ev> for B {}

async fn cross(tx: &mut ModuleTx<'_, A>) {
    let _ = omale::enqueue::<Ev, B>(tx, &Ev { x: 1 }).await;
}

fn main() {}
