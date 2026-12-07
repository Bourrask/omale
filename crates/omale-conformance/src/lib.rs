//! The guarantee suite: omale's enforced rules defended against regression.
//!
//! - `tests/conformance/` — one test binary, a module per guarantee, grouped
//!   by area (events, storage, host, access, frontend, testing).
//! - `tests/compile_fail.rs` — trybuild: misuse that must not compile.
//! - A few binaries of their own, where a test needs its own process:
//!   `config.rs`, `derived_credentials.rs`, `log_source.rs`,
//!   `test_databases_kept.rs`, `nats.rs` (feature `nats`).
//!
//! This library holds the fixture modules several tests share; a fixture
//! only one test uses lives in that test.

pub mod declared;
pub mod grants;
pub mod optional_wiring;
pub mod picky;
pub mod pinger;
pub mod premium;
pub mod registry;
pub mod same_named_dtos;
pub mod speaker;
pub mod tuner;
pub mod vault;

pub use grants::{grant_cap, grant_feature, metered_limit, Biller, Metered, RES_CAP};
pub use picky::{picked, Picky, PickyConfig};
pub use pinger::{produce_ping, Mode, Ping, Pinger};
pub use premium::Premium;
pub use registry::{mirror_rows, set_name, Mirror, NameSet, Registry};
pub use same_named_dtos::{widgets_a, widgets_b};
pub use speaker::{heard, say, Listener, Said, Speaker};
pub use tuner::{Tuner, TunerConfig, TunerNested};
pub use vault::{note_secret, SecretNoted, Vault};
