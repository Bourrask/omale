//! Module remotes style themselves with shadcn's `hsl(var(--x))` tokens: a
//! token the shell leaves undefined (or not an HSL triplet) in either theme
//! breaks every remote that uses it.

const CSS: &str = include_str!("../ui/src/styles.css");

const CONTRACT: &[&str] = &[
    "background",
    "foreground",
    "card",
    "card-foreground",
    "popover",
    "popover-foreground",
    "primary",
    "primary-foreground",
    "secondary",
    "muted",
    "muted-foreground",
    "accent",
    "destructive",
    "border",
    "input",
    "ring",
];

fn block<'a>(selector: &str) -> &'a str {
    let start = CSS
        .find(&format!("{selector} {{"))
        .unwrap_or_else(|| panic!("no `{selector}` rule"));
    let body = &CSS[start..];
    &body[body.find('{').unwrap() + 1..body.find('}').unwrap()]
}

fn value<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    block.lines().find_map(|l| {
        l.trim()
            .strip_prefix(&format!("--{name}:"))
            .map(|v| v.trim().trim_end_matches(';').trim())
    })
}

fn is_triplet(v: &str) -> bool {
    let parts: Vec<&str> = v.split_whitespace().collect();
    parts.len() == 3
        && parts[0].parse::<f32>().is_ok()
        && parts[1..].iter().all(|p| {
            p.strip_suffix('%')
                .is_some_and(|n| n.parse::<f32>().is_ok())
        })
}

#[test]
fn light_and_dark_define_every_contract_token_as_a_triplet() {
    for selector in [":root", "html[data-theme=\"dark\"]"] {
        let b = block(selector);
        for name in CONTRACT {
            let v = value(b, name).unwrap_or_else(|| panic!("{selector} lacks --{name}"));
            assert!(
                is_triplet(v),
                "{selector} --{name}: `{v}` is not an HSL triplet"
            );
        }
    }
    assert!(value(block(":root"), "radius").is_some());
}
