// The target triple names the bundled Postgres archive this binary can run
// (`postgresql-<version>-<target>.tar.gz`, theseus's asset names).
fn main() {
    println!(
        "cargo:rustc-env=OMALE_EMBEDDED_PG_TARGET={}",
        std::env::var("TARGET").expect("cargo sets TARGET for build scripts")
    );
}
