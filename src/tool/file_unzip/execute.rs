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

    let file = fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    let mut names = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.to_string();

        // enclosed_name() 会拒绝绝对路径、`..` 逃逸和 NUL 字节（防 Zip Slip）
        let rel = entry
            .enclosed_name()
            .ok_or_else(|| anyhow::anyhow!("unsafe path in archive: {name}"))?;

        let out_path = dest.join(&rel);
        names.push(name);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = fs::File::create(&out_path)?;
            io::copy(&mut entry, &mut out_file)?;
        }
    }

    let mut summary = format!(
        "Extracted {} entries to {}/\n",
        names.len(),
        dest.display()
    );
    for name in names.iter().take(20) {
        summary.push_str(&format!("  - {name}\n"));
    }
    if names.len() > 20 {
        summary.push_str(&format!("  ...and {} more entries\n", names.len() - 20));
    }

    Ok(summary)
}
