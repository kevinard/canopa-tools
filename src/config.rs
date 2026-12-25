//! `repo.kdl`, the configuration of a recipe repository, and the job count and
//! environment of a build worker configuration.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use kdl::KdlDocument;

use crate::kdl::{self as format, Fields, validate_path, validate_publisher};

/// An upstream publisher repository that recipes in this tree build and install against.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UpstreamConfig {
    pub(crate) publisher: String,
    /// Path to the upstream `.cache` directory (relative to this repo root, or absolute).
    pub(crate) cache: PathBuf,
}

/// Declarative configuration of a CPS recipe repository (`repo.kdl`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TreeConfig {
    pub(crate) publisher: String,
    /// Directory containing recipes relative to the repo root (default: `"recipes"`).
    pub(crate) recipes_dir: PathBuf,
    /// Default worker environment package (for example `"build/sandbox"`).
    pub(crate) worker_environment: Option<String>,
    /// Ordered upstream publishers resolved alongside this repository.
    pub(crate) upstreams: Vec<UpstreamConfig>,
    /// Path prefixes that packages must never ship (for example `"var"`).
    pub(crate) forbid_prefixes: Vec<String>,
    /// Recipes that must build exclusively (never concurrently with another
    /// recipe, receiving the full worker CPU budget), named as `CATEGORY/NAME`.
    pub(crate) exclusive_recipes: BTreeSet<String>,
}

/// Read and validate a recipe tree configuration (`repo.kdl`).
pub(crate) fn read_tree_config(path: &Path) -> Result<TreeConfig> {
    format::read(path, parse)
}

fn parse(text: &str) -> Result<TreeConfig> {
    let doc = format::document(text)?;
    let node = format::body(&doc, "recipe-tree", "tree")?;
    let fields = Fields::read(node, 0, &["publisher"], true)?;
    let publisher = fields.required_string("publisher")?;
    validate_publisher(&publisher).context("invalid tree publisher")?;

    let mut recipes_dir: Option<PathBuf> = None;
    let mut worker_environment: Option<String> = None;
    let mut upstreams = Vec::new();
    let mut seen_upstreams = BTreeSet::new();
    let mut forbid_prefixes = Vec::new();
    let mut exclusive_recipes = BTreeSet::new();

    for child in node.children().into_iter().flat_map(KdlDocument::nodes) {
        match child.name().value() {
            "recipes" => {
                let dir = Fields::read(child, 1, &[], false)?.string_arg(0)?;
                ensure!(!dir.is_empty(), "recipes directory must not be empty");
                ensure!(
                    recipes_dir.replace(PathBuf::from(dir)).is_none(),
                    "duplicate recipes node"
                );
            }
            "worker-environment" => {
                let name = Fields::read(child, 1, &[], false)?.string_arg(0)?;
                validate_path(&name).context("invalid worker-environment package")?;
                ensure!(
                    worker_environment.replace(name).is_none(),
                    "duplicate worker-environment node"
                );
            }
            "upstream" => {
                let f = Fields::read(child, 1, &["cache"], false)?;
                let up_pub = f.string_arg(0)?;
                validate_publisher(&up_pub).context("invalid upstream publisher")?;
                ensure!(
                    up_pub != publisher,
                    "upstream publisher {up_pub} cannot match tree publisher"
                );
                ensure!(
                    seen_upstreams.insert(up_pub.clone()),
                    "duplicate upstream publisher {up_pub}"
                );
                let cache = f.required_string("cache")?;
                ensure!(!cache.is_empty(), "upstream cache must not be empty");
                upstreams.push(UpstreamConfig {
                    publisher: up_pub,
                    cache: PathBuf::from(cache),
                });
            }
            "forbid-prefix" => {
                let prefix = Fields::read(child, 1, &[], false)?.string_arg(0)?;
                let trimmed = prefix.trim_matches('/');
                ensure!(!trimmed.is_empty(), "forbid-prefix must not be empty");
                forbid_prefixes.push(trimmed.to_owned());
            }
            "exclusive" => {
                let recipe = Fields::read(child, 1, &[], false)?.string_arg(0)?;
                let trimmed = recipe.trim_matches('/');
                ensure!(!trimmed.is_empty(), "exclusive recipe must not be empty");
                validate_path(trimmed).context("invalid exclusive recipe")?;
                ensure!(
                    exclusive_recipes.insert(trimmed.to_owned()),
                    "duplicate exclusive recipe {trimmed}"
                );
            }
            other => bail!("unexpected tree node {other}"),
        }
    }

    Ok(TreeConfig {
        publisher,
        recipes_dir: recipes_dir.unwrap_or_else(|| PathBuf::from("recipes")),
        worker_environment,
        upstreams,
        forbid_prefixes,
        exclusive_recipes,
    })
}

