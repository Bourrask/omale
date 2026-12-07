// A module cannot stage an event it does not declare it produces: forging
// another module's events is a type error, not a policy.

use omale::{Event, Module, ModuleTx};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema)]
struct Secret {
    x: i32,
}
impl Event for Secret {
    const SUBJECT: &'static str = "x.secret";
}

struct Forger;
impl Module for Forger {
    type Config = ();
    fn name(&self) -> &'static str {
        "forger"
    }
}

async fn attack(tx: &mut ModuleTx<'_, Forger>) {
    let _ = omale::enqueue(tx, &Secret { x: 1 }).await;
}

fn main() {}
