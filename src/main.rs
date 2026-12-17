use anyhow::{bail, Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[derive(Parser, Debug)]
#[command(
    name = "waydroid-slim",
    about = "Strip Waydroid system.img and vendor.img down to the minimum needed to run WhatsApp"
)]
struct Args {
    /// Path to stock Waydroid system.img (raw ext4)
    #[arg(long)]
    system_img: PathBuf,

    /// Path to stock Waydroid vendor.img (raw ext4)
    #[arg(long)]
    vendor_img: PathBuf,

    /// Output directory for slimmed system.img, vendor.img, and slim-report.json
    #[arg(long)]
    out_dir: PathBuf,

    /// Path to stripping profile JSON
    #[arg(long, default_value = "profiles/whatsapp_minimal.json")]
    profile: PathBuf,

    /// Only print what would be removed without modifying or repacking images
    #[arg(long)]
    dry_run: bool,

    /// Extra free space headroom (MB) left inside repacked ext4 images
    #[arg(long, default_value_t = 96)]
    headroom_mb: u64,
}

#[derive(Debug, Deserialize)]
struct Profile {
    name: String,
    #[serde(default)]
    protected_system_patterns: Vec<String>,
    #[serde(default)]
    remove_system_paths: Vec<String>,
    #[serde(default)]
    remove_system_font_prefixes: Vec<String>,
    #[serde(default)]
    remove_vendor_paths: Vec<String>,
}

#[derive(Debug, Serialize)]
struct SlimReport {
    profile: String,
    dry_run: bool,
    system: ImageStats,
    vendor: ImageStats,
}

#[derive(Debug, Serialize)]
struct ImageStats {
    input_bytes: u64,
    output_bytes: u64,
    removed_bytes: u64,
    removed_entries: Vec<String>,
}

fn dir_size(path: &Path) -> u64 {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    if meta.is_file() || meta.file_type().is_symlink() {
        return meta.len();
    }
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

fn count_entries(path: &Path) -> u64 {
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .count() as u64
}

fn normalize_rel(path: &str) -> &str {
    path.trim_start_matches("./").trim_end_matches('/')
}

fn is_protected(rel_path: &str, protected: &[String]) -> bool {
    let norm = normalize_rel(rel_path);
    protected.iter().any(|p| {
        let pn = normalize_rel(p);
        norm == pn || norm.starts_with(&format!("{pn}/"))
    })
}

fn run_cmd(cmd: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(cmd)
        .args(args)
        .status()
        .with_context(|| format!("failed to spawn `{cmd}`"))?;
    if !status.success() {
        bail!("command `{cmd} {}` exited with {status}", args.join(" "));
    }
    Ok(())
}

struct MountGuard {
    mount_point: PathBuf,
    mounted: bool,
}

impl MountGuard {
    fn mount_ro(img: &Path, mount_point: PathBuf) -> Result<Self> {
        fs::create_dir_all(&mount_point)?;
        let img_str = img.to_str().context("non-UTF8 image path")?;
        let mp_str = mount_point.to_str().context("non-UTF8 mount point")?;
        run_cmd("mount", &["-o", "loop,ro", img_str, mp_str])?;
        Ok(Self {
            mount_point,
            mounted: true,
        })
    }

    fn unmount(&mut self) {
        if self.mounted {
            if let Some(mp) = self.mount_point.to_str() {
                let _ = Command::new("umount").arg(mp).status();
            }
            self.mounted = false;
        }
    }
}

impl Drop for MountGuard {
    fn drop(&mut self) {
        self.unmount();
    }
}

fn copy_image_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    let src_dot = format!("{}/.", src.to_str().context("non-UTF8 src path")?);
    let dst_str = dst.to_str().context("non-UTF8 dst path")?;
    // `-a` preserves permissions, symlinks, owners, timestamps, and xattrs/context where supported.
    run_cmd("cp", &["-a", &src_dot, dst_str])
}

fn remove_path(target: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(target)
        .with_context(|| format!("stat {}", target.display()))?;
    if meta.is_dir() {
        fs::remove_dir_all(target)
            .with_context(|| format!("removing dir {}", target.display()))?;
    } else {
        fs::remove_file(target)
            .with_context(|| format!("removing file {}", target.display()))?;
    }
    Ok(())
}

