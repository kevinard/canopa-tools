//! Live installation media. `systemd-repart` writes a GPT disk with a compressed
//! read-only root and an El Torito header, so that one file boots under UEFI from
//! a USB stick and from a CD.

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

use crate::{
    build::{image_config, published_repositories},
    cps,
    media::{
        SYSTEMD_BOOT, check_not_hidden, install_packages, mount_repositories, new_output,
        random_uuid, repart, run, step,
    },
    tree::{ResolvedUpstream, TreeContext},
};

/// Kernel arguments of every live system. Its root is read-only, so changes stay
/// in memory. A live system has no accounts and nothing to set up: root is logged
/// in on the consoles.
const LIVE_OPTIONS: &str = "ro systemd.volatile=overlay systemd.firstboot=no \
    systemd.mask=systemd-boot-random-seed.service \
    systemd.set_credential=agetty.autologin:root";

/// Compress up to 64 KiB at a time: the default of 4 KiB is many times slower.
const EROFS_OPTIONS: &str = "-C65536";

pub(crate) struct IsoOptions {
    pub(crate) output: PathBuf,
    /// ISO 9660 volume label, or `None` for the publisher's name.
    pub(crate) label: Option<String>,
    /// Directory whose contents are copied onto the live root.
    pub(crate) files: Option<PathBuf>,
    pub(crate) facets: BTreeMap<String, bool>,
    pub(crate) kernel_options: String,
    pub(crate) packages: Vec<String>,
    /// Packages of the live system that are not in the offline bundle.
    pub(crate) live_packages: Vec<String>,
}

/// Install packages into a live system and write it to a new ISO file. Its
/// `/install` directory holds what installing the same packages offline needs:
/// the `bundle`, the trust roots, and an `image.kdl` that names both.
pub(crate) fn build_iso(ctx: &TreeContext, opts: &IsoOptions) -> Result<()> {
    check_tools()?;
    let publishers = published_repositories(ctx)?;
    let output = new_output(&opts.output)?;
    let files = opts
        .files
        .as_ref()
        .map(|dir| fs::canonicalize(dir).with_context(|| format!("finding {}", dir.display())))
        .transpose()?;
    let output_dir = output.parent().context("the output has no directory")?;
    check_not_hidden(
        &publishers,
        [output_dir].into_iter().chain(files.as_deref()),
    )?;

    let work = tempfile::Builder::new()
        .prefix(".iso.")
        .tempdir_in(output_dir)?;
    let work = work.path();
    let root = work.join("root");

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
    install_packages(&root, &opts.packages)?;

    step("exporting the offline bundle");
    let bundle = work.join("bundle");
    run(cps::command()?
        .args(["image", "lock", "--root"])
        .arg(&root)
        .arg("--export")
        .arg(&bundle))?;
    if !opts.live_packages.is_empty() {
        step("adding the packages of the live system alone");
        install_packages(&root, &opts.live_packages)?;
    }
    run(cps::command()?
        .args(["verify", "--root"])
        .arg(&root)
        .arg("--pristine"))?;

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
    let label = opts.label.as_deref().unwrap_or(&ctx.config.publisher);
    let root_partuuid = random_uuid()?;
    let options = format!(
        "root=PARTUUID={root_partuuid} {LIVE_OPTIONS} {}",
        opts.kernel_options
    );
    write_esp(&work.join("esp"), &root, label, options.trim_end())?;
    let disk = work.join("disk.raw");
    write_disk(&disk, work, label, &root_partuuid)?;

    fs::set_permissions(&disk, fs::Permissions::from_mode(0o644))?;
    fs::rename(&disk, &output)?;
    println!("Wrote {}", output.display());
    Ok(())
}

/// Fail before the long part when a tool that writes the disk is missing.
fn check_tools() -> Result<()> {
    let help = Command::new("systemd-repart")
        .arg("--help")
        .output()
        .context("running systemd-repart")?;
    ensure!(
        String::from_utf8_lossy(&help.stdout).contains("--el-torito="),
        "systemd-repart is too old: it needs --el-torito, from systemd 261"
    );
    Command::new("mkfs.erofs")
        .arg("--version")
        .output()
        .context("running mkfs.erofs, from erofs-utils")?;
    Ok(())
}

/// Fill the EFI system partition's directory with the live root's systemd-boot,
/// its kernel and initramfs, and the entry that boots them.
fn write_esp(esp: &Path, root: &Path, title: &str, options: &str) -> Result<()> {
    let kernel = live_kernel(root)?;
    for dir in ["EFI/BOOT", "live", "loader/entries"] {
        fs::create_dir_all(esp.join(dir))?;
    }
    for (from, to) in [
        (root.join(SYSTEMD_BOOT), "EFI/BOOT/BOOTX64.EFI"),
        (kernel.join("vmlinuz"), "live/vmlinuz"),
        (kernel.join("initrd"), "live/initrd"),
    ] {
        fs::copy(&from, esp.join(to)).with_context(|| format!("copying {}", from.display()))?;
    }
    fs::write(
        esp.join("loader/entries/live.conf"),
        format!("title {title}\nlinux /live/vmlinuz\ninitrd /live/initrd\noptions {options}\n"),
    )?;
    Ok(())
}

/// The module directory of the live root's only kernel.
fn live_kernel(root: &Path) -> Result<PathBuf> {
    let modules = root.join("usr/lib/modules");
    let mut kernels = Vec::new();
    for entry in fs::read_dir(&modules).context("the packages have no kernel")? {
        let dir = entry?.path();
        if dir.join("vmlinuz").exists() {
            kernels.push(dir);
        }
    }
    ensure!(
        kernels.len() == 1,
        "the live system needs one kernel, but the packages have {}",
        kernels.len()
    );
    Ok(kernels.remove(0))
}

/// Write the disk from the `esp` and `root` directories in `work`. Each partition
/// is as large as its files need.
fn write_disk(disk: &Path, work: &Path, label: &str, root_partuuid: &str) -> Result<()> {
    let root = format!(
        "[Partition]\nType=linux-generic\nUUID={root_partuuid}\nFormat=erofs\n\
         Compression=zstd\nCompressionLevel=6\nCopyFiles=/root:/\nMinimize=best\n"
    );
    let esp = "[Partition]\nType=esp\nFormat=vfat\nCopyFiles=/esp:/\nMinimize=guess\n";
    run(repart(work, disk, &[esp, &root])?
        .args(["--size=auto", "--el-torito=yes"])
        .arg(format!("--el-torito-volume={label}"))
        .env("SYSTEMD_REPART_MKFS_OPTIONS_EROFS", EROFS_OPTIONS))
}
