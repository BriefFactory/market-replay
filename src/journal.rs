//! A local, single-writer journal for frozen finite market-data exports.
//! SQLite owns atomic commit; this module owns source identity and replay safety.
use crate::{Limits, run};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::{File, OpenOptions, TryLockError},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const APPLICATION_ID: i64 = 0x4d524a4c;
const MAX_SOURCE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PAGE_BYTES: usize = 1024 * 1024;
const MAX_DB_PAGES: i64 = 262144;

const SCHEMA: &str = r#"
CREATE TABLE sources(
 id TEXT PRIMARY KEY, sha256 TEXT NOT NULL, total_bytes INTEGER NOT NULL CHECK(total_bytes>0),
 total_records INTEGER NOT NULL CHECK(total_records>0), page_records INTEGER NOT NULL CHECK(page_records BETWEEN 1 AND 1024),
 checkpoint_byte INTEGER NOT NULL DEFAULT 0, checkpoint_record INTEGER NOT NULL DEFAULT 0, next_page INTEGER NOT NULL DEFAULT 0,
 complete INTEGER NOT NULL DEFAULT 0 CHECK(complete IN(0,1))
);
CREATE TABLE attempts(
 source_id TEXT NOT NULL REFERENCES sources(id), request_id TEXT NOT NULL,
 ordinal INTEGER NOT NULL, start_byte INTEGER NOT NULL, first_record INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN('inflight','uncertain','committed')), resolution TEXT,
 PRIMARY KEY(source_id,request_id)
);
CREATE UNIQUE INDEX one_pending ON attempts(source_id) WHERE state IN('inflight','uncertain');
CREATE TABLE pages(
 source_id TEXT NOT NULL, request_id TEXT NOT NULL, ordinal INTEGER NOT NULL, start_byte INTEGER NOT NULL,
 end_byte INTEGER NOT NULL, first_record INTEGER NOT NULL, record_count INTEGER NOT NULL,
 sha256 TEXT NOT NULL, payload BLOB NOT NULL,
 PRIMARY KEY(source_id,request_id), UNIQUE(source_id,ordinal),
 FOREIGN KEY(source_id,request_id) REFERENCES attempts(source_id,request_id)
);
"#;

#[derive(Debug)]
pub enum Error {
    Invalid(String),
    Conflict(String),
    Uncertain(String),
    Busy,
    Io(std::io::Error),
    Sql(rusqlite::Error),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) | Self::Conflict(s) | Self::Uncertain(s) => f.write_str(s),
            Self::Busy => f.write_str("another writer owns this journal"),
            Self::Io(e) => write!(f, "I/O: {e}"),
            Self::Sql(e) => write!(f, "SQLite: {e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Serialize, Clone)]
pub struct Status {
    pub source: String,
    pub source_sha256: String,
    pub total_bytes: i64,
    pub total_records: i64,
    pub page_records: i64,
    pub checkpoint_byte: i64,
    pub checkpoint_record: i64,
    pub next_page: i64,
    pub complete: bool,
    pub pages: i64,
    pub inflight: i64,
    pub uncertain: i64,
}

#[derive(Debug, Serialize)]
pub struct Verification {
    pub source: String,
    pub pages: i64,
    pub records: i64,
    pub bytes: i64,
    pub committed_prefix_sha256: String,
    pub complete: bool,
    pub integrity: String,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FaultPoint {
    AfterIntent,
    BeforeCommit,
    AfterCommit,
}

pub struct Journal {
    conn: Connection,
    _writer_lock: File,
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".writer.lock");
    PathBuf::from(name)
}
fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(path))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::Busy),
        Err(TryLockError::Error(e)) => Err(Error::Io(e)),
    }
}

fn identity(conn: &Connection) -> Result<()> {
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if app != APPLICATION_ID || version != 1 {
        return Err(invalid(
            "not a supported market journal; existing database will not be modified",
        ));
    }
    Ok(())
}

