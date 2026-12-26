use crate::{apps::known_folder, cloud_folders, matching};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet, VecDeque},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW},
        System::{
            Com::*,
            Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
            Variant::VARIANT,
        },
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos,
        },
    },
    core::{BSTR, GUID, PCWSTR, Result, w},
};

pub const MAX_RESULTS: usize = 60;
pub const MAX_WILDCARD_RESULTS: usize = 200;
const MAX_CANDIDATES: usize = MAX_WILDCARD_RESULTS;
const NON_DOCUMENT_EXTENSIONS: &[&str] = &[
    "appref-ms",
    "appx",
    "appxbundle",
    "bat",
    "cmd",
    "com",
    "dll",
    "eml",
    "emlx",
    "exe",
    "lnk",
    "mbox",
    "msg",
    "msi",
    "msix",
    "msixbundle",
    "oft",
    "ost",
    "pst",
    "scr",
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileMatch {
    sort_date: Option<u64>,
    modified: Option<u64>,
    created: Option<u64>,
    pub path: PathBuf,
}

impl FileMatch {
    pub(crate) fn new(path: PathBuf, modified: Option<u64>, created: Option<u64>) -> Self {
        Self {
            sort_date: modified.or(created),
            modified,
            created,
            path,
        }
    }

    fn from_metadata(path: PathBuf, metadata: &std::fs::Metadata) -> Self {
        let known = |date| (date != 0).then_some(date);
        Self::new(
            path,
            known(metadata.last_write_time()),
            known(metadata.creation_time()),
        )
    }

    pub fn modified_label(&self) -> String {
        date_label(self.modified)
    }
    pub fn created_label(&self) -> String {
        date_label(self.created)
    }
}

pub(crate) fn date_label(date: Option<u64>) -> String {
    let Some(ticks) = date else {
        return String::new();
    };
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&time, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}

#[derive(Clone)]
pub struct Matches {
    pub files: Vec<FileMatch>,
    pub fallback: bool,
}

pub unsafe fn search(
    query: &str,
    recent_days: u16,
    documents_only: bool,
    cloud: &cloud_folders::Snapshot,
    cancelled: impl Fn() -> bool,
) -> Matches {
    if query.is_empty() && recent_days == 0 {
        return Matches {
            files: Vec::new(),
            fallback: false,
        };
    }
    let cloud_files = cloud_folders::search(cloud, query, recent_days, documents_only, &cancelled);
    if let Ok(mut files) = indexed(query, recent_days, documents_only, cloud, &cancelled)
        && (!files.is_empty() || cancelled())
    {
        files.extend(cloud_files);
        newest_first(&mut files, query);
        return Matches {
            files,
            fallback: false,
        };
    }
    let mut files = common_folders(query, recent_days, documents_only, cloud, &cancelled);
    files.extend(cloud_files);
    newest_first(&mut files, query);
    Matches {
        files,
        fallback: true,
    }
}

unsafe fn search_connection() -> Result<IDispatch> {
    let class = CLSIDFromProgID(w!("ADODB.Connection"))?;
    let connection: IDispatch = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
    let mut timeout = [VARIANT::from(3i32)];
    let _ = dispatch(
        &connection,
        w!("CommandTimeout"),
        DISPATCH_PROPERTYPUT,
        &mut timeout,
    );
    let mut provider = [VARIANT::from(BSTR::from(
        "Provider=Search.CollatorDSO.1;Extended Properties=\"Application=Windows\";",
    ))];
    call(&connection, w!("Open"), &mut provider)?;
    Ok(connection)
}

unsafe fn indexed(
    query: &str,
    recent_days: u16,
    documents_only: bool,
    cloud: &cloud_folders::Snapshot,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<FileMatch>> {
    let connection = search_connection()?;
    if cancelled() {
        return Ok(Vec::new());
    }
    let clauses = query
        .split_whitespace()
        .map(|term| {
            let pattern = matching::fold(term)
                .chars()
                .map(|c| match c {
                    '*' => "%".into(),
                    '\'' => "''".into(),
                    '%' => "[%]".into(),
                    '_' => "[_]".into(),
                    '[' => "[[]".into(),
                    c => indexed_letter(c),
                })
                .collect::<String>();
            if term.contains('*') {
                format!("AND System.FileName LIKE '{pattern}'")
            } else {
                format!("AND System.FileName LIKE '%{pattern}%'")
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let recent = if query.is_empty() {
        format!("AND System.DateModified >= DATEADD(DAY, -{recent_days}, GETGMTDATE())")
    } else {
        String::new()
    };
    let exclusions = if documents_only {
        NON_DOCUMENT_EXTENSIONS
            .iter()
            .map(|ext| format!("AND NOT (System.FileName LIKE '%.{ext}')"))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        String::new()
    };
    let limit = if cloud.has_roots() {
        MAX_CANDIDATES * 5
    } else {
        MAX_CANDIDATES
    };
    let sql = format!(
        "SELECT TOP {limit} System.ItemPathDisplay FROM SYSTEMINDEX WHERE SCOPE='file:' {clauses} {exclusions} {recent} ORDER BY System.DateModified DESC"
    );
    let recordset = IDispatch::try_from(&call(
        &connection,
        w!("Execute"),
        &mut [VARIANT::from(BSTR::from(sql))],
    )?)?;
    let fields = IDispatch::try_from(&get(&recordset, w!("Fields"))?)?;
    let field = IDispatch::try_from(&dispatch(
        &fields,
        w!("Item"),
        DISPATCH_PROPERTYGET,
        &mut [VARIANT::from(0i32)],
    )?)?;
    let lower = matching::fold(query);
    let mut matches = Vec::new();
    while matches.len() < MAX_CANDIDATES
        && !cancelled()
        && !bool::try_from(&get(&recordset, w!("EOF"))?)?
    {
        if let Ok(text) = BSTR::try_from(&get(&field, w!("Value"))?) {
            let path = PathBuf::from(text.to_string());
            if (!documents_only || is_document(&path))
                && contains_name(&path, &lower)
                && local_drive(&path)
                && cloud.allows(&path)
                && let Ok(metadata) = std::fs::metadata(&path)
                && metadata.is_file()
            {
                matches.push(FileMatch::from_metadata(path, &metadata));
            }
        }
        call(&recordset, w!("MoveNext"), &mut [])?;
    }
    Ok(matches)
}

fn indexed_letter(letter: char) -> String {
    static VARIANTS: OnceLock<HashMap<char, String>> = OnceLock::new();
    if !letter.is_alphabetic() {
        return letter.to_string();
    }
    let variants = VARIANTS.get_or_init(|| {
        let mut variants = HashMap::<char, String>::new();
        for code in (0x00c0..=0x052f).chain(0x1e00..=0x1fff) {
            let Some(character) =
                char::from_u32(code).filter(|character| character.is_alphabetic())
            else {
                continue;
            };
            let original = character.to_string();
            let lowercase = original.to_lowercase();
            let folded = matching::fold(&original);
            if folded != lowercase
                && folded.chars().count() == 1
                && let Some(base) = folded.chars().next()
            {
                variants
                    .entry(base)
                    .or_insert_with(|| base.to_string())
                    .push(character);
            }
        }
        variants
    });
    variants
        .get(&letter)
        .map_or_else(|| letter.to_string(), |letters| format!("[{letters}]"))
}

unsafe fn common_folders(
    query: &str,
    recent_days: u16,
    documents_only: bool,
    cloud: &cloud_folders::Snapshot,
    cancelled: &impl Fn() -> bool,
) -> Vec<FileMatch> {
    let mut folders: VecDeque<_> = [
        &FOLDERID_Desktop,
        &FOLDERID_Documents,
        &FOLDERID_Downloads,
        &FOLDERID_Pictures,
        &FOLDERID_Music,
        &FOLDERID_Videos,
    ]
    .into_iter()
    .filter_map(|id| known_folder(id))
    .filter(|path| local_drive(path))
    .collect();
    let limit = Instant::now() + Duration::from_millis(1250);
    let lower = matching::fold(query);
    let cutoff = query
        .is_empty()
        .then(|| SystemTime::now() - Duration::from_secs(u64::from(recent_days) * 24 * 60 * 60));
    let mut newest = BinaryHeap::new();
    'walk: while let Some(folder) = folders.pop_front() {
        if cancelled() || Instant::now() >= limit {
            break;
        }
        if !cloud.allows(&folder) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancelled() || Instant::now() >= limit {
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if !cloud.allows(&path) {
                continue;
            }
            if kind.is_dir()
                && entry.metadata().is_ok_and(|metadata| {
                    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
                })
            {
                folders.push_back(path);
            } else if kind.is_file()
                && (!documents_only || is_document(&path))
                && contains_name(&path, &lower)
                && let Ok(metadata) = entry.metadata()
                && cutoff.is_none_or(|cutoff| {
                    metadata.modified().is_ok_and(|modified| modified >= cutoff)
                })
            {
                let file = Reverse(FileMatch::from_metadata(path, &metadata));
                if newest.len() < MAX_CANDIDATES {
                    newest.push(file);
                } else if newest.peek().is_some_and(|oldest| file < *oldest) {
                    if let Some(mut oldest) = newest.peek_mut() {
                        *oldest = file;
                    }
                }
            }
        }
    }
    newest.into_iter().map(|Reverse(file)| file).collect()
}

pub(crate) fn is_document(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| {
            !NON_DOCUMENT_EXTENSIONS
                .iter()
                .any(|excluded| ext.eq_ignore_ascii_case(excluded))
        })
}

unsafe fn local_drive(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) if path.is_absolute() => {
            let letter = match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
                _ => return false,
            };
            let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
            matches!(GetDriveTypeW(PCWSTR(root.as_ptr())), 2 | 3 | 5 | 6)
        }
        _ => false,
    }
}

