use crate::{
    config::OutlookScope,
    files::{call, dispatch, get},
    mail_filter::{Field, Filters, MetadataTerms, Query, SearchTerm, metadata_matches},
    mail_index::OutlookIndex,
};
use std::collections::HashSet;
use windows::{
    Win32::{
        Foundation::SYSTEMTIME,
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, CLSIDFromProgID, CoCreateInstance, DISPATCH_METHOD,
                DISPATCH_PROPERTYGET, IDispatch,
            },
            Ole::{
                GetActiveObject, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound,
                SafeArrayGetUBound,
            },
            Variant::{VARIANT, VT_ARRAY, VT_BOOL, VT_DATE, VT_VARIANT, VariantTimeToSystemTime},
        },
    },
    core::{BSTR, Interface, Result, w},
};

pub(crate) const LIMIT: usize = 90;
const INBOX: i32 = 6;
const HAS_ATTACHMENTS: &str = "http://schemas.microsoft.com/mapi/proptag/0x0E1B000B";
const MAIL_CLASS_FILTER: &str = "(\"http://schemas.microsoft.com/mapi/proptag/0x001A001f\" = 'IPM.Note' OR \"http://schemas.microsoft.com/mapi/proptag/0x001A001f\" LIKE 'IPM.Note.%')";
const DISPLAY_TO: &str = "http://schemas.microsoft.com/mapi/proptag/0x0E04001F";
const DISPLAY_CC: &str = "http://schemas.microsoft.com/mapi/proptag/0x0E03001F";

#[derive(Clone, PartialEq)]
pub struct Message {
    pub subject: String,
    pub sender: String,
    pub received: String,
    pub inbox: String,
    pub(crate) received_at: f64,
    pub(crate) entry_id: String,
    pub(crate) store_id: String,
    pub(crate) has_attachments: Option<bool>,
}

impl Message {
    pub(crate) fn from_index(
        entry_id: String,
        subject: String,
        sender: String,
        received_at: f64,
        inbox: String,
        store_id: String,
    ) -> Self {
        Self {
            entry_id,
            subject,
            sender,
            received_at,
            received: received_label(received_at),
            inbox,
            store_id,
            has_attachments: None,
        }
    }

    pub(crate) fn with_attachments(mut self, has_attachments: Option<bool>) -> Self {
        self.has_attachments = has_attachments;
        self
    }
}
pub struct Matches {
    pub messages: Vec<Message>,
    pub unavailable: usize,
    pub capped: bool,
    pub indexed: usize,
    pub metadata_only: usize,
}

unsafe fn session() -> Result<IDispatch> {
    let class = CLSIDFromProgID(w!("Outlook.Application"))?;
    let outlook: IDispatch = CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER)?;
    IDispatch::try_from(&get(&outlook, w!("Session"))?)
}

unsafe fn store_at(stores: &IDispatch, index: i32) -> Result<IDispatch> {
    IDispatch::try_from(&dispatch(
        stores,
        w!("Item"),
        DISPATCH_METHOD | DISPATCH_PROPERTYGET,
        &mut [VARIANT::from(index)],
    )?)
}

unsafe fn store_name(store: &IDispatch) -> Result<String> {
    string(&get(store, w!("DisplayName"))?)
}

unsafe fn inbox(store: &IDispatch) -> Result<IDispatch> {
    IDispatch::try_from(&call(
        store,
        w!("GetDefaultFolder"),
        &mut [VARIANT::from(INBOX)],
    )?)
}

