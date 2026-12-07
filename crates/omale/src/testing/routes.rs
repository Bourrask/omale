//! The route table: every route a listener serves, documented or not.

use crate::testing::TestApp;
use std::collections::HashMap;
/// One route a listener serves, documented or not: its path as registered
/// (`/orgs/{org_id}/items`), the methods it answers (`GET`, `POST`, …; `*`
/// for a service, which answers any), and whether it is a prefix (a
/// `nest_service`: the path and everything under it).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RouteEntry {
    pub path: String,
    pub methods: Vec<String>,
    pub prefix: bool,
}

/// Every route of both listeners ([`TestApp::route_table`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTable {
    pub app: Vec<RouteEntry>,
    pub operator: Vec<RouteEntry>,
}

impl TestApp {
    /// Every route the app and operator listeners serve, including the plain
    /// axum ones OpenAPI leaves out (pages, assets, webhooks, probes). Read from
    /// the routers themselves: an inventory test also sees a route nobody listed.
    pub fn route_table(&self) -> RouteTable {
        RouteTable {
            app: routes_of(&self.app.router()),
            operator: routes_of(&self.operator_router()),
        }
    }
}

/// The tail axum gives a `nest_service` (`/prefix/{*…}`).
const NEST_TAIL: &str = "/{*__private__axum_nest_tail_param}";

/// The methods a `MethodRouter`'s debug output names, in its field order.
const METHODS: [&str; 9] = [
    "get", "head", "delete", "options", "patch", "post", "put", "trace", "connect",
];

/// `router`'s routes, sorted by path, parsed from axum's `Debug` output.
/// That output is not a stable axum API; the conformance suite pins this
/// parse against a known router: a format change fails there instead of
/// listing nothing. Fallbacks are not routes and are left out.
pub fn routes_of(router: &axum::Router) -> Vec<RouteEntry> {
    let debug = format!("{router:?}");
    let path_router = section(&debug, "path_router: PathRouter { ", ", fallback_router: ")
        .unwrap_or_else(|| {
            panic!("route_table: unexpected axum Router debug output: {debug:.200}")
        });
    let routes = section(path_router, "routes: {", "}, node: Node { paths: {")
        .unwrap_or_else(|| panic!("route_table: no routes map in {path_router:.200}"));
    let paths_start = path_router
        .find("node: Node { paths: {")
        .map(|i| i + "node: Node { paths: {".len())
        .expect("route_table: no paths map");
    let paths = &path_router[paths_start..];

    let mut path_by_id: HashMap<String, String> = HashMap::new();
    for (id, value) in entries(paths) {
        let path = value.trim().trim_matches('"').replace("\\\"", "\"");
        path_by_id.insert(id, path);
    }
    let mut out: Vec<RouteEntry> = Vec::new();
    for (id, value) in entries(routes) {
        let Some(path) = path_by_id.get(&id) else {
            panic!("route_table: route {id} has no path");
        };
        let value = value.trim();
        let methods: Vec<String> = if value.starts_with("MethodRouter(") {
            let named: Vec<String> = METHODS
                .iter()
                .filter(|m| {
                    let field = format!("{m}: ");
                    value
                        .find(&field)
                        .is_some_and(|i| !value[i + field.len()..].starts_with("None"))
                })
                .map(|m| m.to_uppercase())
                .collect();
            // `any(handler)`: no method of its own, its own fallback answers
            // every one.
            if named.is_empty() && !value.contains("fallback: Default(") {
                vec!["*".to_string()]
            } else {
                named
            }
        } else if value.starts_with("Route(") {
            vec!["*".to_string()]
        } else {
            panic!("route_table: unknown endpoint for {path}: {value:.80}");
        };
        let (path, prefix) = match path.strip_suffix(NEST_TAIL) {
            Some(p) => (
                if p.is_empty() {
                    "/".to_string()
                } else {
                    p.to_string()
                },
                true,
            ),
            None => (path.clone(), false),
        };
        out.push(RouteEntry {
            path,
            methods,
            prefix,
        });
    }
    // A nest_service is registered under its prefix, at it and at it with a
    // trailing slash: one entry.
    let prefixes: Vec<String> = out
        .iter()
        .filter(|r| r.prefix)
        .map(|r| r.path.clone())
        .collect();
    out.retain(|r| {
        r.prefix
            || r.methods != ["*"]
            || !prefixes
                .iter()
                .any(|p| r.path == *p || r.path.strip_suffix('/') == Some(p.as_str()))
    });
    out.sort();
    out.dedup();
    out
}

/// The text between `start` and the first `end` after it.
fn section<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let i = s.find(start)? + start.len();
    let j = s[i..].find(end)? + i;
    Some(&s[i..j])
}

/// A debug map's `RouteId(n): value` entries, split at the top level
/// (values hold parentheses, braces and quoted strings).
fn entries(map: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = map;
    while let Some(i) = rest.find("RouteId(") {
        let after = &rest[i + "RouteId(".len()..];
        let Some(close) = after.find(')') else { break };
        let id = after[..close].to_string();
        let mut value_start = &after[close + 1..];
        value_start = value_start.trim_start_matches(':').trim_start();
        // The value runs to the next top-level `, RouteId(` or the map's end.
        let (mut depth, mut quoted, mut end) = (0i32, false, value_start.len());
        let bytes = value_start.as_bytes();
        let mut k = 0;
        while k < bytes.len() {
            match bytes[k] {
                b'\\' if quoted => k += 1,
                b'"' => quoted = !quoted,
                b'(' | b'{' | b'[' if !quoted => depth += 1,
                b')' | b'}' | b']' if !quoted => {
                    if depth == 0 {
                        end = k;
                        break;
                    }
                    depth -= 1;
                }
                b',' if !quoted && depth == 0 => {
                    end = k;
                    break;
                }
                _ => {}
            }
            k += 1;
        }
        out.push((id, value_start[..end].to_string()));
        rest = &value_start[end..];
    }
    out
}
