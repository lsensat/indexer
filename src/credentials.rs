use crate::config;
use serde::Serialize;
use std::{fs, os::windows::ffi::OsStrExt};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::*,
        Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW},
    },
    core::{PCWSTR, w},
};

type Result<T> = std::result::Result<T, String>;

pub(crate) fn load_account<T: serde::de::DeserializeOwned>(name: &str) -> Result<T> {
    let path = config::data_directory()?.join(format!("{name}.bin"));
    let mut bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() > 64 * 1024 {
        return Err("The saved mail sign-in is invalid.".into());
    }
    let bytes = protect(&mut bytes, false)?;
    serde_json::from_slice(&bytes).map_err(|_| "The saved mail sign-in is invalid.".into())
}

pub(crate) fn save_account<T: Serialize>(name: &str, account: &T) -> Result<()> {
    let directory = config::data_directory()?;
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let path = directory.join(format!("{name}.bin"));
    let temporary = directory.join(format!("{name}.tmp"));
    let mut bytes = serde_json::to_vec(account).map_err(|e| e.to_string())?;
    let data = protect(&mut bytes, true)?;
    fs::write(&temporary, data).map_err(|e| e.to_string())?;
    let source: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
    let target: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        MoveFileExW(
            PCWSTR(source.as_ptr()),
            PCWSTR(target.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .map_err(|e| e.to_string())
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
