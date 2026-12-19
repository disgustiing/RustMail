mod common;

use std::io::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use common::TempEnv;
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::CoreError;

// sha256("hello")
const HELLO_SHA: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn put_is_content_addressed_and_deduplicated() {
    let env = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(TempEnv::new("blob-put"));
    let store = BlobStore::open(env.data_dir()).unwrap();

    let first = store.put(b"hello").unwrap();
    assert_eq!(first.sha256, HELLO_SHA);
    assert_eq!(first.size, 5);

    let path = store.blob_path(HELLO_SHA).unwrap();
    assert_eq!(
        path,
        env.data_dir().join("blobs").join("2c").join(HELLO_SHA)
    );
    assert!(path.is_file());
    let modified_before = std::fs::metadata(&path).unwrap().modified().unwrap();

    // Повторная запись тех же байтов даёт тот же блоб и не перезаписывает файл.
    let second = store.put(b"hello").unwrap();
    assert_eq!(second, first);
    let modified_after = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(modified_before, modified_after);

    // Временных файлов не осталось.
    let leftovers = std::fs::read_dir(store.tmp_dir()).unwrap().count();
    assert_eq!(leftovers, 0);

    assert_eq!(store.get(HELLO_SHA).unwrap(), b"hello");
    assert!(store.exists(HELLO_SHA).unwrap());
    assert_eq!(store.file_size(HELLO_SHA).unwrap(), Some(5));
    assert_eq!(store.verify(HELLO_SHA).unwrap(), 5);

    drop(store);
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(env.cleanup());
}

#[test]
fn streaming_put_and_read_handle_larger_payload() {
    let env = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(TempEnv::new("blob-stream"));
    let store = BlobStore::open(env.data_dir()).unwrap();
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();

    let blob = store.put_reader(&data[..]).unwrap();
    assert_eq!(blob.size, data.len() as u64);

    let mut out = Vec::new();
    let written = store.stream_to(&blob.sha256, &mut out).unwrap();
    assert_eq!(written, data.len() as u64);
    assert_eq!(out, data);
    assert_eq!(store.get(&blob.sha256).unwrap(), data);

    drop(store);
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(env.cleanup());
}

#[test]
fn invalid_sha_and_traversal_are_rejected() {
    let env = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(TempEnv::new("blob-sha"));
    let store = BlobStore::open(env.data_dir()).unwrap();

    for bad in ["", "abc", &"A".repeat(64), "../etc/passwd", &"g".repeat(64)] {
        let err = store.blob_path(bad).unwrap_err();
        assert!(
            matches!(err, CoreError::InvalidSha256(_)),
            "{bad:?} -> {err:?}"
        );
        assert!(matches!(store.get(bad), Err(CoreError::InvalidSha256(_))));
    }

    drop(store);
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(env.cleanup());
}

#[test]
fn corrupted_blob_is_detected_and_repaired_by_put() {
    let env = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(TempEnv::new("blob-corrupt"));
    let store = BlobStore::open(env.data_dir()).unwrap();
    let blob = store.put(b"original content").unwrap();

    let path = store.blob_path(&blob.sha256).unwrap();
    std::fs::write(&path, b"broken").unwrap();
    assert!(matches!(
        store.get(&blob.sha256),
        Err(CoreError::BlobCorrupted(_))
    ));
    assert!(matches!(
        store.verify(&blob.sha256),
        Err(CoreError::BlobCorrupted(_))
    ));
    let mut sink = Vec::new();
    assert!(matches!(
        store.stream_to(&blob.sha256, &mut sink),
        Err(CoreError::BlobCorrupted(_))
    ));

    // Повторный put исправляет файл неверного размера.
    let repaired = store.put(b"original content").unwrap();
    assert_eq!(repaired, blob);
    assert_eq!(store.get(&blob.sha256).unwrap(), b"original content");

    // Отсутствующий файл даёт ошибку хранилища, а не панику.
    let missing = "0".repeat(64);
    assert!(matches!(store.get(&missing), Err(CoreError::Storage(_))));
    assert!(!store.exists(&missing).unwrap());

    drop(store);
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(env.cleanup());
}

#[test]
fn remove_and_temp_file_cleanup() {
    let env = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(TempEnv::new("blob-tmp"));
    let store = BlobStore::open(env.data_dir()).unwrap();
    let blob = store.put(b"to delete").unwrap();
    assert!(store.remove(&blob.sha256).unwrap());
    assert!(!store.remove(&blob.sha256).unwrap());
    assert!(!store.exists(&blob.sha256).unwrap());

    // Имитация брошенного временного файла записи.
    let part = store.tmp_dir().join("123-0.part");
    let mut file = std::fs::File::create(&part).unwrap();
    file.write_all(b"partial").unwrap();
    drop(file);
    let now = now_unix();

    // Свежий файл не трогаем.
    assert_eq!(store.remove_stale_temp_files(now - 3600).unwrap(), 0);
    assert!(part.exists());

    // Файл старше окна (управляемое «будущее» время) удаляется.
    assert_eq!(store.remove_stale_temp_files(now + 3600).unwrap(), 1);
    assert!(!part.exists());

    // Файлы не-.part не считаются временными.
    let other = store.tmp_dir().join("keep.txt");
    std::fs::write(&other, b"x").unwrap();
    assert_eq!(store.remove_stale_temp_files(now + 10_000).unwrap(), 0);
    assert!(other.exists());

    drop(store);
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(env.cleanup());
}
