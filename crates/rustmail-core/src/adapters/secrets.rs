//! Хранилище секретов: Windows Credential Manager (боевое) и память (тесты).

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::{CoreError, CoreResult};
use crate::ports::SecretStore;

/// Секреты лежат в Windows Credential Manager как generic-credentials
/// с именем записи, равным ключу (`rustmail:<account_id>`).
pub struct WindowsSecretStore;

impl WindowsSecretStore {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::io::Error as IoError;

    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    use super::*;

    const ERROR_NOT_FOUND: i32 = 1168;
    /// Максимальный размер CredentialBlob для generic-credential.
    const MAX_BLOB: usize = 5 * 512;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error_code() -> i32 {
        IoError::last_os_error().raw_os_error().unwrap_or(0)
    }

    pub fn set(key: &str, secret: &str) -> CoreResult<()> {
        let bytes = secret.as_bytes();
        if bytes.len() > MAX_BLOB {
            return Err(CoreError::Secret("секрет слишком длинный".into()));
        }
        let target = wide(key);
        let user = wide("rustmail");
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_ptr() as *mut u16,
            UserName: user.as_ptr() as *mut u16,
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };

        // SAFETY: все указатели в структуре указывают на живые буферы до конца вызова.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            return Err(CoreError::Secret(format!(
                "не удалось сохранить секрет (код {})",
                last_error_code()
            )));
        }
        Ok(())
    }

    pub fn get(key: &str) -> CoreResult<Option<String>> {
        let target = wide(key);
        let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: ptr — валидный указатель на слот для результата, буфер target жив.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
        if ok == 0 {
            let code = last_error_code();
            if code == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(CoreError::Secret(format!(
                "не удалось прочитать секрет (код {code})"
            )));
        }
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: CredReadW вернул валидный CREDENTIALW до CredFree.
        let result = unsafe {
            let cred = &*ptr;
            let blob = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
            };
            let parsed = String::from_utf8(blob.to_vec())
                .map_err(|_| CoreError::Secret("секрет повреждён".into()));
            CredFree(ptr as *const c_void);
            parsed
        }?;
        Ok(Some(result))
    }

    pub fn delete(key: &str) -> CoreResult<()> {
        let target = wide(key);
        // SAFETY: target — валидная строка с завершающим нулём.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let code = last_error_code();
            if code == ERROR_NOT_FOUND {
                return Ok(());
            }
            return Err(CoreError::Secret(format!(
                "не удалось удалить секрет (код {code})"
            )));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn set(_key: &str, _secret: &str) -> CoreResult<()> {
        Err(CoreError::Secret("поддерживается только Windows".into()))
    }

    pub fn get(_key: &str) -> CoreResult<Option<String>> {
        Err(CoreError::Secret("поддерживается только Windows".into()))
    }

    pub fn delete(_key: &str) -> CoreResult<()> {
        Err(CoreError::Secret("поддерживается только Windows".into()))
    }
}

impl SecretStore for WindowsSecretStore {
    fn set(&self, key: &str, secret: &str) -> CoreResult<()> {
        platform::set(key, secret)
    }

    fn get(&self, key: &str) -> CoreResult<Option<String>> {
        platform::get(key)
    }

    fn delete(&self, key: &str) -> CoreResult<()> {
        platform::delete(key)
    }
}

/// Хранилище в памяти для тестов и сценариев без системного keyring.
#[derive(Default)]
pub struct MemorySecretStore {
    items: Mutex<HashMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.lock().map(|items| items.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl SecretStore for MemorySecretStore {
    fn set(&self, key: &str, secret: &str) -> CoreResult<()> {
        self.items
            .lock()
            .map_err(|_| CoreError::Secret("блокировка хранилища секретов".into()))?
            .insert(key.to_string(), secret.to_string());
        Ok(())
    }

    fn get(&self, key: &str) -> CoreResult<Option<String>> {
        Ok(self
            .items
            .lock()
            .map_err(|_| CoreError::Secret("блокировка хранилища секретов".into()))?
            .get(key)
            .cloned())
    }

    fn delete(&self, key: &str) -> CoreResult<()> {
        self.items
            .lock()
            .map_err(|_| CoreError::Secret("блокировка хранилища секретов".into()))?
            .remove(key);
        Ok(())
    }
}
