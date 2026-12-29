//! Disk images for cloud servers and virtual machines. The disk is laid out like
//! an installed system. Every copy grows to its real disk at first boot and makes
//! its own machine ID and SSH host keys.

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};

use crate::{
    build::{image_config, published_repositories},
    cps,
    media::{
        SYSTEMD_BOOT, check_not_hidden, install_packages, mount_repositories, new_output,
        random_uuid, repart, run, step,
    },
    tree::{ResolvedUpstream, TreeContext, kdl_quote},
};

/// Nobody is at the console to answer systemd's questions at first boot.
const KERNEL_OPTIONS: &str = "rw systemd.firstboot=no";

const MOUNT_OPTIONS: &str = "noatime,compress=zstd";

/// `systemd-repart` reads this at each boot: the root partition takes the free
/// space after it. Its file system follows, with `x-systemd.growfs` in fstab.
const GROW_ROOT: &str = "[Partition]\nType=linux-generic\n";

pub(crate) struct DiskOptions {
    pub(crate) output: PathBuf,
    /// Size of the whole disk, as `systemd-repart --size` takes it.
    pub(crate) size: String,
    pub(crate) facets: BTreeMap<String, bool>,
    pub(crate) kernel_options: String,
    pub(crate) packages: Vec<String>,
}

/// Install packages into a new root and write it to a new raw disk file.
pub(crate) fn build_disk(ctx: &TreeContext, opts: &DiskOptions) -> Result<()> {
    // Fail before the long part when it is missing.
    Command::new("systemd-repart")
        .arg("--version")
        .output()
        .context("running systemd-repart")?;
    let publishers = published_repositories(ctx)?;
    let output = new_output(&opts.output)?;
    let output_dir = output.parent().context("the output has no directory")?;
    check_not_hidden(&publishers, [output_dir])?;

    let work = tempfile::Builder::new()
        .prefix(".disk.")
        .tempdir_in(output_dir)?;
    let work = work.path();
    let volume = work.join("volume");
    let root = volume.join("@");
    for dir in ["@environments", "@var", "@home"] {
        fs::create_dir_all(volume.join(dir))?;
    }

    let publishers = mount_repositories(&publishers)?;
    let config = work.join("image.kdl");
    let track = ctx.track.as_deref();
    fs::write(&config, image_config(track, &opts.facets, &publishers))?;
    step("installing the system");
    run(cps::command()?
        .args(["image", "create", "--root"])
        .arg(&root)
        .arg("--config")
        .arg(&config))?;
    install_packages(&root, &opts.packages)?;
    run(cps::command()?
        .args(["verify", "--root"])
        .arg(&root)
        .arg("--pristine"))?;

    step("writing the disk");
    let (esp, partition) = (random_uuid()?, random_uuid()?);
    let kernel_options = format!("{KERNEL_OPTIONS} {}", opts.kernel_options);
    let kernel_options = kernel_options.trim_end();
    for dir in ["cps", "efi", "etc/repart.d", "etc/cps/keys"] {
        let dir = root.join(dir);
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    fs::write(root.join("etc/fstab"), fstab(&partition, &esp))?;
    fs::write(root.join("etc/repart.d/50-root.conf"), GROW_ROOT)?;
    let installed: Vec<_> = publishers
        .iter()
        .map(|publisher| ResolvedUpstream {
            publisher: publisher.publisher.clone(),
            repo: Path::new("/var/lib/cps").join(&publisher.publisher),
            trust_root: format!("keys/{}.trust.json", publisher.publisher).into(),
        })
        .collect();
    for (publisher, installed) in publishers.iter().zip(&installed) {
        fs::copy(
            &publisher.trust_root,
            root.join("etc/cps").join(&installed.trust_root),
        )?;
    }
    fs::write(
        root.join("etc/cps/image.kdl"),
        image_config(track, &opts.facets, &installed) + &boot_config(&partition, kernel_options),
    )?;

    for name in ["EFI/BOOT/BOOTX64.EFI", "EFI/systemd/systemd-bootx64.efi"] {
        let to = work.join("esp").join(name);
        fs::create_dir_all(to.parent().context("no directory")?)?;
        fs::copy(root.join(SYSTEMD_BOOT), to).context("copying the packages' systemd-boot")?;
    }
    let template = work.join("template.raw");
    run(repart(
        work,
        &template,
        &[
            &format!(
                "[Partition]\nType=esp\nUUID={esp}\nFormat=vfat\nCopyFiles=/esp:/\n\
                 SizeMinBytes=1G\nSizeMaxBytes=1G\n"
            ),
            &format!("[Partition]\nType=linux-generic\nUUID={partition}\n"),
        ],
    )?
    .arg(format!("--size={}", opts.size)))?;

    let disk = work.join("disk.raw");
    let mut home = volume.join("@home").into_os_string();
    home.push(":/home");
    run(cps::command()?
        .args(["image", "disk", "--btrfs-volume"])
        .arg(&volume)
        .arg("--root")
        .arg(&root)
        .arg("--environments")
        .arg(volume.join("@environments"))
        .arg("--var")
        .arg(volume.join("@var"))
        .arg("--subvol")
        .arg(home)
        .arg("--disk")
        .arg(&template)
        .args(["--root-partuuid", &partition])
        .args(["--options", kernel_options])
        .arg("--output")
        .arg(&disk))?;

    fs::set_permissions(&disk, fs::Permissions::from_mode(0o644))?;
    fs::rename(&disk, &output)?;
    println!("Wrote {}", output.display());
    Ok(())
}

/// The root has no `subvol=`: each boot entry selects its own.
fn fstab(root: &str, esp: &str) -> String {
    format!(
        "PARTUUID={root} / btrfs {MOUNT_OPTIONS},x-systemd.growfs 0 0\n\
         PARTUUID={root} /var btrfs {MOUNT_OPTIONS},subvol=/@var 0 0\n\
         PARTUUID={root} /home btrfs {MOUNT_OPTIONS},subvol=/@home 0 0\n\
         PARTUUID={root} /cps btrfs {MOUNT_OPTIONS},subvolid=5 0 0\n\
         PARTUUID={esp} /efi vfat umask=0077 0 2\n"
    )
}

/// What a running system needs in its image configuration to stage upgrades.
fn boot_config(root: &str, kernel_options: &str) -> String {
    format!(
        "boot-btrfs volume=\"/cps\" environments=\"/cps/@environments\" esp=\"/efi\" \
         root-partuuid=\"{root}\" options={}\n\
         stage-package \"system/elf-runtime\"\n\
         stage-package \"system/systemd\"\n",
        kdl_quote(kernel_options)
    )
}
