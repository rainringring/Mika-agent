//! 用 SQLite 记录工作区文件操作的前后状态，处理逐次撤回和未完成记录的恢复。

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Workspace, is_reparse_point, write};

const MAX_BACKUP_BYTES: u64 = 32 * 1024 * 1024;
const APPLYING: i64 = 0;
const APPLIED: i64 = 1;
const REVERTING: i64 = 2;

#[derive(Serialize)]
pub struct UndoAction {
    pub id: String,
    pub path: String,
    pub kind: &'static str,
}

struct Entry {
    id: String,
    path: String,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
    directories: Vec<PathBuf>,
}

fn connect(db: &Path, wait: bool) -> anyhow::Result<(File, Connection)> {
    fs::create_dir_all(db.parent().context("撤回数据库缺少父目录")?)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(db.with_extension("lock"))?;
    if wait {
        lock.lock()?;
    } else {
        lock.try_lock().context("工作区正在处理文件操作")?;
    }
    let mut connection = Connection::open(db)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.execute_batch("PRAGMA secure_delete=ON; PRAGMA synchronous=FULL;")?;
    let migration = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    migration.execute_batch(
        "CREATE TABLE IF NOT EXISTS undo (
            slot INTEGER PRIMARY KEY CHECK(slot=1), id TEXT NOT NULL, path TEXT NOT NULL,
            before_bytes BLOB, after_hash BLOB
         );
         CREATE TABLE IF NOT EXISTS undo_history (
            seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, path TEXT NOT NULL,
            before_bytes BLOB, after_hash BLOB, directories TEXT NOT NULL, phase INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO undo_history (id,path,before_bytes,after_hash,directories,phase)
             SELECT id,path,before_bytes,after_hash,'[]',1 FROM undo;
         DELETE FROM undo;",
    )?;
    migration.commit()?;
    Ok((lock, connection))
}

pub(super) fn latest(workspace: &Workspace) -> anyhow::Result<Option<UndoAction>> {
    let Some(db) = workspace.undo_db.as_deref().filter(|db| db.is_file()) else {
        return Ok(None);
    };
    let (_lock, connection) = connect(db, false)?;
    reconcile(workspace, &connection)?;
    Ok(connection
        .query_row(
            "SELECT id,path,before_bytes IS NULL,after_hash IS NULL FROM undo_history ORDER BY seq DESC LIMIT 1",
            [],
            |row| {
                let created = row.get::<_, bool>(2)?;
                let deleted = row.get::<_, bool>(3)?;
                Ok(UndoAction {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    kind: if deleted {
                        "delete"
                    } else if created {
                        "create"
                    } else {
                        "overwrite"
                    },
                })
            },
        )
        .optional()?)
}

pub(super) fn write(
    workspace: &Workspace,
    path: &Path,
    content: &[u8],
    overwrite: bool,
) -> anyhow::Result<()> {
    let db = workspace.undo_db.as_deref().context("未启用文件撤回")?;
    let (_lock, connection) = connect(db, true)?;
    ensure_ready(workspace, &connection)?;
    let (relative, directories) = checked_path(workspace, path)?;
    let before = read_file(path)?;
    ensure!(
        overwrite || before.is_none(),
        "文件已存在，请使用新名称或提交显式覆盖请求"
    );
    let after = Sha256::digest(content);
    if before.as_deref() == Some(content) {
        return Ok(());
    }
    let id = record(&connection, relative, before.as_deref(), Some(&after))?;
    let mut created = Vec::new();
    let result = (|| {
        for directory in directories {
            write::check_directory(workspace, directory.parent().context("目录缺少父路径")?)?;
            fs::create_dir(&directory)?;
            created.push(directory.strip_prefix(&workspace.root)?.to_owned());
            connection.execute(
                "UPDATE undo_history SET directories=?2 WHERE id=?1",
                params![id, serde_json::to_string(&created)?],
            )?;
        }
        write::persist_checked(workspace, path, content, before.is_some(), || {
            ensure!(
                read_file(path)? == before,
                "文件已被其他程序修改，写入已停止"
            );
            Ok(())
        })
    })();
    finish_change(workspace, &connection, &id, result)
}

pub(super) fn delete(workspace: &Workspace, path: &Path) -> anyhow::Result<String> {
    let db = workspace.undo_db.as_deref().context("未启用文件撤回")?;
    let (_lock, connection) = connect(db, true)?;
    ensure_ready(workspace, &connection)?;
    let (relative, _) = checked_path(workspace, path)?;
    let before = read_file(path)?.context("目标文件已经不存在")?;
    let id = record(&connection, relative, Some(&before), None)?;
    let result = (|| {
        ensure!(
            read_file(path)?.as_deref() == Some(before.as_slice()),
            "文件已被其他程序修改，删除已停止"
        );
        fs::remove_file(path)?;
        Ok(())
    })();
    finish_change(workspace, &connection, &id, result)?;
    Ok(format!("已删除工作区文件 {}", relative.display()))
}

