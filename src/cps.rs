//! The `cps` commands this tool is built on. Recipes, versions, and
//! repositories are only read and written through them.

use std::{
    cmp::Ordering,
    env,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};

/// The exit status of `cps` for a check that found something.
const FOUND: i32 = 3;
/// The exit status of `cps` for invalid arguments.
const USAGE: i32 = 2;

/// The absolute path of the `cps` executable: `CPS_BIN`, or `cps` on `PATH`.
pub(crate) fn path() -> Result<&'static Path> {
    static CPS: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = CPS.get() {
        return Ok(path);
    }
    let found = match env::var_os("CPS_BIN").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => env::var_os("PATH")
            .iter()
            .flat_map(env::split_paths)
            .map(|dir| dir.join("cps"))
            .find(|path| path.is_file())
            .context("cps is not on PATH; install it or set CPS_BIN")?,
    };
    let found = fs::canonicalize(&found).with_context(|| format!("finding {}", found.display()))?;
    Ok(CPS.get_or_init(|| found))
}

pub(crate) fn command() -> Result<Command> {
    Ok(Command::new(path()?))
}

/// Run a `cps` command with its messages going to standard error, and return
/// its exit status and standard output.
fn output(command: &mut Command) -> Result<(i32, String)> {
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .context("running cps")?;
    let code = output
        .status
        .code()
        .with_context(|| format!("cps was stopped by a signal ({})", output.status))?;
    let stdout = String::from_utf8(output.stdout).context("cps printed invalid UTF-8")?;
    Ok((code, stdout))
}

fn run(command: &mut Command) -> Result<String> {
    let (code, stdout) = output(command)?;
    ensure!(
        code == 0,
        "{} failed with exit status {code}",
        describe(command)
    );
    Ok(stdout)
}

/// The subcommand of a `cps` invocation, for error messages.
fn describe(command: &Command) -> String {
    command
        .get_args()
        .filter_map(OsStr::to_str)
        .take_while(|arg| !arg.starts_with('-') && !arg.contains(['/', '=']))
        .take(3)
        .fold("cps".to_owned(), |text, arg| text + " " + arg)
}

fn json<T: DeserializeOwned>(command: &mut Command) -> Result<T> {
    serde_json::from_str(&run(command)?)
        .with_context(|| format!("reading the output of {}", describe(command)))
}

