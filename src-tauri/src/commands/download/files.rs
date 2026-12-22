//! 下载结果文件操作命令。
//!
//! 这些命令的路径来自 webview，因此只允许作用于任务记录里已知的文件，并且必须
//! 落在该任务的下载目录内：路径先规范化（解析 `..` 与符号链接）再比对目录前缀，
//! 符号链接本身一律不处理，避免借链接逃逸到下载目录之外。

use crate::db::{tasks, DatabaseState};
use std::path::{Path, PathBuf};
use tauri::State;

const ERR_NOT_IN_TASK: &str = "err_file_not_in_task";

/// 规范化任务的下载目录；只接受存在的绝对路径。
fn canonical_download_dir(dir: Option<&str>) -> Result<PathBuf, String> {
    let dir = Path::new(dir.unwrap_or_default());
    if !dir.is_absolute() {
        return Err(ERR_NOT_IN_TASK.to_string());
    }
    dir.canonicalize().map_err(|_| ERR_NOT_IN_TASK.to_string())
}

/// 确认 `path` 是位于 `root`（已规范化）内的普通文件。
///
/// 文件不存在时返回 `Ok(None)`；符号链接、目录以及规范化后跑到 `root` 之外的
/// 路径一律拒绝。
fn regular_file_within(path: &Path, root: &Path) -> Result<Option<PathBuf>, String> {
    if !path.is_absolute() {
        return Err(ERR_NOT_IN_TASK.to_string());
    }
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("err_delete_file:{}", error)),
    };
    if !metadata.file_type().is_file() {
        return Err(ERR_NOT_IN_TASK.to_string());
    }
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("err_delete_file:{}", e))?;
    if canonical.starts_with(root) {
        Ok(Some(canonical))
    } else {
        Err(ERR_NOT_IN_TASK.to_string())
    }
}

/// 批量检查文件是否存在；只回答任务记录过的输出文件，其余路径一律视为不存在
#[tauri::command]
pub fn check_files_exist(
    db: State<'_, DatabaseState>,
    paths: Vec<String>,
) -> Result<Vec<bool>, String> {
    let known = {
        let conn = db.conn.lock().map_err(|e| e.to_string())?;
        tasks::known_output_files(&conn).map_err(|e| e.to_string())?
    };
    Ok(paths
        .iter()
        .map(|p| known.contains(p) && Path::new(p).exists())
        .collect())
}

/// 删除某个任务的输出文件；路径必须是任务记录的输出文件且位于其下载目录内
#[tauri::command]
pub fn delete_file(db: State<'_, DatabaseState>, path: String) -> Result<(), String> {
    let scope = {
        let conn = db.conn.lock().map_err(|e| e.to_string())?;
        tasks::find_task_by_output_file(&conn, &path).map_err(|e| e.to_string())?
    }
    .ok_or_else(|| ERR_NOT_IN_TASK.to_string())?;
    let root = canonical_download_dir(scope.download_dir.as_deref())?;
    if let Some(file) = regular_file_within(Path::new(&path), &root)? {
        std::fs::remove_file(file).map_err(|e| format!("err_delete_file:{}", e))?;
    }
    Ok(())
}

#[cfg(test)]
mod scope_tests {
    use super::{canonical_download_dir, regular_file_within};
    use std::path::{Path, PathBuf};

    /// 每个测试一个独立目录：<tmp>/ydl-files-<name>-<pid>/{downloads,outside}
    fn sandbox(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("ydl-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let downloads = base.join("downloads");
        let outside = base.join("outside");
        std::fs::create_dir_all(downloads.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        (base, downloads, outside)
    }

    fn touch(path: &Path) {
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn only_regular_files_inside_the_download_dir_are_accepted() {
        let (base, downloads, outside) = sandbox("within");
        let root = canonical_download_dir(downloads.to_str()).unwrap();
        touch(&downloads.join("sub").join("video.mp4"));
        touch(&outside.join("secret.txt"));

        let inside = regular_file_within(&downloads.join("sub").join("video.mp4"), &root);
        assert!(inside.unwrap().is_some());
        let missing = regular_file_within(&downloads.join("missing.mp4"), &root);
        assert_eq!(missing.unwrap(), None);
        assert!(regular_file_within(&outside.join("secret.txt"), &root).is_err());
        let escaped = downloads.join("..").join("outside").join("secret.txt");
        assert!(regular_file_within(&escaped, &root).is_err());
        assert!(regular_file_within(&downloads.join("sub"), &root).is_err());
        assert!(regular_file_within(Path::new("relative.mp4"), &root).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn download_dir_must_be_an_existing_absolute_directory() {
        assert!(canonical_download_dir(None).is_err());
        assert!(canonical_download_dir(Some("")).is_err());
        assert!(canonical_download_dir(Some("downloads")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_that_escape_the_download_dir_are_rejected() {
        let (base, downloads, outside) = sandbox("symlink");
        let root = canonical_download_dir(downloads.to_str()).unwrap();
        touch(&outside.join("secret.txt"));
        std::os::unix::fs::symlink(outside.join("secret.txt"), downloads.join("link.mp4")).unwrap();
        std::os::unix::fs::symlink(&outside, downloads.join("linked-dir")).unwrap();

        let through_dir = downloads.join("linked-dir").join("secret.txt");
        assert!(regular_file_within(&downloads.join("link.mp4"), &root).is_err());
        assert!(regular_file_within(&through_dir, &root).is_err());
        let _ = std::fs::remove_dir_all(base);
    }
}
