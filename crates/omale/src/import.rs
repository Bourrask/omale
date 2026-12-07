//! The shared shape of an import op: loading another system's rows into a
//! module's own tables from NDJSON, keyed by that system's ids so a rerun skips
//! what an earlier run imported, with a per-record ledger so every source row
//! is accounted for, and a dry run that rolls back real writes.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::module::ops::OpArgs;
use crate::module::Module;
use crate::module::ModuleTx;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Written (or, in a dry run, would be).
    Imported,
    /// Deliberately not written: already imported, or nothing to import.
    Skipped,
    /// Not written because something is wrong with it.
    Refused,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Imported => "imported",
            Outcome::Skipped => "skipped",
            Outcome::Refused => "refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    /// The record kind (the module's word: `org`, `membership`, `message`…).
    pub kind: String,
    pub legacy_id: String,
    pub outcome: Outcome,
    /// Why, for a skipped or refused record; a note for an imported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImportRun {
    pub input: PathBuf,
    pub ledger: Option<PathBuf>,
    pub dry_run: bool,
}

impl ImportRun {
    /// `input=<path>` (required), `ledger=<path>`, `dry-run` (a bare flag,
    /// or `dry-run=true`).
    pub fn from_args(args: &OpArgs) -> anyhow::Result<Self> {
        let dry_run = match args.get("dry-run") {
            None => false,
            Some("") | Some("true") | Some("1") | Some("yes") => true,
            Some("false") | Some("0") | Some("no") => false,
            Some(other) => anyhow::bail!("argument 'dry-run={other}': expected true or false"),
        };
        Ok(Self {
            input: PathBuf::from(args.require("input")?),
            ledger: args.get("ledger").map(PathBuf::from),
            dry_run,
        })
    }

    /// The input records, one per non-blank line: `(line number, record)`,
    /// or the parse error of that line (a record the module then refuses).
    pub fn records<T: DeserializeOwned>(&self) -> anyhow::Result<Records<T>> {
        Records::open(&self.input)
    }

    /// Written to the `ledger=` file, if one was given.
    pub fn ledger(&self) -> anyhow::Result<Ledger> {
        Ledger::new(self.ledger.as_deref(), self.dry_run)
    }

    /// Commits, or rolls back in a dry run.
    pub async fn settle<M: Module>(&self, tx: ModuleTx<'_, M>) -> anyhow::Result<()> {
        if self.dry_run {
            tx.rollback().await
        } else {
            tx.commit().await
        }
    }
}

/// Streams line by line, so an input of any size fits in memory.
pub struct Records<T> {
    lines: std::io::Lines<BufReader<File>>,
    line: usize,
    _t: PhantomData<T>,
}

impl<T: DeserializeOwned> Records<T> {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let file = File::open(path)
            .map_err(|e| anyhow::anyhow!("import input {}: {e}", path.display()))?;
        Ok(Self {
            lines: BufReader::new(file).lines(),
            line: 0,
            _t: PhantomData,
        })
    }
}

impl<T: DeserializeOwned> Iterator for Records<T> {
    /// A read error ends the import (`Err` outer); a bad line is the
    /// record's own error (`Err` inner).
    type Item = anyhow::Result<(usize, Result<T, String>)>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let raw = match self.lines.next()? {
                Ok(raw) => raw,
                Err(e) => return Some(Err(e.into())),
            };
            self.line += 1;
            if raw.trim().is_empty() {
                continue;
            }
            let parsed =
                serde_json::from_str::<T>(&raw).map_err(|e| format!("invalid_record: {e}"));
            return Some(Ok((self.line, parsed)));
        }
    }
}

/// Per-record outcomes of one import run, streamed to the ledger file and
/// totalled per kind.
pub struct Ledger {
    out: Option<BufWriter<File>>,
    totals: BTreeMap<(String, Outcome), u64>,
    dry_run: bool,
}

impl Ledger {
    pub fn new(path: Option<&Path>, dry_run: bool) -> anyhow::Result<Self> {
        let out = match path {
            Some(p) => {
                Some(BufWriter::new(File::create(p).map_err(|e| {
                    anyhow::anyhow!("import ledger {}: {e}", p.display())
                })?))
            }
            None => None,
        };
        Ok(Self {
            out,
            totals: BTreeMap::new(),
            dry_run,
        })
    }

