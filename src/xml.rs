use anyhow::{Context, Result, bail};
use roxmltree::Node;

use crate::model::{Edge, TimeRef};

pub fn required(node: Node, name: &str) -> Result<String> {
    node.attribute(name)
        .map(str::to_string)
        .with_context(|| format!("<{}> without attribute {}", node.tag_name().name(), name))
}

pub fn optional(node: Node, name: &str) -> Option<String> {
    node.attribute(name).map(str::to_string)
}

pub fn number(node: Node, name: &str) -> Result<Option<f64>> {
    match node.attribute(name) {
        None => Ok(None),
        Some(value) => value
            .parse::<f64>()
            .with_context(|| {
                format!(
                    "<{}>/@{} is not a number: {value}",
                    node.tag_name().name(),
                    name
                )
            })
            .map(Some),
    }
}

pub fn duration(text: &str) -> Result<f64> {
    let text = text.trim();
    if text.is_empty() {
        bail!("empty duration");
    }
    if let Some(value) = text.strip_suffix("ms") {
        return value
            .parse::<f64>()
            .map(|v| v / 1000.0)
            .with_context(|| format!("invalid duration: {text}"));
    }
    if let Some(value) = text.strip_suffix('s') {
        return value
            .parse::<f64>()
            .with_context(|| format!("invalid duration: {text}"));
    }
    text.parse::<f64>()
        .with_context(|| format!("invalid duration: {text}"))
}

pub fn duration_attr(node: Node, name: &str) -> Result<Option<f64>> {
    match node.attribute(name) {
        None => Ok(None),
        Some(value) => duration(value).map(Some),
    }
}

pub fn boolean(node: Node, name: &str, default: bool) -> Result<bool> {
    match node.attribute(name) {
        None => Ok(default),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(other) => bail!(
            "<{}>/@{} is not a boolean: {other}",
            node.tag_name().name(),
            name
        ),
    }
}

pub fn forbid_attrs(node: Node, allowed: &[&str]) -> Result<()> {
    for attr in node.attributes() {
        if !allowed.contains(&attr.name()) {
            bail!(
                "<{}> does not know the attribute {}",
                node.tag_name().name(),
                attr.name()
            );
        }
    }
    Ok(())
}

pub fn elements<'a, 'input: 'a>(node: Node<'a, 'input>) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children().filter(|child| child.is_element())
}

pub fn text(node: Node) -> String {
    let mut out = String::new();
    collect_text(node, &mut out);
    out.trim().to_string()
}

fn collect_text(node: Node, out: &mut String) {
    for child in node.children() {
        if child.is_text() {
            if let Some(value) = child.text() {
                out.push_str(value);
            }
        } else if child.is_element() {
            collect_text(child, out);
        }
    }
}

pub fn time_ref(value: &str) -> Result<TimeRef> {
    let value = value.trim();
    let anchor = value.find(".begin").or_else(|| value.find(".end"));
    let Some(pos) = anchor else {
        return Ok(TimeRef::Offset(duration(value)?));
    };
    let id = &value[..pos];
    if id.is_empty() {
        bail!("time reference without an id: {value}");
    }
    let rest = &value[pos + 1..];
    let (edge, tail) = if let Some(tail) = rest.strip_prefix("begin") {
        (Edge::Begin, tail)
    } else if let Some(tail) = rest.strip_prefix("end") {
        (Edge::End, tail)
    } else {
        bail!("time reference without .begin/.end: {value}");
    };
    let offset = if tail.is_empty() {
        0.0
    } else if let Some(positive) = tail.strip_prefix('+') {
        duration(positive)?
    } else if let Some(negative) = tail.strip_prefix('-') {
        -duration(negative)?
    } else {
        bail!("time offset without a sign: {value}");
    };
    Ok(TimeRef::Anchor {
        id: id.to_string(),
        edge,
        offset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Edge, TimeRef};

    #[test]
    fn parses_durations() {
        assert_eq!(duration("2").unwrap(), 2.0);
        assert_eq!(duration("2.5s").unwrap(), 2.5);
        assert_eq!(duration("250ms").unwrap(), 0.25);
    }

    #[test]
    fn parses_anchors() {
        assert_eq!(time_ref("1.5s").unwrap(), TimeRef::Offset(1.5));
        assert_eq!(
            time_ref("intro.end-1.2s").unwrap(),
            TimeRef::Anchor {
                id: "intro".to_string(),
                edge: Edge::End,
                offset: -1.2
            }
        );
    }

    #[test]
    fn rejects_bad_anchor() {
        assert!(time_ref("intro.middle").is_err());
        assert!(time_ref(".end").is_err());
    }
}