// 核对界面提供的记录 ID 和当前文件指纹，确保撤回命中用户看到的操作，并保护后续外部修改。
pub(super) fn revert(workspace: &Workspace, expected_id: &str) -> anyhow::Result<()> {
    let db = workspace
        .undo_db
        .as_deref()
        .filter(|db| db.is_file())
        .context("没有可撤回的文件操作")?;
    let (_lock, connection) = connect(db, true)?;
    reconcile(workspace, &connection)?;
    let entry = head(&connection, true)?
        .filter(|entry| entry.id == expected_id)
        .context("撤回记录已更新，请刷新后核对")?;
    let path = workspace.root.join(&entry.path);
    checked_path(workspace, &path)?;
    let current = read_file(&path).context("无法核对文件的当前状态，已停止撤回")?;
    ensure!(
        file_hash(&current) == entry.after,
        "文件已被后续操作修改，已停止撤回"
    );
    set_phase(&connection, &entry.id, REVERTING)?;
    if let Some(before) = &entry.before {
        write::persist_checked(workspace, &path, before, entry.after.is_some(), || {
            ensure!(
                read_file(&path)? == current,
                "文件已被其他程序修改，撤回已停止"
            );
            Ok(())
        })?;
    } else {
        ensure!(
            read_file(&path)? == current,
            "文件已被其他程序修改，撤回已停止"
        );
        fs::remove_file(path)?;
    }
    clear_entry(workspace, &connection, &entry)
        .context("文件已还原，撤回记录将在下次打开时恢复")?;
    Ok(())
}

fn record(
    connection: &Connection,
    path: &Path,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> anyhow::Result<String> {
    let id = Uuid::new_v4().to_string();
    connection.execute(
        "INSERT INTO undo_history (id,path,before_bytes,after_hash,directories,phase)
         VALUES (?1,?2,?3,?4,'[]',?5)",
        params![
            id,
            path.to_str().context("文件路径无法表示为 UTF-8")?,
            before,
            after,
            APPLYING
        ],
    )?;
    Ok(id)
}

fn head(connection: &Connection, include_applied: bool) -> anyhow::Result<Option<Entry>> {
    let row = connection
        .query_row(
            "SELECT id,path,before_bytes,after_hash,directories FROM undo_history
         WHERE ?1 OR phase != ?2 ORDER BY seq DESC LIMIT 1",
            params![include_applied, APPLIED],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    row.map(
        |(id, path, before, after, directories)| -> anyhow::Result<_> {
            Ok(Entry {
                id,
                path,
                before,
                after,
                directories: serde_json::from_str(&directories)?,
            })
        },
    )
    .transpose()
}

fn file_hash(bytes: &Option<Vec<u8>>) -> Option<Vec<u8>> {
    bytes.as_deref().map(|bytes| Sha256::digest(bytes).to_vec())
}

fn set_phase(connection: &Connection, id: &str, phase: i64) -> anyhow::Result<()> {
    connection.execute(
        "UPDATE undo_history SET phase=?2 WHERE id=?1",
        params![id, phase],
    )?;
    Ok(())
}

fn clear_entry(
    workspace: &Workspace,
    connection: &Connection,
    entry: &Entry,
) -> anyhow::Result<()> {
    for relative in entry.directories.iter().rev() {
        let directory = workspace.root.join(relative);
        if directory != workspace.root && write::check_directory(workspace, &directory).is_ok() {
            // A directory with later files is left intact.
            let _ = fs::remove_dir(directory);
        }
    }
    connection.execute("DELETE FROM undo_history WHERE id=?1", [&entry.id])?;
    Ok(())
}

// 对照操作前内容和操作后指纹，判断未完成的日志应清理还是标记为已落盘。
fn reconcile(workspace: &Workspace, connection: &Connection) -> anyhow::Result<()> {
    let Some(entry) = head(connection, false)? else {
        return Ok(());
    };
    let path = workspace.root.join(&entry.path);
    checked_path(workspace, &path)?;
    let current = read_file(&path)?;
    if current == entry.before {
        clear_entry(workspace, connection, &entry)?;
    } else if file_hash(&current) == entry.after {
        set_phase(connection, &entry.id, APPLIED)?;
    }
    Ok(())
}

fn ensure_ready(workspace: &Workspace, connection: &Connection) -> anyhow::Result<()> {
    reconcile(workspace, connection)?;
    let unfinished: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM undo_history WHERE phase != ?1)",
        [APPLIED],
        |row| row.get(0),
    )?;
    ensure!(
        !unfinished,
        "有一条文件操作未能确认，请先核对最近的撤回记录"
    );
    Ok(())
}

