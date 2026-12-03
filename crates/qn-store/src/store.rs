//! SQLite library: documents, pages (as blobs), key/value settings, and content-addressed assets.

use crate::{
    assets::{asset_name, parse_asset_name, sha256_hex},
    blob,
    error::{Error, Result, corrupt},
};
use qn_core::model::{Document, Fields, Library, Page};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const SCHEMA_VERSION: i32 = 1;
pub const DB_FILE: &str = "library.qndb";
pub const ASSET_DIR: &str = "assets";

const SCHEMA: &str = "
CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE docs (
    id TEXT PRIMARY KEY, ord INTEGER NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
    folder TEXT, fav INTEGER NOT NULL, trashed INTEGER NOT NULL, shared INTEGER NOT NULL,
    size TEXT NOT NULL, orient TEXT NOT NULL, created INTEGER NOT NULL, modified INTEGER NOT NULL,
    tags TEXT NOT NULL, bookmarks TEXT NOT NULL, extra TEXT NOT NULL, rev INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE pages (
    doc_id TEXT NOT NULL REFERENCES docs(id) ON DELETE CASCADE, id TEXT NOT NULL, ord INTEGER NOT NULL,
    template TEXT NOT NULL, color TEXT NOT NULL, extra TEXT NOT NULL, item_count INTEGER NOT NULL,
    blob BLOB NOT NULL, rev INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (doc_id, id)
) WITHOUT ROWID;
CREATE INDEX pages_order ON pages(doc_id, ord);
CREATE TABLE assets (hash TEXT PRIMARY KEY, kind TEXT NOT NULL, size INTEGER NOT NULL, ext TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE legacy_asset_alias (name TEXT PRIMARY KEY, hash TEXT NOT NULL) WITHOUT ROWID;
";

pub struct Store {
    conn: Connection,
    dir: PathBuf,
}

fn json_text(value: &impl serde::Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn parse_fields(text: &str) -> Result<Fields> {
    match serde_json::from_str(text)? {
        Value::Object(map) => Ok(map),
        _ => corrupt("expected a JSON object"),
    }
}

impl Store {
    /// Opens or creates a library folder holding `library.qndb` and `assets/`.
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir.join(ASSET_DIR))?;
        let conn = Connection::open(dir.join(DB_FILE))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match version {
            0 => {
                conn.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version={SCHEMA_VERSION}; COMMIT;"))?;
            }
            SCHEMA_VERSION => {}
            newer => return corrupt(format!("library schema {newer} is newer than this version of QNotes ({SCHEMA_VERSION})")),
        }
        Ok(Self { conn, dir: dir.to_path_buf() })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Runs `f` in one transaction. Nothing is visible to other readers until it commits.
    pub fn batch<R>(&mut self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let tx = self.conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    // ---- reading ----

    pub fn load_library(&self) -> Result<Library> {
        let mut library = Library::empty();
        let kv = |key: &str| -> Result<Option<Value>> {
            let text: Option<String> =
                self.conn.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0)).optional()?;
            text.map(|t| serde_json::from_str(&t).map_err(Error::from)).transpose()
        };
        if let Some(Value::Array(a)) = kv("folders")? {
            library.folders = a;
        }
        if let Some(Value::Array(a)) = kv("decks")? {
            library.decks = a;
        }
        if let Some(Value::Object(m)) = kv("settings")? {
            library.settings = m;
        }
        if let Some(Value::Object(m)) = kv("tools")? {
            library.tools = m;
        }
        if let Some(Value::Object(m)) = kv("extra")? {
            library.extra = m;
        }
        let mut docs = self.conn.prepare("SELECT id FROM docs ORDER BY ord")?;
        let ids: Vec<String> = docs.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        for id in ids {
            library.docs.push(self.read_doc(&id)?.ok_or_else(|| Error::Corrupt(format!("document {id} vanished")))?);
        }
        Ok(library)
    }

    pub fn read_doc(&self, id: &str) -> Result<Option<Document>> {
        let row = self
            .conn
            .query_row(
                "SELECT kind,title,folder,fav,trashed,shared,size,orient,created,modified,tags,bookmarks,extra FROM docs WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                    ))
                },
            )
            .optional()?;
        let Some((kind, title, folder, fav, trashed, shared, size, orient, created, modified, tags, bookmarks, extra)) = row
        else {
            return Ok(None);
        };
        let mut stmt =
            self.conn.prepare_cached("SELECT id,template,color,extra,blob FROM pages WHERE doc_id=?1 ORDER BY ord")?;
        let mut pages = Vec::new();
        let mut rows = stmt.query([id])?;
        while let Some(r) = rows.next()? {
            pages.push(Page {
                id: r.get(0)?,
                template: r.get(1)?,
                color: r.get(2)?,
                extra: parse_fields(&r.get::<_, String>(3)?)?,
                items: blob::decode(&r.get::<_, Vec<u8>>(4)?)?,
            });
        }
        Ok(Some(Document {
            id: id.to_owned(),
            kind,
            title,
            pages,
            folder,
            tags: serde_json::from_str(&tags)?,
            fav,
            trashed,
            shared,
            size,
            orient,
            created: created as u64,
            modified: modified as u64,
            bookmarks: serde_json::from_str(&bookmarks)?,
            extra: parse_fields(&extra)?,
        }))
    }

    pub fn read_page(&self, doc_id: &str, page_id: &str) -> Result<Option<Page>> {
        self.conn
            .query_row("SELECT id,template,color,extra,blob FROM pages WHERE doc_id=?1 AND id=?2", [doc_id, page_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Vec<u8>>(4)?))
            })
            .optional()?
            .map(|(id, template, color, extra, blob)| {
                Ok(Page { id, template, color, extra: parse_fields(&extra)?, items: blob::decode(&blob)? })
            })
            .transpose()
    }

    pub fn page_revision(&self, doc_id: &str, page_id: &str) -> Result<Option<i64>> {
        Ok(self.conn.query_row("SELECT rev FROM pages WHERE doc_id=?1 AND id=?2", [doc_id, page_id], |r| r.get(0)).optional()?)
    }

    // ---- writing (these open their own transaction) ----

    /// Replaces the whole library in one transaction.
    pub fn save_library(&mut self, library: &Library) -> Result<()> {
        self.batch(|c| {
            let existing: Vec<String> = c.prepare("SELECT id FROM docs")?.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            for id in existing.iter().filter(|id| !library.docs.iter().any(|d| &d.id == *id)) {
                delete_doc_tx(c, id)?;
            }
            for (ord, doc) in library.docs.iter().enumerate() {
                write_doc_tx(c, doc, ord)?;
            }
            write_kv_tx(c, "folders", &Value::Array(library.folders.clone()))?;
            write_kv_tx(c, "decks", &Value::Array(library.decks.clone()))?;
            write_kv_tx(c, "settings", &Value::Object(library.settings.clone()))?;
            write_kv_tx(c, "tools", &Value::Object(library.tools.clone()))?;
            write_kv_tx(c, "extra", &Value::Object(library.extra.clone()))
        })
    }

    pub fn write_doc(&mut self, doc: &Document, ord: usize) -> Result<()> {
        self.batch(|c| write_doc_tx(c, doc, ord))
    }

    pub fn write_page(&mut self, doc_id: &str, ord: usize, page: &Page) -> Result<()> {
        self.batch(|c| write_page_tx(c, doc_id, ord, page))
    }

    pub fn delete_doc(&mut self, id: &str) -> Result<()> {
        self.batch(|c| delete_doc_tx(c, id))
    }

    pub fn set_kv(&mut self, key: &str, value: &Value) -> Result<()> {
        self.batch(|c| write_kv_tx(c, key, value))
    }

    // ---- assets ----

    /// Stores `bytes` under their SHA-256. Writing the same bytes twice is a no-op. Returns the asset name.
    pub fn put_asset(&mut self, bytes: &[u8], kind: &str, ext: &str) -> Result<String> {
        let hash = sha256_hex(bytes);
        let name = asset_name(&hash, ext);
        if parse_asset_name(&name).is_none() {
            return corrupt(format!("invalid asset extension {ext:?}"));
        }
        let path = self.asset_path(&name).ok_or_else(|| Error::Corrupt("invalid asset name".into()))?;
        if fs::metadata(&path).ok().map(|m| m.len()) != Some(bytes.len() as u64) {
            let partial = path.with_extension(format!("{ext}.part"));
            fs::write(&partial, bytes)?;
            fs::rename(&partial, &path)?;
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO assets(hash,kind,size,ext) VALUES (?1,?2,?3,?4)",
            params![hash, kind, bytes.len() as i64, ext],
        )?;
        Ok(name)
    }

    pub fn add_alias(&mut self, legacy_name: &str, asset: &str) -> Result<()> {
        let Some((hash, _)) = parse_asset_name(asset) else { return corrupt("alias target is not an asset name") };
        self.conn.execute("INSERT OR REPLACE INTO legacy_asset_alias(name,hash) VALUES (?1,?2)", [legacy_name, hash])?;
        Ok(())
    }

    pub fn alias(&self, legacy_name: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT hash FROM legacy_asset_alias WHERE name=?1", [legacy_name], |r| r.get(0)).optional()?)
    }

    pub fn asset_path(&self, name: &str) -> Option<PathBuf> {
        let (hash, _) = parse_asset_name(name)?;
        Some(self.dir.join(ASSET_DIR).join(&hash[..2]).join(name)).inspect(|p| {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
        })
    }

    pub fn read_asset(&self, name: &str) -> Result<Vec<u8>> {
        let path = self.asset_path(name).ok_or_else(|| Error::Corrupt(format!("invalid asset name {name}")))?;
        Ok(fs::read(path)?)
    }

    pub fn asset_count(&self) -> Result<usize> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get::<_, i64>(0))? as usize)
    }

    pub fn has_asset(&self, name: &str) -> Result<bool> {
        let Some((hash, _)) = parse_asset_name(name) else { return Ok(false) };
        let known: Option<i64> = self.conn.query_row("SELECT 1 FROM assets WHERE hash=?1", [hash], |r| r.get(0)).optional()?;
        Ok(known.is_some() && self.asset_path(name).is_some_and(|p| p.is_file()))
    }

    /// `PRAGMA integrity_check`, for tests and diagnostics.
    pub fn integrity_check(&self) -> Result<String> {
        Ok(self.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?)
    }
}

