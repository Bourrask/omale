# Event sourcing

`omale-es` stores an aggregate as its own stream of events, kept in the module's
schema. An _aggregate_ is a piece of state, such as an account, that you rebuild
by replaying its events. Each change appends events inside an ordinary
`ModuleTx`: the append, a read model update and outgoing
[events](concepts.md#event) commit together or not at all.

Use it when the history is the state (ledgers, quotas, audits) or when
concurrent writers must never lose an update. Full example:
[`event_sourcing.rs`](../crates/omale-conformance/tests/conformance/events/event_sourcing.rs).

## 1. Write the aggregate

First call `omale_es::provision(mc)` from `Module::start`. It creates the
`_omale_events` table.

The aggregate is a `Default` value that `fold` updates with each event. `KIND`
tells its streams apart from other aggregates'. Commands are plain types.
`decide` is a pure function. It takes the current state and a command, and
returns new events or a refusal.

```rust
#[derive(Default)]
pub struct Account { balance: i64 }

#[derive(Serialize, Deserialize)]
pub enum AccountEvent { Deposited { amount: i64 }, Withdrawn { amount: i64 } }

impl Aggregate for Account {
    type Event = AccountEvent;
    const KIND: &'static str = "account";
    fn fold(&mut self, ev: &AccountEvent) {
        match ev { AccountEvent::Deposited { amount } => self.balance += amount,
                   AccountEvent::Withdrawn { amount } => self.balance -= amount }
    }
}

#[derive(Debug)]
pub struct InsufficientFunds; // plus Display and std::error::Error

pub enum Command { Deposit(i64), Withdraw(i64) }

pub fn decide(acc: &Account, cmd: &Command) -> anyhow::Result<Vec<AccountEvent>> {
    Ok(match *cmd {
        Command::Deposit(amount) => vec![AccountEvent::Deposited { amount }],
        Command::Withdraw(amount) if amount > acc.balance => return Err(InsufficientFunds.into()),
        Command::Withdraw(amount) => vec![AccountEvent::Withdrawn { amount }],
    })
}
```

## 2. Run a command

## Running a command

`exec(mc, org, stream, decide, project)` loads the stream, decides, appends at
the loaded version and projects, all in one transaction. When another writer
appended first, it reloads and decides again (up to five attempts), so callers
only see a `VersionConflict` (a 409 through `ApiError`) under heavy contention.

`org` binds the transaction. Pass `Some(scope.org())` for an aggregate that
belongs to an org: the projection may then touch org tables, and every event
it enqueues carries the org, so consumers writing org tables run bound to it.
Pass `None` only for a genuinely global aggregate; its events reach consumers
unbound, and a consumer touching an org table dead-letters them. Put the org
in the stream id too: the event store itself is not org-filtered.

```rust
async fn withdraw(
    scope: OrgScope,
    Extension(mc): Extension<ModuleCtx<Bank>>,
    Path((_, id)): Path<(String, String)>,
    Json(body): Json<Amount>,
) -> Result<StatusCode, ApiError> {
    let stream = StreamId(format!("{}/{id}", scope.org().0));
    let cmd = Command::Withdraw(body.amount);
    let res = exec::<Account, _, _, _>(
        &mc,
        Some(scope.org()),
        &stream,
        |acc| decide(acc, &cmd),
        |tx, events| Box::pin(project(tx, id.clone(), events)),
    )
    .await;
    match res {
        Ok(_version) => Ok(StatusCode::NO_CONTENT),
        Err(EsError::Other(e)) if e.downcast_ref::<InsufficientFunds>().is_some() => Err(
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "insufficient_funds"),
        ),
        Err(e) => Err(e.into()),
    }
}
```

`org` binds the transaction to an [org](concepts.md#org). Pass
`Some(scope.org())` for an aggregate that belongs to an org. The projection may
then touch org tables, and every event it enqueues carries the org. Put the org
in the stream id too, because the event store itself does not filter by org.

## 3. Write the projection

`project(tx, events)` runs only in the winning attempt and receives just the
newly appended events: not the folded state, not the new version. Keep read
models incremental (`UPDATE ... SET balance = balance + $1`), or carry what
the read model needs inside the events. `exec` returns the new version after
the commit. Integration events for other modules are enqueued here, so they
commit with the append:

```rust
async fn project(tx: &mut ModuleTx<'static, Bank>, account: String, events: &[AccountEvent])
    -> anyhow::Result<()> {
    for ev in events {
        let delta = match ev {
            AccountEvent::Deposited { amount } => *amount,
            AccountEvent::Withdrawn { amount } => -amount,
        };
        enqueue(tx, &BalanceChanged { account: account.clone(), delta }).await?;
    }
    Ok(())
}
```

`project` runs only in the attempt that wins. It receives only the newly
appended events, not the folded state or the new version. Keep read models
incremental (`UPDATE ... SET balance = balance + $1`), or carry what the read
model needs inside the events. `exec` returns the new version after the commit.

## 4. Test the retry

With the [test host](testing.md), two joined `exec` calls on one stream
interleave at the database awaits. This proves the retry works:

```rust
let deposit = |n| exec::<Account, _, _, _>(&mc, Some(&acme), &stream,
    move |acc| decide(acc, &Command::Deposit(n)),
    |tx, events| Box::pin(project(tx, "a1".into(), events)));
let (a, b) = tokio::join!(deposit(10), deposit(20));
assert_eq!(a? + b?, 1 + 2, "both landed, one retried");
assert_eq!(app.staged::<BalanceChanged>().await?.len(), 2);
```

## What can go wrong

- **`VersionConflict` (409 through `ApiError`).** Five attempts all lost to
  other writers. This only happens under heavy contention.
- **A refusal from `decide` turns into a 500.** It arrives as `EsError::Other`.
  Downcast it, as `withdraw` does above, to answer a precise status.
- **Events dead-letter at a consumer.** A global aggregate (`org` is `None`)
  enqueues events without an org. A consumer that touches an org table refuses
  them. Pass `Some(org)` for anything that belongs to an org.
- **Another module depends on your stream's types.** Publish a declared `Event`
  from `project` (here `BalanceChanged`, listed in `produces`), never the
  aggregate's own event type.

## Details

- Versions count per aggregate kind and stream id; two kinds may share a
  stream id.
- `decide` returning no events is a no-op: repeating a command that changes
  nothing is safe.
- A breaking change to an event's shape bumps `SCHEMA_VERSION` and overrides
  `upcast` to read the old shape.
