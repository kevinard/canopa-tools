//! Publish bundles that another machine built (`canopa-tools receive`); see
//! `remote` for that machine's side.
//!
//! The builder runs recipes, so it holds no catalog key, and nothing it sends
//! is trusted. It uploads each submission to its own directory of an inbox:
//!
//! ```text
//! INBOX/ID/bundle/            the output of `cps build --key`
//! INBOX/ID/sources/           a source cache with the sources the repository lacks
//! INBOX/ID.json               {"commit": "...", "recipe": "CATEGORY/NAME"}, uploaded last
//! ```
//!
//! A bundle is published when its recipe is the one in a commit of the
//! approved branch. The outcome is written to `results/ID.json` beside the
//! repository.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use kdl::{KdlDocument, KdlNode, KdlNodeFormat};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::{
    build::{
        ActivePublisher, approve_in_policy, bundle_packages, collect_newer_track_repos,
        ensure_policy, pin_toolchain, write_toolchain_config,
    },
    bump::check_newest_first,
    config::read_tree_config,
    cps::{self, Publication},
    kdl::{document, validate_path},
    tree::{
        TreeContext, acquire_lock, git_output, git_stdout, newest_trust_root, read_current_opt,
        sha256_file, write_file_atomic,
    },
};

const SUBMISSION_LIMIT: u64 = 4096;

/// What a builder says about its upload.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    /// The commit whose recipe was built.
    pub(crate) commit: String,
    /// The recipe, as `CATEGORY/NAME`.
    pub(crate) recipe: String,
}

/// The outcome of a submission, which the builder reads.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub(crate) enum Outcome {
    Published { recipe: String, catalog: String },
    Rejected { reason: String },
}

/// The branch whose recipes may be published: `main` of the checkout's
/// `origin`, or the release branch of its track.
pub(crate) fn approved_ref(ctx: &TreeContext) -> String {
    match &ctx.track {
        Some(track) => format!("refs/remotes/origin/release/{track}"),
        None => "refs/remotes/origin/main".to_owned(),
    }
}

pub(crate) fn fetch_approved(ctx: &TreeContext) -> Result<()> {
    git_stdout(&ctx.root, &["fetch", "--quiet", "origin"]).map(drop)
}

pub(crate) fn is_approved(ctx: &TreeContext, commit: &str, approved: &str) -> Result<bool> {
    let args = ["merge-base", "--is-ancestor", commit, approved];
    Ok(git_output(&ctx.root, &args)?.status.success())
}

/// Publish or reject every complete submission in `inbox`, and remove it.
///
/// When the approved branch cannot be fetched, submissions stay in the inbox
/// for the next run.
pub(crate) fn receive(ctx: &TreeContext, inbox: &Path) -> Result<()> {
    let repo = ctx.repo_dir();
    ensure!(
        repo.join("trust").is_dir() && repo.join("builder-public.der").is_file(),
        "{} needs a trust root and the builder's public key, builder-public.der",
        repo.display()
    );
    ensure_policy(&repo.join("publish-policy.kdl"), &ctx.config.publisher)?;

    let _lock = acquire_lock(&ctx.publish_lock_path(), true)?;
    loop {
        let ready = ready_submissions(inbox)?;
        if ready.is_empty() {
            return Ok(());
        }
        // A listed submission names a commit that was pushed before this fetch.
        fetch_approved(ctx)?;
        for id in ready {
            let upload = inbox.join(&id);
            let marker = inbox.join(format!("{id}.json"));
            let result = ctx.state_dir.join("results").join(format!("{id}.json"));
            // A result without a removal is what an interrupted run leaves.
            if !result.is_file() {
                let outcome =
                    accept(ctx, &upload, &marker).unwrap_or_else(|error| Outcome::Rejected {
                        reason: format!("{error:#}"),
                    });
                match &outcome {
                    Outcome::Published { recipe, catalog } => {
                        println!("published {recipe} ({id}): catalog {catalog}");
                    }
                    Outcome::Rejected { reason } => println!("rejected {id}: {reason}"),
                }
                write_file_atomic(&result, &serde_json::to_vec(&outcome)?)?;
                fs::set_permissions(&result, fs::Permissions::from_mode(0o644))?;
            }
            if upload.symlink_metadata().is_ok() {
                fs::remove_dir_all(&upload)
                    .with_context(|| format!("removing {}", upload.display()))?;
            }
            fs::remove_file(&marker).with_context(|| format!("removing {}", marker.display()))?;
        }
    }
}