fn readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        2 * MAX_PAGE_BYTES as i32,
    )?;
    conn.busy_timeout(Duration::from_millis(250))?;
    identity(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        2 * MAX_PAGE_BYTES as i32,
    )?;
    conn.busy_timeout(Duration::from_millis(250))?;
    let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
    if mode.to_lowercase() != "wal" {
        return Err(invalid("journal must already use WAL"));
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "cache_size", -2048)?;
    conn.pragma_update(None, "mmap_size", 0)?;
    conn.pragma_update(None, "wal_autocheckpoint", 1000)?;
    conn.pragma_update(None, "max_page_count", MAX_DB_PAGES)?;
    Ok(())
}

fn status_conn(conn: &Connection, source: &str) -> Result<Status> {
    if !valid_id(source) {
        return Err(invalid("invalid source id"));
    }
    conn.query_row("SELECT id,sha256,total_bytes,total_records,page_records,checkpoint_byte,checkpoint_record,next_page,complete,
      (SELECT count(*) FROM pages p WHERE p.source_id=s.id),
      (SELECT count(*) FROM attempts a WHERE a.source_id=s.id AND state='inflight'),
      (SELECT count(*) FROM attempts a WHERE a.source_id=s.id AND state='uncertain') FROM sources s WHERE id=?1",[source],|r|Ok(Status{
        source:r.get(0)?,source_sha256:r.get(1)?,total_bytes:r.get(2)?,total_records:r.get(3)?,page_records:r.get(4)?,checkpoint_byte:r.get(5)?,checkpoint_record:r.get(6)?,next_page:r.get(7)?,complete:r.get(8)?,pages:r.get(9)?,inflight:r.get(10)?,uncertain:r.get(11)?
    })).map_err(Error::from)
}

struct Page {
    ordinal: i64,
    start: i64,
    first: i64,
    records: i64,
    body: Vec<u8>,
}
impl Page {
    fn request_id(&self) -> String {
        format!("page:{:016x}", self.ordinal)
    }
    fn end(&self) -> i64 {
        self.start + self.body.len() as i64
    }
}