fn prune_system(root: &Path, profile: &Profile, dry_run: bool) -> Result<(u64, Vec<String>)> {
    let mut removed_bytes = 0u64;
    let mut removed_entries = Vec::new();

    for rel in &profile.remove_system_paths {
        if is_protected(rel, &profile.protected_system_patterns) {
            continue;
        }
        let target = root.join(normalize_rel(rel));
        if fs::symlink_metadata(&target).is_ok() {
            let sz = dir_size(&target);
            removed_bytes += sz;
            removed_entries.push(normalize_rel(rel).to_string());
            if !dry_run {
                remove_path(&target)?;
            }
        }
    }

    // Prune rarely used CJK/historic script fonts while keeping Latin, Devanagari, Emoji, Roboto.
    let fonts_dir = root.join("system/fonts");
    if fonts_dir.is_dir() && !profile.remove_system_font_prefixes.is_empty() {
        for entry in fs::read_dir(&fonts_dir)? {
            let entry = entry?;
            let fname = entry.file_name().to_string_lossy().to_string();
            if profile
                .remove_system_font_prefixes
                .iter()
                .any(|pref| fname.starts_with(pref))
            {
                let path = entry.path();
                let sz = dir_size(&path);
                removed_bytes += sz;
                removed_entries.push(format!("system/fonts/{fname}"));
                if !dry_run {
                    remove_path(&path)?;
                }
            }
        }
    }

    Ok((removed_bytes, removed_entries))
}

fn prune_vendor(root: &Path, profile: &Profile, dry_run: bool) -> Result<(u64, Vec<String>)> {
    let mut removed_bytes = 0u64;
    let mut removed_entries = Vec::new();

    for rel in &profile.remove_vendor_paths {
        let target = root.join(normalize_rel(rel));
        if fs::symlink_metadata(&target).is_ok() {
            let sz = dir_size(&target);
            removed_bytes += sz;
            removed_entries.push(normalize_rel(rel).to_string());
            if !dry_run {
                remove_path(&target)?;
            }
        }
    }

    Ok((removed_bytes, removed_entries))
}

fn repack_ext4(src_tree: &Path, out_img: &Path, label: &str, headroom_mb: u64) -> Result<u64> {
    // Remove copied lost+found so mke2fs creates a clean one instead of warning/duplicating.
    let lost_found = src_tree.join("lost+found");
    if fs::symlink_metadata(&lost_found).is_ok() {
        remove_path(&lost_found)?;
    }

    let content_bytes = dir_size(src_tree);
    let entry_count = count_entries(src_tree);
    // Reserve generous inode headroom for Android trees with many small files/symlinks.
    let inode_count = ((entry_count as f64 * 1.25).ceil() as u64 + 1024).max(4096);
    let inode_arg = inode_count.to_string();

    // Add 15% filesystem metadata margin + explicit headroom + inode table overhead estimate.
    let inode_mb = (inode_count * 256) / (1024 * 1024) + 2;
    let size_mb =
        ((content_bytes as f64 * 1.15) / (1024.0 * 1024.0)).ceil() as u64 + headroom_mb + inode_mb;
    let size_arg = format!("{size_mb}M");

    if out_img.exists() {
        fs::remove_file(out_img)?;
    }

    let img_str = out_img.to_str().context("non-UTF8 output img path")?;
    let src_str = src_tree.to_str().context("non-UTF8 src tree path")?;

    run_cmd("truncate", &["-s", &size_arg, img_str])?;
    run_cmd(
        "mke2fs",
        &[
            "-F",
            "-t",
            "ext4",
            "-b",
            "4096",
            "-N",
            &inode_arg,
            "-L",
            label,
            "-d",
            src_str,
            "-O",
            "^has_journal",
            "-m",
            "0",
            img_str,
        ],
    )?;

    // Verify generated filesystem integrity immediately.
    run_cmd("e2fsck", &["-fn", img_str])?;

    Ok(fs::metadata(out_img)?.len())
}

#[allow(clippy::too_many_arguments)]
fn process_image(
    name: &str,
    img_path: &Path,
    work_dir: &Path,
    out_img: &Path,
    profile: &Profile,
    dry_run: bool,
    headroom_mb: u64,
    is_system: bool,
) -> Result<ImageStats> {
    let input_bytes = fs::metadata(img_path)
        .with_context(|| format!("stat {}", img_path.display()))?
        .len();

    let mp = work_dir.join(format!("mnt_{name}"));
    let tree = work_dir.join(format!("tree_{name}"));

    let mut guard = MountGuard::mount_ro(img_path, mp.clone())?;

    let (removed_bytes, removed_entries, output_bytes) = if dry_run {
        let (rb, re) = if is_system {
            prune_system(&mp, profile, true)?
        } else {
            prune_vendor(&mp, profile, true)?
        };
        (rb, re, input_bytes.saturating_sub(rb))
    } else {
        copy_image_tree(&mp, &tree)?;
        guard.unmount();
        let (rb, re) = if is_system {
            prune_system(&tree, profile, false)?
        } else {
            prune_vendor(&tree, profile, false)?
        };
        let ob = repack_ext4(&tree, out_img, name, headroom_mb)?;
        (rb, re, ob)
    };

    Ok(ImageStats {
        input_bytes,
        output_bytes,
        removed_bytes,
        removed_entries,
    })
}

