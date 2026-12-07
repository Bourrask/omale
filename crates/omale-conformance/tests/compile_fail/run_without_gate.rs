// A binary that never declares its entitlement gate posture must not compile.

fn main() {
    let _ = omale::Host::new().run();
}