fn next_page(reader: &mut BufReader<File>, source: &Status) -> Result<Option<Page>> {
    let mut body = Vec::new();
    let mut line = Vec::new();
    let mut records = 0;
    while records < source.page_records {
        line.clear();
        // stdlib Take bounds allocation even for a missing newline.
        let n = reader
            .by_ref()
            .take(MAX_PAGE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if n > MAX_PAGE_BYTES {
            return Err(invalid("record exceeds1MiB"));
        }
        if body.len() + n > MAX_PAGE_BYTES {
            reader.seek(SeekFrom::Current(-(n as i64)))?;
            break;
        }
        body.extend_from_slice(&line);
        records += 1;
    }
    if body.is_empty() {
        return Ok(None);
    }
    Ok(Some(Page {
        ordinal: source.next_page,
        start: source.checkpoint_byte,
        first: source.checkpoint_record,
        records,
        body,
    }))
}

fn verify_conn(
    conn: &Connection,
    source: &str,
    mut original: Option<&mut File>,
) -> Result<Verification> {
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Err(Error::Conflict(format!(
            "database integrity check: {integrity}"
        )));
    }
    let s = status_conn(conn, source)?;
    let mut stmt=conn.prepare("SELECT p.ordinal,p.start_byte,p.end_byte,p.first_record,p.record_count,p.sha256,p.payload,a.state FROM pages p JOIN attempts a USING(source_id,request_id) WHERE p.source_id=?1 ORDER BY p.ordinal")?;
    let mut rows = stmt.query([source])?;
    let (mut pages, mut bytes, mut records) = (0, 0, 0);
    let mut sha = Sha256::new();
    let mut compare = Vec::new();
    while let Some(row) = rows.next()? {
        let ordinal: i64 = row.get(0)?;
        let start: i64 = row.get(1)?;
        let end: i64 = row.get(2)?;
        let first: i64 = row.get(3)?;
        let count: i64 = row.get(4)?;
        let digest: String = row.get(5)?;
        let payload: Vec<u8> = row.get(6)?;
        let state: String = row.get(7)?;
        let actual_count = payload.iter().filter(|b| **b == b'\n').count()
            + usize::from(payload.last().is_some_and(|b| *b != b'\n'));
        if payload.is_empty()
            || payload.len() > MAX_PAGE_BYTES
            || ordinal != pages
            || start != bytes
            || first != records
            || end != start + payload.len() as i64
            || count != actual_count as i64
            || state != "committed"
            || hash(&payload) != digest
            || (end < s.total_bytes && payload.last() != Some(&b'\n'))
        {
            return Err(Error::Conflict(
                "stored page/hash/checkpoint chain is inconsistent".into(),
            ));
        }
        if let Some(file) = original.as_mut() {
            compare.resize(payload.len(), 0);
            file.read_exact(&mut compare)?;
            if compare != payload {
                return Err(Error::Conflict(
                    "committed prefix does not match the original input".into(),
                ));
            }
        }
        sha.update(&payload);
        pages += 1;
        bytes = end;
        records += count;
    }
    let digest = format!("{:x}", sha.finalize());
    let committed: i64 = conn.query_row(
        "SELECT count(*) FROM attempts WHERE source_id=?1 AND state='committed'",
        [source],
        |r| r.get(0),
    )?;
    if pages != s.pages
        || pages != s.next_page
        || pages != committed
        || bytes != s.checkpoint_byte
        || records != s.checkpoint_record
        || bytes > s.total_bytes
        || records > s.total_records
    {
        return Err(Error::Conflict(
            "page and source checkpoints disagree".into(),
        ));
    }
    if s.complete
        && (bytes != s.total_bytes
            || records != s.total_records
            || digest != s.source_sha256
            || s.inflight + s.uncertain != 0)
    {
        return Err(Error::Conflict(
            "complete source identity is inconsistent".into(),
        ));
    }
    Ok(Verification {
        source: source.into(),
        pages,
        records,
        bytes,
        committed_prefix_sha256: digest,
        complete: s.complete,
        integrity,
    })
}

