//! Build here and publish on another machine (`canopa-tools build --inbox`),
//! which runs `canopa-tools receive`.
//!
//! This machine holds a copy of the publishing repository, and no catalog key.
//! Each bundle is uploaded to the inbox. Once it is published, the copy is
//! brought up to date, so that the next recipe builds against the new catalog.
//! All transfers use rsync.

use std::{
    collections::{BTreeSet, HashSet},
    ffi::OsStr,
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use kdl::KdlDocument;

use crate::{
    cps,
    kdl::document,
    lint::git_is_clean,
    receive::{Outcome, Submission, approved_ref, fetch_approved, is_approved},
    tree::{
        TreeContext, acquire_lock, git_stdout, hardlink_dir_all, newest_trust_root,
        published_packages, sha256_file,
    },
};

/// The immutable, content-addressed parts of a repository that a build reads.
/// Payloads follow separately, and archived sources stay where they are.
const METADATA: [&str; 7] = [
    "trust",
    "catalogs",
    "catalog-shards",
    "file-indexes",
    "manifests",
    "attestations",
    "build-inputs",
];

/// How long to wait for the result of a submission.
const RESULT_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// Where a remote build uploads and what it reads back, as rsync locations.
#[derive(Clone, Debug)]
pub(crate) struct RemoteOptions {
    pub(crate) inbox: String,
    /// The directory with the publishing machine's `repo/` and `results/`.
    pub(crate) published: String,
}

/// A publishing machine, and what it had published when the build started.
pub(crate) struct Remote {
    options: RemoteOptions,
    commit: String,
    /// Every published recipe, without what `build` adds to it.
    recipes: HashSet<String>,
    packages: BTreeSet<(String, String)>,
}

impl Remote {
    /// Check that this checkout can be built for the publishing machine, and
    /// copy its repository.
    pub(crate) fn open(
        ctx: &TreeContext,
        options: &RemoteOptions,
        builder_pub: &Path,
    ) -> Result<Self> {
        let repo = ctx.repo_dir();
        ensure!(
            !repo.join("publish-policy.kdl").exists(),
            "{} is published on this machine; give a remote build another --cache",
            repo.display()
        );
        fetch_approved(ctx)?;
        let approved = approved_ref(ctx);
        let commit = git_stdout(&ctx.root, &["rev-parse", "HEAD"])?
            .trim()
            .to_owned();
        ensure!(
            is_approved(ctx, &commit, &approved)?,
            "commit {commit} is not in {approved}; merge it first"
        );
        for path in [&ctx.config.recipes_dir, Path::new("repo.kdl")] {
            ensure!(
                git_is_clean(&ctx.root, Some(path))?,
                "commit or discard the changes in {} first",
                path.display()
            );
        }

        fs::create_dir_all(ctx.work_dir())?;
        let mut remote = Self {
            options: options.clone(),
            commit,
            recipes: HashSet::new(),
            packages: BTreeSet::new(),
        };
        remote.pull(ctx)?;
        ensure!(
            fs::read(repo.join("builder-public.der")).ok() == Some(fs::read(builder_pub)?),
            "the publishing machine does not accept this builder; \
             copy {} to builder-public.der in its repository",
            builder_pub.display()
        );
        let environment = ctx.config.worker_environment.as_deref();
        if let Ok(inputs) = fs::read_dir(repo.join("build-inputs")) {
            for input in inputs {
                let text = fs::read_to_string(input?.path())?;
                remote.recipes.insert(without_pins(&text, environment));
            }
        }
        remote.packages = published_packages(&repo)?;
        Ok(remote)
    }

    /// Whether this very recipe is published. A changed recipe that reuses a
    /// published version is an error, found before it is built.
    pub(crate) fn has_published(&self, ctx: &TreeContext, recipe: &Path) -> Result<bool> {
        let text = fs::read_to_string(recipe)?;
        let environment = ctx.config.worker_environment.as_deref();
        if self.recipes.contains(&without_pins(&text, environment)) {
            return Ok(true);
        }
        for package in cps::show_recipe(recipe)?.packages {
            ensure!(
                !self
                    .packages
                    .contains(&(package.name.clone(), package.version.clone())),
                "{} {} is published with another recipe; run canopa-tools bump",
                package.name,
                package.version
            );
        }
        Ok(false)
    }

    /// Upload a bundle of `recipe` (`CATEGORY/NAME`), wait until it is
    /// published, and update the copy of the repository. The bundle is only
    /// used up on success, so that a later run can submit it again.
    pub(crate) fn publish(&self, ctx: &TreeContext, recipe: &str, bundle: &Path) -> Result<()> {
        let stage = tempfile::Builder::new()
            .prefix(&format!("{}-", recipe.replace('/', "-")))
            .tempdir_in(ctx.work_dir())?;
        let id = stage
            .path()
            .file_name()
            .and_then(OsStr::to_str)
            .context("invalid submission name")?;
        let upload = stage.path().join("upload");
        fs::create_dir(&upload)?;
        hardlink_dir_all(bundle, &upload.join("bundle"))?;
        self.add_sources(ctx, &bundle.join("build.kdl"), &upload.join("sources"))?;
        let submission = stage.path().join(format!("{id}.json"));
        fs::write(
            &submission,
            serde_json::to_vec(&Submission {
                commit: self.commit.clone(),
                recipe: recipe.to_owned(),
            })?,
        )?;

        eprintln!("==> uploading {recipe} as {id}");
        let destination = join(&self.options.inbox, &format!("{id}/"));
        // The receiving user shares a group with the owner of the inbox.
        let send = ["-rpz", "--chmod=D2770,F660"];
        rsync(send, &[&slash(&upload), &destination], None)?;
        // Its arrival makes the submission complete.
        rsync(
            send,
            &[
                &submission.to_string_lossy(),
                &join(&self.options.inbox, ""),
            ],
            None,
        )?;

        match self.result(id, stage.path())? {
            Outcome::Rejected { reason } => {
                bail!("the publishing machine rejected {recipe}: {reason}")
            }
            Outcome::Published { .. } => {}
        }
        keep_payloads(&bundle.join("proto"), &ctx.repo_dir().join("blobs"))?;
        self.pull(ctx)?;
        fs::remove_dir_all(bundle)?;
        Ok(())
    }

    /// Link the sources of a built recipe that the repository does not archive
    /// into the new source cache `dest`.
    fn add_sources(&self, ctx: &TreeContext, built: &Path, dest: &Path) -> Result<()> {
        let listing = rsync(
            [
                "-r",
                "--list-only",
                "--include=/source-archives/***",
                "--exclude=*",
            ],
            &[&join(&self.options.published, "repo/")],
            None,
        )?;
        let archived: HashSet<&str> = listing
            .lines()
            .filter_map(|line| line.rsplit_once("source-archives/"))
            .map(|(_, name)| name)
            .collect();
        let objects = dest.join("sha256");
        fs::create_dir_all(&objects)?;
        let doc = document(&fs::read_to_string(built)?)?;
        let sources = doc
            .get("build")
            .and_then(|build| build.children())
            .into_iter()
            .flat_map(KdlDocument::nodes)
            .filter(|node| node.name().value() == "source")
            .filter_map(|node| node.get("sha256")?.as_string());
        for sha256 in sources.filter(|sha256| !archived.contains(sha256)) {
            let (from, to) = (
                ctx.source_cache_dir().join("sha256").join(sha256),
                objects.join(sha256),
            );
            if !to.exists() {
                fs::hard_link(&from, &to)
                    .or_else(|_| fs::copy(&from, &to).map(drop))
                    .with_context(|| format!("reading source {}", from.display()))?;
            }
        }
        Ok(())
    }

    fn result(&self, id: &str, work: &Path) -> Result<Outcome> {
        let started = Instant::now();
        let mut pause = Duration::from_secs(1);
        let include = format!("--include=/results/{id}.json");
        let path = work.join("results").join(format!("{id}.json"));
        loop {
            rsync(
                ["-r", "--include=/results/", include.as_str(), "--exclude=*"],
                &[&join(&self.options.published, ""), &slash(work)],
                None,
            )?;
            if path.is_file() {
                return serde_json::from_slice(&fs::read(&path)?)
                    .with_context(|| format!("reading the result of {id}"));
            }
            ensure!(
                started.elapsed() < RESULT_TIMEOUT,
                "no result for {id}; is canopa-tools receive running on the publishing machine?"
            );
            sleep(pause);
            pause = (pause * 2).min(Duration::from_secs(10));
        }
    }

    /// Bring the copy of the publishing repository up to date.
    fn pull(&self, ctx: &TreeContext) -> Result<()> {
        let repo = ctx.repo_dir();
        let blobs = repo.join("blobs");
        fs::create_dir_all(&blobs)?;
        let source = join(&self.options.published, "repo/");
        let _lock = acquire_lock(&ctx.publish_lock_path(), true)?;

        // Read the current catalog first and install it last: whatever is
        // published in between, everything it names is here by then.
        let heads = tempfile::tempdir_in(ctx.work_dir())?;
        rsync(
            [
                "-r",
                "--include=/current",
                "--include=/builder-public.der",
                "--exclude=*",
            ],
            &[&source, &slash(heads.path())],
            None,
        )?;
        let metadata = METADATA.map(|dir| format!("--include=/{dir}/***"));
        rsync(
            ["-rz", "--ignore-existing"]
                .into_iter()
                .chain(metadata.iter().map(String::as_str))
                .chain(["--exclude=*"]),
            &[&source, &slash(&repo)],
            None,
        )?;
        let missing = missing_blobs(&repo)?;
        if !missing.is_empty() {
            rsync(
                ["-z", "--ignore-existing", "--files-from=-"],
                &[&join(&source, "blobs/"), &slash(&blobs)],
                Some(&missing),
            )?;
        }
        for name in ["builder-public.der", "current"] {
            let head = heads.path().join(name);
            if head.is_file() {
                fs::rename(head, repo.join(name))?;
            }
        }
        fs::create_dir_all(ctx.keys_dir())?;
        fs::copy(newest_trust_root(&repo)?, ctx.publisher_trust_root())?;
        Ok(())
    }
}

/// The payloads that published manifests name and `repo` lacks, one per line.
fn missing_blobs(repo: &Path) -> Result<String> {
    let mut present = HashSet::new();
    for blob in fs::read_dir(repo.join("blobs"))? {
        present.insert(blob?.file_name().to_string_lossy().into_owned());
    }
    let mut missing = BTreeSet::new();
    if let Ok(manifests) = fs::read_dir(repo.join("manifests")) {
        for manifest in manifests {
            let text = fs::read_to_string(manifest?.path())?;
            missing.extend(
                text.split(" sha256=\"")
                    .skip(1)
                    .filter_map(|rest| rest.get(..64))
                    .filter(|sha256| !present.contains(*sha256))
                    .map(|sha256| format!("{sha256}\n")),
            );
        }
    }
    Ok(missing.into_iter().collect())
}

/// Move the files under `dir` into `blobs`, so that they are not downloaded
/// after they were uploaded.
fn keep_payloads(dir: &Path, blobs: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            keep_payloads(&entry.path(), blobs)?;
        } else {
            fs::rename(entry.path(), blobs.join(sha256_file(&entry.path())?))?;
        }
    }
    Ok(())
}