/// The names of the uploads whose `ID.json` has arrived.
fn ready_submissions(inbox: &Path) -> Result<Vec<String>> {
    let mut ready = Vec::new();
    for entry in fs::read_dir(inbox).with_context(|| format!("reading {}", inbox.display()))? {
        let entry = entry?;
        // rsync writes a hidden temporary file first.
        if entry.file_type()?.is_file()
            && let Some(id) = entry.file_name().to_str()
            && let Some(id) = id.strip_suffix(".json")
            && !id.starts_with('.')
        {
            ready.push(id.to_owned());
        }
    }
    ready.sort();
    Ok(ready)
}

/// Check one upload against the recipe in Git and publish it.
fn accept(ctx: &TreeContext, upload: &Path, submission: &Path) -> Result<Outcome> {
    fs::create_dir_all(ctx.work_dir())?;
    let work = tempfile::Builder::new()
        .prefix("receive-")
        .tempdir_in(ctx.work_dir())?;
    // The builder can still write to its upload, so check and publish a copy.
    let received = work.path().join("received");
    ensure!(
        upload
            .symlink_metadata()
            .is_ok_and(|upload| upload.is_dir()),
        "the upload has no directory"
    );
    copy_upload(upload, &received)?;
    let bundle = received.join("bundle");
    let sources = received.join("sources");
    fs::create_dir_all(&sources)?;

    let submission = read_submission(submission)?;
    let Submission { commit, recipe } = &submission;
    let approved = approved_ref(ctx);
    ensure!(
        is_approved(ctx, commit, &approved)?,
        "commit {commit} is not in {approved}"
    );
    let tree = work.path().join("tree");
    let reviewed = extract_recipe(ctx, commit, recipe, &tree)?;
    let config = read_tree_config(&tree.join("repo.kdl"))?;
    ensure!(
        config.publisher == ctx.config.publisher,
        "commit {commit} belongs to publisher {}",
        config.publisher
    );

    let built = bundle.join("build.kdl");
    let environment = config.worker_environment.as_deref();
    let publishers = match_recipe(ctx, &reviewed, &built, environment)?
        .with_context(|| format!("the bundle's recipe is not {recipe} of commit {commit}"))?;
    let packages = bundle_packages(&bundle, &config.forbid_prefixes)?;
    if ctx.track.is_some() {
        let problems = check_newest_first(&reviewed, &collect_newer_track_repos(ctx)?)?;
        ensure!(problems.is_empty(), "{}", problems.join("; "));
    }

    let repo = ctx.repo_dir();
    let policy = repo.join("publish-policy.kdl");
    let recipe_sha256 = sha256_file(&built)?;
    write_toolchain_config(&ctx.state_dir.join("toolchain.kdl"), &publishers)?;
    let before = fs::read(&policy)?;
    for (name, version) in &packages {
        // The policy resolves paths from the repository.
        let toolchain = Path::new("../toolchain.kdl");
        approve_in_policy(&policy, name, version, &recipe_sha256, Some(toolchain))?;
    }
    if let Err(error) = cps::publish_bundle(&Publication {
        repo: &repo,
        key: &ctx.publisher_key_path(),
        builder_key: &repo.join("builder-public.der"),
        recipe_sha256: &recipe_sha256,
        source_cache: &sources,
        bundle: &bundle,
    }) {
        write_file_atomic(&policy, &before)?;
        return Err(error);
    }
    Ok(Outcome::Published {
        recipe: submission.recipe,
        catalog: read_current_opt(&repo)?.context("the repository has no catalog")?,
    })
}

fn read_submission(path: &Path) -> Result<Submission> {
    let mut bytes = Vec::new();
    open_upload(path)?
        .take(SUBMISSION_LIMIT)
        .read_to_end(&mut bytes)?;
    let submission: Submission =
        serde_json::from_slice(&bytes).context("reading the submission")?;
    ensure!(
        submission.commit.len() >= 40 && submission.commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "commit must be a full commit ID"
    );
    validate_path(&submission.recipe)?;
    Ok(submission)
}

/// Open a regular file that the builder can still replace.
fn open_upload(path: &Path) -> Result<File> {
    // Without NONBLOCK, opening a FIFO would wait for a writer.
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::options()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a regular file",
        path.display()
    );
    Ok(file)
}

/// Copy the regular files and directories of `from` to the new directory `to`,
/// refusing links and special files, which no bundle has.
fn copy_upload(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let entry = entry?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            copy_upload(&from, &to)?;
            continue;
        }
        io::copy(&mut open_upload(&from)?, &mut File::create_new(&to)?)?;
    }
    Ok(())
}

