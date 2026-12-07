//! Operator commands: modules declare them and the host owns the CLI. A
//! module never parses argv, and every op runs with the same wiring and config
//! as serving.

use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use crate::host::AppCtx;
use crate::module::Module;
use crate::module::{ModuleCtx, ModuleRuntime};

type OpFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

/// The handler gets its own module's `ModuleCtx` and nothing more: an op
/// cannot act as another module.
pub struct Op<M: Module> {
    pub(crate) name: &'static str,
    pub(crate) about: &'static str,
    pub(crate) run: Box<dyn Fn(ModuleCtx<M>, AppCtx, OpArgs) -> OpFuture + Send + Sync>,
}

impl<M: Module> Op<M> {
    /// Handlers that need deployment config must read `mc.config()`: a
    /// `&self` capture in `ops()` is frozen before config is resolved.
    pub fn new<F, Fut>(name: &'static str, about: &'static str, f: F) -> Self
    where
        F: Fn(ModuleCtx<M>, AppCtx, OpArgs) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        Self {
            name,
            about,
            run: Box::new(move |mc, ctx, args| Box::pin(f(mc, ctx, args))),
        }
    }
}

/// The `key=value` arguments after the op name. A bare word is a flag with
/// an empty value; the last occurrence of a key wins.
#[derive(Clone, Debug, Default)]
pub struct OpArgs {
    pairs: Vec<(String, String)>,
    bare: Vec<String>,
}

impl OpArgs {
    pub fn parse(raw: &[String]) -> Self {
        Self {
            pairs: raw
                .iter()
                .map(|a| match a.split_once('=') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => (a.clone(), String::new()),
                })
                .collect(),
            bare: raw.iter().filter(|a| !a.contains('=')).cloned().collect(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Like [`get`](Self::get), but an empty value (a bare flag, `k=`) is
    /// absent.
    pub fn get_nonempty(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// The arguments without `=`, in order.
    pub fn positional(&self) -> impl Iterator<Item = &str> {
        self.bare.iter().map(String::as_str)
    }

    pub fn require(&self, key: &str) -> anyhow::Result<&str> {
        self.get(key)
            .ok_or_else(|| anyhow::anyhow!("missing argument '{key}=<value>'"))
    }

    pub fn get_parse<T: FromStr>(&self, key: &str) -> anyhow::Result<Option<T>>
    where
        T::Err: std::fmt::Display,
    {
        self.get(key)
            .map(|v| {
                v.parse()
                    .map_err(|e| anyhow::anyhow!("argument '{key}={v}': {e}"))
            })
            .transpose()
    }
}

pub(crate) struct ErasedOp {
    pub(crate) module: &'static str,
    pub(crate) name: &'static str,
    pub(crate) about: &'static str,
    pub(crate) run: Box<dyn Fn(Arc<ModuleRuntime>, AppCtx, OpArgs) -> OpFuture + Send + Sync>,
}

/// Called at `.module(m)` time while `M` is concrete; dispatch then needs
/// only the runtime.
pub(crate) fn erase<M: Module>(module: &'static str, op: Op<M>) -> ErasedOp {
    ErasedOp {
        module,
        name: op.name,
        about: op.about,
        run: Box::new(move |rt, ctx, args| (op.run)(ModuleCtx::<M>::__from_runtime(rt), ctx, args)),
    }
}

pub enum OpInvocation {
    Run {
        module: String,
        name: String,
        args: OpArgs,
    },
    List,
}

/// `None` means "not an op invocation: serve". Products with their own CLI
/// must not claim the literal `op` subcommand.
pub fn op_invocation_from_env() -> Option<OpInvocation> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    op_invocation(&argv)
}

pub(crate) fn op_invocation(argv: &[String]) -> Option<OpInvocation> {
    if argv.first().map(String::as_str) != Some("op") {
        return None;
    }
    match (argv.get(1), argv.get(2)) {
        (Some(module), Some(name)) => Some(OpInvocation::Run {
            module: module.clone(),
            name: name.clone(),
            args: OpArgs::parse(&argv[3..]),
        }),
        _ => Some(OpInvocation::List),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn argv_parsing() {
        assert!(op_invocation(&v(&[])).is_none());
        assert!(op_invocation(&v(&["serve"])).is_none());
        assert!(matches!(
            op_invocation(&v(&["op"])),
            Some(OpInvocation::List)
        ));
        assert!(matches!(
            op_invocation(&v(&["op", "todos"])),
            Some(OpInvocation::List)
        ));
        match op_invocation(&v(&["op", "todos", "reseed", "tenant=acme", "dry"])) {
            Some(OpInvocation::Run { module, name, args }) => {
                assert_eq!(module, "todos");
                assert_eq!(name, "reseed");
                assert_eq!(args.get("tenant"), Some("acme"));
                assert_eq!(args.get("dry"), Some(""));
                assert_eq!(args.get("missing"), None);
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn args_last_wins_and_parse() {
        let args = OpArgs::parse(&v(&["n=1", "n=2"]));
        assert_eq!(args.get_parse::<i64>("n").unwrap(), Some(2));
        assert!(args.require("missing").is_err());
        assert!(args.get_parse::<i64>("n").is_ok());
        let bad = OpArgs::parse(&v(&["n=x"]));
        assert!(bad.get_parse::<i64>("n").is_err());
    }
}