/// A recipe without its catalog pins and the worker's `environment`, which
/// differ between the recipe in Git and the published one.
fn without_pins(recipe: &str, environment: Option<&str>) -> String {
    let environment = environment.map(|name| format!("environment \"{name}\""));
    recipe
        .split_inclusive('\n')
        .filter(|line| {
            let pin = line.starts_with("        publisher \"") && line.contains("catalog-sha256=");
            !pin && environment.as_deref() != Some(line.trim())
        })
        .collect()
}

/// Append a path to an rsync location: `HOST:` and directories alike.
fn join(location: &str, path: &str) -> String {
    let separator = if location.ends_with([':', '/']) {
        ""
    } else {
        "/"
    };
    format!("{location}{separator}{path}")
}

/// A local directory whose contents rsync copies.
fn slash(dir: &Path) -> String {
    format!("{}/", dir.display())
}

/// Run rsync and return what it printed, trying again when the connection
/// fails. `input` is its standard input.
fn rsync<'a>(
    options: impl IntoIterator<Item = &'a str>,
    paths: &[&str],
    input: Option<&str>,
) -> Result<String> {
    let mut command = Command::new("rsync");
    command
        .args(options)
        .arg("--")
        .args(paths)
        .stdout(Stdio::piped())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    for pause in [5, 15, 45, 0] {
        let mut child = command.spawn().context("running rsync")?;
        if let Some((mut stdin, input)) = child.stdin.take().zip(input) {
            // A failing rsync stops reading; its exit status tells why.
            let _ = stdin.write_all(input.as_bytes());
        }
        let output = child.wait_with_output()?;
        if output.status.success() {
            return String::from_utf8(output.stdout).context("rsync printed invalid UTF-8");
        }
        // Socket, protocol and timeout errors, and those of ssh.
        let connection = matches!(output.status.code(), Some(10 | 12 | 30 | 35 | 255));
        ensure!(
            connection && pause > 0,
            "rsync failed ({}) for {}",
            output.status,
            paths.join(" ")
        );
        eprintln!("==> connection failed; trying again in {pause} seconds");
        sleep(Duration::from_secs(pause));
    }
    unreachable!("the last attempt returns")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsync_locations_are_joined() {
        assert_eq!(join("host:", "id/"), "host:id/");
        assert_eq!(join("host:/srv/inbox", "id/"), "host:/srv/inbox/id/");
        assert_eq!(join("/srv/inbox/", "id/"), "/srv/inbox/id/");
    }

    #[test]
    fn published_recipes_compare_equal_to_git() {
        let git = "    toolchain solver=\"sat-v2\" {\n        publisher \"demo\" catalog-sha256=\"00\" key-sha256=\"00\"\n        package \"build/base\"\n    }\n    script \"true\"\n";
        let published = "    toolchain solver=\"sat-v2\" {\n        publisher \"seed\" catalog-sha256=\"ab\" key-sha256=\"cd\"\n        publisher \"demo\" catalog-sha256=\"12\" key-sha256=\"34\"\n        package \"build/base\"\n        environment \"build/sandbox\"\n    }\n    script \"true\"\n";
        let environment = Some("build/sandbox");
        assert_eq!(
            without_pins(git, environment),
            without_pins(published, environment)
        );
        assert_ne!(
            without_pins(&git.replace("true", "false"), environment),
            without_pins(published, environment)
        );
    }
}