    pub fn record(
        &mut self,
        kind: &str,
        legacy_id: &str,
        outcome: Outcome,
        reason: Option<&str>,
    ) -> anyhow::Result<()> {
        *self.totals.entry((kind.to_string(), outcome)).or_default() += 1;
        if let Some(out) = &mut self.out {
            let entry = LedgerEntry {
                kind: kind.to_string(),
                legacy_id: legacy_id.to_string(),
                outcome,
                reason: reason.map(str::to_string),
            };
            serde_json::to_writer(&mut *out, &entry)?;
            out.write_all(b"\n")?;
        }
        Ok(())
    }

    pub fn imported(
        &mut self,
        kind: &str,
        legacy_id: &str,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        self.record(kind, legacy_id, Outcome::Imported, note)
    }

    pub fn skipped(&mut self, kind: &str, legacy_id: &str, reason: &str) -> anyhow::Result<()> {
        self.record(kind, legacy_id, Outcome::Skipped, Some(reason))
    }

    pub fn refused(&mut self, kind: &str, legacy_id: &str, reason: &str) -> anyhow::Result<()> {
        self.record(kind, legacy_id, Outcome::Refused, Some(reason))
    }

    pub fn totals(&self) -> &BTreeMap<(String, Outcome), u64> {
        &self.totals
    }

    /// Also prints one line of totals per kind to stdout, for the operator
    /// running the op.
    pub fn finish(mut self) -> anyhow::Result<BTreeMap<(String, Outcome), u64>> {
        if let Some(out) = &mut self.out {
            out.flush()?;
        }
        let mut kinds: Vec<&str> = self.totals.keys().map(|(k, _)| k.as_str()).collect();
        kinds.dedup();
        for kind in kinds {
            let n = |o| {
                self.totals
                    .get(&(kind.to_string(), o))
                    .copied()
                    .unwrap_or(0)
            };
            println!(
                "{kind}: {} imported, {} skipped, {} refused{}",
                n(Outcome::Imported),
                n(Outcome::Skipped),
                n(Outcome::Refused),
                if self.dry_run { " (dry run)" } else { "" }
            );
        }
        Ok(self.totals)
    }
}

pub fn read_ledger(path: &Path) -> anyhow::Result<Records<LedgerEntry>> {
    Records::open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_and_round_trip() {
        let dir = std::env::temp_dir().join(format!("omale-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.ndjson");
        std::fs::write(&input, "{\"a\":1}\n\n{\"a\":\"x\"}\n{\"a\":3}\n").unwrap();
        let ledger = dir.join("ledger.ndjson");
        let args = OpArgs::parse(&[
            format!("input={}", input.display()),
            format!("ledger={}", ledger.display()),
            "dry-run".into(),
        ]);
        let run = ImportRun::from_args(&args).unwrap();
        assert!(run.dry_run);

        #[derive(Deserialize)]
        struct A {
            a: i64,
        }
        let recs: Vec<(usize, Result<A, String>)> =
            run.records::<A>().unwrap().map(Result::unwrap).collect();
        assert_eq!(recs.len(), 3, "blank lines are not records");
        assert_eq!(recs[0].0, 1);
        assert_eq!(recs[0].1.as_ref().unwrap().a, 1);
        assert_eq!(recs[1].0, 3, "line numbers count blank lines");
        assert!(recs[1].1.is_err());

        let mut l = run.ledger().unwrap();
        l.imported("thing", "1", None).unwrap();
        l.refused("thing", "2", "bad").unwrap();
        l.skipped("other", "3", "already_imported").unwrap();
        let totals = l.finish().unwrap();
        assert_eq!(totals[&("thing".into(), Outcome::Imported)], 1);
        let back: Vec<LedgerEntry> = read_ledger(&ledger)
            .unwrap()
            .map(|r| r.unwrap().1.unwrap())
            .collect();
        assert_eq!(back.len(), 3);
        assert_eq!(back[1].outcome, Outcome::Refused);
        assert_eq!(back[1].reason.as_deref(), Some("bad"));
        assert_eq!(back[0].reason, None);

        assert!(
            !ImportRun::from_args(&OpArgs::parse(&["input=x".to_string()]))
                .unwrap()
                .dry_run
        );
        assert!(
            ImportRun::from_args(&OpArgs::parse(&["dry-run=maybe".into(), "input=x".into()]))
                .is_err()
        );
        assert!(ImportRun::from_args(&OpArgs::parse(&[])).is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
