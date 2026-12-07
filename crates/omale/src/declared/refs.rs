//! References between declared resources (`module:kind/key`), and the key
//! and slug rules.

use serde::Serialize;

/// A reference to a declared resource by key: `module:kind/key`, e.g.
/// `reports:schedule/month-end`, spelled as a string in TOML. Return it from
/// [`Kind::references`](super::Kind::references) so the host checks it at boot.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ref {
    pub module: String,
    pub kind: String,
    pub key: String,
}

impl Ref {
    pub fn new(module: impl Into<String>, kind: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            kind: kind.into(),
            key: key.into(),
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("'{s}' is not a reference (expected 'module:kind/key')");
        let (module, rest) = s.split_once(':').ok_or_else(bad)?;
        let (kind, key) = rest.split_once('/').ok_or_else(bad)?;
        if module.is_empty() || !valid_kind_name(kind) {
            return Err(bad());
        }
        check_key(key).map_err(|e| format!("'{s}': {e}"))?;
        Ok(Self::new(module, kind, key))
    }
}

impl std::fmt::Display for Ref {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}/{}", self.module, self.kind, self.key)
    }
}

impl Serialize for Ref {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Ref {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ref::parse(&s).map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for Ref {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "DeclaredRef".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "A declared resource by key: module:kind/key",
        })
    }
}

/// Resource keys: lowercase letters, digits, `-`, `_`, `.`; starting with a
/// letter or digit; at most 128 characters. Keys stay stable across renames
/// because the display name is a spec field.
pub fn check_key(key: &str) -> Result<(), String> {
    let ok = !key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && key.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.'
        });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "key '{key}': use lowercase letters, digits, '-', '_' or '.', starting with a \
             letter or digit (at most 128)"
        ))
    }
}

/// A key from a display name, for resources made in a UI: lowercase ASCII
/// letters and digits, `-` between words, Latin accents transliterated
/// (`Démo — été` → `demo-ete`), at most 100 characters; `fallback` when
/// nothing is left. Always a valid [`check_key`] key — pair it with a
/// uniqueness suffix (`-2`, `-3`, …) where keys collide.
pub fn slug(name: &str, fallback: &str) -> String {
    let mut out = String::new();
    fn push(s: &str, out: &mut String) {
        for c in s.chars() {
            if c == '-' && (out.is_empty() || out.ends_with('-')) {
                continue;
            }
            out.push(c);
        }
    }
    for ch in name.chars().flat_map(char::to_lowercase) {
        let t: &str = match ch {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ą' | 'ă' => "a",
            'æ' => "ae",
            'ç' | 'ć' | 'č' => "c",
            'ď' | 'đ' | 'ð' => "d",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => "e",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => "i",
            'ł' => "l",
            'ñ' | 'ń' | 'ň' => "n",
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' | 'ő' => "o",
            'œ' => "oe",
            'ř' => "r",
            'ß' => "ss",
            'ś' | 'š' | 'ş' | 'ș' => "s",
            'ť' | 'ţ' | 'ț' => "t",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
            'ý' | 'ÿ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            c if c.is_ascii_alphanumeric() => {
                let mut b = [0u8; 4];
                push(c.encode_utf8(&mut b), &mut out);
                continue;
            }
            _ => "-",
        };
        push(t, &mut out);
    }
    let out: String = out.trim_end_matches('-').chars().take(100).collect();
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        fallback.to_string()
    } else {
        out.to_string()
    }
}

pub(super) fn valid_kind_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_parse_and_print() {
        let r = Ref::parse("reports:schedule/month-end").unwrap();
        assert_eq!(r, Ref::new("reports", "schedule", "month-end"));
        assert_eq!(r.to_string(), "reports:schedule/month-end");
        for bad in [
            "reports",
            "reports:schedule",
            ":schedule/x",
            "reports:Schedule/x",
            "reports:schedule/Bad Key",
        ] {
            assert!(Ref::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn slugs_transliterate() {
        assert_eq!(slug("Leads 2026", "x"), "leads-2026");
        assert_eq!(slug("  Été 2026 — offre!", "x"), "ete-2026-offre");
        assert_eq!(slug("Démo — été", "x"), "demo-ete");
        assert_eq!(slug("Œuvre straße", "x"), "oeuvre-strasse");
        assert_eq!(slug("!!!", "item"), "item");
        assert!(check_key(&slug("Ça marche", "x")).is_ok());
    }

    #[test]
    fn keys() {
        assert!(check_key("trial-ending_7.d").is_ok());
        assert!(check_key("-x").is_err());
        assert!(check_key("").is_err());
        assert!(check_key("Upper").is_err());
    }
}
