//! Нативный диалог сохранения файла (Windows) и запись выбранной копии.

use std::path::PathBuf;

use rustmail_core::adapters::sqlite::MessageRepo;
use serde::Serialize;
use tauri::State;

use super::CommandError;
use crate::setup::StorageState;

/// Открывает диалог «Сохранить как» с предложенным именем файла.
/// Возвращает выбранный пользователем абсолютный путь или `None` при отмене.
#[cfg(windows)]
pub fn pick_save_path(suggested_name: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file: Vec<u16> = suggested_name.encode_utf16().collect();
    file.resize(32_768, 0);
    let filter: Vec<u16> = "Все файлы\0*.*\0\0".encode_utf16().collect();

    // SAFETY: структура нулевая, обязательные поля заполнены ниже; указатели
    // ссылаются на буферы, живущие до конца вызова.
    let result = unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        GetSaveFileNameW(&mut ofn)
    };
    if result == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    if len == 0 {
        return None;
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&file[..len]));
    if !path.is_absolute() {
        return None;
    }
    Some(path)
}

#[cfg(not(windows))]
pub fn pick_save_path(_suggested_name: &str) -> Option<PathBuf> {
    None
}

/// Разбирает буфер `GetOpenFileNameW` с `OFN_EXPLORER | OFN_ALLOWMULTISELECT`:
/// один файл — полный путь; несколько — каталог и имена через NUL до двойного NUL.
fn parse_open_file_names(buffer: &[u16]) -> Vec<PathBuf> {
    let mut parts: Vec<&[u16]> = Vec::new();
    let mut start = 0usize;
    for (i, &unit) in buffer.iter().enumerate() {
        if unit != 0 {
            continue;
        }
        if i == start {
            break;
        }
        parts.push(&buffer[start..i]);
        start = i + 1;
    }
    let text = |raw: &[u16]| String::from_utf16_lossy(raw);
    match parts.as_slice() {
        [] => Vec::new(),
        [only] => vec![PathBuf::from(text(only))],
        [dir, names @ ..] => {
            let dir = PathBuf::from(text(dir));
            names.iter().map(|name| dir.join(text(name))).collect()
        }
    }
}

/// Открывает системное окно выбора файлов с мультивыбором.
/// Отмена возвращает пустой список, сбой диалога — сообщение об ошибке.
#[cfg(windows)]
fn pick_open_paths() -> Result<Vec<PathBuf>, String> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER,
        OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file: Vec<u16> = vec![0u16; 65_536];
    let filter: Vec<u16> = "Все файлы\0*.*\0\0".encode_utf16().collect();
    let title: Vec<u16> = "Прикрепить файлы\0".encode_utf16().collect();

    // SAFETY: структура нулевая, обязательные поля заполнены ниже; указатели
    // ссылаются на буферы, живущие до конца вызова.
    let result = unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_ALLOWMULTISELECT
            | OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR;
        GetOpenFileNameW(&mut ofn)
    };
    if result == 0 {
        let code = unsafe { CommDlgExtendedError() };
        if code == 0 {
            return Ok(Vec::new());
        }
        return Err(format!(
            "системный диалог выбора файлов завершился с ошибкой (код 0x{code:X})"
        ));
    }
    let paths = parse_open_file_names(&file);
    if paths.iter().any(|path| !path.is_absolute()) {
        return Err("системный диалог вернул некорректный путь".to_string());
    }
    Ok(paths)
}

#[cfg(not(windows))]
fn pick_open_paths() -> Result<Vec<PathBuf>, String> {
    Err("системный диалог выбора файлов недоступен на этой платформе".to_string())
}

/// Файл, выбранный в системном окне для прикрепления к черновику.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedAttachmentFile {
    pub file_name: String,
    pub size: i64,
    /// Содержимое; `None` для файла больше лимита — его читать незачем.
    pub bytes: Option<Vec<u8>>,
}