/// Write `repo.kdl` and one recipe directory of `commit` under `dest`, and
/// return the path of the recipe.
fn extract_recipe(
    ctx: &TreeContext,
    commit: &str,
    recipe: &str,
    dest: &Path,
) -> Result<std::path::PathBuf> {
    let dir = ctx.config.recipes_dir.join(recipe);
    let archive = tempfile::NamedTempFile::new_in(ctx.work_dir())?;
    let output = Command::new("git")
        .arg("-C")
        .arg(&ctx.root)
        .args(["archive", "--format=tar", commit, "--", "repo.kdl"])
        .arg(&dir)
        .stdout(Stdio::from(archive.reopen()?))
        .output()
        .context("running git archive")?;
    ensure!(
        output.status.success(),
        "no recipe {recipe} in commit {commit}"
    );
    fs::create_dir(dest)?;
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive.path())
        .arg("-C")
        .arg(dest)
        .status()
        .context("running tar")?;
    ensure!(status.success(), "extracting commit {commit} failed");
    let path = dest.join(dir).join("build.kdl");
    ensure!(path.is_file(), "no recipe {recipe} in commit {commit}");
    Ok(path)
}

/// The publishers that the recipe `built` pins, if it is `reviewed` apart from
/// what a build adds: the catalogs it is built against and the worker's
/// environment. Doing both to `reviewed`, which this changes, must give the
/// very bytes of `built`.
pub(crate) fn match_recipe(
    ctx: &TreeContext,
    reviewed: &Path,
    built: &Path,
    environment: Option<&str>,
) -> Result<Option<Vec<ActivePublisher>>> {
    let built = fs::read_to_string(built).context("reading the bundle's recipe")?;
    let publishers = claimed_publishers(ctx, &built)?;
    pin_toolchain(reviewed, &publishers)?;
    let expected = with_environment(&fs::read_to_string(reviewed)?, environment)?;
    Ok((built == expected).then_some(publishers))
}

/// The publishers that a built recipe may pin, in the order `build` pins them,
/// with the catalogs it claims and this machine's repositories and trust roots.
/// Pins of other publishers are left out, so the recipe comparison fails.
fn claimed_publishers(ctx: &TreeContext, built: &str) -> Result<Vec<ActivePublisher>> {
    let doc = document(built)?;
    let claimed: BTreeMap<&str, &str> = toolchain(&doc)?
        .iter_children()
        .filter(|node| node.name().value() == "publisher")
        .filter_map(|node| {
            Some((
                node.get(0)?.as_string()?,
                node.get("catalog-sha256")?.as_string()?,
            ))
        })
        .collect();
    let mut publishers = Vec::new();
    let mut pin = |publisher: &str, repo: &Path, trust_root: &Path, catalog: &str| -> Result<()> {
        publishers.push(ActivePublisher {
            publisher: publisher.to_owned(),
            repo: repo.canonicalize()?,
            trust_root: trust_root.canonicalize()?,
            catalog: catalog.to_owned(),
        });
        Ok(())
    };
    for up in &ctx.upstreams {
        let name = up.publisher.as_str();
        let catalog = claimed
            .get(name)
            .with_context(|| format!("the bundle was built without {name}"))?;
        pin(name, &up.repo, &up.trust_root, catalog)?;
    }
    // Only the first packages of a repository are built without its catalog.
    let name = ctx.config.publisher.as_str();
    if let Some(catalog) = claimed.get(name) {
        let repo = ctx.repo_dir();
        pin(name, &repo, &newest_trust_root(&repo)?, catalog)?;
    }
    Ok(publishers)
}

fn toolchain(doc: &KdlDocument) -> Result<&KdlNode> {
    doc.get("build")
        .and_then(KdlNode::children)
        .and_then(|build| build.get("toolchain"))
        .context("the recipe has no toolchain")
}

/// Add the worker's environment package to a recipe that names none, exactly
/// as `cps build` does before it hashes and signs the recipe.
fn with_environment(recipe: &str, environment: Option<&str>) -> Result<String> {
    let mut doc = document(recipe)?;
    let named = toolchain(&doc)?
        .iter_children()
        .any(|node| node.name().value() == "environment");
    let Some(environment) = environment.filter(|_| !named) else {
        return Ok(recipe.to_owned());
    };
    let Some(nodes) = doc
        .get_mut("build")
        .and_then(|build| build.children_mut().as_mut())
        .and_then(|build| build.get_mut("toolchain"))
        .and_then(|toolchain| toolchain.children_mut().as_mut())
        .map(KdlDocument::nodes_mut)
    else {
        bail!("the recipe has an empty toolchain");
    };
    let at = nodes
        .iter()
        .rposition(|node| node.name().value() == "package")
        .map_or(nodes.len(), |index| index + 1);
    let mut node = KdlNode::new("environment");
    node.push(environment);
    if let Some(format) = at.checked_sub(1).and_then(|index| nodes[index].format()) {
        let indent = format.leading.rsplit('\n').next().unwrap_or_default();
        node.set_format(KdlNodeFormat {
            leading: indent.to_owned(),
            terminator: "\n".to_owned(),
            ..Default::default()
        });
    }
    nodes.insert(at, node);
    Ok(doc.to_string())
}
