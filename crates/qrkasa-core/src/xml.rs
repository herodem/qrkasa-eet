//! Tiny XML helpers.
//!
//! Outgoing messages are generated as strings directly in Exclusive XML Canonicalization
//! (exc-c14n) form, so no general-purpose XML/C14N library is needed. Incoming EET
//! responses have a small fixed shape; we only need to find a few elements by local
//! name and read their attributes and text.

/// Escapes an attribute value the way exc-c14n serialises it.
pub fn escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// Renders `name="value"` pairs sorted by name (exc-c14n order for un-prefixed attributes).
pub fn attrs(pairs: &[(&str, String)]) -> String {
    let mut sorted: Vec<_> = pairs.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    sorted.iter().map(|(k, v)| format!(" {k}=\"{}\"", escape_attr(v))).collect()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#xA;", "\n")
        .replace("&#xD;", "\r")
        .replace("&#x9;", "\t")
        .replace("&amp;", "&")
}

/// A parsed start tag with attributes (namespace prefixes stripped) and its text content.
#[derive(Debug, Clone, Default)]
pub struct Element {
    pub attrs: Vec<(String, String)>,
    pub text: String,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Finds all elements with the given local name (any namespace prefix).
pub fn find_all(xml: &str, local_name: &str) -> Vec<Element> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt + 1..];
        if rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('!') {
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let tag = &rest[..gt];
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let name_end = tag.find(|c: char| c.is_whitespace()).unwrap_or(tag.len());
        let name = &tag[..name_end];
        if local(name) != local_name {
            continue;
        }
        let mut el = Element { attrs: parse_attrs(&tag[name_end..]), text: String::new() };
        if !self_closing {
            let after = &rest[gt + 1..];
            let close = format!("</{name}>");
            if let Some(end) = after.find(&close) {
                el.text = unescape(after[..end].trim());
            }
        }
        out.push(el);
    }
    out
}

pub fn find(xml: &str, local_name: &str) -> Option<Element> {
    find_all(xml, local_name).into_iter().next()
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].trim();
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else { break };
        let Some(end) = after[1..].find(quote) else { break };
        if !name.starts_with("xmlns") {
            out.push((local(name).to_string(), unescape(&after[1..1 + end])));
        }
        rest = after[end + 2..].trim_start();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_elements_regardless_of_prefix() {
        let x = r#"<a:Odpoved xmlns:a="x"><a:Hlavicka uuid_zpravy="u1" dat_prij='t'/>
            <a:Chyba kod="3" test="true">XML zprava &amp; chyba</a:Chyba></a:Odpoved>"#;
        let h = find(x, "Hlavicka").unwrap();
        assert_eq!(h.attr("uuid_zpravy"), Some("u1"));
        assert_eq!(h.attr("dat_prij"), Some("t"));
        let c = find(x, "Chyba").unwrap();
        assert_eq!(c.attr("kod"), Some("3"));
        assert_eq!(c.text, "XML zprava & chyba");
        assert!(find(x, "Potvrzeni").is_none());
    }

    #[test]
    fn attributes_sorted_and_escaped() {
        assert_eq!(attrs(&[("b", "1".into()), ("a", "x\"<&".into())]), r#" a="x&quot;&lt;&amp;" b="1""#);
    }
}
