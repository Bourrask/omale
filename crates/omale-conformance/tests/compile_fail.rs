//! Some guarantees are only real if the violation does not compile: each
//! program in `compile_fail/` must fail to build, with the expected error.
//! The `.stderr` files are specific to the pinned rustc; regenerate them on a
//! compiler bump, never hand-edit.

#[test]
fn misuse_does_not_compile() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/compile_fail/run_without_gate.rs");
    t.compile_fail("tests/compile_fail/enqueue_unproduced.rs");
    t.compile_fail("tests/compile_fail/wrong_module_tx.rs");
    t.compile_fail("tests/compile_fail/contract_missing_impl.rs");
    t.compile_fail("tests/compile_fail/replicates_missing_impl.rs");
    t.compile_fail("tests/compile_fail/op_foreign_ctx.rs");
}
