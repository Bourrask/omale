//! Dead letters: events a consumer gave up on after its retries, kept with
//! the full envelope for an operator to replay or discard.

use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct DeadLetter {
    pub id: i64,
    pub event_id: Uuid,
    /// The consumer that failed.
    pub module: String,
    /// Namespaced, as published.
    pub subject: String,
    /// The producing module.
    pub source: String,
    pub error: String,
    pub attempts: i32,
    pub payload: serde_json::Value,
    pub age_secs: i64,
    pub org: Option<String>,
    /// Who caused the event, as stamped on its envelope.
    pub actor: Option<String>,
}

const COLUMNS: &str = "id, event_id, module, subject, source, error, attempts, payload, \
                       extract(epoch FROM now() - created_at)::int8, org, actor";

fn from_row(r: &sqlx::postgres::PgRow) -> DeadLetter {
    DeadLetter {
        id: r.get(0),
        event_id: r.get(1),
        module: r.get(2),
        subject: r.get(3),
        source: r.get(4),
        error: r.get(5),
        attempts: r.get(6),
        payload: r.get(7),
        age_secs: r.get(8),
        org: r.get(9),
        actor: r.get(10),
    }
}

#[derive(Debug, Clone)]
pub struct Replayed {
    pub id: i64,
    pub event_id: Uuid,
    /// Outbox position in the producer's schema.
    pub seq: i64,
    /// Every dead letter of this event, the replayed one included: the event
    /// reaches each consumer without an inbox row; their rows would be
    /// stale.
    pub cleared: Vec<i64>,
}

#[derive(Debug)]
pub enum ReplayError {
    NotFound(i64),
    /// The producer is not in this instance's profile; its outbox is not
    /// known here.
    ProducerAbsent(String),
    Db(sqlx::Error),
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "no dead letter {id}"),
            Self::ProducerAbsent(m) => {
                write!(f, "producing module '{m}' is not part of this profile")
            }
            Self::Db(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ReplayError {}

impl From<sqlx::Error> for ReplayError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

/// Oldest first, optionally one consumer's.
pub async fn list(host_pool: &PgPool, module: Option<&str>) -> sqlx::Result<Vec<DeadLetter>> {
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM omale.dlq WHERE $1::text IS NULL OR module = $1 ORDER BY id"
    ))
    .bind(module)
    .fetch_all(host_pool)
    .await?;
    Ok(rows.iter().map(from_row).collect())
}

pub async fn get(host_pool: &PgPool, id: i64) -> sqlx::Result<Option<DeadLetter>> {
    let row = sqlx::query(&format!("SELECT {COLUMNS} FROM omale.dlq WHERE id = $1"))
        .bind(id)
        .fetch_optional(host_pool)
        .await?;
    Ok(row.as_ref().map(from_row))
}

