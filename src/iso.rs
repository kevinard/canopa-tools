//! Live installation media. `cps image disk` writes a GPT disk with a Btrfs
//! root, and `systemd-repart` adds an El Torito header to it, so that one file
//! boots under UEFI from a USB stick and from a CD.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    fs,
    io::Write,
    os::unix::{
        fs::{FileExt, MetadataExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Error, Result, ensure};

use crate::{
    build::{image_config, published_repositories},
    cps,
    tree::{ResolvedUpstream, TreeContext},
};

/// Kernel arguments of every live system. The medium may be read-only and
/// should start clean on every boot, so changes stay in memory. A live system
/// has no accounts and nothing to set up: root is logged in on the consoles.
const LIVE_OPTIONS: &str = "ro systemd.volatile=overlay systemd.firstboot=no \
    systemd.mask=systemd-boot-random-seed.service \
    systemd.set_credential=agetty.autologin:root";

/// Where the repositories are mounted while the packages are installed. The
/// image records these paths instead of the build machine's.
const REPOSITORIES: &str = "/mnt";

const ESP_OFFSET_MIB: u64 = 1;
const ESP_SIZE_MIB: u64 = 256;

pub(crate) struct IsoOptions {
    pub(crate) output: PathBuf,
    /// ISO 9660 volume label, or `None` for the publisher's name.
    pub(crate) label: Option<String>,
    pub(crate) size_gib: u64,
    /// Directory whose contents are copied onto the live root.
    pub(crate) files: Option<PathBuf>,
    pub(crate) facets: BTreeMap<String, bool>,
    pub(crate) kernel_options: String,
    pub(crate) packages: Vec<String>,
}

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

/// Install packages into a live system and write it to a new ISO file. Its
/// `/install` directory holds what installing the same packages offline needs:
/// the `bundle`, the trust roots, and an `image.kdl` that names both.
pub(crate) fn build_iso(ctx: &TreeContext, opts: &IsoOptions) -> Result<()> {
    check_repart()?;
    let publishers = published_repositories(ctx)?;
    let output = std::path::absolute(&opts.output)?;
    ensure!(
        output.symlink_metadata().is_err(),
        "{} already exists",
        output.display()
    );
    let output_dir = output.parent().context("the output has no directory")?;
    let output_dir = fs::canonicalize(output_dir)
        .with_context(|| format!("finding {}", output_dir.display()))?;
    let files = opts
        .files
        .as_ref()
        .map(|dir| fs::canonicalize(dir).with_context(|| format!("finding {}", dir.display())))
        .transpose()?;
    for path in publishers
        .iter()
        .flat_map(|publisher| [publisher.repo.as_path(), &publisher.trust_root])
        .chain([output_dir.as_path(), cps::path()?])
        .chain(files.as_deref())
    {
        ensure!(
            !fs::canonicalize(path)?.starts_with(REPOSITORIES),
            "{} is under {REPOSITORIES}, which this command mounts over",
            path.display()
        );
    }

    let work = tempfile::Builder::new()
        .prefix(".iso.")
        .tempdir_in(&output_dir)?;
    let work = work.path();
    let root = work.join("volume/@");
    let environments = work.join("volume/@environments");
    fs::create_dir_all(&environments)?;

    let publishers = mount_repositories(&publishers)?;
    let config = work.join("image.kdl");
    let track = ctx.track.as_deref();
    fs::write(&config, image_config(track, &opts.facets, &publishers))?;
    step("installing the live system");
    run(cps::command()?
        .args(["image", "create", "--root"])
        .arg(&root)
        .arg("--config")
        .arg(&config))?;
    run(cps::command()?
        .args(["install", "--root"])
        .arg(&root)
        .arg("-y")
        .args(&opts.packages))?;
    run(cps::command()?
        .args(["verify", "--root"])
        .arg(&root)
        .arg("--pristine"))?;

    step("exporting the offline bundle");
    let bundle = work.join("bundle");
    run(cps::command()?
        .args(["image", "lock", "--root"])
        .arg(&root)
        .arg("--export")
        .arg(&bundle))?;
    let install = root.join("install");
    fs::create_dir(&install)?;
    fs::rename(&bundle, install.join("bundle"))?;
    // Paths in an image configuration are relative to its directory.
    let bundled: Vec<_> = publishers
        .iter()
        .map(|publisher| ResolvedUpstream {
            publisher: publisher.publisher.clone(),
            repo: Path::new("bundle/repositories").join(&publisher.publisher),
            trust_root: format!("{}.trust.json", publisher.publisher).into(),
        })
        .collect();
    for (publisher, bundled) in publishers.iter().zip(&bundled) {
        fs::copy(&publisher.trust_root, install.join(&bundled.trust_root))?;
    }
    fs::write(
        install.join("image.kdl"),
        image_config(track, &opts.facets, &bundled),
    )?;
    if let Some(files) = &files {
        // Without --preserve, packaged directories keep their own mode.
        run(Command::new("cp").args(["-rT", "--"]).args([files, &root]))?;
    }

    step("writing the disk");
    let template = work.join("template.raw");
    let root_partuuid = write_template(&template, &root, opts.size_gib)?;
    let disk = work.join("disk.raw");
    run(cps::command()?
        .args(["image", "disk", "--btrfs-volume"])
        .arg(work.join("volume"))
        .arg("--root")
        .arg(&root)
        .arg("--environments")
        .arg(&environments)
        .arg("--disk")
        .arg(&template)
        .args(["--root-partuuid", &root_partuuid, "--output"])
        .arg(&disk)
        .arg("--options")
        .arg(format!("{LIVE_OPTIONS} {}", opts.kernel_options).trim_end())
        .stdout(Stdio::null()))?;
    let label = opts.label.as_deref().unwrap_or(&ctx.config.publisher);
    add_boot_catalog(&disk, work, label)?;

    fs::set_permissions(&disk, fs::Permissions::from_mode(0o644))?;
    fs::rename(&disk, &output)?;
    println!("Wrote {}", output.display());
    Ok(())
}

/// Fail before the long part when `systemd-repart` cannot write the CD header.
fn check_repart() -> Result<()> {
    let help = Command::new("systemd-repart")
        .arg("--help")
        .output()
        .context("running systemd-repart")?;
    ensure!(
        String::from_utf8_lossy(&help.stdout).contains("--el-torito="),
        "systemd-repart is too old: it needs --el-torito, from systemd 261"
    );
    Ok(())
}

/// Mount the repositories and copy their trust roots under [`REPOSITORIES`],
/// in this process's mount namespace.
fn mount_repositories(publishers: &[ResolvedUpstream]) -> Result<Vec<ResolvedUpstream>> {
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

/// Write a GPT disk with an ESP that holds the live root's systemd-boot, and
/// return the PARTUUID of the partition left for the root.
fn write_template(template: &Path, root: &Path, size_gib: u64) -> Result<String> {
    // mkfs.fat fills the file, which then grows to make room for the root.
    let file = fs::File::create_new(template)?;
    let root_offset_mib = ESP_OFFSET_MIB + ESP_SIZE_MIB;
    // End it with data: `cps image disk` fails on a partition that ends in a hole.
    file.write_all_at(&[0; 4096], (root_offset_mib << 20) - 4096)?;
    run(Command::new("mkfs.fat")
        .args(["-F", "32", "--offset"])
        .arg((ESP_OFFSET_MIB * 2048).to_string())
        .arg(template)
        .stdout(Stdio::null()))?;
    let mut esp = template.as_os_str().to_owned();
    esp.push(format!("@@{ESP_OFFSET_MIB}M"));
    run(Command::new("mmd")
        .arg("-i")
        .arg(&esp)
        .args(["::/EFI", "::/EFI/BOOT"]))?;
    run(Command::new("mcopy")
        .arg("-i")
        .arg(&esp)
        .arg(root.join("usr/lib/systemd/boot/efi/systemd-bootx64.efi"))
        .arg("::/EFI/BOOT/BOOTX64.EFI"))?;
    file.set_len(size_gib << 30)?;

    let mut sfdisk = Command::new("sfdisk")
        .arg("--quiet")
        .arg(template)
        .stdin(Stdio::piped())
        .spawn()
        .context("running sfdisk")?;
    write!(
        sfdisk.stdin.take().context("sfdisk has no input")?,
        "label: gpt\n\
         start={ESP_OFFSET_MIB}MiB, size={ESP_SIZE_MIB}MiB, type=uefi\n\
         start={root_offset_mib}MiB, type=linux\n"
    )?;
    let status = sfdisk.wait()?;
    ensure!(status.success(), "sfdisk failed ({status})");
    let output = Command::new("sfdisk")
        .arg("--part-uuid")
        .arg(template)
        .arg("2")
        .output()
        .context("running sfdisk")?;
    ensure!(output.status.success(), "sfdisk failed ({})", output.status);
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Make the disk's ESP bootable from a CD. The definitions match the existing
/// partitions, so `systemd-repart` changes nothing else.
fn add_boot_catalog(disk: &Path, work: &Path, label: &str) -> Result<()> {
    let definitions = work.join("definitions");
    fs::create_dir(&definitions)?;
    fs::write(definitions.join("10-esp.conf"), "[Partition]\nType=esp\n")?;
    fs::write(
        definitions.join("20-root.conf"),
        "[Partition]\nType=linux-generic\n",
    )?;
    run(Command::new("systemd-repart")
        .args(["--dry-run=no", "--empty=allow", "--el-torito=yes"])
        .arg(format!("--el-torito-volume={label}"))
        .arg(format!("--definitions={}", definitions.display()))
        .arg(disk)
        .stdout(Stdio::null()))
}

fn step(message: &str) {
    eprintln!("==> {message}");
}

fn run(command: &mut Command) -> Result<()> {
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
