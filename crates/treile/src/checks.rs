// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Reads `[checks].dir` on each `/api/v1/machine` (spec §17). The Linux agent runs as root
//! and the directory belongs to a user, so every file is treated as hostile: a directory others
//! can write is refused, symlinks are not followed, only regular files of the directory's owner
//! are read, at most 64 KiB each, and no error quotes a file.

use std::io::Read;
use std::path::Path;

use treile_core::api::CheckState;
use treile_core::checks::{self, MAX_FILE_BYTES};
use treile_core::config::Checks;

/// The checks of `config`, sorted by name, or why the directory could not be read.
pub async fn read(config: Checks, game_mode_on: bool) -> Result<Vec<CheckState>, String> {
    tokio::task::spawn_blocking(move || {
        let now = now_secs();
        read_dir(Path::new(&config.dir), &config.watch, now, game_mode_on)
            .map_err(|e| format!("checks: {}: {e}", config.dir))
    })
    .await
    .map_err(|e| format!("checks: {e}"))?
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn read_dir(
    dir: &Path,
    watch: &[String],
    now_secs: i64,
    game_mode_on: bool,
) -> Result<Vec<CheckState>, String> {
    // Not followed either: a directory swapped for a symlink could point root at a directory it owns.
    let meta = std::fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("a symlink; refused (point [checks].dir at the real directory)".into());
    }
    if !meta.is_dir() {
        return Err("not a directory".into());
    }
    #[cfg(unix)]
    let owner = {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o002 != 0 {
            return Err("writable by every user; refused (chmod o-w)".into());
        }
        meta.uid()
    };
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_name = entry.file_name();
        let Some(name) = file_name
            .to_str()
            .and_then(|f| checks::check_name(f, watch))
        else {
            continue;
        };
        out.push(
            match read_file(
                &entry.path(),
                #[cfg(unix)]
                owner,
            ) {
                Ok(bytes) => checks::evaluate(name, &bytes, now_secs, game_mode_on),
                Err(why) => checks::invalid(name, why),
            },
        );
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// The file's bytes, opened without following a symlink. Errors never include its contents.
fn read_file(path: &Path, #[cfg(unix)] owner: u32) -> Result<Vec<u8>, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK: opening a FIFO planted under a check's name must not hang the agent.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if !std::fs::symlink_metadata(path)
        .map_err(|e| format!("cannot read: {e}"))?
        .is_file()
    {
        return Err("not a regular file".into());
    }
    let file = options.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return "a symlink; refused".to_owned();
        }
        format!("cannot read: {e}")
    })?;
    let meta = file.metadata().map_err(|e| format!("cannot read: {e}"))?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != owner {
            return Err("not owned by the directory's owner; refused".into());
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read: {e}"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("larger than {} KiB", MAX_FILE_BYTES / 1024));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use treile_core::api::CheckStatus;

    const NOW: i64 = 1_796_241_600; // 2026-12-02T20:00:00Z

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("treile-checks-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        dir
    }

    fn report(name: &str) -> String {
        format!(
            r#"{{"version":1,"name":"{name}","status":"ok","summary":"fine","at":"2026-12-02T19:59:00Z","max_age_secs":600}}"#
        )
    }

    #[test]
    fn reads_watched_reports_and_flags_bad_ones() {
        let dir = tmp("read");
        std::fs::write(dir.join("scraper-a.json"), report("scraper-a")).unwrap();
        std::fs::write(dir.join("scraper-b.json"), "x".repeat(70_000)).unwrap();
        std::fs::write(dir.join(".scraper-c.json.tmp"), report("scraper-c")).unwrap();
        std::fs::write(dir.join("other.json"), report("other")).unwrap();
        let got = read_dir(&dir, &["scraper-*".into()], NOW, false).unwrap();
        let names: Vec<_> = got.iter().map(|c| (c.name.as_str(), c.status)).collect();
        assert_eq!(
            names,
            [
                ("scraper-a", CheckStatus::Ok),
                ("scraper-b", CheckStatus::Warn)
            ]
        );
        assert_eq!(got[1].error.as_deref(), Some("larger than 64 KiB"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let dir = tmp("missing").join("nope");
        assert!(read_dir(&dir, &["*".into()], NOW, false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_and_a_world_writable_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp("unix");
        let target = dir.join("elsewhere");
        std::fs::write(&target, report("scraper-a")).unwrap();
        std::os::unix::fs::symlink(&target, dir.join("scraper-a.json")).unwrap();
        let got = read_dir(&dir, &["scraper-*".into()], NOW, false).unwrap();
        assert_eq!(got[0].status, CheckStatus::Warn);
        assert_eq!(got[0].error.as_deref(), Some("a symlink; refused"));

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let e = read_dir(&dir, &["scraper-*".into()], NOW, false).unwrap_err();
        assert!(e.contains("writable by every user"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_directory_that_is_a_symlink() {
        // The user could point the directory at one root owns; root would then read its files.
        let real = tmp("real");
        std::fs::write(real.join("scraper-a.json"), report("scraper-a")).unwrap();
        let link = real.with_extension("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let e = read_dir(&link, &["scraper-*".into()], NOW, false).unwrap_err();
        assert!(e.contains("symlink"), "{e}");
        std::fs::remove_file(&link).unwrap();
        std::fs::remove_dir_all(&real).unwrap();
    }
}