impl Journal {
    pub fn create(path: &Path) -> Result<Self> {
        let writer = lock(path)?;
        OpenOptions::new().write(true).create_new(true).open(path)?;
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        }
        configure(&conn)?;
        Ok(Self {
            conn,
            _writer_lock: writer,
        })
    }

    pub fn open(path: &Path) -> Result<Self> {
        drop(readonly(path)?);
        let writer = lock(path)?;
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        identity(&conn)?;
        configure(&conn)?;
        Ok(Self {
            conn,
            _writer_lock: writer,
        })
    }

    pub fn status(&self, source: &str) -> Result<Status> {
        status_conn(&self.conn, source)
    }

    fn prepare(&mut self, source: &str, input: &Path, page_records: i64) -> Result<(File, Status)> {
        if !valid_id(source) || !(1..=1024).contains(&page_records) {
            return Err(invalid("source id or page-record limit invalid"));
        }
        let mut file = File::open(input)?;
        let length = file.metadata()?.len();
        if length == 0 || length > MAX_SOURCE_BYTES {
            return Err(invalid(
                "frozen input must be1byte..256MiB; use separate source shards for larger data",
            ));
        }
        let report = run(
            BufReader::new((&mut file).take(MAX_SOURCE_BYTES + 1)),
            None,
            Limits::default(),
        )
        .map_err(Error::Invalid)?;
        if report.bytes != length
            || file.metadata()?.len() != length
            || report.bytes > MAX_SOURCE_BYTES
        {
            return Err(invalid("input size changed during validation"));
        }
        if report.errors > 0 {
            return Err(invalid(
                "input fails existing market-data validation; journal is not created for it",
            ));
        }
        let existing: Option<String> = self
            .conn
            .query_row("SELECT id FROM sources WHERE id=?1", [source], |r| r.get(0))
            .optional()?;
        if existing.is_none() {
            self.conn.execute("INSERT INTO sources(id,sha256,total_bytes,total_records,page_records) VALUES(?1,?2,?3,?4,?5)",params![source,report.input_sha256,report.bytes as i64,report.records as i64,page_records])?;
        }
        let s = self.status(source)?;
        if s.source_sha256 != report.input_sha256
            || s.total_bytes != report.bytes as i64
            || s.total_records != report.records as i64
            || s.page_records != page_records
        {
            return Err(Error::Conflict(
                "source identity/chunking changed; existing source will not be overwritten".into(),
            ));
        }
        file.seek(SeekFrom::Start(0))?;
        verify_conn(&self.conn, source, Some(&mut file))?;
        Ok((file, s))
    }

    fn begin(&mut self, source: &str, page: &Page) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let s = status_conn(&tx, source)?;
        if s.inflight + s.uncertain > 0 {
            return Err(Error::Uncertain(
                "pending intent requires explicit recover/reconcile; it will not be retried".into(),
            ));
        }
        if s.complete
            || s.next_page != page.ordinal
            || s.checkpoint_byte != page.start
            || s.checkpoint_record != page.first
        {
            return Err(Error::Conflict(
                "intent does not match current checkpoint".into(),
            ));
        }
        tx.execute("INSERT INTO attempts(source_id,request_id,ordinal,start_byte,first_record,state) VALUES(?1,?2,?3,?4,?5,'inflight')",params![source,page.request_id(),page.ordinal,page.start,page.first])?;
        tx.commit()?;
        Ok(())
    }

    fn commit<F: FnMut(FaultPoint, i64)>(
        &mut self,
        source: &str,
        page: &Page,
        reconcile: bool,
        hook: &mut F,
    ) -> Result<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let request = page.request_id();
        let state:Option<(String,i64,i64,i64)>=tx.query_row("SELECT state,ordinal,start_byte,first_record FROM attempts WHERE source_id=?1 AND request_id=?2",params![source,request],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let Some((state, ordinal, start, first)) = state else {
            return Err(invalid("durable intent is required before response commit"));
        };
        if ordinal != page.ordinal || start != page.start || first != page.first {
            return Err(Error::Conflict(
                "response does not match intent cursor".into(),
            ));
        }
        let digest = hash(&page.body);
        if state == "committed" {
            let(old_hash,old_count,end):(String,i64,i64)=tx.query_row("SELECT sha256,record_count,end_byte FROM pages WHERE source_id=?1 AND request_id=?2",params![source,request],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
            if old_hash != digest || old_count != page.records || end != page.end() {
                return Err(Error::Conflict(
                    "duplicate request has contradictory response bytes".into(),
                ));
            }
            return Ok(false);
        }
        if (state == "uncertain") != reconcile {
            return Err(Error::Uncertain(
                "uncertain response needs explicit retained-file reconciliation".into(),
            ));
        }
        let s = status_conn(&tx, source)?;
        if s.complete
            || s.next_page != ordinal
            || s.checkpoint_byte != start
            || s.checkpoint_record != first
            || page.end() > s.total_bytes
            || first + page.records > s.total_records
        {
            return Err(Error::Conflict(
                "response violates source checkpoint".into(),
            ));
        }
        tx.execute("INSERT INTO pages(source_id,request_id,ordinal,start_byte,end_byte,first_record,record_count,sha256,payload) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![source,request,ordinal,start,page.end(),first,page.records,digest,page.body])?;
        tx.execute(
            "UPDATE sources SET checkpoint_byte=?2,checkpoint_record=?3,next_page=?4 WHERE id=?1",
            params![source, page.end(), first + page.records, ordinal + 1],
        )?;
        tx.execute("UPDATE attempts SET state='committed',resolution=?3 WHERE source_id=?1 AND request_id=?2",params![source,request,if reconcile{"retained_file_response"}else{"normal_commit"}])?;
        #[cfg(feature = "fault-injection")]
        tx.cache_flush()?;
        hook(FaultPoint::BeforeCommit, ordinal);
        tx.commit()?;
        hook(FaultPoint::AfterCommit, ordinal);
        Ok(true)
    }

    fn import_inner<F: FnMut(FaultPoint, i64)>(
        &mut self,
        source: &str,
        input: &Path,
        page_records: i64,
        mut hook: F,
    ) -> Result<Status> {
        let (file, mut s) = self.prepare(source, input, page_records)?;
        if s.inflight + s.uncertain > 0 {
            return Err(Error::Uncertain("pending intent blocks import; recover then reconcile the retained response explicitly".into()));
        }
        if s.complete {
            return Ok(s);
        }
        let mut reader = BufReader::new(file);
        while let Some(page) = next_page(&mut reader, &s)? {
            self.begin(source, &page)?;
            hook(FaultPoint::AfterIntent, page.ordinal);
            self.commit(source, &page, false, &mut hook)?;
            s = self.status(source)?;
        }
        let verification = verify_conn(&self.conn, source, None)?;
        if verification.bytes != s.total_bytes
            || verification.records != s.total_records
            || verification.committed_prefix_sha256 != s.source_sha256
        {
            return Err(Error::Conflict(
                "stored full input hash does not match frozen source".into(),
            ));
        }
        self.conn
            .execute("UPDATE sources SET complete=1 WHERE id=?1", [source])?;
        self.status(source)
    }

    pub fn import_file(&mut self, source: &str, input: &Path, page_records: i64) -> Result<Status> {
        self.import_inner(source, input, page_records, |_, _| {})
    }

    pub fn recover(&mut self) -> Result<usize> {
        // Acquiring the OS writer lock proves no conforming writer is still active.
        Ok(self.conn.execute("UPDATE attempts SET state='uncertain',resolution='writer_lost_outcome_unknown' WHERE state='inflight'",[])?)
    }

    pub fn reconcile_file(&mut self, source: &str, input: &Path) -> Result<Status> {
        let s = self.status(source)?;
        let (file, s) = self.prepare(source, input, s.page_records)?;
        if s.inflight > 0 {
            return Err(Error::Uncertain(
                "run recover before reconciling a lost writer".into(),
            ));
        }
        if s.uncertain == 0 {
            return Err(invalid("no uncertain response to reconcile"));
        }
        let mut reader = BufReader::new(file);
        let page =
            next_page(&mut reader, &s)?.ok_or_else(|| invalid("retained response is missing"))?;
        self.commit(source, &page, true, &mut |_, _| {})?;
        self.status(source)
    }

    #[cfg(feature = "fault-injection")]
    pub fn import_with_fault_hook<F: FnMut(FaultPoint, i64)>(
        &mut self,
        source: &str,
        input: &Path,
        page_records: i64,
        hook: F,
    ) -> Result<Status> {
        self.import_inner(source, input, page_records, hook)
    }

    #[cfg(feature = "fault-injection")]
    pub fn set_test_page_limit(&self, pages: i64) -> Result<()> {
        self.conn.pragma_update(None, "max_page_count", pages)?;
        Ok(())
    }

    #[cfg(feature = "fault-injection")]
    pub fn page_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .pragma_query_value(None, "page_count", |r| r.get(0))?)
    }
}

