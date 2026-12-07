//! The composition root: the binary is the one place that knows every module
//! (listed in [`omale_example_basic::host`]): what a product contains is
//! checked by the compiler. No authenticator is installed here because the
//! deployment picks one through `OMALE_AUTH`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr because stdout carries an op's output. Kept alive
    // until exit to flush buffered telemetry.
    let _telemetry = omale::telemetry::init()?;

    omale_example_basic::host()
        // `run()` only exists once a gate posture is chosen; `Open` is the
        // explicit "no entitlement provider" choice.
        .entitlement(omale::Open)
        .run()
        .await
}
