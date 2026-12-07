//! An embedded Postgres the binary owns, for desktop and standalone installs
//! with no external database. Its reason to exist is the unattended
//! major-version upgrade: an app update that bumps the pinned Postgres major
//! must migrate the user's cluster on their machine, crash-safely, before the
//! app serves. Start at [`EmbeddedDb::start`]; ship a [`fetch_bundle`]
//! directory with the app to never touch the network.

mod bundle;
mod db;
mod server;
mod tzdata;
mod unpack;
mod upgrade;

pub use bundle::fetch_bundle;
pub use db::{DbOptions, EmbeddedDb};
