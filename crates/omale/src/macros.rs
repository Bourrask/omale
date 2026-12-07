//! Macros re-exported at the crate root for module authors.

/// Embeds a directory at compile time as an [`omale::Dir`](crate::Dir): a module's
/// built UI for [`Module::frontend`](crate::Module::frontend):
///
/// ```ignore
/// static UI: omale::Dir = omale::include_dir!("$CARGO_MANIFEST_DIR/ui/dist");
/// ```
///
/// Wraps `include_dir::include_dir!`, whose expansion names the
/// `include_dir` crate by path; the wrapper puts it in scope, and modules
/// need no direct dependency.
#[macro_export]
macro_rules! include_dir {
    ($($path:tt)+) => {{
        use $crate::__include_dir as include_dir;
        include_dir::include_dir!($($path)+)
    }};
}

/// Declares a module's event contract. Used *inside* `impl Module`:
///
/// ```ignore
/// impl Module for Reports {
///     fn name(&self) -> &'static str { "reports" }
///     omale::contract! {
///         produces: [ReportFiled],
///         consumes: [MemberAdded],
///     }
/// }
/// ```
///
/// Groups are optional but ordered (`produces`, then `consumes`, then
/// `replicates`, then `snapshot`), separated by commas; a trailing comma is
/// optional. Listing an event without the matching
/// `Produces`/`Consumes`/`Replicates`/`Snapshots` impl is a compile error:
/// the macro is the single source of the list; declarations and impls cannot
/// drift.
///
/// `replicates:` declares a module-owned state copy: the framework
/// generates the consumer from `Replicates::fold` and bootstraps the replica
/// from the producer's `snapshot:` when the module joins late.
///
/// In `consumes:` and `replicates:`, `optional Type` marks an edge the
/// module can live without (`consumes: [BookAdded, optional LoanOpened]`).
/// An impl setting `NECESSITY = Necessity::Optional` does the same; either is
/// enough.
///
/// `snapshot:` takes one event type (`snapshot: Grant,`) or a list
/// (`snapshot: [MembershipChanged, TeamRenamed],`), one
/// `Snapshots<E>` impl per listed type, each bootstrapping the replicas of
/// its own subject.
#[macro_export]
macro_rules! contract {
    // List form first: a `ty` fragment cannot parse `[A, B]` and a failed
    // fragment parse is fatal: the literal `[` must pick the arm.
    (
        $(produces: [$($p:ty),* $(,)?] $(,)?)?
        $(consumes: [$($c:tt)*] $(,)?)?
        $(replicates: [$($r:tt)*] $(,)?)?
        $(snapshot: [$($s:ty),* $(,)?] $(,)?)?
    ) => {
        fn contract(&self) -> $crate::Contract {
            #[allow(unused_mut)]
            let mut c = $crate::Contract::new();
            $($( c.produces_for::<$p, Self>(); )*)?
            $( $crate::__contract_edges!(c, consumes; $($c)*); )?
            $( $crate::__contract_edges!(c, replicates; $($r)*); )?
            $($( c.snapshot_for::<$s, Self>(); )*)?
            c
        }
    };
    (
        $(produces: [$($p:ty),* $(,)?] $(,)?)?
        $(consumes: [$($c:tt)*] $(,)?)?
        $(replicates: [$($r:tt)*] $(,)?)?
        $(snapshot: $s:ty $(,)?)?
    ) => {
        fn contract(&self) -> $crate::Contract {
            #[allow(unused_mut)]
            let mut c = $crate::Contract::new();
            $($( c.produces_for::<$p, Self>(); )*)?
            $( $crate::__contract_edges!(c, consumes; $($c)*); )?
            $( $crate::__contract_edges!(c, replicates; $($r)*); )?
            $( c.snapshot_for::<$s, Self>(); )?
            c
        }
    };
}

/// One `consumes:` or `replicates:` list of `contract!`, each entry `Type` or
/// `optional Type`. `$c` is passed in for the generated calls to name the
/// caller's binding despite hygiene.
#[doc(hidden)]
#[macro_export]
macro_rules! __contract_edges {
    ($c:ident, $group:ident; ) => {};
    ($c:ident, consumes; optional $t:ty $(, $($rest:tt)*)?) => {
        $c.consumes_optional_for::<$t, Self>();
        $( $crate::__contract_edges!($c, consumes; $($rest)*); )?
    };
    ($c:ident, replicates; optional $t:ty $(, $($rest:tt)*)?) => {
        $c.replicates_optional_for::<$t, Self>();
        $( $crate::__contract_edges!($c, replicates; $($rest)*); )?
    };
    ($c:ident, consumes; $t:ty $(, $($rest:tt)*)?) => {
        $c.consumes_for::<$t, Self>();
        $( $crate::__contract_edges!($c, consumes; $($rest)*); )?
    };
    ($c:ident, replicates; $t:ty $(, $($rest:tt)*)?) => {
        $c.replicates_for::<$t, Self>();
        $( $crate::__contract_edges!($c, replicates; $($rest)*); )?
    };
}