pub fn status(path: &Path, source: &str) -> Result<Status> {
    status_conn(&readonly(path)?, source)
}

pub fn verify(path: &Path, source: &str) -> Result<Verification> {
    let conn = readonly(path)?;
    let tx = conn.unchecked_transaction()?;
    let result = verify_conn(&tx, source, None)?;
    tx.commit()?;
    Ok(result)
}

pub fn export(path: &Path, source: &str, output: &Path) -> Result<Verification> {
    let conn = readonly(path)?;
    let tx = conn.unchecked_transaction()?;
    let verified = verify_conn(&tx, source, None)?;
    if !verified.complete {
        return Err(Error::Uncertain(
            "incomplete sources cannot be exported as complete recordings".into(),
        ));
    }
    let mut name = output
        .file_name()
        .ok_or_else(|| invalid("output must have a filename"))?
        .to_owned();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| invalid("system clock before epoch"))?
        .as_nanos();
    name.push(format!(".{}-{nonce}.partial", std::process::id()));
    let temporary = output.with_file_name(name);
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        {
            let mut stmt =
                tx.prepare("SELECT payload FROM pages WHERE source_id=?1 ORDER BY ordinal")?;
            let mut rows = stmt.query([source])?;
            while let Some(row) = rows.next()? {
                let payload: Vec<u8> = row.get(0)?;
                file.write_all(&payload)?;
            }
        }
        file.sync_all()?;
        drop(file);
        // Same-directory hard link publishes atomically and refuses an existing destination.
        std::fs::hard_link(&temporary, output)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&temporary);
    result?;
    tx.commit()?;
    Ok(verified)
}

