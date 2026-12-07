/// One page's own document head and server-rendered start, for a page that
/// must read right without JavaScript (a crawler, a link preview).
///
/// `title` and `description` replace the template's (or are added) and carry
/// over to any `og:` meta the template has. `body` is shown at the start of
/// `#root` until the SPA replaces it.
///
/// `lang`, `title`, `description` and `canonical` are escaped; `head` and
/// `body` are inserted verbatim, so they must be the product's own markup,
/// never a visitor's input.
#[derive(Clone, Debug, Default)]
pub struct PageHead {
    pub lang: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub canonical: Option<String>,
    pub head: String,
    pub body: String,
}

/// A browser translator replaces React-owned text nodes with its own
/// wrappers, after which React can no longer swap them: a select's label or
/// a locale switch appends text instead of replacing it. Shells localize
/// themselves, and every served page opts out, whatever template it ships.
pub(crate) fn with_translation_opt_out(raw: &str) -> String {
    let tag_end = |s: &str, tag: &str| {
        s.find(tag)
            .and_then(|i| s[i..].find('>').map(|j| (i, i + j)))
    };
    let mut html = raw.to_owned();
    if let Some((start, end)) = tag_end(&html, "<html") {
        if !html[start..end].contains("translate=") {
            html.insert_str(start + "<html".len(), " translate=\"no\"");
        }
    }
    if !html.contains("content=\"notranslate\"") {
        let at = tag_end(&html, "<head").map_or(0, |(_, end)| end + 1);
        html.insert_str(at, "<meta name=\"google\" content=\"notranslate\" />");
    }
    html
}

pub(crate) fn with_page_head(html: &str, head: &PageHead) -> String {
    let mut html = html.to_owned();
    if let Some(lang) = &head.lang {
        if let Some((start, end)) = tag_at(&html, "<html", |_| true) {
            let tag = set_attr(&html[start..end], "lang", &escape(lang));
            html.replace_range(start..end, &tag);
        }
    }
    if let Some(title) = &head.title {
        let element = format!("<title>{}</title>", escape(title));
        match (html.find("<title>"), html.find("</title>")) {
            (Some(start), Some(end)) if start < end => {
                html.replace_range(start..end + "</title>".len(), &element)
            }
            _ => insert_in_head(&mut html, &element),
        }
        set_meta(&mut html, "property=\"og:title\"", title, false);
    }
    if let Some(description) = &head.description {
        set_meta(&mut html, "name=\"description\"", description, true);
        set_meta(&mut html, "property=\"og:description\"", description, false);
    }
    if let Some(canonical) = &head.canonical {
        let link = format!("<link rel=\"canonical\" href=\"{}\" />", escape(canonical));
        match tag_at(&html, "<link", |t| t.contains("rel=\"canonical\"")) {
            Some((start, end)) => html.replace_range(start..end, &link),
            None => insert_in_head(&mut html, &link),
        }
    }
    if !head.head.is_empty() {
        insert_in_head(&mut html, &head.head);
    }
    if !head.body.is_empty() {
        let at = tag_at(&html, "<div", |t| t.contains("id=\"root\""))
            .or_else(|| tag_at(&html, "<body", |_| true))
            .map_or(html.len(), |(_, end)| end);
        html.insert_str(at, &head.body);
    }
    html
}

/// Byte range of the first whole `<name …>` tag that `keep` accepts.
fn tag_at(html: &str, name: &str, keep: impl Fn(&str) -> bool) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(i) = html[from..].find(name) {
        let start = from + i;
        let end = start + html[start..].find('>')? + 1;
        let named = html[start + name.len()..]
            .starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/');
        if named && keep(&html[start..end]) {
            return Some((start, end));
        }
        from = end;
    }
    None
}

fn set_attr(tag: &str, name: &str, value: &str) -> String {
    let needle = format!(" {name}=\"");
    if let Some(i) = tag.find(&needle) {
        let at = i + needle.len();
        if let Some(len) = tag[at..].find('"') {
            return format!("{}{value}{}", &tag[..at], &tag[at + len..]);
        }
    }
    let close = if tag.ends_with("/>") { 2 } else { 1 };
    let open = tag[..tag.len() - close].trim_end();
    format!("{open} {name}=\"{value}\"{}", &tag[open.len()..])
}

fn set_meta(html: &mut String, key: &str, text: &str, add_if_missing: bool) {
    let content = escape(text);
    match tag_at(html, "<meta", |t| t.contains(key)) {
        Some((start, end)) => {
            let tag = set_attr(&html[start..end], "content", &content);
            html.replace_range(start..end, &tag);
        }
        None if add_if_missing => {
            insert_in_head(html, &format!("<meta {key} content=\"{content}\" />"))
        }
        None => {}
    }
}

fn insert_in_head(html: &mut String, markup: &str) {
    let at = html.find("</head>").unwrap_or(0);
    html.insert_str(at, markup);
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_head_replaces_the_templates_and_adds_what_it_lacks() {
        let template = "<!doctype html><html translate=\"no\"><head><meta charset=\"UTF-8\" />\
            <title>App</title><meta name=\"description\" content=\"Generic\" />\
            <meta property=\"og:title\" content=\"App\" />\
            <meta property=\"og:description\" content=\"Generic\" /></head>\
            <body><div id=\"root\"><noscript>Enable JavaScript</noscript></div></body></html>";
        let head = PageHead {
            lang: Some("fr".into()),
            title: Some("Prix de l’été <gratuit>".into()),
            description: Some("Un \"calcul\" & plus".into()),
            canonical: Some("https://example.test/?a=1&b=2".into()),
            head: "<link rel=\"alternate\" hreflang=\"en\" href=\"/en\" />".into(),
            body: "<h1>Prix de l’été</h1>".into(),
        };
        let html = with_page_head(template, &head);
        assert!(
            html.contains("<html translate=\"no\" lang=\"fr\">"),
            "{html}"
        );
        assert!(
            html.contains("<title>Prix de l’été &lt;gratuit&gt;</title>"),
            "{html}"
        );
        assert!(!html.contains("<title>App</title>"), "{html}");
        let description = "content=\"Un &quot;calcul&quot; &amp; plus\"";
        assert!(
            html.contains(&format!("<meta name=\"description\" {description} />")),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                "<meta property=\"og:description\" {description} />"
            )),
            "{html}"
        );
        assert!(html
            .contains("<meta property=\"og:title\" content=\"Prix de l’été &lt;gratuit&gt;\" />"));
        assert!(!html.contains("Generic"), "{html}");
        let canonical = "<link rel=\"canonical\" href=\"https://example.test/?a=1&amp;b=2\" />";
        let alternate = "<link rel=\"alternate\" hreflang=\"en\" href=\"/en\" />";
        assert!(
            html.contains(&format!("{canonical}{alternate}</head>")),
            "{html}"
        );
        assert!(
            html.contains("<div id=\"root\"><h1>Prix de l’été</h1><noscript>"),
            "{html}"
        );

        // A bare template gets every tag; an existing lang is replaced.
        let bare = "<html lang=\"en\"><head></head><body><div id=\"root\"></div></body></html>";
        let html = with_page_head(bare, &head);
        assert!(
            html.starts_with("<html lang=\"fr\"><head><title>"),
            "{html}"
        );
        assert!(
            html.contains(&format!("<meta name=\"description\" {description} />")),
            "{html}"
        );
        assert!(
            !html.contains("og:"),
            "no preview tags the template lacks: {html}"
        );

        // An empty head changes nothing.
        assert_eq!(with_page_head(template, &PageHead::default()), template);
    }
}