fn read_picked_files(paths: &[PathBuf]) -> Result<Vec<PickedAttachmentFile>, String> {
    use rustmail_core::services::draft_attachments::MAX_ATTACHMENT_BYTES;

    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let metadata = std::fs::metadata(path)
            .map_err(|_| format!("файл «{file_name}» недоступен для чтения"))?;
        if !metadata.is_file() {
            return Err(format!("«{file_name}» не является файлом"));
        }
        let size = metadata.len().min(i64::MAX as u64) as i64;
        let bytes = if size > MAX_ATTACHMENT_BYTES {
            None
        } else {
            Some(
                std::fs::read(path)
                    .map_err(|_| format!("не удалось прочитать файл «{file_name}»"))?,
            )
        };
        files.push(PickedAttachmentFile {
            file_name,
            size,
            bytes,
        });
    }
    Ok(files)
}

/// Открывает системное окно выбора файлов Windows (мультивыбор) и возвращает
/// выбранные файлы; отмена — пустой список без ошибки.
#[tauri::command]
pub async fn pick_attachment_files() -> Result<Vec<PickedAttachmentFile>, CommandError> {
    let paths = tauri::async_runtime::spawn_blocking(pick_open_paths)
        .await
        .map_err(|_| CommandError::new("dialog_failed", "не удалось открыть окно выбора файлов"))?
        .map_err(|message| {
            tracing::warn!(error = %message, "диалог выбора вложений не открылся");
            CommandError::new("dialog_failed", message)
        })?;
    if paths.is_empty() {
        tracing::info!("выбор вложений отменён пользователем");
        return Ok(Vec::new());
    }
    let files = tauri::async_runtime::spawn_blocking(move || read_picked_files(&paths))
        .await
        .map_err(|_| CommandError::new("read_failed", "не удалось прочитать выбранные файлы"))?
        .map_err(|message| {
            tracing::warn!(error = %message, "не удалось прочитать выбранные вложения");
            CommandError::new("read_failed", message)
        })?;
    tracing::info!(count = files.len(), "выбраны файлы для вложения");
    Ok(files)
}

/// Записывает проверенные данные ровно в выбранный пользователем путь.
pub fn write_file(path: &PathBuf, data: &[u8]) -> std::io::Result<()> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "некорректный путь сохранения",
        ));
    }
    if path.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "выбранный путь является каталогом",
        ));
    }
    std::fs::write(path, data)
}

/// Готовит безопасное имя файла для диалога сохранения: только базовое имя
/// без каталогов, без управляющих и запрещённых в Windows символов, без
/// зарезервированных имён устройств и завершающих точек/пробелов.
pub fn sanitize_suggested_name(raw: &str, fallback: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return fallback.to_string();
    }
    let mut result: String = trimmed.chars().take(180).collect();
    let stem = result
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        result.insert(0, '_');
    }
    result
}

#[derive(Debug, Serialize)]
pub struct SaveAttachmentOutcome {
    /// `saved` | `cancelled`
    pub status: &'static str,
    pub path: Option<String>,
    pub filename: String,
}

