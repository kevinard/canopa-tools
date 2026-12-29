//! What the commands that write bootable disks share: their namespaces, the
//! repositories they install from, and `systemd-repart`.

use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Error, Result, ensure};

use crate::{cps, tree::ResolvedUpstream};

/// Where the repositories are mounted while the packages are installed. The
/// image records these paths instead of the build machine's.
const REPOSITORIES: &str = "/mnt";

/// systemd's boot loader in an installed root.
pub(crate) const SYSTEMD_BOOT: &str = "usr/lib/systemd/boot/efi/systemd-bootx64.efi";

/// Run this command again as root of its own user and mount namespaces, or
/// only a mount namespace for real root. Returns only if that fails.
pub(crate) fn enter_namespace() -> Error {
    let run = || -> Result<Error> {
        let mut args = env::args_os().skip(1);
        let mut unshare = Command::new("unshare");
        unshare.arg("--mount");
        if fs::metadata("/proc/self")?.uid() != 0 {
            unshare.args(["--map-root-user", "--map-auto"]);
        }
        unshare
            .arg("--")
            .arg(env::current_exe()?)
            .args(args.next())
            .arg("--in-namespace")
            .args(args);
        Ok(Error::new(unshare.exec()).context("running unshare"))
    };
    run().unwrap_or_else(|error| error)
}

/// The absolute path of a file that this command will write.
pub(crate) fn new_output(output: &Path) -> Result<PathBuf> {
    let output = std::path::absolute(output)?;
    ensure!(
        output.symlink_metadata().is_err(),
        "{} already exists",
        output.display()
    );
    let dir = output.parent().context("the output has no directory")?;
    let dir = fs::canonicalize(dir).with_context(|| format!("finding {}", dir.display()))?;
    Ok(dir.join(output.file_name().context("the output has no name")?))
}

/// Refuse paths that [`mount_repositories`] would hide.
pub(crate) fn check_not_hidden<'a>(
    publishers: &'a [ResolvedUpstream],
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<()> {
    for path in publishers
        .iter()
        .flat_map(|publisher| [publisher.repo.as_path(), &publisher.trust_root])
        .chain([cps::path()?])
        .chain(paths)
    {
        ensure!(
            !fs::canonicalize(path)?.starts_with(REPOSITORIES),
            "{} is under {REPOSITORIES}, which this command mounts over",
            path.display()
        );
    }
    Ok(())
}

pub(crate) fn install_packages(root: &Path, packages: &[String]) -> Result<()> {
    run(cps::command()?
        .args(["install", "--root"])
        .arg(root)
        .arg("-y")
        .args(packages))
}

/// Mount the repositories and copy their trust roots under [`REPOSITORIES`],
/// in this process's mount namespace.
pub(crate) fn mount_repositories(publishers: &[ResolvedUpstream]) -> Result<Vec<ResolvedUpstream>> {
    let dir = Path::new(REPOSITORIES);
    run(Command::new("mount")
        .args(["-t", "tmpfs", "tmpfs"])
        .arg(dir))?;
    publishers
        .iter()
        .map(|publisher| {
            let mounted = ResolvedUpstream {
                publisher: publisher.publisher.clone(),
                repo: dir.join(&publisher.publisher),
                trust_root: dir.join(format!("{}.trust.json", publisher.publisher)),
            };
            fs::create_dir(&mounted.repo)?;
            run(Command::new("mount")
                .arg("--rbind")
                .args([&publisher.repo, &mounted.repo]))?;
            fs::copy(&publisher.trust_root, &mounted.trust_root)?;
            Ok(mounted)
        })
        .collect()
}

pub(crate) fn random_uuid() -> Result<String> {
    let uuid = fs::read_to_string("/proc/sys/kernel/random/uuid")?;
    Ok(uuid.trim().to_owned())
}

/// A `systemd-repart` command that writes a new disk with these partitions, in
/// order. Their `CopyFiles=` paths are relative to `work`.
pub(crate) fn repart(work: &Path, disk: &Path, partitions: &[&str]) -> Result<Command> {
    let definitions = work.join("definitions");
    fs::create_dir(&definitions)?;
    for (index, partition) in partitions.iter().enumerate() {
        fs::write(definitions.join(format!("{index}.conf")), partition)?;
    }
    let mut command = Command::new("systemd-repart");
    command
        .args(["--dry-run=no", "--empty=create", "--offline=yes"])
        .arg(format!("--definitions={}", definitions.display()))
        .arg(format!("--copy-source={}", work.display()))
        .arg(disk)
        .env("TMPDIR", work)
        .stdout(Stdio::null());
    Ok(command)
}

pub(crate) fn step(message: &str) {
    eprintln!("==> {message}");
}

pub(crate) fn run(command: &mut Command) -> Result<()> {
    let program = Path::new(command.get_program())
        .file_name()
        .unwrap_or(OsStr::new("command"))
        .to_string_lossy()
        .into_owned();
    let status = command
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("running {program}"))?;
    ensure!(status.success(), "{program} failed ({status})");
    Ok(())
}
