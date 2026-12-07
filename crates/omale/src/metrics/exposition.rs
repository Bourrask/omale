//! The exposition parsed back into a [`Snapshot`], for an operator console
//! that keeps its own history without running a scraper.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::MetricKind;

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Snapshot {
    pub families: Vec<MetricFamily>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MetricFamily {
    /// The family name (`omale_outbox_backlog`, `mail_messages`); a
    /// counter's samples carry `_total`, a histogram's `_bucket` / `_sum` /
    /// `_count`.
    pub name: String,
    pub kind: MetricKind,
    pub help: String,
    /// The module that registered it; `None` for the framework's own.
    pub module: Option<String>,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Sample {
    pub name: String,
    pub labels: Vec<(String, String)>,
    pub value: f64,
}

impl Snapshot {
    pub fn family(&self, name: &str) -> Option<&MetricFamily> {
        self.families.iter().find(|f| f.name == name)
    }

    pub fn samples(&self) -> impl Iterator<Item = (&MetricFamily, &Sample)> {
        self.families
            .iter()
            .flat_map(|f| f.samples.iter().map(move |s| (f, s)))
    }

    /// The first sample named `sample` whose labels include every pair of
    /// `labels` (extra labels allowed).
    pub fn value(&self, sample: &str, labels: &[(&str, &str)]) -> Option<f64> {
        self.samples()
            .map(|(_, s)| s)
            .find(|s| {
                s.name == sample
                    && labels
                        .iter()
                        .all(|(k, v)| s.labels.iter().any(|(sk, sv)| sk == k && sv == v))
            })
            .map(|s| s.value)
    }
}

/// Parse OpenMetrics / Prometheus text. Lenient: an unparsable line is
/// skipped.
pub fn parse_exposition(text: &str) -> Snapshot {
    let mut families: Vec<MetricFamily> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut family_for = |name: &str, families: &mut Vec<MetricFamily>| -> usize {
        *index.entry(name.to_string()).or_insert_with(|| {
            families.push(MetricFamily {
                name: name.to_string(),
                kind: MetricKind::Unknown,
                help: String::new(),
                module: None,
                samples: Vec::new(),
            });
            families.len() - 1
        })
    };
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if let Some(meta) = line.strip_prefix("# ") {
            let mut parts = meta.splitn(3, ' ');
            let (Some(what), Some(name)) = (parts.next(), parts.next()) else {
                continue;
            };
            let rest = parts.next().unwrap_or("");
            match what {
                "HELP" => {
                    let i = family_for(name, &mut families);
                    families[i].help = unescape_help(rest.strip_suffix('.').unwrap_or(rest));
                    current = Some(i);
                }
                "TYPE" => {
                    let i = family_for(name, &mut families);
                    families[i].kind = match rest {
                        "counter" => MetricKind::Counter,
                        "gauge" => MetricKind::Gauge,
                        "histogram" => MetricKind::Histogram,
                        "info" => MetricKind::Info,
                        _ => MetricKind::Unknown,
                    };
                    current = Some(i);
                }
                _ => {}
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let Some(sample) = parse_sample(line) else {
            continue;
        };
        let i = match current {
            Some(i) if sample.name.starts_with(&families[i].name) => i,
            _ => family_for(&sample.name, &mut families),
        };
        families[i].samples.push(sample);
    }
    Snapshot { families }
}

fn unescape_help(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\\\", "\\")
}

fn parse_sample(line: &str) -> Option<Sample> {
    let name_end = line.find(['{', ' '])?;
    let name = line[..name_end].to_string();
    let mut labels = Vec::new();
    let mut rest = &line[name_end..];
    if let Some(body) = rest.strip_prefix('{') {
        let mut chars = body.char_indices().peekable();
        let mut end = None;
        loop {
            while chars.peek().is_some_and(|(_, c)| *c == ',' || *c == ' ') {
                chars.next();
            }
            match chars.peek() {
                Some((i, '}')) => {
                    end = Some(*i);
                    break;
                }
                None => break,
                _ => {}
            }
            let mut key = String::new();
            for (_, c) in chars.by_ref() {
                if c == '=' {
                    break;
                }
                key.push(c);
            }
            if chars.next().map(|(_, c)| c) != Some('"') {
                return None;
            }
            let mut value = String::new();
            let mut escaped = false;
            for (_, c) in chars.by_ref() {
                if escaped {
                    value.push(match c {
                        'n' => '\n',
                        other => other,
                    });
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                } else {
                    value.push(c);
                }
            }
            labels.push((key, value));
        }
        rest = &body[end? + 1..];
    }
    let value = rest.split_whitespace().next()?;
    let value = match value {
        "+Inf" | "Inf" => f64::INFINITY,
        "-Inf" => f64::NEG_INFINITY,
        v => v.parse().ok()?,
    };
    Some(Sample {
        name,
        labels,
        value,
    })
}

/// A sample's canonical series key: `name{k="v",…}` (labels as given).
pub fn series_key(sample: &Sample) -> String {
    if sample.labels.is_empty() {
        return sample.name.clone();
    }
    let mut s = sample.name.clone();
    s.push('{');
    for (i, (k, v)) in sample.labels.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(
            s,
            "{k}=\"{}\"",
            v.replace('\\', "\\\\").replace('"', "\\\"")
        );
    }
    s.push('}');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openmetrics_text() {
        let text = "# HELP a_total_x Things.\n# TYPE a_total_x counter\n\
                    a_total_x_total{k=\"v\\\"q\",route=\"/x/{id}\"} 3\n\
                    # HELP h Latency.\n# TYPE h histogram\n\
                    h_bucket{le=\"0.1\"} 1\nh_bucket{le=\"+Inf\"} 2\nh_sum 0.3\nh_count 2\n\
                    # HELP g A gauge.\n# TYPE g gauge\ng 1.5\n# EOF\n";
        let s = parse_exposition(text);
        assert_eq!(s.families.len(), 3);
        let a = s.family("a_total_x").unwrap();
        assert_eq!(a.kind, MetricKind::Counter);
        assert_eq!(a.help, "Things");
        assert_eq!(
            a.samples[0].labels,
            vec![
                ("k".to_string(), "v\"q".to_string()),
                ("route".to_string(), "/x/{id}".to_string())
            ]
        );
        assert_eq!(
            s.value("a_total_x_total", &[("route", "/x/{id}")]),
            Some(3.0)
        );
        let h = s.family("h").unwrap();
        assert_eq!(h.samples.len(), 4);
        assert_eq!(s.value("h_bucket", &[("le", "+Inf")]), Some(2.0));
        assert_eq!(s.value("g", &[]), Some(1.5));
        assert_eq!(
            series_key(&a.samples[0]),
            "a_total_x_total{k=\"v\\\"q\",route=\"/x/{id}\"}"
        );
    }
}
