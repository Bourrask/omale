// Listing an event under `replicates:` without a `Replicates` impl, or under
// `snapshot:` without a `Snapshots` impl, must not compile.

use omale::{contract, Event, Module};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema)]
struct Thing {
    x: i32,
}
impl Event for Thing {
    const SUBJECT: &'static str = "x.thing";
}

struct Sloppy;

#[async_trait::async_trait]
impl Module for Sloppy {
    type Config = ();
    fn name(&self) -> &'static str {
        "sloppy"
    }

    contract! {
        replicates: [Thing],
        snapshot: Thing,
    }
}

fn main() {}
