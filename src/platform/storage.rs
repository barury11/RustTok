//! Per-user state encrypted by Windows DPAPI and replaced atomically.

use crate::app::Session;
use crate::network::cookies::{CookieSession, MAX_SESSION_BYTES};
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
const MAX_ACCOUNT_FILE_BYTES: u64 = MAX_SESSION_BYTES as u64 + 64 * 1024;

/// Plaintext credential bytes never acquire a Debug/Display representation and
/// are wiped after DPAPI/JSON has consumed them, including on error paths.
struct AccountPlaintext(Vec<u8>);

impl Drop for AccountPlaintext {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: each byte is live and uniquely borrowed. Volatile writes
            // keep this explicit cleanup from being optimized away.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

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
        if !encrypt {
            // CryptUnprotectData's original LocalAlloc buffer also contains
            // plaintext; wiping only our Vec would leave this second copy.
            for index in 0..output.cbData as usize {
                std::ptr::write_volatile(output.pbData.add(index), 0);
            }
        }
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

/// Restore only cookies previously issued to RustTok and protected for this
/// Windows user. This is not authentication proof: account/info must verify it.
pub fn load_account_session(root: &Path) -> Result<Option<CookieSession>, String> {
    let file = match fs::File::open(root.join("account.dpapi")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Nie można odczytać zapisanej sesji konta.".into()),
    };
    if file
        .metadata()
        .map_err(|_| "Nie można sprawdzić zapisanej sesji konta.".to_string())?
        .len()
        > MAX_ACCOUNT_FILE_BYTES
    {
        return Err("Plik zapisanej sesji konta przekracza limit rozmiaru.".into());
    }
    let mut encrypted = Vec::new();
    file.take(MAX_ACCOUNT_FILE_BYTES + 1)
        .read_to_end(&mut encrypted)
        .map_err(|_| "Nie można odczytać zapisanej sesji konta.".to_string())?;
    if encrypted.len() as u64 > MAX_ACCOUNT_FILE_BYTES {
        return Err("Plik zapisanej sesji konta przekracza limit rozmiaru.".into());
    }
    let plain = AccountPlaintext(crypt(&encrypted, false).map_err(|_| {
        "Nie można odszyfrować tej sesji dla bieżącego użytkownika Windows.".to_string()
    })?);
    CookieSession::restore_from_dpapi(&plain.0)
        .map(Some)
        .map_err(|_| "Nieprawidłowy zapis sesji konta.".into())
}

/// An opt-in snapshot, separate from local player settings/history. The caller
/// must first verify the owned jar with account/info. No browser import exists.
pub fn save_account_session(root: &Path, session: &CookieSession) -> Result<(), String> {
    let plain = AccountPlaintext(
        session
            .serialize_for_dpapi()
            .map_err(|_| "Nie można przygotować własnej sesji do zapisu.".to_string())?,
    );
    let encrypted = crypt(&plain.0, true)
        .map_err(|_| "Nie można zaszyfrować sesji konta za pomocą Windows DPAPI.".to_string())?;
    if encrypted.len() as u64 > MAX_ACCOUNT_FILE_BYTES {
        return Err("Zaszyfrowana sesja konta przekracza limit rozmiaru.".into());
    }
    fs::create_dir_all(root).map_err(|_| "Nie można utworzyć folderu sesji konta.".to_string())?;
    let temporary = root.join(format!("account.{}.tmp", std::process::id()));
    let destination = root.join("account.dpapi");
    let result = (|| {
        let mut file = fs::File::create(&temporary)
            .map_err(|_| "Nie można utworzyć pliku sesji konta.".to_string())?;
        file.write_all(&encrypted)
            .and_then(|()| file.sync_all())
            .map_err(|_| "Nie można zapisać zaszyfrowanej sesji konta.".to_string())?;
        drop(file);
        let from = super::wide(temporary.as_os_str());
        let to = super::wide(destination.as_os_str());
        // SAFETY: the two null-terminated path buffers remain live through
        // atomic replacement; only the encrypted temporary file is published.
        unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(|_| "Nie można zatwierdzić zapisu sesji konta.".to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

/// Local removal is always available, including after a rejected remote logout.
pub fn remove_account_session(root: &Path) -> Result<(), String> {
    match fs::remove_file(root.join("account.dpapi")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Nie można usunąć zapisanej sesji konta z dysku.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{SESSION_VERSION, video_key},
        tiktok::{MediaSource, Video},
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    static SESSION_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct SessionDirectory(PathBuf);

    impl SessionDirectory {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "rusttok-session-test-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                SESSION_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for SessionDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn local_video(id: &str) -> Video {
        Video {
            id: id.into(),
            author: "Local storage test".into(),
            caption: format!("Synthetic {id}"),
            source: MediaSource::Local(PathBuf::from(format!("{id}.mp4"))),
            original_url: None,
            duration: Some(60.0),
        }
    }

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

    #[test]
    fn legacy_encrypted_session_migrates_without_losing_saved_library() {
        let root = SessionDirectory::new();
        let video = local_video("legacy");
        let key = video_key(&video);
        let legacy = serde_json::json!({
            "version":1, "videos":[video], "bookmarks":[key],
            "selected":0, "volume":0.35, "muted":true
        });
        let encrypted = crypt(&serde_json::to_vec(&legacy).unwrap(), true).unwrap();
        fs::write(root.0.join("session.dpapi"), encrypted).unwrap();
        let restored = load(&root.0).unwrap();
        assert_eq!(restored.version, SESSION_VERSION);
        assert_eq!(restored.videos.len(), 1);
        assert!(restored.bookmarks.contains(&key));
        assert_eq!(restored.selected, Some(0));
        assert_eq!(restored.volume, 0.35);
        assert!(restored.muted);
        assert!(restored.history.is_empty());
        save(&root.0, &restored).unwrap();
        let again = load(&root.0).unwrap();
        assert_eq!(again.version, SESSION_VERSION);
        assert_eq!(again.bookmarks, restored.bookmarks);
        assert_eq!(again.videos, restored.videos);
        assert!(again.history.is_empty());
    }

    #[test]
    fn history_dpapi_round_trip_and_clear_preserve_imports_and_saved_items() {
        let root = SessionDirectory::new();
        let video = local_video("watched");
        let key = video_key(&video);
        let mut photo = local_video("carousel");
        photo.source = MediaSource::Photos("https://www.tiktok.com/@test/photo/123".into());
        let photo_key = video_key(&photo);
        let mut session = Session {
            videos: vec![video, photo],
            ..Session::default()
        };
        session.bookmarks.insert(key.clone());
        session.normalize();
        assert!(session.record_presented(&key, 100, Some(12.5), None));
        assert!(session.record_presented(&photo_key, 200, Some(3.0), Some(2)));
        assert!(session.update_resume(&key, Some(14.0), None));
        save(&root.0, &session).unwrap();
        let encrypted = fs::read(root.0.join("session.dpapi")).unwrap();
        assert_ne!(encrypted, serde_json::to_vec(&session).unwrap());
        let mut restored = load(&root.0).unwrap();
        assert_eq!(restored.version, SESSION_VERSION);
        assert_eq!(restored.history, session.history);
        assert_eq!(restored.videos, session.videos);
        assert_eq!(restored.bookmarks, session.bookmarks);
        assert_eq!(restored.history[0].video_key, photo_key);
        assert_eq!(restored.history[1].position_seconds, Some(14.0));
        assert!(restored.clear_history());
        save(&root.0, &restored).unwrap();
        let cleared = load(&root.0).unwrap();
        assert!(cleared.history.is_empty());
        assert_eq!(cleared.videos, session.videos);
        assert_eq!(cleared.bookmarks, session.bookmarks);
        assert!(!root.0.join("account.dpapi").exists());
    }

    #[test]
    fn own_account_store_is_separate_encrypted_and_removable() {
        let root = std::env::temp_dir().join(format!(
            "rusttok-account-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let jar = CookieSession::default();
        let origin = url::Url::parse("https://www.tiktok.com/").unwrap();
        jar.receive(
            &origin,
            "sessionid=synthetic-storage-test-only; Domain=tiktok.com; Path=/; Secure; HttpOnly",
        )
        .unwrap();
        save_account_session(&root, &jar).unwrap();
        let encrypted = fs::read(root.join("account.dpapi")).unwrap();
        assert!(
            !encrypted
                .windows(b"synthetic-storage-test-only".len())
                .any(|part| part == b"synthetic-storage-test-only")
        );
        let restored = load_account_session(&root).unwrap().unwrap();
        assert_eq!(
            jar.request_header(&origin).unwrap(),
            restored.request_header(&origin).unwrap()
        );
        assert!(!root.join("session.dpapi").exists());
        remove_account_session(&root).unwrap();
        assert!(load_account_session(&root).unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