fn main() -> Result<()> {
    let args = Args::parse();
    let profile_text = fs::read_to_string(&args.profile)
        .with_context(|| format!("reading profile {}", args.profile.display()))?;
    let profile: Profile = serde_json::from_str(&profile_text)?;

    fs::create_dir_all(&args.out_dir)?;
    let work_dir = args.out_dir.join("_work");
    if work_dir.exists() {
        fs::remove_dir_all(&work_dir)?;
    }
    fs::create_dir_all(&work_dir)?;

    println!("Profile: {}", profile.name);
    let sys_stats = process_image(
        "system",
        &args.system_img,
        &work_dir,
        &args.out_dir.join("system.img"),
        &profile,
        args.dry_run,
        args.headroom_mb,
        true,
    )?;
    let ven_stats = process_image(
        "vendor",
        &args.vendor_img,
        &work_dir,
        &args.out_dir.join("vendor.img"),
        &profile,
        args.dry_run,
        args.headroom_mb,
        false,
    )?;

    let report = SlimReport {
        profile: profile.name,
        dry_run: args.dry_run,
        system: sys_stats,
        vendor: ven_stats,
    };

    let report_path = args.out_dir.join("slim-report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&report)?)?;

    if !args.dry_run && work_dir.exists() {
        let _ = fs::remove_dir_all(&work_dir);
    }

    println!(
        "system.img: {:.1} MB -> {:.1} MB (removed {:.1} MB across {} entries)",
        report.system.input_bytes as f64 / 1_048_576.0,
        report.system.output_bytes as f64 / 1_048_576.0,
        report.system.removed_bytes as f64 / 1_048_576.0,
        report.system.removed_entries.len()
    );
    println!(
        "vendor.img: {:.1} MB -> {:.1} MB (removed {:.1} MB across {} entries)",
        report.vendor.input_bytes as f64 / 1_048_576.0,
        report.vendor.output_bytes as f64 / 1_048_576.0,
        report.vendor.removed_bytes as f64 / 1_048_576.0,
        report.vendor.removed_entries.len()
    );
    println!("Report saved to {}", report_path.display());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_is_protected_matches_exact_and_subpath() {
        let protected = vec!["system/priv-app/SystemUI".to_string()];
        assert!(is_protected("system/priv-app/SystemUI", &protected));
        assert!(is_protected("./system/priv-app/SystemUI/", &protected));
        assert!(is_protected("system/priv-app/SystemUI/SystemUI.apk", &protected));
        assert!(!is_protected("system/priv-app/SystemUIGo", &protected));
        assert!(!is_protected("system/app/Calculator", &protected));
    }

    #[test]
    fn test_prune_system_respects_protected_and_fonts() -> Result<()> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("waydroid_slim_test_{nonce}"));
        let calc = root.join("system/app/Calculator");
        let sysui = root.join("system/priv-app/SystemUI");
        let fonts = root.join("system/fonts");
        fs::create_dir_all(&calc)?;
        fs::create_dir_all(&sysui)?;
        fs::create_dir_all(&fonts)?;
        fs::write(calc.join("Calculator.apk"), vec![1u8; 1024])?;
        fs::write(sysui.join("SystemUI.apk"), vec![2u8; 2048])?;
        fs::write(fonts.join("NotoSansCJK-Regular.ttc"), vec![3u8; 4096])?;
        fs::write(fonts.join("Roboto-Regular.ttf"), vec![4u8; 512])?;

        let profile = Profile {
            name: "test".into(),
            protected_system_patterns: vec!["system/priv-app/SystemUI".into()],
            remove_system_paths: vec![
                "system/app/Calculator".into(),
                "system/priv-app/SystemUI".into(),
            ],
            remove_system_font_prefixes: vec!["NotoSansCJK".into()],
            remove_vendor_paths: vec![],
        };

        let (removed_bytes, entries) = prune_system(&root, &profile, false)?;
        assert_eq!(removed_bytes, 1024 + 4096);
        assert_eq!(entries.len(), 2);
        assert!(!calc.exists());
        assert!(sysui.exists());
        assert!(!fonts.join("NotoSansCJK-Regular.ttc").exists());
        assert!(fonts.join("Roboto-Regular.ttf").exists());

        fs::remove_dir_all(&root)?;
        Ok(())
    }
}