pub(crate) fn write_doc_tx(c: &Connection, doc: &Document, ord: usize) -> Result<()> {
    c.prepare_cached(
        "INSERT INTO docs(id,ord,kind,title,folder,fav,trashed,shared,size,orient,created,modified,tags,bookmarks,extra,rev)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,0)
         ON CONFLICT(id) DO UPDATE SET ord=?2,kind=?3,title=?4,folder=?5,fav=?6,trashed=?7,shared=?8,size=?9,orient=?10,
            created=?11,modified=?12,tags=?13,bookmarks=?14,extra=?15,rev=rev+1",
    )?
    .execute(params![
        doc.id,
        ord as i64,
        doc.kind,
        doc.title,
        doc.folder,
        doc.fav,
        doc.trashed,
        doc.shared,
        doc.size,
        doc.orient,
        doc.created as i64,
        doc.modified as i64,
        json_text(&doc.tags)?,
        json_text(&doc.bookmarks)?,
        json_text(&doc.extra)?,
    ])?;
    for (i, page) in doc.pages.iter().enumerate() {
        write_page_tx(c, &doc.id, i, page)?;
    }
    let existing: Vec<String> =
        c.prepare_cached("SELECT id FROM pages WHERE doc_id=?1")?.query_map([&doc.id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
    for id in existing.iter().filter(|id| !doc.pages.iter().any(|p| &p.id == *id)) {
        c.execute("DELETE FROM pages WHERE doc_id=?1 AND id=?2", [&doc.id, id])?;
    }
    Ok(())
}

pub(crate) fn write_page_tx(c: &Connection, doc_id: &str, ord: usize, page: &Page) -> Result<()> {
    let blob = blob::encode(&page.items)?;
    c.prepare_cached(
        "INSERT INTO pages(doc_id,id,ord,template,color,extra,item_count,blob,rev) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)
         ON CONFLICT(doc_id,id) DO UPDATE SET ord=?3,template=?4,color=?5,extra=?6,item_count=?7,blob=?8,rev=rev+1",
    )?
    .execute(params![doc_id, page.id, ord as i64, page.template, page.color, json_text(&page.extra)?, page.items.len() as i64, blob])?;
    Ok(())
}

pub(crate) fn delete_doc_tx(c: &Connection, id: &str) -> Result<()> {
    c.execute("DELETE FROM docs WHERE id=?1", [id])?;
    Ok(())
}

pub(crate) fn write_kv_tx(c: &Connection, key: &str, value: &Value) -> Result<()> {
    c.execute("INSERT OR REPLACE INTO kv(key,value) VALUES (?1,?2)", params![key, json_text(value)?])?;
    Ok(())
}