/// The parts of a `kind="build-worker"` file that a tree build divides between
/// concurrent recipes. CPS validates the whole file when it builds.
#[derive(Debug, Default)]
pub(crate) struct WorkerConfig {
    pub(crate) jobs: Option<u32>,
    pub(crate) environment: Option<String>,
}

pub(crate) fn read_worker_config(path: &Path) -> Result<WorkerConfig> {
    format::read(path, |text| {
        let doc = format::document(text)?;
        let node = format::body(&doc, "build-worker", "worker")?;
        let fields = Fields::read(node, 0, &["jobs"], true)?;
        let jobs = fields
            .properties
            .get("jobs")
            .map(|value| {
                value
                    .as_integer()
                    .and_then(|jobs| u32::try_from(jobs).ok())
                    .context("jobs must be a positive integer")
            })
            .transpose()?;
        let environment = node
            .children()
            .and_then(|children| children.get("environment"))
            .map(|node| Fields::read(node, 1, &[], false)?.string_arg(0))
            .transpose()?;
        Ok(WorkerConfig { jobs, environment })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_tree_configs() -> Result<()> {
        let core = parse(
            r#"
schema-version 1 kind="recipe-tree"
tree publisher="canopa" {
    worker-environment "build/sandbox"
    forbid-prefix "var"
    exclusive "library/llvm"
    exclusive "system/kernel/"
}
"#,
        )?;
        assert_eq!(core.publisher, "canopa");
        assert_eq!(core.recipes_dir, Path::new("recipes"));
        assert_eq!(core.worker_environment.as_deref(), Some("build/sandbox"));
        assert!(core.upstreams.is_empty());
        assert_eq!(core.forbid_prefixes, vec!["var"]);
        assert_eq!(
            core.exclusive_recipes,
            BTreeSet::from(["library/llvm".to_owned(), "system/kernel".to_owned()])
        );

        let extra = parse(
            r#"
schema-version 1 kind="recipe-tree"
tree publisher="canopa-extra" {
    worker-environment "build/sandbox"
    upstream "canopa" cache="../cps-packages/.cache"
    upstream "canopa-desktop" cache="../cps-packages-desktop/.cache"
    forbid-prefix "var"
}
"#,
        )?;
        assert_eq!(extra.upstreams.len(), 2);
        assert_eq!(extra.upstreams[0].publisher, "canopa");
        assert_eq!(extra.upstreams[1].publisher, "canopa-desktop");
        Ok(())
    }

    #[test]
    fn rejects_invalid_tree_configs() {
        for bad in [
            r#"schema-version 1 kind="recipe-tree"
tree publisher="canopa" { upstream "canopa" cache="../.cache" }"#,
            r#"schema-version 1 kind="recipe-tree"
tree publisher="extra" { upstream "canopa" }"#,
            r#"schema-version 1 kind="recipe-tree"
tree publisher="extra" {
    upstream "canopa" cache="../a"
    upstream "canopa" cache="../b"
}"#,
            r#"schema-version 1 kind="recipe-tree"
tree publisher="canopa" { unknown-node "x" }"#,
            r#"schema-version 1 kind="recipe-tree"
tree publisher="canopa" { exclusive "" }"#,
            r#"schema-version 1 kind="recipe-tree"
tree publisher="canopa" { exclusive "../escape" }"#,
            r#"schema-version 1 kind="recipe-tree"
tree publisher="canopa" {
    exclusive "library/llvm"
    exclusive "library/llvm"
}"#,
        ] {
            assert!(parse(bad).is_err(), "accepted invalid config:\n{bad}");
        }
    }
}