/// Сохраняет вложение письма на диск: проверяет целостность блоба по SHA-256,
/// предлагает безопасное имя в нативном диалоге и пишет файл только по
/// выбранному пользователем абсолютному пути.
#[tauri::command]
pub async fn save_attachment(
    attachment_id: i64,
    state: State<'_, StorageState>,
) -> Result<SaveAttachmentOutcome, CommandError> {
    let repo = MessageRepo::new(state.pool.clone());
    let attachment = repo
        .get_attachment(attachment_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "вложение не найдено"))?;
    let fallback = format!("Вложение {attachment_id}");
    let filename = sanitize_suggested_name(&attachment.filename, &fallback);
    let sha256 = attachment.blob_sha256.clone().ok_or_else(|| {
        CommandError::new("attachment_unavailable", "содержимое вложения не сохранено")
    })?;

    let blobs = state.blobs.clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || blobs.get(&sha256))
        .await
        .map_err(|_| CommandError::new("storage_error", "ошибка чтения вложения"))??;
    if attachment.size >= 0 && bytes.len() as i64 != attachment.size {
        tracing::warn!(
            attachment_id,
            expected = attachment.size,
            actual = bytes.len(),
            "размер вложения не совпадает с метаданными"
        );
        return Err(CommandError::new(
            "storage_error",
            "файл локального хранилища повреждён",
        ));
    }

    let suggested = filename.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || pick_save_path(&suggested))
        .await
        .map_err(|_| CommandError::new("save_failed", "не удалось открыть диалог сохранения"))?;
    let Some(path) = picked else {
        tracing::info!(attachment_id, "сохранение вложения отменено пользователем");
        return Ok(SaveAttachmentOutcome {
            status: "cancelled",
            path: None,
            filename,
        });
    };

    let target = path.clone();
    let write_result = tauri::async_runtime::spawn_blocking(move || write_file(&target, &bytes))
        .await
        .map_err(|_| CommandError::new("save_failed", "не удалось сохранить вложение"))?;
    if let Err(err) = write_result {
        tracing::warn!(attachment_id, error = %err, "ошибка записи вложения на диск");
        return Err(CommandError::new(
            "save_failed",
            "не удалось сохранить вложение на диск",
        ));
    }

    tracing::info!(attachment_id, "вложение сохранено");
    Ok(SaveAttachmentOutcome {
        status: "saved",
        path: Some(path.to_string_lossy().into_owned()),
        filename,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_name_drops_directories_and_forbidden_symbols() {
        assert_eq!(
            sanitize_suggested_name("../../evil\\path.bin", "Вложение 1"),
            "path.bin"
        );
        assert_eq!(
            sanitize_suggested_name("отчёт: 2026?.pdf", "Вложение 1"),
            "отчёт 2026.pdf"
        );
    }

    #[test]
    fn suggested_name_handles_empty_reserved_and_trailing_dots() {
        assert_eq!(sanitize_suggested_name("   ", "Вложение 2"), "Вложение 2");
        assert_eq!(sanitize_suggested_name("..", "Вложение 2"), "Вложение 2");
        assert_eq!(sanitize_suggested_name("CON.txt", "Вложение 2"), "_CON.txt");
        assert_eq!(sanitize_suggested_name("com1", "Вложение 2"), "_com1");
        assert_eq!(
            sanitize_suggested_name("письмо...  ", "Вложение 2"),
            "письмо"
        );
    }

    #[test]
    fn write_file_rejects_relative_and_directory_paths() {
        let relative = PathBuf::from("file.txt");
        assert!(write_file(&relative, b"x").is_err());
        let dir = std::env::temp_dir();
        assert!(write_file(&dir, b"x").is_err());
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn parse_open_file_names_reads_single_path() {
        let mut buffer = wide(r"C:\Users\user\отчёт.pdf");
        buffer.extend([0, 0]);
        assert_eq!(
            parse_open_file_names(&buffer),
            vec![PathBuf::from(r"C:\Users\user\отчёт.pdf")]
        );
    }

    #[test]
    fn parse_open_file_names_reads_multiple_paths() {
        let mut buffer = wide(r"C:\Users\user");
        for name in ["a.txt", "b.pdf", "c.bin"] {
            buffer.extend(wide(name));
        }
        buffer.push(0);
        let expected: Vec<PathBuf> = ["a.txt", "b.pdf", "c.bin"]
            .iter()
            .map(|name| PathBuf::from(r"C:\Users\user").join(name))
            .collect();
        assert_eq!(parse_open_file_names(&buffer), expected);
    }

    #[test]
    fn parse_open_file_names_handles_empty_buffer() {
        assert!(parse_open_file_names(&[0, 0]).is_empty());
        assert!(parse_open_file_names(&[]).is_empty());
    }
}
