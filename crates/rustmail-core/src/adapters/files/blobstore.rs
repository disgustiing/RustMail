//! Content-addressed хранилище блобов: `<root>/blobs/<aa>/<sha256>`.
//!
//! Запись идёт во временный файл `<root>/tmp/<...>.part` с одновременным
//! подсчётом SHA-256, затем файл сбрасывается на диск и атомарно
//! переименовывается в итоговый путь. Существующий корректный блоб не перезаписывается.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::error::{CoreError, CoreResult};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobFile {
    pub sha256: String,
    pub size: u64,
    pub modified_unix: i64,
}

#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// Открывает (и при необходимости создаёт) хранилище в каталоге профиля.
    pub fn open(root: impl Into<PathBuf>) -> CoreResult<Self> {
        let root = root.into();
        let store = Self { root };
        store.create_dir(&store.blobs_dir())?;
        store.create_dir(&store.tmp_dir())?;
        store.create_dir(&store.trash_dir())?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.root.join("trash")
    }

    pub fn validate_sha256(sha256: &str) -> CoreResult<()> {
        let valid = sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if valid {
            Ok(())
        } else {
            Err(CoreError::InvalidSha256(sha256.chars().take(80).collect()))
        }
    }

    /// Путь итогового файла: `<root>/blobs/<первые два hex>/<sha256>`.
    pub fn blob_path(&self, sha256: &str) -> CoreResult<PathBuf> {
        Self::validate_sha256(sha256)?;
        Ok(self.blobs_dir().join(&sha256[..2]).join(sha256))
    }

    fn create_dir(&self, dir: &Path) -> CoreResult<()> {
        fs::create_dir_all(dir).map_err(|err| {
            CoreError::Storage(format!(
                "не удалось создать каталог {}: {err}",
                dir.display()
            ))
        })
    }

    /// Потоково записывает данные, считая SHA-256 по ходу чтения.
    pub fn put_reader<R: Read>(&self, mut reader: R) -> CoreResult<BlobRef> {
        self.create_dir(&self.tmp_dir())?;
        let tmp_path = self.new_temp_path();

        let write_result = (|| -> CoreResult<BlobRef> {
            let mut file = File::create(&tmp_path).map_err(|err| {
                CoreError::Storage(format!("не удалось создать временный файл: {err}"))
            })?;
            let mut hasher = Sha256::new();
            let mut size: u64 = 0;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = reader.read(&mut buffer).map_err(|err| {
                    CoreError::Storage(format!("ошибка чтения входных данных: {err}"))
                })?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                size += read as u64;
                file.write_all(&buffer[..read])
                    .map_err(|err| CoreError::Storage(format!("ошибка записи блоба: {err}")))?;
            }
            file.sync_all().map_err(|err| {
                CoreError::Storage(format!("не удалось сбросить блоб на диск: {err}"))
            })?;
            drop(file);

            let digest = hasher.finalize();
            let sha256 = hex_encode(&digest);
            self.finish_temp_file(&tmp_path, &sha256, size)?;
            Ok(BlobRef { sha256, size })
        })();

        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }

    pub fn put(&self, data: &[u8]) -> CoreResult<BlobRef> {
        self.put_reader(data)
    }

    fn finish_temp_file(&self, tmp_path: &Path, sha256: &str, size: u64) -> CoreResult<()> {
        let final_path = self.blob_path(sha256)?;
        if let Some(parent) = final_path.parent() {
            self.create_dir(parent)?;
        }

        match fs::metadata(&final_path) {
            Ok(meta) if meta.len() == size => {
                // Такой же корректный блоб уже есть: не перезаписываем.
                let _ = fs::remove_file(tmp_path);
                return Ok(());
            }
            Ok(_) => {
                // Существующий файл другого размера повреждён — заменяем.
                fs::remove_file(&final_path).map_err(|err| {
                    CoreError::Storage(format!("не удалось удалить повреждённый блоб: {err}"))
                })?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(CoreError::Storage(format!(
                    "не удалось проверить существующий блоб: {err}"
                )))
            }
        }

        match fs::rename(tmp_path, &final_path) {
            Ok(()) => Ok(()),
            Err(err) => {
                // Гонка: файл создан параллельно. Если он того же размера — годится.
                if let Ok(meta) = fs::metadata(&final_path) {
                    if meta.len() == size {
                        let _ = fs::remove_file(tmp_path);
                        return Ok(());
                    }
                }
                let _ = fs::remove_file(tmp_path);
                Err(CoreError::Storage(format!(
                    "не удалось переместить блоб в хранилище: {err}"
                )))
            }
        }
    }

    /// Читает блоб целиком и проверяет целостность по SHA-256.
    /// Для больших файлов используйте [`BlobStore::stream_to`].
    pub fn get(&self, sha256: &str) -> CoreResult<Vec<u8>> {
        let path = self.blob_path(sha256)?;
        let data = fs::read(&path).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => CoreError::Storage(format!("блоб не найден: {sha256}")),
            _ => CoreError::Storage(format!("ошибка чтения блоба: {err}")),
        })?;
        if hex_encode(&Sha256::digest(&data)) != sha256 {
            return Err(CoreError::BlobCorrupted(sha256.to_string()));
        }
        Ok(data)
    }

    /// Потоково читает блоб в writer и в конце проверяет SHA-256.
    pub fn stream_to<W: Write>(&self, sha256: &str, mut writer: W) -> CoreResult<u64> {
        let path = self.blob_path(sha256)?;
        let mut file = File::open(&path).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => CoreError::Storage(format!("блоб не найден: {sha256}")),
            _ => CoreError::Storage(format!("ошибка открытия блоба: {err}")),
        })?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|err| CoreError::Storage(format!("ошибка чтения блоба: {err}")))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            writer
                .write_all(&buffer[..read])
                .map_err(|err| CoreError::Storage(format!("ошибка записи получателю: {err}")))?;
            total += read as u64;
        }
        if hex_encode(&hasher.finalize()) != sha256 {
            return Err(CoreError::BlobCorrupted(sha256.to_string()));
        }
        Ok(total)
    }

    /// Проверяет, что файл существует и его содержимое совпадает с именем.
    pub fn verify(&self, sha256: &str) -> CoreResult<u64> {
        struct NullWriter;
        impl Write for NullWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        self.stream_to(sha256, NullWriter)
    }

    pub fn exists(&self, sha256: &str) -> CoreResult<bool> {
        let path = self.blob_path(sha256)?;
        Ok(path.is_file())
    }

    pub fn file_size(&self, sha256: &str) -> CoreResult<Option<u64>> {
        let path = self.blob_path(sha256)?;
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => Ok(Some(meta.len())),
            Ok(_) => Ok(None),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(CoreError::Storage(format!(
                "не удалось получить размер блоба: {err}"
            ))),
        }
    }

    /// Строгое имя файла карантина: `<sha256>-<16 hex nonce>`.
    pub fn validate_quarantine_name(name: &str) -> CoreResult<()> {
        if name.len() == 64 + 1 + 16 {
            let (sha, nonce) = name.split_at(64);
            let nonce = &nonce[1..];
            let valid_nonce = name.as_bytes()[64] == b'-'
                && nonce
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if valid_nonce && Self::validate_sha256(sha).is_ok() {
                return Ok(());
            }
        }
        Err(CoreError::Invalid(format!(
            "некорректное имя карантина блоба: {}",
            name.chars().take(96).collect::<String>()
        )))
    }

    pub fn new_quarantine_name(sha256: &str) -> CoreResult<String> {
        Self::validate_sha256(sha256)?;
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos() as u64)
            .unwrap_or(0);
        let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let nonce = now.rotate_left(17) ^ (seq & 0xffff_ffff);
        Ok(format!("{sha256}-{nonce:016x}"))
    }

    fn quarantine_path(&self, name: &str) -> CoreResult<PathBuf> {
        Self::validate_quarantine_name(name)?;
        Ok(self.trash_dir().join(name))
    }

    pub fn quarantine_exists(&self, name: &str) -> CoreResult<bool> {
        let path = self.quarantine_path(name)?;
        Ok(path.is_file())
    }

    /// Атомарно перемещает файл блоба в карантин. Отсутствие исходного файла
    /// не ошибка; возвращает `true`, только если файл был перемещён.
    pub fn quarantine_blob(&self, sha256: &str, name: &str) -> CoreResult<bool> {
        let final_path = self.blob_path(sha256)?;
        let trash_path = self.quarantine_path(name)?;
        self.create_dir(&self.trash_dir())?;
        match fs::rename(&final_path, &trash_path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CoreError::Storage(format!(
                "не удалось переместить блоб в карантин: {err}"
            ))),
        }
    }

    /// Возвращает файл из карантина на место, если итогового файла нет.
    pub fn restore_quarantined(&self, name: &str, sha256: &str) -> CoreResult<bool> {
        let final_path = self.blob_path(sha256)?;
        let trash_path = self.quarantine_path(name)?;
        if final_path.is_file() {
            return Ok(false);
        }
        if let Some(parent) = final_path.parent() {
            self.create_dir(parent)?;
        }
        match fs::rename(&trash_path, &final_path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CoreError::Storage(format!(
                "не удалось вернуть блоб из карантина: {err}"
            ))),
        }
    }

    /// Удаляет файл карантина; отсутствие файла не ошибка.
    pub fn remove_quarantined(&self, name: &str) -> CoreResult<bool> {
        let path = self.quarantine_path(name)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CoreError::Storage(format!(
                "не удалось удалить файл карантина блоба: {err}"
            ))),
        }
    }

    /// Имена файлов карантина (только корректного формата).
    pub fn list_quarantine_names(&self) -> CoreResult<Vec<String>> {
        let dir = self.trash_dir();
        let mut names = Vec::new();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(names),
            Err(err) => {
                return Err(CoreError::Storage(format!(
                    "не удалось прочитать каталог карантина: {err}"
                )))
            }
        };
        for entry in entries {
            let entry = entry
                .map_err(|err| CoreError::Storage(format!("ошибка чтения карантина: {err}")))?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if Self::validate_quarantine_name(name).is_ok() && path.is_file() {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Удаляет файл блоба; отсутствие файла считается успешным результатом.
    pub fn remove(&self, sha256: &str) -> CoreResult<bool> {
        let path = self.blob_path(sha256)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CoreError::Storage(format!(
                "не удалось удалить блоб: {err}"
            ))),
        }
    }

    /// Перечисляет файлы блобов в хранилище (имена, совпадающие с SHA-256).
    pub fn list_blob_files(&self) -> CoreResult<Vec<BlobFile>> {
        let mut files = Vec::new();
        let blobs_dir = self.blobs_dir();
        let shards = match fs::read_dir(&blobs_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(files),
            Err(err) => {
                return Err(CoreError::Storage(format!(
                    "не удалось прочитать каталог блобов: {err}"
                )))
            }
        };
        for shard in shards {
            let shard = shard.map_err(|err| {
                CoreError::Storage(format!("ошибка чтения каталога блобов: {err}"))
            })?;
            if !shard.path().is_dir() {
                continue;
            }
            let entries = fs::read_dir(shard.path()).map_err(|err| {
                CoreError::Storage(format!("ошибка чтения каталога шарда: {err}"))
            })?;
            for entry in entries {
                let entry = entry.map_err(|err| {
                    CoreError::Storage(format!("ошибка чтения файла блоба: {err}"))
                })?;
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if Self::validate_sha256(name).is_err() {
                    continue;
                }
                let meta = match fs::metadata(&path) {
                    Ok(meta) if meta.is_file() => meta,
                    _ => continue,
                };
                let modified_unix = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|dur| dur.as_secs() as i64)
                    .unwrap_or(0);
                files.push(BlobFile {
                    sha256: name.to_string(),
                    size: meta.len(),
                    modified_unix,
                });
            }
        }
        files.sort_by(|a, b| a.sha256.cmp(&b.sha256));
        Ok(files)
    }

    /// Удаляет временные `.part`-файлы старше `cutoff_unix` (epoch-секунды).
    pub fn remove_stale_temp_files(&self, cutoff_unix: i64) -> CoreResult<u64> {
        let tmp_dir = self.tmp_dir();
        let entries = match fs::read_dir(&tmp_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => {
                return Err(CoreError::Storage(format!(
                    "не удалось прочитать временный каталог: {err}"
                )))
            }
        };
        let mut removed = 0u64;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            let is_part = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("part"))
                .unwrap_or(false);
            if !is_part {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let modified_unix = modified
                .duration_since(UNIX_EPOCH)
                .map(|dur| dur.as_secs() as i64)
                .unwrap_or(0);
            if modified_unix <= cutoff_unix && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn new_temp_path(&self) -> PathBuf {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        self.tmp_dir()
            .join(format!("{}-{id}.part", std::process::id()))
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::hex_encode;

    #[test]
    fn hex_encoding_is_lowercase() {
        assert_eq!(hex_encode(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }
}
