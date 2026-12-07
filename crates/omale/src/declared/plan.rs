//! Plans: what `op config plan` / `apply` report, with field-level diffs.

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Declared, absent from the database.
    Create,
    /// Managed, and the database differs from the declaration.
    Update,
    /// Declared, present as a UI-made resource: becomes managed (updated
    /// first when it differs).
    Adopt,
    /// Managed, removed from the files, not pruned: becomes UI-made.
    Orphan,
    /// Managed, removed from the files, pruned: deleted.
    Delete,
    Unchanged,
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Action::Create => "create",
            Action::Update => "update",
            Action::Adopt => "adopt",
            Action::Orphan => "orphan",
            Action::Delete => "delete",
            Action::Unchanged => "unchanged",
        })
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub module: String,
    pub kind: String,
    pub key: String,
    pub action: Action,
    /// Managed, and the database no longer matches the last apply.
    pub drift: bool,
    /// Where the declaration comes from (file path, `defaults`, `code`,
    /// `inline config`); `None` for orphans and deletions.
    pub origin: Option<String>,
    /// Kind previews and stand-down notes.
    pub notes: Vec<String>,
    /// What an update (or an adopt that changes the row) rewrites, field by
    /// field — for drift, what the apply overwrites.
    pub diff: Vec<FieldChange>,
    /// `plan` runs every change against the database (rolled back): this
    /// one would fail there, with this error (a name clash, a row in use).
    pub error: Option<String>,
}

/// One field a change rewrites. Values are JSON; `(unset)` when absent;
/// long or multi-line text as `‹N lines #hash›`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldChange {
    /// Dotted path into the spec (`name`, `colors.primary`).
    pub path: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Plan {
    /// Every declared or managed resource, `Unchanged` ones included.
    pub changes: Vec<Change>,
    /// Module-level notes (an apply that would be refused, say).
    pub notes: Vec<String>,
}

impl Plan {
    /// The changes an apply makes (everything but `Unchanged`).
    pub fn pending(&self) -> impl Iterator<Item = &Change> {
        self.changes
            .iter()
            .filter(|c| c.action != Action::Unchanged)
    }

    /// Changes that would fail (`plan` only).
    pub fn failing(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|c| c.error.is_some())
    }

    /// Human-readable, one line per pending change plus drift, then totals.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for n in &self.notes {
            out.push_str(&format!("note: {n}\n"));
        }
        for c in self
            .changes
            .iter()
            .filter(|c| c.action != Action::Unchanged || c.drift)
        {
            out.push_str(&format!(
                "{:<9} {}:{}/{}{}{}{}",
                c.action.to_string(),
                c.module,
                c.kind,
                c.key,
                if c.drift { "  [drift]" } else { "" },
                if c.error.is_some() { "  [fails]" } else { "" },
                c.origin
                    .as_deref()
                    .map(|o| format!("  ({o})"))
                    .unwrap_or_default(),
            ));
            out.push('\n');
            for d in &c.diff {
                out.push_str(&format!(
                    "          {}: {} → {}\n",
                    d.path, d.before, d.after
                ));
            }
            for n in &c.notes {
                out.push_str(&format!("          {n}\n"));
            }
            if let Some(e) = &c.error {
                out.push_str(&format!("          fails: {e}\n"));
            }
        }
        let n = |a: Action| self.changes.iter().filter(|c| c.action == a).count();
        out.push_str(&format!(
            "{} to create, {} to update, {} to adopt, {} to orphan, {} to delete, {} unchanged",
            n(Action::Create),
            n(Action::Update),
            n(Action::Adopt),
            n(Action::Orphan),
            n(Action::Delete),
            n(Action::Unchanged),
        ));
        out
    }
}

pub(super) fn diff_into(
    path: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    out: &mut Vec<FieldChange>,
) {
    let before = before.filter(|v| !v.is_null());
    let after = after.filter(|v| !v.is_null());
    if before == after {
        return;
    }
    if let (Some(Value::Object(b)), Some(Value::Object(a))) = (before, after) {
        let keys: std::collections::BTreeSet<&String> = b.keys().chain(a.keys()).collect();
        for k in keys {
            let p = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            diff_into(&p, b.get(k), a.get(k), out);
        }
        return;
    }
    out.push(FieldChange {
        path: if path.is_empty() {
            "(spec)".into()
        } else {
            path.into()
        },
        before: show(before),
        after: show(after),
    });
}

/// A value for a diff line: JSON; long or multi-line text summarized with
/// a short content hash (two template bodies differ visibly without printing
/// them).
fn show(v: Option<&Value>) -> String {
    use sha2::Digest;
    let hash = |s: &str| {
        sha2::Sha256::digest(s.as_bytes())[..4]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    match v {
        None => "(unset)".into(),
        Some(Value::String(s)) if s.contains('\n') || s.chars().count() > 80 => {
            format!("‹{} lines #{}›", s.lines().count(), hash(s))
        }
        Some(v) => {
            let s = v.to_string();
            if s.chars().count() > 120 {
                format!("{}… #{}", s.chars().take(100).collect::<String>(), hash(&s))
            } else {
                s
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffs_name_fields_and_summarize_text() {
        let before =
            serde_json::json!({"name": "A", "colors": {"primary": "#000"}, "body": "a\nb"});
        let after = serde_json::json!({"name": "B", "colors": {"primary": "#000"}, "body": "a\nc"});
        let mut out = Vec::new();
        diff_into("", Some(&before), Some(&after), &mut out);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[1].path, "name");
        assert_eq!(
            (out[1].before.as_str(), out[1].after.as_str()),
            ("\"A\"", "\"B\"")
        );
        assert!(out[0].before.starts_with("‹2 lines #"), "{:?}", out[0]);
        assert_ne!(out[0].before, out[0].after);
    }
}