pub(crate) fn contains_name(path: &Path, lower: &str) -> bool {
    path.file_name().is_some_and(|name| {
        let name = matching::fold(&name.to_string_lossy());
        lower.split_whitespace().all(|part| {
            if part.contains('*') {
                matching::glob(part, &name)
            } else {
                name.contains(part)
            }
        })
    })
}

fn newest_first(files: &mut Vec<FileMatch>, query: &str) {
    files.sort_unstable_by(|a, b| b.cmp(a));
    let mut paths = HashSet::new();
    files.retain(|file| paths.insert(file.path.clone()));
    files.truncate(if query.contains('*') {
        MAX_WILDCARD_RESULTS
    } else {
        MAX_RESULTS
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_results_sort_by_modified_with_creation_as_fallback() {
        let file = |name, modified, created| FileMatch::new(PathBuf::from(name), modified, created);
        let mut files = vec![
            file("older.docx", Some(10), Some(9)),
            file("missing.docx", None, None),
            file("recent.docx", Some(30), Some(11)),
            file("created-only.docx", None, Some(21)),
            file("recent.docx", Some(30), Some(11)),
        ];
        newest_first(&mut files, "*.docx");
        let paths: Vec<_> = files
            .iter()
            .map(|file| file.path.to_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "recent.docx",
                "created-only.docx",
                "older.docx",
                "missing.docx"
            ]
        );
    }
}

pub(crate) unsafe fn call(
    object: &IDispatch,
    name: PCWSTR,
    args: &mut [VARIANT],
) -> Result<VARIANT> {
    dispatch(object, name, DISPATCH_METHOD, args)
}

pub(crate) unsafe fn get(object: &IDispatch, name: PCWSTR) -> Result<VARIANT> {
    dispatch(object, name, DISPATCH_PROPERTYGET, &mut [])
}

pub(crate) unsafe fn dispatch(
    object: &IDispatch,
    name: PCWSTR,
    flags: DISPATCH_FLAGS,
    args: &mut [VARIANT],
) -> Result<VARIANT> {
    let null = GUID::zeroed();
    let mut dispid = 0;
    object.GetIDsOfNames(&null, &name, 1, 0, &mut dispid)?;
    let mut property_put = -3;
    let mut parameters = DISPPARAMS {
        rgvarg: if args.is_empty() {
            std::ptr::null_mut()
        } else {
            args.as_mut_ptr()
        },
        cArgs: args.len() as u32,
        ..Default::default()
    };
    if flags == DISPATCH_PROPERTYPUT {
        parameters.rgdispidNamedArgs = &mut property_put;
        parameters.cNamedArgs = 1;
    }
    let mut result = VARIANT::default();
    object.Invoke(
        dispid,
        &null,
        0,
        flags,
        &parameters,
        Some(&mut result),
        None,
        None,
    )?;
    Ok(result)
}
