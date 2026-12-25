//! Shared parsing rules for the KDL files this tool owns: `repo.kdl` and the
//! `updates.kdl` files. Recipes and manifests are read through `cps`.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use kdl::{KdlDocument, KdlNode, KdlValue};

/// Read and parse a file, naming it in any error.
pub(crate) fn read<T>(path: &Path, parse: impl FnOnce(&str) -> Result<T>) -> Result<T> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Parse KDL 2.0.
pub(crate) fn document(text: &str) -> Result<KdlDocument> {
    KdlDocument::parse_v2(text).map_err(|error| anyhow::anyhow!("invalid KDL: {error:?}"))
}

/// The one node named `body` of a document whose only other node is the
/// `schema-version 1 kind=KIND` header.
pub(crate) fn body<'a>(doc: &'a KdlDocument, kind: &str, body: &str) -> Result<&'a KdlNode> {
    let header = Fields::read(one(doc, "schema-version")?, 1, &["kind"], false)?;
    ensure!(
        header.required_string("kind")? == kind && header.args[0].as_integer() == Some(1),
        "expected schema-version 1 kind={kind:?}"
    );
    ensure!(
        doc.nodes().len() == 2,
        "expected schema-version and {body} nodes"
    );
    one(doc, body)
}

fn one<'a>(doc: &'a KdlDocument, name: &str) -> Result<&'a KdlNode> {
    let mut nodes = doc
        .nodes()
        .iter()
        .filter(|node| node.name().value() == name);
    let node = nodes
        .next()
        .with_context(|| format!("missing {name} node"))?;
    ensure!(nodes.next().is_none(), "duplicate {name} node");
    Ok(node)
}

/// A node's positional arguments and properties, with unknown ones rejected.
pub(crate) struct Fields<'a> {
    args: Vec<&'a KdlValue>,
    pub(crate) properties: BTreeMap<&'a str, &'a KdlValue>,
}

impl<'a> Fields<'a> {
    pub(crate) fn read(
        node: &'a KdlNode,
        count: usize,
        properties: &[&str],
        children: bool,
    ) -> Result<Self> {
        let name = node.name().value();
        ensure!(
            node.ty().is_none(),
            "type annotations are unsupported on {name}"
        );
        ensure!(
            children || node.children().is_none(),
            "{name} does not take a child block"
        );
        let mut fields = Self {
            args: Vec::new(),
            properties: BTreeMap::new(),
        };
        for entry in node.entries() {
            ensure!(
                entry.ty().is_none(),
                "type annotations are unsupported on {name} values"
            );
            if let Some(key) = entry.name().map(|key| key.value()) {
                ensure!(properties.contains(&key), "unknown {name} property {key}");
                ensure!(
                    fields.properties.insert(key, entry.value()).is_none(),
                    "duplicate {name} property {key}"
                );
            } else {
                fields.args.push(entry.value());
            }
        }
        ensure!(
            fields.args.len() == count,
            "{name} expects {count} positional arguments"
        );
        Ok(fields)
    }

    pub(crate) fn string_arg(&self, index: usize) -> Result<String> {
        self.args[index]
            .as_string()
            .map(str::to_owned)
            .context("expected a string argument")
    }

    pub(crate) fn required_string(&self, key: &str) -> Result<String> {
        self.properties
            .get(key)
            .with_context(|| format!("missing {key} property"))?
            .as_string()
            .map(str::to_owned)
            .with_context(|| format!("{key} must be a string"))
    }
}

/// Reject absolute paths and empty, `.`, or `..` components.
pub(crate) fn validate_path(path: &str) -> Result<()> {
    ensure!(
        !path.contains('\0') && path.split('/').all(|part| !matches!(part, "" | "." | "..")),
        "invalid relative path {path:?}"
    );
    Ok(())
}

/// Check a publisher name, which also names key and trust root files.
pub(crate) fn validate_publisher(publisher: &str) -> Result<()> {
    ensure!(
        publisher.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && publisher
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)),
        "invalid publisher {publisher:?}"
    );
    Ok(())
}
