// The callbacks SQLite invokes are unsafe from end to end.
#![allow(unsafe_op_in_unsafe_fn)]

use crate::matching;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr,
};

const ROW: c_int = 100;
const DONE: c_int = 101;
const READ_ONLY: c_int = 1;
const READ_WRITE_CREATE: c_int = 2 | 4;
// Windows ships its own SQLite; elsewhere the system library has the usual name.
#[cfg_attr(windows, link(name = "winsqlite3"))]
#[cfg_attr(not(windows), link(name = "sqlite3"))]
unsafe extern "C" {
    fn sqlite3_open_v2(
        path: *const c_char,
        db: *mut *mut c_void,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_busy_timeout(db: *mut c_void, milliseconds: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: *const c_void,
        argument: *mut c_void,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        bytes: c_int,
        statement: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(statement: *mut c_void) -> c_int;
    fn sqlite3_reset(statement: *mut c_void) -> c_int;
    fn sqlite3_step(statement: *mut c_void) -> c_int;
    fn sqlite3_bind_text(
        statement: *mut c_void,
        index: c_int,
        value: *const u8,
        bytes: c_int,
        destructor: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_double(statement: *mut c_void, index: c_int, value: f64) -> c_int;
    fn sqlite3_bind_int(statement: *mut c_void, index: c_int, value: c_int) -> c_int;
    fn sqlite3_bind_null(statement: *mut c_void, index: c_int) -> c_int;
    fn sqlite3_changes(db: *mut c_void) -> c_int;
    fn sqlite3_column_text(statement: *mut c_void, index: c_int) -> *const u8;
    fn sqlite3_column_bytes(statement: *mut c_void, index: c_int) -> c_int;
    fn sqlite3_column_double(statement: *mut c_void, index: c_int) -> f64;
    fn sqlite3_column_int64(statement: *mut c_void, index: c_int) -> i64;
    fn sqlite3_column_type(statement: *mut c_void, index: c_int) -> c_int;
    fn sqlite3_create_function_v2(
        db: *mut c_void,
        name: *const c_char,
        args: c_int,
        flags: c_int,
        data: *mut c_void,
        function: Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
        step: *const c_void,
        finalizer: *const c_void,
        destroy: *const c_void,
    ) -> c_int;
    fn sqlite3_progress_handler(
        db: *mut c_void,
        ops: c_int,
        callback: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
        data: *mut c_void,
    );
    fn sqlite3_value_text(value: *mut c_void) -> *const u8;
    fn sqlite3_value_bytes(value: *mut c_void) -> c_int;
    fn sqlite3_result_value(context: *mut c_void, value: *mut c_void);
    fn sqlite3_result_text(
        context: *mut c_void,
        value: *const u8,
        bytes: c_int,
        destructor: *const c_void,
    );
}

unsafe extern "C" fn fold_sql_text(context: *mut c_void, _count: c_int, values: *mut *mut c_void) {
    let value = *values;
    let bytes = sqlite3_value_text(value);
    if bytes.is_null() {
        sqlite3_result_value(context, value);
        return;
    }
    let bytes = std::slice::from_raw_parts(bytes, sqlite3_value_bytes(value).max(0) as usize);
    if bytes.is_ascii() {
        // The stored search column is already lowercase.
        sqlite3_result_value(context, value);
        return;
    }
    let folded = matching::fold(&String::from_utf8_lossy(bytes));
    sqlite3_result_text(
        context,
        folded.as_ptr(),
        folded.len() as c_int,
        (-1isize) as *const c_void,
    );
}

type Result<T> = std::result::Result<T, String>;

pub struct Database(*mut c_void);

pub struct Statement<'a> {
    db: &'a Database,
    raw: *mut c_void,
}

impl Database {
    pub fn connect(path: &Path, write: bool) -> Result<Self> {
        let path = CString::new(path.to_str().ok_or("Invalid email index path.")?)
            .map_err(|error| error.to_string())?;
        let db = unsafe {
            let mut raw = ptr::null_mut();
            let status = sqlite3_open_v2(
                path.as_ptr(),
                &mut raw,
                if write { READ_WRITE_CREATE } else { READ_ONLY },
                ptr::null(),
            );
            if raw.is_null() {
                return Err("Could not open the email index.".into());
            }
            let db = Self(raw);
            db.check(status)?;
            db.check(sqlite3_busy_timeout(raw, 250))?;
            db
        };
        db.execute(c"PRAGMA cache_size=-1024; PRAGMA temp_store=FILE;")?;
        Ok(db)
    }

    pub fn register_fold(&self) -> Result<()> {
        self.check(unsafe {
            sqlite3_create_function_v2(
                self.0,
                c"indexer_fold".as_ptr(),
                1,
                1 | 0x800,
                ptr::null_mut(),
                Some(fold_sql_text),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            )
        })
    }

    pub fn with_cancellation<T, F: Fn() -> bool>(
        &self,
        cancelled: &F,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        unsafe extern "C" fn check<F: Fn() -> bool>(data: *mut c_void) -> c_int {
            i32::from((&*data.cast::<F>())())
        }
        struct ResetProgress<'a>(&'a Database);
        impl Drop for ResetProgress<'_> {
            fn drop(&mut self) {
                let Self(db) = self;
                unsafe { sqlite3_progress_handler(db.0, 0, None, ptr::null_mut()) };
            }
        }

        // SQLite invokes this on the calling thread only while this handler is installed.
        unsafe {
            sqlite3_progress_handler(
                self.0,
                512,
                Some(check::<F>),
                (cancelled as *const F).cast_mut().cast(),
            )
        };
        let _reset = ResetProgress(self);
        work()
    }

    fn check(&self, code: c_int) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) }
                .to_string_lossy()
                .into_owned())
        }
    }

    pub fn execute(&self, sql: &CStr) -> Result<()> {
        self.check(unsafe {
            sqlite3_exec(
                self.0,
                sql.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })
    }

    pub fn prepare(&self, sql: &CStr) -> Result<Statement<'_>> {
        let mut raw = ptr::null_mut();
        self.check(unsafe {
            sqlite3_prepare_v2(self.0, sql.as_ptr(), -1, &mut raw, ptr::null_mut())
        })?;
        Ok(Statement { db: self, raw })
    }

    pub fn transaction<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        self.execute(c"BEGIN IMMEDIATE")?;
        let result = work().and_then(|value| {
            self.execute(c"COMMIT")?;
            Ok(value)
        });
        if result.is_err() {
            let _ = self.execute(c"ROLLBACK");
        }
        result
    }

    pub fn changes(&self) -> u64 {
        unsafe { sqlite3_changes(self.0) }.max(0) as u64
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.0);
        }
    }
}