fn finish_change(
    workspace: &Workspace,
    connection: &Connection,
    id: &str,
    result: anyhow::Result<()>,
) -> anyhow::Result<()> {
    if result.is_err() {
        reconcile(workspace, connection)?;
        return result;
    }
    set_phase(connection, id, APPLIED).context("文件已变更，备份将在下次打开时核对")
}

fn checked_path<'a>(
    workspace: &Workspace,
    path: &'a Path,
) -> anyhow::Result<(&'a Path, Vec<PathBuf>)> {
    workspace.check(path)?;
    let relative = path.strip_prefix(&workspace.root)?;
    let parent = relative.parent().context("请选择工作区内的文件")?;
    ensure!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(name) if write::valid_name(name))),
        "该文件路径不能记录或撤回"
    );
    let mut directory = workspace.root.clone();
    let mut missing = Vec::new();
    write::check_directory(workspace, &directory)?;
    for part in parent {
        directory.push(part);
        match fs::symlink_metadata(&directory) {
            Ok(_) => write::check_directory(workspace, &directory)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(directory.clone())
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok((relative, missing))
}

fn read_file(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file() && !is_reparse_point(&metadata),
        "目标须为普通文件"
    );
    ensure!(
        metadata.len() <= MAX_BACKUP_BYTES,
        "文件超过 32 MiB 撤回备份上限"
    );
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && !is_reparse_point(&opened),
        "目标须为普通文件"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_BACKUP_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BACKUP_BYTES,
        "文件超过 32 MiB 撤回备份上限"
    );
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_history_recovers_an_interrupted_write_and_removes_only_empty_created_directories()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let database = tempfile::tempdir()?;
        let workspace = Workspace::new(root.path(), &[])?.with_undo(database.path());
        let target = workspace.root.join("reports/nested/output.txt");
        write(&workspace, &target, b"first", false)?;
        let first = latest(&workspace)?.unwrap().id;
        {
            let (_lock, connection) = connect(workspace.undo_db.as_deref().unwrap(), true)?;
            record(
                &connection,
                Path::new("reports/nested/output.txt"),
                Some(b"first"),
                Some(&Sha256::digest(b"second")),
            )?;
            fs::write(&target, b"second")?;
            // Simulate exiting after the file was changed and before its journal phase was updated.
        }
        let second = latest(&workspace)?.unwrap().id;
        assert_ne!(first, second);
        revert(&workspace, &second)?;
        assert_eq!(fs::read(&target)?, b"first");
        fs::write(workspace.root.join("reports/keep.txt"), b"outside change")?;
        revert(&workspace, &first)?;
        assert!(!target.exists());
        assert!(!workspace.root.join("reports/nested").exists());
        assert!(workspace.root.join("reports/keep.txt").exists());
        assert!(latest(&workspace)?.is_none());
        Ok(())
    }

    #[test]
    fn undo_handles_create_overwrite_delete_and_external_edits() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let database = tempfile::tempdir()?;
        let workspace = Workspace::new(root.path(), &[])?.with_undo(database.path());
        let target = workspace.root.join("output.bin");
        let undo_id = || latest(&workspace).unwrap().unwrap().id;

        write(&workspace, &target, b"one", false)?;
        let created = undo_id();
        assert!(write(&workspace, &target, b"no clobber", false).is_err());
        assert_eq!(undo_id(), created);
        revert(&workspace, &created)?;
        assert!(!target.exists());

        fs::write(&target, [0, 255])?;
        write(&workspace, &target, b"two", true)?;
        assert!(revert(&workspace, &created).is_err());
        let overwritten = undo_id();
        fs::write(&target, b"external edit")?;
        assert!(revert(&workspace, &overwritten).is_err());
        assert_eq!(fs::read(&target)?, b"external edit");
        fs::write(&target, b"two")?;
        let reopened = Workspace::new(root.path(), &[])?.with_undo(database.path());
        revert(&reopened, &overwritten)?;
        assert_eq!(fs::read(&target)?, [0, 255]);

        delete(&workspace, &target)?;
        assert!(!target.exists());
        revert(&workspace, &undo_id())?;
        assert_eq!(fs::read(&target)?, [0, 255]);
        assert!(latest(&workspace)?.is_none());
        Ok(())
    }
}
