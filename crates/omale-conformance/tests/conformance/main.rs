//! The guarantee suite, one test binary: a module per guarantee, grouped by
//! area; every test boots its own throwaway database. Tests that need a
//! process of their own (env vars, the trybuild run, the NATS server) are
//! separate binaries next to this directory.

mod support;

mod access;
mod events;
mod frontend;
mod host;
mod storage;
mod testing;