pub fn sqlite_version() -> String {
    rusqlite::version().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "market-journal-{}-{stamp}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn fixture(&self) -> PathBuf {
            let p = self.0.join("input.jsonl");
            std::fs::write(&p, include_bytes!("../examples/mixed.jsonl")).unwrap();
            p
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            if let (Ok(path), Ok(base)) =
                (self.0.canonicalize(), std::env::temp_dir().canonicalize())
                && path.starts_with(base)
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("market-journal-"))
            {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    fn page(j: &mut Journal, input: &Path) -> Page {
        let (file, s) = j.prepare("test", input, 2).unwrap();
        next_page(&mut BufReader::new(file), &s).unwrap().unwrap()
    }

    #[test]
    fn round_trip_is_exact_and_reimport_and_export_never_overwrite() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let db = temp.0.join("journal.sqlite");
        let mut j = Journal::create(&db).unwrap();
        let first = j.import_file("test", &input, 2).unwrap();
        assert_eq!((first.pages, first.checkpoint_record), (3, 6));
        assert!(first.complete);
        let second = j.import_file("test", &input, 2).unwrap();
        assert_eq!(
            (second.pages, second.checkpoint_byte),
            (first.pages, first.checkpoint_byte)
        );
        assert_eq!(
            verify(&db, "test").unwrap().committed_prefix_sha256,
            hash(&std::fs::read(&input).unwrap())
        );
        let output = temp.0.join("out.jsonl");
        export(&db, "test", &output).unwrap();
        assert_eq!(
            std::fs::read(&output).unwrap(),
            std::fs::read(&input).unwrap()
        );
        assert!(export(&db, "test", &output).is_err());
    }

    #[test]
    fn foreign_database_and_existing_initialization_are_untouched() {
        let temp = TestDir::new();
        let db = temp.0.join("foreign.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE protected(value TEXT);INSERT INTO protected VALUES('keep');",
        )
        .unwrap();
        drop(conn);
        let original = std::fs::read(&db).unwrap();
        assert!(Journal::open(&db).is_err());
        assert!(Journal::create(&db).is_err());
        assert_eq!(std::fs::read(&db).unwrap(), original);
    }

    #[test]
    fn only_one_writer_can_recover_and_readers_do_not_change_live_intents() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let db = temp.0.join("j.sqlite");
        let mut j = Journal::create(&db).unwrap();
        let p = page(&mut j, &input);
        j.begin("test", &p).unwrap();
        assert!(matches!(Journal::open(&db), Err(Error::Busy)));
        assert_eq!(status(&db, "test").unwrap().inflight, 1);
        drop(j);
        let mut recovered = Journal::open(&db).unwrap();
        assert_eq!(recovered.recover().unwrap(), 1);
        assert_eq!(recovered.recover().unwrap(), 0);
        let s = recovered.status("test").unwrap();
        assert_eq!((s.inflight, s.uncertain), (0, 1));
    }

    #[test]
    fn uncertain_response_cannot_be_automatically_retried_and_needs_exact_file() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let db = temp.0.join("j.sqlite");
        let mut j = Journal::create(&db).unwrap();
        let p = page(&mut j, &input);
        j.begin("test", &p).unwrap();
        drop(j);
        let mut j = Journal::open(&db).unwrap();
        j.recover().unwrap();
        assert!(matches!(
            j.import_file("test", &input, 2),
            Err(Error::Uncertain(_))
        ));
        assert!(export(&db, "test", &temp.0.join("blocked.jsonl")).is_err());
        assert!(!temp.0.join("blocked.jsonl").exists());
        let wrong = temp.0.join("wrong.jsonl");
        std::fs::write(
            &wrong,
            include_str!("../examples/mixed.jsonl").replace("BTC-USD", "ETH-USD"),
        )
        .unwrap();
        assert!(j.reconcile_file("test", &wrong).is_err());
        assert_eq!(j.status("test").unwrap().uncertain, 1);
        let s = j.reconcile_file("test", &input).unwrap();
        assert_eq!((s.checkpoint_record, s.uncertain), (2, 0));
        assert!(j.import_file("test", &input, 2).unwrap().complete);
    }

    #[test]
    fn duplicate_commit_is_idempotent_but_changed_bytes_are_a_conflict() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let db = temp.0.join("j.sqlite");
        let mut j = Journal::create(&db).unwrap();
        let mut p = page(&mut j, &input);
        j.begin("test", &p).unwrap();
        assert!(j.commit("test", &p, false, &mut |_, _| {}).unwrap());
        assert!(!j.commit("test", &p, false, &mut |_, _| {}).unwrap());
        assert_eq!(j.status("test").unwrap().pages, 1);
        p.body[0] = b'[';
        assert!(matches!(
            j.commit("test", &p, false, &mut |_, _| {}),
            Err(Error::Conflict(_))
        ));
        assert_eq!(j.status("test").unwrap().checkpoint_record, 2);
    }

    #[test]
    fn payload_corruption_is_detected_before_export() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let db = temp.0.join("j.sqlite");
        let mut j = Journal::create(&db).unwrap();
        j.import_file("test", &input, 2).unwrap();
        j.conn
            .execute("UPDATE pages SET payload=x'7b7d' WHERE ordinal=0", [])
            .unwrap();
        assert!(verify(&db, "test").is_err());
        let output = temp.0.join("no-output.jsonl");
        assert!(export(&db, "test", &output).is_err());
        assert!(!output.exists());
    }

    #[test]
    fn truncation_or_changed_chunking_never_overwrites_source() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let db = temp.0.join("j.sqlite");
        let mut j = Journal::create(&db).unwrap();
        j.import_file("test", &input, 2).unwrap();
        assert!(j.import_file("test", &input, 3).is_err());
        let original = j.status("test").unwrap();
        let file = OpenOptions::new().write(true).open(&input).unwrap();
        file.set_len(20).unwrap();
        drop(file);
        assert!(j.import_file("test", &input, 2).is_err());
        assert_eq!(
            j.status("test").unwrap().source_sha256,
            original.source_sha256
        );
        assert!(verify(&db, "test").unwrap().complete);
    }

    #[test]
    fn crlf_and_no_final_newline_survive_round_trip() {
        let temp = TestDir::new();
        let input = temp.fixture();
        let data = include_str!("../examples/mixed.jsonl")
            .replace('\n', "\r\n")
            .trim_end_matches("\r\n")
            .to_string();
        std::fs::write(&input, data.as_bytes()).unwrap();
        let db = temp.0.join("j.sqlite");
        let mut j = Journal::create(&db).unwrap();
        j.import_file("test", &input, 2).unwrap();
        let output = temp.0.join("out.jsonl");
        export(&db, "test", &output).unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), data.as_bytes());
    }
}
