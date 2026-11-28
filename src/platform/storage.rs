//! Per-user state encrypted by Windows DPAPI and replaced atomically.

use crate::app::Session;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW},
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::{PCWSTR, w},
};

const MAX_STATE_BYTES: u64 = 16 * 1024 * 1024;

pub fn data_directory() -> windows::core::Result<PathBuf> {
    // SAFETY: COM is initialized; the shell owns the returned allocation until
    // CoTaskMemFree. We copy it before releasing it.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)?;
        let text = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(text?).join("RustTok"))
    }
}

fn crypt(bytes: &[u8], encrypt: bool) -> windows::core::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI only reads input. Successful output is a LocalAlloc buffer,
    // copied once and freed with LocalFree on the same branch.
    unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                w!("RustTok preferences"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        let result = if output.cbData == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        };
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

pub fn load(root: &Path) -> Result<Session, String> {
    let file = match fs::File::open(root.join("session.dpapi")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Session::default()),
        Err(e) => return Err(format!("Nie można odczytać ustawień: {e}")),
    };
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_STATE_BYTES {
        return Err("Plik ustawień przekracza limit 16 MiB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_STATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err("Za duży plik ustawień.".into());
    }
    let plain = crypt(&bytes, false)
        .map_err(|_| "Nie można odszyfrować ustawień tego użytkownika Windows.".to_string())?;
    let mut session: Session =
        serde_json::from_slice(&plain).map_err(|_| "Nieprawidłowy format ustawień.".to_string())?;
    session.normalize();
    Ok(session)
}

pub fn save(root: &Path, session: &Session) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let plain = serde_json::to_vec(session).map_err(|e| e.to_string())?;
    if plain.len() as u64 > MAX_STATE_BYTES - 4096 {
        return Err("Za dużo danych do zapisania ustawień.".into());
    }
    let bytes = crypt(&plain, true).map_err(|e| e.to_string())?;
    let temporary = root.join(format!("session.{}.tmp", std::process::id()));
    let destination = root.join("session.dpapi");
    let result = (|| {
        let mut file = fs::File::create(&temporary).map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let from = super::wide(temporary.as_os_str());
        let to = super::wide(destination.as_os_str());
        // SAFETY: Null-terminated path buffers remain live for the call.
        unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dpapi_round_trip_and_tamper_rejection() {
        let original = b"RustTok test preferences";
        let mut encrypted = crypt(original, true).unwrap();
        assert_ne!(encrypted, original);
        assert_eq!(crypt(&encrypted, false).unwrap(), original);
        let last = encrypted.len() - 1;
        encrypted[last] ^= 0xff;
        assert!(crypt(&encrypted, false).is_err());
    }
}