pub unsafe fn inbox_names() -> Result<Vec<String>> {
    let stores = IDispatch::try_from(&get(&session()?, w!("Stores"))?)?;
    let count = i32::try_from(&get(&stores, w!("Count"))?)?;
    let mut names = Vec::new();
    for index in 1..=count {
        if let Ok(store) = store_at(&stores, index)
            && (inbox(&store).is_ok() || root_folder(&store).is_ok())
            && let Ok(name) = store_name(&store)
        {
            names.push(name);
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    Ok(names)
}

pub(crate) unsafe fn configured_stores(
    names: &[String],
    cancelled: &impl Fn() -> bool,
) -> Result<FolderList> {
    selected_stores(&session()?, names, cancelled)
}

/// Folders with their names; `None` entries could not be opened.
type FolderList = Vec<Option<(IDispatch, String)>>;

pub(crate) unsafe fn running_stores(
    names: &[String],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<FolderList>> {
    let class = CLSIDFromProgID(w!("Outlook.Application"))?;
    let mut object = None;
    if GetActiveObject(&class, None, &mut object).is_err() {
        return Ok(None);
    }
    let Some(object) = object else {
        return Ok(None);
    };
    let application: IDispatch = object.cast()?;
    let session = IDispatch::try_from(&get(&application, w!("Session"))?)?;
    selected_stores(&session, names, cancelled).map(Some)
}

unsafe fn selected_stores(
    session: &IDispatch,
    names: &[String],
    cancelled: &impl Fn() -> bool,
) -> Result<FolderList> {
    let stores = IDispatch::try_from(&get(session, w!("Stores"))?)?;
    let count = i32::try_from(&get(&stores, w!("Count"))?)?;
    let names: Vec<_> = names.iter().map(|name| name.to_lowercase()).collect();
    let mut selected = vec![None; names.len()];
    let mut duplicate = vec![false; names.len()];
    for index in 1..=count {
        if cancelled() {
            break;
        }
        let Ok(store) = store_at(&stores, index) else {
            continue;
        };
        let Ok(name) = store_name(&store) else {
            continue;
        };
        let normalized = name.to_lowercase();
        let Some(slot) = names
            .iter()
            .position(|configured| *configured == normalized)
        else {
            continue;
        };
        if selected[slot].replace((store, name)).is_some() {
            duplicate[slot] = true;
        }
    }
    Ok(selected
        .into_iter()
        .zip(duplicate)
        .map(|(store, duplicate)| store.filter(|_| !duplicate))
        .collect())
}

unsafe fn instant_search_enabled(store: &IDispatch) -> bool {
    get(store, w!("IsInstantSearchEnabled"))
        .and_then(|value| bool::try_from(&value))
        .unwrap_or(false)
}

pub unsafe fn search(
    query: &Query,
    names: &[String],
    scope: OutlookScope,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize, usize),
) -> Result<Matches> {
    let stores = configured_stores(names, &cancelled)?;
    let mut results = Matches {
        messages: Vec::new(),
        unavailable: 0,
        capped: false,
        indexed: 0,
        metadata_only: 0,
    };
    let terms = query.terms();
    let fields = query.metadata_terms();
    let mut filters = query.filters;
    if terms.is_empty() && fields.has_filters() {
        filters.field = Field::Anywhere;
    }
    let total = stores.len();
    for (done, store) in stores.into_iter().enumerate() {
        if cancelled() {
            break;
        }
        let matches = store.and_then(|(store, name)| {
            search_account(&store, &name, &terms, &fields, scope, filters, &cancelled).ok()
        });
        match matches {
            Some((mut messages, used_index)) => {
                if used_index {
                    results.indexed += 1;
                } else {
                    results.metadata_only += 1;
                }
                results.messages.append(&mut messages);
                results
                    .messages
                    .sort_by(|a, b| b.received_at.total_cmp(&a.received_at));
                results.capped |= results.messages.len() > LIMIT;
                results.messages.truncate(LIMIT);
            }
            None => results.unavailable += 1,
        }
        if done + 1 < total && !cancelled() {
            progress(done + 1, total);
        }
    }
    Ok(results)
}

fn escape_filter(text: &str) -> String {
    text.replace('\'', "''").replace('"', "\"\"")
}

fn body_filter(terms: &[SearchTerm]) -> Option<String> {
    let mut clauses = Vec::new();
    for term in terms {
        if (!term.quoted && term.text.contains(['%', '_', '[', ']']))
            || !term.text.chars().any(char::is_alphanumeric)
        {
            return None;
        }
        let text = escape_filter(&term.text);
        let operator = if term.quoted {
            "ci_phrasematch"
        } else {
            "ci_startswith"
        };
        clauses.push(format!(
            "\"urn:schemas:httpmail:textdescription\" {operator} '{text}'"
        ));
    }
    (!clauses.is_empty()).then(|| format!("@SQL={}", clauses.join(" AND ")))
}

unsafe fn search_account(
    store: &IDispatch,
    name: &str,
    terms: &[SearchTerm],
    fields: &MetadataTerms,
    scope: OutlookScope,
    filters: Filters,
    cancelled: &impl Fn() -> bool,
) -> std::result::Result<(Vec<Message>, bool), String> {
    let id = get(store, w!("StoreID"))
        .and_then(|value| string(&value))
        .map_err(|error| error.to_string())?;
    // Outlook LIKE can discard rows before their accents are folded locally.
    let metadata = format!("@SQL={MAIL_CLASS_FILTER}");
    let body = body_filter(terms)
        .filter(|_| {
            matches!(filters.field, Field::Anywhere | Field::Body) && instant_search_enabled(store)
        })
        .map(|body| format!("{body} AND {MAIL_CLASS_FILTER}"));
    if filters.field == Field::Body && body.is_none() {
        return Err("Outlook body search is unavailable.".into());
    }
    let bounds = filters.received.bounds();
    let mut messages = Vec::new();
    let mut used_body = false;
    let scanned = walk_mail_folders(store, scope, cancelled, |folder, _| {
        let get_table = |filter: &str| {
            IDispatch::try_from(&call(
                folder,
                w!("GetTable"),
                &mut [VARIANT::from(BSTR::from(filter))],
            )?)
        };
        let metadata = (filters.field != Field::Body).then(|| {
            get_table(&metadata).and_then(|table| {
                read_table(
                    &table,
                    &id,
                    name,
                    Some(terms),
                    fields,
                    filters,
                    bounds,
                    cancelled,
                )
            })
        });
        if let Some(Ok(rows)) = &metadata {
            messages.extend(rows.iter().cloned());
        }
        let body = body.as_ref().and_then(|filter| {
            get_table(filter)
                .and_then(|table| {
                    read_table(&table, &id, name, None, fields, filters, bounds, cancelled)
                })
                .ok()
        });
        if let Some(rows) = body {
            messages.extend(rows);
            used_body = true;
        } else if !matches!(metadata, Some(Ok(_))) {
            return Err("Outlook could not search this folder.".into());
        }
        messages.sort_by(|a, b| b.received_at.total_cmp(&a.received_at));
        let mut seen = HashSet::new();
        messages.retain(|message| seen.insert(message.entry_id.clone()));
        messages.truncate(LIMIT + 1);
        Ok(())
    })?;
    if scanned.0 == 0 && scanned.1 != 0 {
        return Err("Outlook folders could not be searched.".into());
    }
    Ok((messages, used_body))
}

unsafe fn root_folder(store: &IDispatch) -> Result<IDispatch> {
    IDispatch::try_from(&call(store, w!("GetRootFolder"), &mut [])?)
}

unsafe fn folder_id(folder: &IDispatch) -> Result<String> {
    string(&get(folder, w!("EntryID"))?)
}

unsafe fn search_folder_ids(store: &IDispatch) -> HashSet<String> {
    let folders = || -> Result<_> {
        let list = IDispatch::try_from(&call(store, w!("GetSearchFolders"), &mut [])?)?;
        let count = i32::try_from(&get(&list, w!("Count"))?)?;
        Ok((1..=count)
            .filter_map(|index| {
                store_at(&list, index)
                    .and_then(|folder| folder_id(&folder))
                    .ok()
            })
            .collect())
    };
    folders().unwrap_or_default()
}

unsafe fn walk_mail_folders(
    store: &IDispatch,
    scope: OutlookScope,
    cancelled: &impl Fn() -> bool,
    mut visit: impl FnMut(&IDispatch, OutlookScope) -> std::result::Result<(), String>,
) -> std::result::Result<(usize, usize), String> {
    let (root, root_scope, inbox_id, virtual_folders) = if scope == OutlookScope::Account {
        (
            root_folder(store).map_err(|error| error.to_string())?,
            OutlookScope::Account,
            inbox(store).and_then(|folder| folder_id(&folder)).ok(),
            search_folder_ids(store),
        )
    } else {
        (
            inbox(store).map_err(|error| error.to_string())?,
            OutlookScope::Inbox,
            None,
            HashSet::new(),
        )
    };
    let mut pending = vec![(root, root_scope)];
    let mut visited = HashSet::new();
    let (mut checked, mut skipped) = (0, 0);
    while let Some((folder, mut location)) = pending.pop() {
        if cancelled() {
            return Err("Outlook folder scan cancelled.".into());
        }
        let Ok(id) = folder_id(&folder) else {
            skipped += 1;
            continue;
        };
        if virtual_folders.contains(&id) || !visited.insert(id.clone()) {
            continue;
        }
        if inbox_id.as_ref() == Some(&id) {
            location = OutlookScope::Inbox;
        }
        let mail_folder = get(&folder, w!("DefaultItemType"))
            .and_then(|kind| i32::try_from(&kind))
            .is_ok_and(|kind| kind == 0);
        if mail_folder || location == OutlookScope::Inbox {
            if visit(&folder, location).is_ok() {
                checked += 1;
            } else {
                skipped += 1;
            }
        }
        if scope == OutlookScope::Inbox {
            continue;
        }
        let children = get(&folder, w!("Folders"))
            .and_then(|value| IDispatch::try_from(&value))
            .and_then(|list| i32::try_from(&get(&list, w!("Count"))?).map(|count| (list, count)));
        let Ok((list, count)) = children else {
            skipped += 1;
            continue;
        };
        let child_scope = if location == OutlookScope::Inbox {
            OutlookScope::InboxTree
        } else {
            location
        };
        for index in (1..=count).rev() {
            if cancelled() {
                return Err("Outlook folder scan cancelled.".into());
            }
            match store_at(&list, index) {
                Ok(child) => pending.push((child, child_scope)),
                Err(_) => skipped += 1,
            }
        }
    }
    if cancelled() {
        return Err("Outlook folder scan cancelled.".into());
    }
    Ok((checked, skipped))
}

pub(crate) unsafe fn index_account(
    db: &OutlookIndex,
    store: &IDispatch,
    label: &str,
    scope: OutlookScope,
    cancelled: &impl Fn() -> bool,
    mut progress: impl FnMut(),
) -> std::result::Result<(crate::mail_index::Changes, usize, usize), String> {
    let id = get(store, w!("StoreID"))
        .and_then(|value| string(&value))
        .map_err(|error| error.to_string())?;
    let (mut folders, mut skipped) = (0, 0);
    let changes = db.update_inbox(label, &id, |write| {
        let mut write_error = None;
        (folders, skipped) = walk_mail_folders(store, scope, cancelled, |folder, location| {
            if write_error.is_some() {
                return Err("Outlook index write failed.".into());
            }
            visit_folder(
                folder,
                cancelled,
                |[entry, subject, sender, received, attachments]| {
                    let entry_id = string(&entry).map_err(|error| error.to_string())?;
                    let message = Message::from_index(
                        entry_id,
                        string(&subject).unwrap_or_default(),
                        string(&sender).unwrap_or_default(),
                        date_value(&received),
                        label.into(),
                        id.clone(),
                    )
                    .with_attachments(attachment_flag(&attachments));
                    if let Err(error) = write(&message, location) {
                        write_error = Some(error.clone());
                        return Err(error);
                    }
                    progress();
                    Ok(())
                },
            )
        })?;
        if let Some(error) = write_error {
            return Err(error);
        }
        if folders == 0 && skipped != 0 {
            return Err("Outlook folders could not be indexed.".into());
        }
        Ok(skipped == 0)
    })?;
    Ok((changes, folders, skipped))
}

unsafe fn visit_folder(
    folder: &IDispatch,
    cancelled: &impl Fn() -> bool,
    mut visit: impl FnMut([VARIANT; 5]) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    let setup = || -> Result<_> {
        let table = IDispatch::try_from(&call(
            folder,
            w!("GetTable"),
            &mut [VARIANT::from(BSTR::from(format!(
                "@SQL={MAIL_CLASS_FILTER}"
            )))],
        )?)?;
        let columns = IDispatch::try_from(&get(&table, w!("Columns"))?)?;
        call(&columns, w!("RemoveAll"), &mut [])?;
        for column in ["EntryID", "Subject", "SenderName", "ReceivedTime"] {
            call(
                &columns,
                w!("Add"),
                &mut [VARIANT::from(BSTR::from(column))],
            )?;
        }
        let attachments = call(
            &columns,
            w!("Add"),
            &mut [VARIANT::from(BSTR::from(HAS_ATTACHMENTS))],
        )
        .is_ok();
        Ok((table, attachments))
    };
    let (table, attachments) = setup().map_err(|error| error.to_string())?;
    while !cancelled() {
        if get(&table, w!("EndOfTable"))
            .and_then(|value| bool::try_from(&value))
            .map_err(|error| error.to_string())?
        {
            return Ok(());
        }
        let batch = call(&table, w!("GetArray"), &mut [VARIANT::from(128i32)])
            .map_err(|error| error.to_string())?;
        let mut visit_row = |row| {
            if cancelled() {
                return Err("Outlook indexing cancelled.".into());
            }
            visit(row)
        };
        let rows = if attachments {
            visit_array(&batch, &mut visit_row)?
        } else {
            visit_array(&batch, |[entry, subject, sender, received]| {
                visit_row([entry, subject, sender, received, VARIANT::default()])
            })?
        };
        if rows == 0 {
            break;
        }
    }
    Err("Outlook indexing did not finish.".into())
}

unsafe fn visit_array<const COLUMNS: usize>(
    batch: &VARIANT,
    visit: impl FnMut([VARIANT; COLUMNS]) -> std::result::Result<(), String>,
) -> std::result::Result<usize, String> {
    visit_array_columns(batch, COLUMNS, visit)
}

unsafe fn visit_array_columns<const COLUMNS: usize>(
    batch: &VARIANT,
    count: usize,
    mut visit: impl FnMut([VARIANT; COLUMNS]) -> std::result::Result<(), String>,
) -> std::result::Result<usize, String> {
    let data = &*batch.Anonymous.Anonymous;
    if data.vt.0 != VT_ARRAY.0 | VT_VARIANT.0 {
        return Err("Outlook returned an unexpected table format.".into());
    }
    let array = data.Anonymous.parray;
    if array.is_null() || SafeArrayGetDim(array) != 2 {
        return Err("Outlook returned an invalid table.".into());
    }
    let bound = |axis| -> Result<_> {
        Ok((
            SafeArrayGetLBound(array, axis)?,
            SafeArrayGetUBound(array, axis)?,
        ))
    };
    let (first_row, last_row) = bound(1).map_err(|error| error.to_string())?;
    let (first_column, last_column) = bound(2).map_err(|error| error.to_string())?;
    if last_column - first_column + 1 != count as i32 || count > COLUMNS {
        return Err("Outlook returned an unexpected number of columns.".into());
    }
    let mut rows = 0;
    for row in first_row..=last_row {
        let mut values: [VARIANT; COLUMNS] = std::array::from_fn(|_| VARIANT::default());
        for (column, value) in values.iter_mut().take(count).enumerate() {
            // Automation takes the rightmost (row) index first.
            SafeArrayGetElement(
                array,
                [row, first_column + column as i32].as_ptr(),
                (value as *mut VARIANT).cast(),
            )
            .map_err(|error| error.to_string())?;
        }
        visit(values)?;
        rows += 1;
    }
    Ok(rows)
}

// Each argument is a separate piece of the Outlook row context.
#[allow(clippy::too_many_arguments)]
unsafe fn read_table(
    table: &IDispatch,
    store_id: &str,
    name: &str,
    terms: Option<&[SearchTerm]>,
    fields: &MetadataTerms,
    filters: Filters,
    bounds: Option<(f64, f64)>,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<Message>> {
    let columns = IDispatch::try_from(&get(table, w!("Columns"))?)?;
    call(&columns, w!("RemoveAll"), &mut [])?;
    for name in ["EntryID", "Subject", "SenderName", "ReceivedTime"] {
        call(&columns, w!("Add"), &mut [VARIANT::from(BSTR::from(name))])?;
    }
    let required = filters.attachments.required();
    let mut count = 4;
    let mut optional = [None; 3];
    for (index, (property, enabled)) in [
        (DISPLAY_TO, !fields.recipient.is_empty()),
        (DISPLAY_CC, !fields.cc.is_empty()),
        (HAS_ATTACHMENTS, required.is_some()),
    ]
    .into_iter()
    .enumerate()
    {
        if enabled {
            call(
                &columns,
                w!("Add"),
                &mut [VARIANT::from(BSTR::from(property))],
            )?;
            optional[index] = Some(count);
            count += 1;
        }
    }
    // IDispatch arguments are passed in reverse order.
    call(
        table,
        w!("Sort"),
        &mut [
            VARIANT::from(true),
            VARIANT::from(BSTR::from("ReceivedTime")),
        ],
    )?;
    let mut messages = Vec::new();
    let mut finished = false;
    while !finished
        && messages.len() <= LIMIT
        && !cancelled()
        && !bool::try_from(&get(table, w!("EndOfTable"))?)?
    {
        let batch = call(table, w!("GetArray"), &mut [VARIANT::from(128i32)])?;
        let rows = visit_array_columns::<7>(&batch, count, |row| {
            if finished || messages.len() > LIMIT || cancelled() {
                return Ok(());
            }
            let received_at = date_value(&row[3]);
            if let Some((from, to)) = bounds {
                if received_at < from {
                    finished = true;
                    return Ok(());
                }
                if received_at > to {
                    return Ok(());
                }
            }
            let has_attachments = optional[2].and_then(|index| attachment_flag(&row[index]));
            if required.is_some() && has_attachments != required {
                return Ok(());
            }
            let subject = string(&row[1]).unwrap_or_default();
            let sender = string(&row[2]).unwrap_or_default();
            if terms.is_some_and(|terms| !metadata_matches(terms, filters.field, &subject, &sender))
            {
                return Ok(());
            }
            let [to, cc] = [optional[0], optional[1]].map(|index| {
                index
                    .and_then(|index| string(&row[index]).ok())
                    .unwrap_or_default()
            });
            if !fields.matches(&subject, &sender, &to, &cc) {
                return Ok(());
            }
            messages.push(Message {
                subject,
                sender,
                received: received_label(received_at),
                received_at,
                inbox: name.to_owned(),
                entry_id: string(&row[0]).map_err(|error| error.to_string())?,
                store_id: store_id.to_owned(),
                has_attachments,
            });
            Ok(())
        })
        .map_err(|error| windows::core::Error::new(windows::Win32::Foundation::E_FAIL, error))?;
        if rows == 0 {
            break;
        }
    }
    Ok(messages)
}

fn string(value: &VARIANT) -> Result<String> {
    BSTR::try_from(value).map(|value| value.to_string())
}

unsafe fn date_value(value: &VARIANT) -> f64 {
    let data = &*value.Anonymous.Anonymous;
    if data.vt != VT_DATE {
        return 0.0;
    }
    data.Anonymous.date
}

unsafe fn attachment_flag(value: &VARIANT) -> Option<bool> {
    let data = &*value.Anonymous.Anonymous;
    (data.vt == VT_BOOL).then_some(data.Anonymous.boolVal.0 != 0)
}

fn received_label(date: f64) -> String {
    let mut time = SYSTEMTIME::default();
    if date != 0.0 && unsafe { VariantTimeToSystemTime(date, &mut time) } != 0 {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute
        )
    } else {
        String::new()
    }
}

unsafe fn message_item(message: &Message) -> Result<IDispatch> {
    IDispatch::try_from(&call(
        &session()?,
        w!("GetItemFromID"),
        &mut [
            VARIANT::from(BSTR::from(message.store_id.as_str())),
            VARIANT::from(BSTR::from(message.entry_id.as_str())),
        ],
    )?)
}

pub struct PreviewContact {
    pub name: String,
    pub address: Option<String>,
}

pub struct Preview {
    pub sender: PreviewContact,
    pub recipients: Vec<PreviewContact>,
    pub cc: Vec<PreviewContact>,
    pub subject: String,
    pub body: String,
}

pub unsafe fn preview(message: &Message) -> Result<Preview> {
    // Selection only reads properties. Displaying an Outlook item is reserved for open().
    let item = message_item(message)?;
    let text = |name| get(&item, name).and_then(|value| string(&value));
    let sender = PreviewContact {
        name: text(w!("SenderName")).unwrap_or_else(|_| message.sender.clone()),
        address: smtp_property(
            &item,
            "http://schemas.microsoft.com/mapi/proptag/0x5D01001F",
        )
        .or_else(|| text(w!("SenderEmailAddress")).ok()),
    };
    let (mut recipients, mut cc) = preview_recipients(&item).unwrap_or_default();
    if recipients.is_empty() {
        recipients =
            preview_display_names(&text(w!("To")).unwrap_or_else(|_| "(Unavailable)".into()));
    }
    if cc.is_empty() {
        cc = preview_display_names(&text(w!("CC")).unwrap_or_default());
    }
    let subject = text(w!("Subject")).unwrap_or_else(|_| message.subject.clone());
    let body = text(w!("Body")).unwrap_or_else(|_| "(Plain-text body unavailable)".into());
    Ok(Preview {
        sender,
        recipients,
        cc,
        subject,
        body,
    })
}

fn preview_display_names(text: &str) -> Vec<PreviewContact> {
    text.split(';')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| PreviewContact {
            name: name.to_owned(),
            address: None,
        })
        .collect()
}

unsafe fn smtp_property(item: &IDispatch, property: &str) -> Option<String> {
    get(item, w!("PropertyAccessor"))
        .and_then(|value| IDispatch::try_from(&value))
        .and_then(|accessor| {
            call(
                &accessor,
                w!("GetProperty"),
                &mut [VARIANT::from(BSTR::from(property))],
            )
        })
        .and_then(|value| string(&value))
        .ok()
        .filter(|address| !address.trim().is_empty())
}

unsafe fn preview_recipients(
    item: &IDispatch,
) -> Result<(Vec<PreviewContact>, Vec<PreviewContact>)> {
    const OL_TO: i32 = 1;
    const OL_CC: i32 = 2;
    let recipients = IDispatch::try_from(&get(item, w!("Recipients"))?)?;
    let count = i32::try_from(&get(&recipients, w!("Count"))?)?;
    let mut to = Vec::new();
    let mut cc = Vec::new();
    for index in 1..=count {
        let recipient = IDispatch::try_from(&dispatch(
            &recipients,
            w!("Item"),
            DISPATCH_METHOD | DISPATCH_PROPERTYGET,
            &mut [VARIANT::from(index)],
        )?)?;
        let contacts = match i32::try_from(&get(&recipient, w!("Type"))?)? {
            OL_TO => &mut to,
            OL_CC => &mut cc,
            _ => continue,
        };
        let name = string(&get(&recipient, w!("Name"))?)?;
        let address = smtp_property(
            &recipient,
            "http://schemas.microsoft.com/mapi/proptag/0x39FE001E",
        )
        .or_else(|| {
            get(&recipient, w!("Address"))
                .and_then(|value| string(&value))
                .ok()
        });
        contacts.push(PreviewContact { name, address });
    }
    Ok((to, cc))
}

unsafe fn internet_message_id(item: &IDispatch) -> Option<String> {
    smtp_property(item, "http://schemas.microsoft.com/mapi/proptag/0x1035001F")
        .or_else(|| smtp_property(item, "http://schemas.microsoft.com/mapi/proptag/0x1035001E"))
}

pub unsafe fn message_identity(message: &Message) -> Option<(String, String)> {
    let item = message_item(message).ok()?;
    let id = internet_message_id(&item)?;
    if crate::spark_mail::valid_account(&message.inbox) {
        return Some((message.inbox.clone(), id));
    }
    let accounts = IDispatch::try_from(&get(&session().ok()?, w!("Accounts")).ok()?).ok()?;
    let count = i32::try_from(&get(&accounts, w!("Count")).ok()?).ok()?;
    for index in 1..=count {
        let Some(address) = (|| {
            let account = store_at(&accounts, index).ok()?;
            let store = IDispatch::try_from(&get(&account, w!("DeliveryStore")).ok()?).ok()?;
            let store_id = string(&get(&store, w!("StoreID")).ok()?).ok()?;
            if !store_id.eq_ignore_ascii_case(&message.store_id) {
                return None;
            }
            let address = string(&get(&account, w!("SmtpAddress")).ok()?).ok()?;
            crate::spark_mail::valid_account(&address).then_some(address)
        })() else {
            continue;
        };
        return Some((address, id));
    }
    None
}

pub unsafe fn open_cloud_match(candidates: &[Message], internet_id: &str) -> bool {
    if internet_id.is_empty() {
        return false;
    }
    for candidate in candidates {
        if let Ok(item) = message_item(candidate) {
            let id = internet_message_id(&item);
            if id.as_deref() == Some(internet_id) && call(&item, w!("Display"), &mut []).is_ok() {
                return true;
            }
        }
    }
    false
}

pub unsafe fn open(message: &Message) -> Result<()> {
    let item = message_item(message)?;
    call(&item, w!("Display"), &mut [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_filter_escapes_apostrophes_and_folds_accents() {
        assert!(
            body_filter(&Query::parse("O'Reilly").terms())
                .unwrap()
                .contains("ci_startswith 'o''reilly'")
        );
        let body = body_filter(&Query::parse("\"María Núñez\"").terms()).unwrap();
        assert!(body.contains("ci_phrasematch 'maria nunez'"));
        let fields = Query::parse("from: Maria to: Rene cc: Nunez").metadata_terms();
        assert!(fields.matches("", "María", "René", "Núñez"));
        assert!(!fields.matches("", "María", "Núñez", "René"));
    }

    #[test]
    fn body_terms_use_indexed_word_prefixes_without_a_like_clause() {
        let body = body_filter(&Query::parse("invoi").terms()).unwrap();
        assert!(body.contains("ci_startswith 'invoi'"));
        assert!(!body.contains("LIKE"));
        assert!(body_filter(&Query::parse("10%").terms()).is_none());
        let exact = body_filter(&Query::parse("\"invoice review\" ecoembes").terms()).unwrap();
        assert!(exact.contains("ci_phrasematch 'invoice review' AND"));
        assert!(exact.contains("ci_startswith 'ecoembes'"));
        let mut query = Query::parse("ecoembes de ruy in body");
        let words = body_filter(&query.terms()).unwrap();
        assert!(words.contains("ci_startswith 'ecoembes' AND"));
        assert!(words.contains("ci_startswith 'ruy'"));
        query.match_mode = crate::mail_filter::MatchMode::ExactPhrase;
        let phrase = body_filter(&query.terms()).unwrap();
        assert!(phrase.contains("ci_phrasematch 'ecoembes de ruy'"));
        assert!(!phrase.contains(" AND "));
    }

    #[test]
    fn metadata_batches_read_outlook_columns_in_order() {
        use windows::Win32::System::{
            Com::SAFEARRAYBOUND,
            Ole::{SafeArrayCreate, SafeArrayPutElement},
            Variant::VARENUM,
        };
        unsafe {
            let bounds = [
                SAFEARRAYBOUND {
                    cElements: 3,
                    lLbound: 0,
                },
                SAFEARRAYBOUND {
                    cElements: 4,
                    lLbound: 0,
                },
            ];
            let array = SafeArrayCreate(VT_VARIANT, 2, bounds.as_ptr());
            assert!(!array.is_null());
            let mut batch = VARIANT::default();
            let data = &mut *batch.Anonymous.Anonymous;
            data.vt = VARENUM(VT_ARRAY.0 | VT_VARIANT.0);
            data.Anonymous.parray = array;
            for row in 0..3 {
                for column in 0..4 {
                    let value = VARIANT::from(row * 10 + column);
                    SafeArrayPutElement(
                        array,
                        [row, column].as_ptr(),
                        (&value as *const VARIANT).cast(),
                    )
                    .unwrap();
                }
            }
            let mut values = Vec::new();
            assert_eq!(
                visit_array(&batch, |[a, b, c, d]| {
                    values.push([a, b, c, d].map(|value| i32::try_from(&value).unwrap()));
                    Ok(())
                })
                .unwrap(),
                3
            );
            assert_eq!(values, [[0, 1, 2, 3], [10, 11, 12, 13], [20, 21, 22, 23]]);
        }
    }
}
