use crate::config;
use serde::Serialize;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::*,
    },
    core::w,
};

type Result<T> = std::result::Result<T, String>;

const LIMIT: u64 = 64 * 1024;
const INVALID: &str = "The saved mail sign-in is invalid.";

fn account_path(name: &str) -> Result<PathBuf> {
    Ok(config::data_directory()?.join(format!("{name}.bin")))
}

pub(crate) fn load_account<T: serde::de::DeserializeOwned>(name: &str) -> Result<T> {
    read_protected(&account_path(name)?)
}

pub(crate) fn save_account<T: Serialize>(name: &str, account: &T) -> Result<()> {
    write_protected(&account_path(name)?, account)
}

fn read_protected<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut bytes = Vec::new();
    // Stop reading just past the limit rather than loading a huge file first.
    fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err(INVALID.into());
    }
    let bytes = protect(&mut bytes, false)?;
    serde_json::from_slice(&bytes).map_err(|_| INVALID.into())
}

fn write_protected<T: Serialize>(path: &Path, account: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec(account).map_err(|e| e.to_string())?;
    let data = protect(&mut bytes, true);
    bytes.fill(0);
    config::write_atomic(path, &data?)
}

fn protect(bytes: &mut [u8], encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                w!("Indexer mail sign-in"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|e| e.to_string())?;
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("indexer-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn saved_sign_in_is_encrypted_and_reads_back() {
        let folder = folder("credentials");
        let path = folder.join("account.bin");
        write_protected(&path, &"refresh-token-value").unwrap();
        let stored = fs::read(&path).unwrap();
        assert!(!stored.windows(13).any(|part| part == b"refresh-token"));
        assert_eq!(
            read_protected::<String>(&path).unwrap(),
            "refresh-token-value"
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn damaged_or_oversized_sign_in_is_rejected() {
        let folder = folder("damaged");
        let path = folder.join("account.bin");
        for contents in [b"not encrypted".to_vec(), vec![0; LIMIT as usize + 1]] {
            fs::write(&path, contents).unwrap();
            assert!(read_protected::<String>(&path).is_err());
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