impl Statement<'_> {
    pub fn bind_int(&self, index: i32, value: i32) -> Result<()> {
        self.db
            .check(unsafe { sqlite3_bind_int(self.raw, index, value) })
    }

    pub fn bind_real(&self, index: i32, value: f64) -> Result<()> {
        self.db
            .check(unsafe { sqlite3_bind_double(self.raw, index, value) })
    }

    pub fn real(&self, index: i32) -> f64 {
        unsafe { sqlite3_column_double(self.raw, index) }
    }

    pub fn integer(&self, index: i32) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, index) }
    }

    pub fn boolean(&self, index: i32) -> Option<bool> {
        (unsafe { sqlite3_column_type(self.raw, index) } != 5).then(|| self.integer(index) != 0)
    }

    pub fn bind_boolean(&self, index: i32, value: Option<bool>) -> Result<()> {
        self.db.check(unsafe {
            match value {
                Some(value) => sqlite3_bind_int(self.raw, index, i32::from(value)),
                None => sqlite3_bind_null(self.raw, index),
            }
        })
    }
    pub fn bind(&self, index: i32, value: &str) -> Result<()> {
        let len = c_int::try_from(value.len()).map_err(|_| "Email index text is too large.")?;
        // SQLITE_TRANSIENT makes SQLite copy the borrowed text before returning.
        self.db.check(unsafe {
            sqlite3_bind_text(
                self.raw,
                index,
                value.as_ptr(),
                len,
                usize::MAX as *const c_void,
            )
        })
    }

    pub fn next(&self) -> Result<bool> {
        match unsafe { sqlite3_step(self.raw) } {
            ROW => Ok(true),
            DONE => Ok(false),
            code => self.db.check(code).map(|_| false),
        }
    }

    pub fn reset(&self) -> Result<()> {
        self.db.check(unsafe { sqlite3_reset(self.raw) })
    }

    pub fn run(&self) -> Result<()> {
        self.next()?;
        self.reset()
    }

    pub fn text(&self, index: i32) -> String {
        unsafe {
            let text = sqlite3_column_text(self.raw, index);
            if text.is_null() {
                return String::new();
            }
            let len = sqlite3_column_bytes(self.raw, index).max(0) as usize;
            String::from_utf8_lossy(std::slice::from_raw_parts(text, len)).into_owned()
        }
    }
}

impl Drop for Statement<'_> {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_transaction_rolls_back_and_connection_can_be_reused() {
        let db = Database::connect(Path::new(":memory:"), true).unwrap();
        db.execute(c"CREATE TABLE sample (id INTEGER PRIMARY KEY)")
            .unwrap();
        let aborted = db.transaction(|| {
            db.execute(c"INSERT INTO sample VALUES (1), (2); INSERT INTO sample VALUES (1);")
        });
        assert!(aborted.is_err());
        db.transaction(|| db.execute(c"INSERT INTO sample VALUES (3)"))
            .unwrap();
        let rows = db.prepare(c"SELECT id FROM sample").unwrap();
        assert!(rows.next().unwrap());
        assert_eq!(rows.integer(0), 3);
        assert!(!rows.next().unwrap());
    }
}