/// Re-stages the event into the producer's outbox with the same event id
/// instead of delivering it directly, sending it through the real relay:
/// consumers that already processed it dedup, the failed ones get a fresh
/// delivery, and a new failure dead-letters again. Needs no relay lease; the
/// serving instances' relays publish the row.
pub async fn replay(
    host_pool: &PgPool,
    schema_of: &(dyn Fn(&str) -> Option<String> + Sync),
    id: i64,
) -> Result<Replayed, ReplayError> {
    let mut tx = host_pool.begin().await?;
    let row = sqlx::query(
        "SELECT event_id, subject, source, schema_version::int4, correlation_id, payload, org, \
                actor, actor_operator, traceparent \
         FROM omale.dlq WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ReplayError::NotFound(id))?;
    let event_id: Uuid = row.get(0);
    let source: String = row.get(2);
    let schema = schema_of(&source).ok_or(ReplayError::ProducerAbsent(source.clone()))?;
    // The DLQ records the absolute subject, the outbox the module-relative
    // one; `omale.*` subjects are absolute in both.
    let absolute: String = row.get(1);
    let relative = absolute
        .strip_prefix(&format!("{source}."))
        .filter(|_| !absolute.starts_with("omale."))
        .unwrap_or(&absolute);
    let (seq,): (i64,) = sqlx::query_as(&format!(
        "INSERT INTO \"{schema}\"._omale_outbox \
             (event_id, subject, schema_version, correlation_id, payload, org, \
              actor, actor_operator, traceparent) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING seq"
    ))
    .bind(event_id)
    .bind(relative)
    .bind(row.get::<i32, _>(3) as i16)
    .bind(row.get::<Option<Uuid>, _>(4))
    .bind(row.get::<serde_json::Value, _>(5))
    .bind(row.get::<Option<String>, _>(6))
    .bind(row.get::<Option<String>, _>(7))
    .bind(row.get::<bool, _>(8))
    .bind(row.get::<Option<String>, _>(9))
    .fetch_one(&mut *tx)
    .await?;
    let cleared: Vec<i64> =
        sqlx::query_scalar("DELETE FROM omale.dlq WHERE event_id = $1 RETURNING id")
            .bind(event_id)
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    tracing::info!(id, %event_id, seq, ?cleared, "dead letter replayed");
    Ok(Replayed {
        id,
        event_id,
        seq,
        cleared,
    })
}

/// Each event once, even when it dead-lettered more than once for `module`.
pub async fn replay_consumer(
    host_pool: &PgPool,
    schema_of: &(dyn Fn(&str) -> Option<String> + Sync),
    module: &str,
) -> Result<Vec<Replayed>, ReplayError> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT min(id) FROM omale.dlq WHERE module = $1 GROUP BY event_id ORDER BY min(id)",
    )
    .bind(module)
    .fetch_all(host_pool)
    .await?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        match replay(host_pool, schema_of, id).await {
            Ok(r) => out.push(r),
            // A concurrent replay or discard got there first.
            Err(ReplayError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// The event is dropped for that consumer for good; logged, since nothing
/// else records it.
pub async fn discard(host_pool: &PgPool, id: i64) -> sqlx::Result<Option<DeadLetter>> {
    let Some(r) = sqlx::query(&format!(
        "DELETE FROM omale.dlq WHERE id = $1 RETURNING {COLUMNS}"
    ))
    .bind(id)
    .fetch_optional(host_pool)
    .await?
    else {
        return Ok(None);
    };
    let dl = from_row(&r);
    tracing::warn!(
        id,
        event_id = %dl.event_id,
        module = %dl.module,
        subject = %dl.subject,
        payload = %dl.payload,
        "dead letter discarded"
    );
    Ok(Some(dl))
}

/// The `op host dlq list` table.
pub fn render(rows: &[DeadLetter]) -> String {
    if rows.is_empty() {
        return "no dead letters\n".to_string();
    }
    let header = ["ID", "MODULE", "EVENT", "ATTEMPTS", "AGE", "ERROR"];
    let cells: Vec<[String; 6]> = rows
        .iter()
        .map(|d| {
            [
                d.id.to_string(),
                d.module.clone(),
                d.subject.clone(),
                d.attempts.to_string(),
                age(d.age_secs),
                first_line(&d.error),
            ]
        })
        .collect();
    let mut width = header.map(str::len);
    for row in &cells {
        for (w, c) in width.iter_mut().zip(row) {
            *w = (*w).max(c.chars().count());
        }
    }
    let line = |cols: [&str; 6]| {
        let mut s = String::new();
        for (i, c) in cols.iter().enumerate() {
            if i == cols.len() - 1 {
                s.push_str(c);
            } else {
                s.push_str(&format!("{c:<w$}  ", w = width[i]));
            }
        }
        s.push('\n');
        s
    };
    let mut out = line(header);
    for row in &cells {
        out.push_str(&line(row.each_ref().map(String::as_str)));
    }
    out.push_str(&format!(
        "{} dead letter{}\n",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" }
    ));
    out
}

/// The `op host dlq show` detail: the whole error and payload, which the
/// list cuts.
pub fn render_one(d: &DeadLetter) -> String {
    let or_dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
    let fields = [
        ("id", d.id.to_string()),
        ("event", d.subject.clone()),
        ("event id", d.event_id.to_string()),
        ("consumer", d.module.clone()),
        ("producer", d.source.clone()),
        ("org", or_dash(&d.org)),
        ("actor", or_dash(&d.actor)),
        ("attempts", d.attempts.to_string()),
        ("age", age(d.age_secs)),
    ];
    let mut out = String::new();
    for (k, v) in fields {
        out.push_str(&format!("{k:<10}{v}\n"));
    }
    out.push_str("error\n");
    for line in d.error.lines() {
        out.push_str(&format!("  {line}\n"));
    }
    out.push_str("payload\n");
    let payload =
        serde_json::to_string_pretty(&d.payload).unwrap_or_else(|_| d.payload.to_string());
    out.push_str(&payload);
    out.push('\n');
    out
}

fn age(secs: i64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn first_line(error: &str) -> String {
    const MAX: usize = 100;
    let line = error.lines().next().unwrap_or_default();
    if line.chars().count() > MAX {
        format!("{}...", line.chars().take(MAX).collect::<String>())
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(id: i64, module: &str, error: &str, age_secs: i64) -> DeadLetter {
        DeadLetter {
            id,
            event_id: Uuid::nil(),
            module: module.into(),
            subject: "pinger.conformance.ping".into(),
            source: "pinger".into(),
            error: error.into(),
            attempts: 3,
            org: None,
            actor: None,
            payload: serde_json::json!({}),
            age_secs,
        }
    }

    #[test]
    fn renders_a_table_with_ages_and_first_error_lines() {
        let out = render(&[
            dl(3, "picky", "picky is broken\ncaused by: x", 125),
            dl(12, "digest", "boom", 90_000),
        ]);
        assert_eq!(
            out,
            "ID  MODULE  EVENT                    ATTEMPTS  AGE  ERROR\n\
             3   picky   pinger.conformance.ping  3         2m   picky is broken\n\
             12  digest  pinger.conformance.ping  3         1d   boom\n\
             2 dead letters\n"
        );
        assert_eq!(render(&[]), "no dead letters\n");
    }

    #[test]
    fn long_errors_are_cut() {
        let long = "x".repeat(150);
        assert_eq!(first_line(&long).len(), 103);
        assert_eq!(age(59), "59s");
        assert_eq!(age(3600), "1h");
    }

    #[test]
    fn shows_one_dead_letter_in_full() {
        let mut d = dl(3, "picky", "picky is broken\ncaused by: x", 125);
        d.org = Some("acme".into());
        d.payload = serde_json::json!({"n": 42});
        assert_eq!(
            render_one(&d),
            "id        3\n\
             event     pinger.conformance.ping\n\
             event id  00000000-0000-0000-0000-000000000000\n\
             consumer  picky\n\
             producer  pinger\n\
             org       acme\n\
             actor     -\n\
             attempts  3\n\
             age       2m\n\
             error\n  picky is broken\n  caused by: x\n\
             payload\n{\n  \"n\": 42\n}\n"
        );
    }
}
