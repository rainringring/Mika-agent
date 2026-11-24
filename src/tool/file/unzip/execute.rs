//! 逐项检查 ZIP 归档路径和资源用量，再将允许的条目解压到目标目录。

use std::{fs, io, path::Path, path::PathBuf};

pub fn unzip(zip_path: &str, extract_to: Option<&str>) -> anyhow::Result<String> {
    let zip_path = Path::new(zip_path);
    if !zip_path.exists() {
        anyhow::bail!("File not found: {}", zip_path.display());
    }

    let dest: PathBuf = match extract_to {
        Some(dir) => PathBuf::from(dir),
        None => zip_path.with_extension(""),
    };
    fs::create_dir_all(&dest)?;

    let names = extract(
        zip::ZipArchive::new(fs::File::open(zip_path)?)?,
        &dest,
        false,
    )?;
    Ok(summary(&dest, &names))
}

pub(crate) fn unzip_into_new_directory(zip_path: &Path, dest: &Path) -> anyhow::Result<String> {
    let archive = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    anyhow::ensure!(archive.len() <= 1000, "压缩包条目超过 1000 个");
    anyhow::ensure!(
        fs::symlink_metadata(dest).is_err_and(|err| err.kind() == io::ErrorKind::NotFound),
        "解压目标必须是新目录"
    );
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("解压目标缺少父目录"))?;
    let staging = tempfile::Builder::new()
        .prefix(".agent-unzip-")
        .tempdir_in(parent)?;
    let names = extract(archive, staging.path(), true)?;
    fs::rename(staging.path(), dest)?;
    Ok(summary(dest, &names))
}

fn extract(
    mut archive: zip::ZipArchive<fs::File>,
    dest: &Path,
    bounded: bool,
) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::with_capacity(archive.len());
    let mut remaining = 128 * 1024 * 1024;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.to_string();

        // enclosed_name() 会拒绝绝对路径、`..` 逃逸和 NUL 字节（防 Zip Slip）
        let rel = entry
            .enclosed_name()
            .ok_or_else(|| anyhow::anyhow!("unsafe path in archive: {name}"))?;
        if bounded {
            use std::path::Component;
            anyhow::ensure!(
                rel.components()
                    .all(|component| matches!(component, Component::Normal(name)
                    if !name.to_string_lossy().contains([':', '\\'])
                        && !name.to_string_lossy().ends_with(['.', ' ']))),
                "压缩包包含不安全的路径：{name}"
            );
            anyhow::ensure!(!entry.is_symlink(), "不支持解压符号链接：{name}");
            anyhow::ensure!(entry.size() <= remaining, "解压数据超过 128 MB");
        }

        let out_path = dest.join(&rel);
        names.push(name);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            if bounded {
                let mut out_file = fs::File::create_new(&out_path)?;
                let written = io::copy(
                    &mut io::Read::take(&mut entry, remaining + 1),
                    &mut out_file,
                )?;
                remaining = remaining
                    .checked_sub(written)
                    .ok_or_else(|| anyhow::anyhow!("解压数据超过 128 MB"))?;
            } else {
                io::copy(&mut entry, &mut fs::File::create(&out_path)?)?;
            }
        }
    }

    Ok(names)
}

fn summary(dest: &Path, names: &[String]) -> String {
    let mut summary = format!("Extracted {} entries to {}/\n", names.len(), dest.display());
    for name in names.iter().take(20) {
        summary.push_str(&format!("  - {name}\n"));
    }
    if names.len() > 20 {
        summary.push_str(&format!("  ...and {} more entries\n", names.len() - 20));
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn desktop_extraction_leaves_no_destination_if_an_entry_is_unsafe() -> anyhow::Result<()> {
        let workspace = tempfile::tempdir()?;
        let archive = workspace.path().join("source.zip");
        let destination = workspace.path().join("extracted");
        let mut zip = zip::ZipWriter::new(fs::File::create_new(&archive)?);
        zip.start_file("allowed.txt", SimpleFileOptions::default())?;
        zip.write_all(b"synthetic data")?;
        zip.start_file("../outside.txt", SimpleFileOptions::default())?;
        zip.write_all(b"synthetic data")?;
        zip.finish()?;

        assert!(unzip_into_new_directory(&archive, &destination).is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(workspace.path())?.count(), 1);
        Ok(())
    }
}
