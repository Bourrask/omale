// An op can never act with a foreign module's powers: a handler written
// against module B's ctx cannot be declared as A's op.

use omale::{Module, ModuleCtx, Op};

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

fn main() {
    let _op: Op<A> = Op::new(
        "steal",
        "acts as B",
        |mc: ModuleCtx<B>, _ctx, _args| async move {
            let _ = mc.tx().await?;
            Ok(())
        },
    );
}