/// A recipe in build order, from `cps recipe order --json`.
#[derive(Debug, Deserialize)]
pub(crate) struct QueuedRecipe {
    pub(crate) recipe: PathBuf,
    pub(crate) after: Vec<Predecessor>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Predecessor {
    pub(crate) recipe: PathBuf,
}

/// The recipes found under `paths`, each after those it depends on.
pub(crate) fn recipe_order(paths: &[PathBuf]) -> Result<Vec<QueuedRecipe>> {
    json(
        command()?
            .args(["recipe", "order", "--json", "--"])
            .args(paths),
    )
}

/// One recipe, from `cps recipe show --json`.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Recipe {
    pub(crate) recipe: PathBuf,
    pub(crate) version: Option<String>,
    pub(crate) upstream_version: Option<String>,
    pub(crate) packages: Vec<Package>,
    pub(crate) sources: Vec<Source>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Package {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) source_repo: Option<String>,
    pub(crate) homepage: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Source {
    pub(crate) name: String,
    pub(crate) urls: Vec<String>,
}

/// Describe the recipes found under `paths`, without `.in` templates.
pub(crate) fn show_recipes(paths: &[PathBuf]) -> Result<Vec<Recipe>> {
    json(
        command()?
            .args(["recipe", "show", "--json", "--"])
            .args(paths),
    )
}

/// Describe one recipe file.
pub(crate) fn show_recipe(path: &Path) -> Result<Recipe> {
    let mut recipes = show_recipes(&[path.to_owned()])?;
    ensure!(recipes.len() == 1, "{} is not one recipe", path.display());
    Ok(recipes.remove(0))
}

/// Compare two versions as upgrades do, or `None` when either is not a CPS
/// version.
pub(crate) fn compare_versions(left: &str, right: &str) -> Result<Option<Ordering>> {
    let output = command()?
        .args(["recipe", "compare-versions", "--", left, right])
        .output()
        .context("running cps")?;
    match output.stdout.trim_ascii() {
        b"<" => Ok(Some(Ordering::Less)),
        b"=" => Ok(Some(Ordering::Equal)),
        b">" => Ok(Some(Ordering::Greater)),
        _ if output.status.code() == Some(USAGE) => Ok(None),
        _ => bail!(
            "cps recipe compare-versions failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// Rewrite stale manifest and source pins in the recipes found under `paths`,
/// returning what `cps` printed about them. Sources are looked up next to each
/// recipe, then in the `sources` directories.
pub(crate) fn repin(sources: &[PathBuf], paths: &[PathBuf]) -> Result<String> {
    run(&mut repin_command(&[], sources, paths)?)
}

/// List stale manifest and source pins like [`repin`], one per line, without
/// changing them.
pub(crate) fn stale_pins(sources: &[PathBuf], paths: &[PathBuf]) -> Result<Vec<String>> {
    let (code, stdout) = output(&mut repin_command(&["--check"], sources, paths)?)?;
    ensure!(
        matches!(code, 0 | FOUND),
        "cps recipe repin --check failed with exit status {code}"
    );
    Ok(stdout.lines().map(str::to_owned).collect())
}

fn repin_command(mode: &[&str], sources: &[PathBuf], paths: &[PathBuf]) -> Result<Command> {
    let mut command = command()?;
    command
        .args(["recipe", "repin", "--manifests", "--local-sources"])
        .args(mode);
    for dir in sources {
        command.arg("--sources").arg(dir);
    }
    command.arg("--").args(paths);
    Ok(command)
}

/// Pin a recipe's toolchain publishers, each a name, catalog, and trust root.
pub(crate) fn pin_toolchain<'a>(
    recipe: &Path,
    publishers: impl IntoIterator<Item = (&'a str, &'a str, &'a Path)>,
) -> Result<()> {
    let mut command = command()?;
    command.args(["recipe", "repin"]);
    for (publisher, catalog, trust_root) in publishers {
        command
            .arg("--toolchain-catalog")
            .arg(format!("{publisher}={catalog}"))
            .arg("--trust-root")
            .arg(trust_root);
    }
    run(command.arg("--").arg(recipe)).map(drop)
}

/// Put every source of `recipe` in `cache`, taking files from `local` before
/// downloading them.
pub(crate) fn fetch_sources(recipe: &Path, local: &Path, cache: &Path) -> Result<()> {
    run(command()?
        .args(["source", "fetch", "--from"])
        .arg(local)
        .arg("--cache")
        .arg(cache)
        .arg(recipe))
    .map(drop)
}

/// Create a repository's first trust root.
pub(crate) fn init_trust(repo: &Path, publisher: &str, key: &Path) -> Result<()> {
    run(command()?
        .args(["repo", "trust", "init", "--repo"])
        .arg(repo)
        .args(["--publisher", publisher, "--key"])
        .arg(key))
    .map(drop)
}

/// A signed build bundle and what publishing it needs.
pub(crate) struct Publication<'a> {
    pub(crate) repo: &'a Path,
    pub(crate) key: &'a Path,
    pub(crate) builder_key: &'a Path,
    pub(crate) recipe_sha256: &'a str,
    pub(crate) source_cache: &'a Path,
    pub(crate) bundle: &'a Path,
}

/// Publish a bundle. A failure carries what `cps` reported.
pub(crate) fn publish_bundle(publication: &Publication<'_>) -> Result<()> {
    let output = command()?
        .args(["publish", "bundle", "--repo"])
        .arg(publication.repo)
        .arg("--key")
        .arg(publication.key)
        .arg("--builder-key")
        .arg(publication.builder_key)
        .args(["--recipe-sha256", publication.recipe_sha256])
        .arg("--source-cache")
        .arg(publication.source_cache)
        .arg(publication.bundle)
        .stdin(Stdio::null())
        .output()
        .context("running cps")?;
    let messages = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{}", messages.trim());
    eprint!("{messages}");
    Ok(())
}

/// Start a release track in the new repository `to` from a catalog of `from`.
pub(crate) fn branch_repository(
    from: &Path,
    to: &Path,
    key: &Path,
    catalog: &str,
    track: &str,
) -> Result<()> {
    run(command()?
        .args(["repo", "branch", "--repo"])
        .arg(to)
        .arg("--from")
        .arg(from)
        .args(["--catalog", catalog, "--track", track, "--key"])
        .arg(key))
    .map(drop)
}

/// Sign the current catalog `base` again under the newest trust root.
pub(crate) fn resign(repo: &Path, key: &Path, base: &str) -> Result<()> {
    run(command()?
        .args(["repo", "resign", "--repo"])
        .arg(repo)
        .arg("--key")
        .arg(key)
        .args(["--base", base]))
    .map(drop)
}
