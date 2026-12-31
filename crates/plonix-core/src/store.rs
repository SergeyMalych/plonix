//! SQLite-backed project store: traffic, scope rules, evidence and findings.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, params_from_iter};

use crate::clientcert::StoredCert;
use crate::codec;
use crate::model::*;
use crate::query::Query;
use crate::replace::Rule as ReplaceRule;

/// Serialises changes to the saved users, so cookies a response sets are not
/// lost to a save that read the users a moment earlier.
static USERS: Mutex<()> = Mutex::new(());
use crate::exclude::Group;
use crate::scope::{Decision, Evidence, EvidenceKind, NewEvidence, Rule, ScopeRules, Suggestion};

/// Connection settings, applied every time a database is opened. They are
/// not part of the schema and cannot run inside a transaction.
const PRAGMAS: &str = "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;";

/// Indexes that only make queries faster. They are not part of the schema
/// version: any build reads a database with or without them, so they are
/// brought up to date every time a database is opened.
///
/// `exchanges_list` holds the columns Traffic filters and sorts on and the
/// Map's host list reads, so those queries never touch the rows themselves,
/// whose bodies make them large. It starts with `host`, so it replaces the
/// index on `host` alone.
const INDEXES: &str = "CREATE INDEX IF NOT EXISTS exchanges_list ON exchanges(host, ts, method, status, mime, source, path, resp_len, duration_ms); DROP INDEX IF EXISTS exchanges_host;";

/// One step of the database schema, moving it from `version - 1` to
/// `version`. A step runs in a transaction together with the version bump,
/// so it either completes or leaves the database as it was. Steps must be
/// idempotent: a database a crashed or older build left half-way still
/// migrates cleanly.
#[derive(Clone, Copy)]
pub struct Migration {
    pub version: i64,
    pub what: &'static str,
    pub run: fn(&rusqlite::Transaction) -> Result<()>,
}

/// Every schema change, oldest first. Append new steps at the end with the
/// next version number; never edit or reorder a step that has shipped.
pub const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, what: "traffic, scope, evidence, findings and view state", run: v1_initial },
    Migration { version: 2, what: "when findings were last edited", run: v2_finding_updated_at },
    Migration { version: 3, what: "how much of long bodies was kept, WebSocket messages and the HTTP version", run: v3_proxy_transport },
    Migration { version: 4, what: "requests and responses edited in Intercept, with their originals", run: v4_intercept_edits },
    Migration { version: 5, what: "match-and-replace rules, and which rules changed an exchange", run: v5_replace_rules },
    Migration { version: 6, what: "client certificates for upstream servers, and which one an exchange used", run: v6_client_certs },
    Migration { version: 7, what: "what program extensions found in each exchange", run: v7_extension_hits },
    Migration { version: 8, what: "scope evidence that came from a tool, not an exchange", run: v8_evidence_without_exchange },
    Migration { version: 9, what: "plain header rules, where each rule applies and its condition", run: v9_rule_kinds },
    Migration { version: 10, what: "the IP address of the server each exchange went to", run: v10_server_ip },
    Migration { version: 11, what: "endpoints extensions found in captured scripts", run: v11_script_endpoints },
];

/// The schema version this build reads and writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS[MIGRATIONS.len() - 1].version;

/// Version 1 is the schema from before databases were versioned. Every
/// statement is `IF NOT EXISTS`, so a database from that time, which has the
/// tables but `user_version` 0, is taken up as version 1 with its data as is.
fn v1_initial(tx: &rusqlite::Transaction) -> Result<()> {
    tx.execute_batch(V1_SCHEMA)?;
    Ok(())
}

/// Findings can be edited: record when, starting from their creation time.
fn v2_finding_updated_at(tx: &rusqlite::Transaction) -> Result<()> {
    if !has_column(tx, "findings", "updated_at")? {
        tx.execute_batch("ALTER TABLE findings ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0")?;
    }
    tx.execute_batch("UPDATE findings SET updated_at = created_at WHERE updated_at = 0")?;
    Ok(())
}

/// Bodies longer than the recording limit are kept in part (see proxy.rs):
/// whether each body was cut, and its full size. WebSocket messages are
/// stored against the handshake exchange that opened their connection. Each
/// exchange notes the HTTP version spoken with the server.
fn v3_proxy_transport(tx: &rusqlite::Transaction) -> Result<()> {
    let columns = [
        ("exchanges", "req_truncated", "INTEGER NOT NULL DEFAULT 0"),
        ("exchanges", "req_size", "INTEGER"),
        ("exchanges", "resp_truncated", "INTEGER NOT NULL DEFAULT 0"),
        ("exchanges", "resp_size", "INTEGER"),
        // HTTP/1.1 or HTTP/2.
        ("exchanges", "http_version", "TEXT NOT NULL DEFAULT ''"),
    ];
    for (table, column, decl) in columns {
        if !has_column(tx, table, column)? {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS ws_messages (
            id INTEGER PRIMARY KEY,
            exchange_id INTEGER NOT NULL,
            ts INTEGER NOT NULL,
            direction TEXT NOT NULL,
            opcode TEXT NOT NULL,
            payload BLOB NOT NULL,
            size INTEGER NOT NULL,
            truncated INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ws_messages_exchange ON ws_messages(exchange_id, id);",
    )?;
    Ok(())
}

/// Requests and responses can be edited in flight (see intercept.rs): mark
/// such exchanges and keep what arrived before the edit.
fn v4_intercept_edits(tx: &rusqlite::Transaction) -> Result<()> {
    let columns = [("edited", "INTEGER NOT NULL DEFAULT 0"), ("original_request", "TEXT"), ("original_response", "TEXT")];
    for (column, decl) in columns {
        if !has_column(tx, "exchanges", column)? {
            tx.execute_batch(&format!("ALTER TABLE exchanges ADD COLUMN {column} {decl}"))?;
        }
    }
    Ok(())
}

/// Match-and-replace rules (see replace.rs), and the rules that changed
/// each exchange.
fn v5_replace_rules(tx: &rusqlite::Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS replace_rules (
            id INTEGER PRIMARY KEY,
            target TEXT NOT NULL,
            pattern TEXT NOT NULL,
            replacement TEXT NOT NULL DEFAULT '',
            regex INTEGER NOT NULL DEFAULT 0,
            enabled INTEGER NOT NULL DEFAULT 1,
            in_scope_only INTEGER NOT NULL DEFAULT 0,
            note TEXT NOT NULL DEFAULT ''
        );",
    )?;
    if !has_column(tx, "exchanges", "replaced")? {
        tx.execute_batch("ALTER TABLE exchanges ADD COLUMN replaced TEXT")?;
    }
    Ok(())
}

/// Rules gain a kind (add, change or remove a header, or replace text),
/// where they apply (browser, Bench, Scans) and an optional condition.
/// Existing rules keep working as they did: text rules on browser traffic.
fn v9_rule_kinds(tx: &rusqlite::Transaction) -> Result<()> {
    let columns = [
        ("kind", "TEXT NOT NULL DEFAULT 'replace'"),
        ("browser", "INTEGER NOT NULL DEFAULT 1"),
        ("bench", "INTEGER NOT NULL DEFAULT 0"),
        ("scans", "INTEGER NOT NULL DEFAULT 0"),
        ("cond", "TEXT NOT NULL DEFAULT ''"),
    ];
    for (name, def) in columns {
        if !has_column(tx, "replace_rules", name)? {
            tx.execute_batch(&format!("ALTER TABLE replace_rules ADD COLUMN {name} {def}"))?;
        }
    }
    Ok(())
}

/// The server address each exchange connected to (the Traffic IP column).
/// Older exchanges have none.
fn v10_server_ip(tx: &rusqlite::Transaction) -> Result<()> {
    if !has_column(tx, "exchanges", "server_ip")? {
        tx.execute_batch("ALTER TABLE exchanges ADD COLUMN server_ip TEXT")?;
    }
    Ok(())
}

/// Endpoints an extension found in a captured script (see
/// `Engine::store_script_endpoints`), by the host they belong to, so the Map
/// can list them next to the ones traffic has visited.
fn v11_script_endpoints(tx: &rusqlite::Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS script_endpoints (
            host TEXT NOT NULL,
            endpoint TEXT NOT NULL,
            exchange_id INTEGER NOT NULL,
            extension TEXT NOT NULL,
            PRIMARY KEY (host, endpoint, exchange_id)
        );
        CREATE INDEX IF NOT EXISTS script_endpoints_by_exchange ON script_endpoints (exchange_id);",
    )?;
    Ok(())
}

/// Client certificates the engine presents to servers that ask for one (see
/// clientcert.rs), and the certificate each exchange used.
fn v6_client_certs(tx: &rusqlite::Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS client_certs (
            id INTEGER PRIMARY KEY,
            host TEXT NOT NULL,
            cert_pem TEXT NOT NULL,
            key_pem TEXT NOT NULL,
            note TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL
        );",
    )?;
    if !has_column(tx, "exchanges", "client_cert")? {
        tx.execute_batch("ALTER TABLE exchanges ADD COLUMN client_cert TEXT")?;
    }
    Ok(())
}

/// What a program extension found in each exchange it scanned (see
/// program.rs), as JSON. A row with an empty list means scanned, nothing found.
fn v7_extension_hits(tx: &rusqlite::Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS extension_hits (
            exchange_id INTEGER NOT NULL,
            extension TEXT NOT NULL,
            version TEXT NOT NULL,
            hits TEXT NOT NULL,
            PRIMARY KEY (exchange_id, extension)
        );",
    )?;
    Ok(())
}

/// Evidence for a scope suggestion used to always come from a captured
/// exchange. Enumeration tools (see program.rs) suggest subdomains with no
/// originating exchange, so `exchange_id` becomes nullable. SQLite cannot
/// drop a NOT NULL constraint in place, so the table is rebuilt.
fn v8_evidence_without_exchange(tx: &rusqlite::Transaction) -> Result<()> {
    // Already nullable (fresh database on the new schema): nothing to do.
    let not_null: bool = tx
        .query_row("SELECT \"notnull\" FROM pragma_table_info('evidence') WHERE name = 'exchange_id'", [], |r| r.get(0))
        .optional()?
        .unwrap_or(0i64)
        == 1;
    if !not_null {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE evidence_new (
            domain TEXT NOT NULL,
            kind TEXT NOT NULL,
            via TEXT NOT NULL,
            detail TEXT NOT NULL,
            exchange_id INTEGER,
            count INTEGER NOT NULL,
            first_seen INTEGER NOT NULL,
            last_seen INTEGER NOT NULL,
            PRIMARY KEY (domain, kind, via)
        );
        INSERT INTO evidence_new SELECT domain, kind, via, detail, exchange_id, count, first_seen, last_seen FROM evidence;
        DROP TABLE evidence;
        ALTER TABLE evidence_new RENAME TO evidence;",
    )?;
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
    Ok(names.iter().any(|n| n == column))
}

const V1_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS exchanges (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    scheme TEXT NOT NULL,
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    method TEXT NOT NULL,
    path TEXT NOT NULL,
    query TEXT NOT NULL,
    req_headers TEXT NOT NULL,
    req_body BLOB NOT NULL,
    status INTEGER,
    resp_headers TEXT NOT NULL,
    resp_body BLOB NOT NULL,
    resp_len INTEGER NOT NULL,
    mime TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    error TEXT,
    tls_sans TEXT NOT NULL,
    source TEXT NOT NULL,
    initiator TEXT
);
CREATE INDEX IF NOT EXISTS exchanges_host ON exchanges(host);
CREATE INDEX IF NOT EXISTS exchanges_ts ON exchanges(ts);
CREATE VIRTUAL TABLE IF NOT EXISTS exchanges_fts USING fts5(url, req, resp, tokenize = 'trigram case_sensitive 0');
CREATE TABLE IF NOT EXISTS scope_rules (
    pattern TEXT PRIMARY KEY,
    include_subdomains INTEGER NOT NULL,
    decision TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    note TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS session_tokens (
    hash TEXT PRIMARY KEY,
    host TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS evidence (
    domain TEXT NOT NULL,
    kind TEXT NOT NULL,
    via TEXT NOT NULL,
    detail TEXT NOT NULL,
    exchange_id INTEGER,
    count INTEGER NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    PRIMARY KEY (domain, kind, via)
);
CREATE TABLE IF NOT EXISTS findings (
    id INTEGER PRIMARY KEY,
    created_at INTEGER NOT NULL,
    title TEXT NOT NULL,
    severity TEXT NOT NULL,
    status TEXT NOT NULL,
    description TEXT NOT NULL,
    exchange_ids TEXT NOT NULL,
    created_by TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS view_state (
    view TEXT PRIMARY KEY,
    state TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS exclude_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    domains TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
"#;

pub struct Store {
    conn: Mutex<Connection>,
    /// A second connection that records captured traffic. Indexing a big
    /// body for search takes about a second per MB; on its own connection
    /// that write leaves `conn` free, so the proxy, the window and agents
    /// keep reading while it runs. None for an in-memory store.
    recorder: Option<Mutex<Connection>>,
}

/// Captured traffic holds cookies, tokens and client-certificate keys: only
/// the user may read it. Creates the file if needed, and tightens an existing
/// one (older versions left it readable by other users of the computer).
fn make_private(path: &Path, create: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if create && !path.exists() {
            let _ = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path);
        }
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = (path, create);
}

const SUMMARY_COLS: &str = "e.id, e.ts, e.method, e.scheme, e.host, e.port, e.path, e.query, e.status, e.mime, e.resp_len, e.duration_ms, e.source, e.edited, e.replaced IS NOT NULL, e.server_ip";

/// The ORDER BY for a Traffic column sort (see [`Store::search_sorted`]).
/// Only known columns map to SQL, so the value is never spliced in raw.
fn sort_clause(sort: Option<&str>) -> String {
    let Some(sort) = sort.map(str::trim).filter(|s| !s.is_empty()) else { return "e.id DESC".into() };
    let (key, dir) = match sort.strip_prefix('-') {
        Some(k) => (k, "DESC"),
        None => (sort, "ASC"),
    };
    let col = match key {
        "n" | "id" => return format!("e.id {dir}"),
        "method" => "e.method",
        "host" => "e.host",
        "path" => "e.path",
        "status" => "e.status",
        "type" | "mime" => "e.mime",
        "size" => "e.resp_len",
        "ms" | "duration" => "e.duration_ms",
        "time" | "ts" => "e.ts",
        "ip" => "e.server_ip",
        _ => return "e.id DESC".into(),
    };
    // Rows with no value (no response yet) go last either way.
    format!("{col} IS NULL, {col} {dir}, e.id DESC")
}

/// The columns [`row_to_exchange`] reads, in order.
const EXCHANGE_COLS: &str = "id, ts, scheme, host, port, method, path, query, req_headers, req_body, status, resp_headers,
    resp_body, duration_ms, error, tls_sans, source, initiator, req_truncated, req_size, resp_truncated, resp_size, http_version,
    edited, original_request, original_response, replaced, client_cert, server_ip";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        make_private(path, true);
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut store = Self::init(conn)?;
        let recorder = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        recorder.busy_timeout(std::time::Duration::from_secs(5))?;
        recorder.execute_batch(PRAGMAS)?;
        store.recorder = Some(Mutex::new(recorder));
        // SQLite gives its -wal and -shm files the database's mode, but ones
        // left by an older version may still be readable by others.
        for ext in ["-wal", "-shm"] {
            let mut side = path.as_os_str().to_owned();
            side.push(ext);
            make_private(Path::new(&side), false);
        }
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(PRAGMAS)?;
        migrate(&mut conn, MIGRATIONS)?;
        conn.execute_batch(INDEXES)?;
        Ok(Self { conn: Mutex::new(conn), recorder: None })
    }

    /// The schema version of the open database.
    pub fn schema_version(&self) -> Result<i64> {
        Ok(schema_version(&self.conn.lock().unwrap())?)
    }

    // ---- traffic ---------------------------------------------------------

    pub fn insert_exchange(&self, ex: &Exchange) -> Result<i64> {
        Ok(self.insert_exchanges(std::slice::from_ref(ex))?[0])
    }

    /// Stores several exchanges in one transaction and returns their ids, in
    /// order. The search index is much faster to fill in batches than one
    /// exchange per transaction, so the recorder drains its queue this way.
    pub fn insert_exchanges(&self, exchanges: &[Exchange]) -> Result<Vec<i64>> {
        let mut conn = self.recorder.as_ref().unwrap_or(&self.conn).lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut ids = Vec::with_capacity(exchanges.len());
        for ex in exchanges {
            ids.push(insert_one(&tx, ex)?);
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn get_exchange(&self, id: i64) -> Result<Option<Exchange>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {EXCHANGE_COLS} FROM exchanges WHERE id = ?1"),
            [id],
            row_to_exchange,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Exchanges with id greater than `after`, in id order, for rescans.
    pub fn exchanges_after(&self, after: i64, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {EXCHANGE_COLS} FROM exchanges WHERE id > ?1 ORDER BY id LIMIT ?2"))?;
        let rows = stmt.query_map(params![after, limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Scripts that loaded (a 2xx JavaScript response), as (id, host, path),
    /// newest first.
    pub fn script_responses(&self, limit: usize) -> Result<Vec<(i64, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT id, host, path FROM exchanges
             WHERE status BETWEEN 200 AND 299 AND (mime LIKE '%javascript%' OR mime LIKE '%ecmascript%' OR path LIKE '%.js' OR path LIKE '%.mjs')
             ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// The most recent exchanges, newest first.
    pub fn recent_exchanges(&self, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {EXCHANGE_COLS} FROM exchanges ORDER BY id DESC LIMIT ?1"))?;
        let rows = stmt.query_map(params![limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// A host's most recent exchanges, newest first.
    pub fn exchanges_for_host(&self, host: &str, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {EXCHANGE_COLS} FROM exchanges WHERE host = ?1 ORDER BY id DESC LIMIT ?2"))?;
        let rows = stmt.query_map(params![host.to_ascii_lowercase(), limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Id and time of a host's most recent exchanges, newest first.
    pub fn exchange_keys_for_host(&self, host: &str, limit: usize) -> Result<Vec<(i64, i64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT id, ts FROM exchanges WHERE host = ?1 ORDER BY id DESC LIMIT ?2")?;
        let rows = stmt.query_map(params![host.to_ascii_lowercase(), limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// A host's recent responses that may be an API description, by path,
    /// newest first.
    pub fn spec_candidates(&self, host: &str, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {EXCHANGE_COLS} FROM exchanges WHERE host = ?1 AND status BETWEEN 200 AND 299 AND (lower(path) LIKE '%openapi%' \
             OR lower(path) LIKE '%swagger%' OR lower(path) LIKE '%api-docs%' OR lower(path) LIKE '%.json' OR lower(path) LIKE '%spec%' \
             OR lower(path) LIKE '%/docs%' OR lower(path) LIKE '%schema%') ORDER BY id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![host.to_ascii_lowercase(), limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Requests that may be GraphQL, newest first: by path, by content type,
    /// or a body or query string that names a query. [`crate::graphql`]
    /// decides which really are.
    pub fn graphql_candidates(&self, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {EXCHANGE_COLS} FROM exchanges WHERE lower(path) LIKE '%graphql%' OR lower(path) LIKE '%/gql%' \
             OR lower(req_headers) LIKE '%application/graphql%' \
             OR instr(req_body, CAST('\"query\"' AS BLOB)) > 0 OR instr(req_body, CAST('persistedQuery' AS BLOB)) > 0 \
             OR query LIKE 'query=%' OR query LIKE '%&query=%' ORDER BY id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Whether a request after `after` went to a GraphQL-looking path, and
    /// the newest id looked at. Cheap enough to ask on every status poll.
    pub fn graphql_path_after(&self, after: i64) -> Result<(bool, i64)> {
        let conn = self.conn.lock().unwrap();
        let max: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM exchanges", [], |r| r.get(0))?;
        if max <= after {
            return Ok((false, max));
        }
        let found: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM exchanges WHERE id > ?1 AND (lower(path) LIKE '%graphql%' OR lower(path) LIKE '%/gql%'))",
            [after],
            |r| r.get(0),
        )?;
        Ok((found, max))
    }

    /// The newest requests that may carry a SAML message, in the query
    /// string or the body. [`crate::saml::find`] tells which really do.
    pub fn saml_candidates(&self, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {EXCHANGE_COLS} FROM exchanges WHERE query LIKE '%SAMLRe%' OR instr(req_body, CAST('SAMLRe' AS BLOB)) > 0 ORDER BY id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Whether a request after `after` carried a SAML parameter, and the
    /// newest id looked at. Cheap enough to ask on every status poll.
    pub fn saml_after(&self, after: i64) -> Result<(bool, i64)> {
        let conn = self.conn.lock().unwrap();
        let max: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM exchanges", [], |r| r.get(0))?;
        if max <= after {
            return Ok((false, max));
        }
        let found: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM exchanges WHERE id > ?1 AND (query LIKE '%SAMLRe%' OR instr(req_body, CAST('SAMLRe' AS BLOB)) > 0))",
            [after],
            |r| r.get(0),
        )?;
        Ok((found, max))
    }

    /// Requests that may carry a JSON web token, newest first.
    pub fn token_candidates(&self, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {EXCHANGE_COLS} FROM exchanges WHERE instr(req_headers, 'eyJ') > 0 OR instr(query, 'eyJ') > 0 OR instr(req_body, CAST('eyJ' AS BLOB)) > 0 ORDER BY id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Whether a request after `after` may carry a token, and the newest id
    /// looked at. Cheap enough to ask on every status poll.
    pub fn tokens_after(&self, after: i64) -> Result<(bool, i64)> {
        let conn = self.conn.lock().unwrap();
        let max: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM exchanges", [], |r| r.get(0))?;
        if max <= after {
            return Ok((false, max));
        }
        let found: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM exchanges WHERE id > ?1 AND instr(req_headers, 'eyJ') > 0)", [after], |r| r.get(0))?;
        Ok((found, max))
    }

    /// Responses that may publish a public key: a key set, a certs or
    /// well-known path, or PEM text. Newest first.
    pub fn public_key_candidates(&self, limit: usize) -> Result<Vec<Exchange>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {EXCHANGE_COLS} FROM exchanges WHERE lower(path) LIKE '%jwks%' OR lower(path) LIKE '%/certs%' OR lower(path) LIKE '%/.well-known/%' \
             OR instr(resp_body, CAST('\"kty\"' AS BLOB)) > 0 OR instr(resp_body, CAST('BEGIN PUBLIC KEY' AS BLOB)) > 0 ORDER BY id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit as i64], row_to_exchange)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Stores WebSocket messages, in the order given.
    pub fn insert_ws_messages(&self, messages: &[WsMessage]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for m in messages {
            tx.execute(
                "INSERT INTO ws_messages (exchange_id, ts, direction, opcode, payload, size, truncated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![m.exchange_id, m.ts, m.direction, m.opcode, m.payload, m.size, m.truncated],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// One connection's WebSocket messages in the order they were sent, and how many there are in all.
    pub fn ws_messages(&self, exchange_id: i64, limit: usize, offset: usize) -> Result<(Vec<WsMessage>, i64)> {
        let conn = self.conn.lock().unwrap();
        let total = conn.query_row("SELECT count(*) FROM ws_messages WHERE exchange_id = ?1", [exchange_id], |r| r.get(0))?;
        let mut stmt = conn.prepare(
            "SELECT id, exchange_id, ts, direction, opcode, payload, size, truncated FROM ws_messages
             WHERE exchange_id = ?1 ORDER BY id LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![exchange_id, limit as i64, offset as i64], |r| {
            Ok(WsMessage {
                id: r.get(0)?,
                exchange_id: r.get(1)?,
                ts: r.get(2)?,
                direction: r.get(3)?,
                opcode: r.get(4)?,
                payload: r.get(5)?,
                size: r.get(6)?,
                truncated: r.get(7)?,
            })
        })?;
        Ok((rows.collect::<Result<_, _>>()?, total))
    }

    pub fn count(&self) -> Result<i64> {
        Ok(self.conn.lock().unwrap().query_row("SELECT count(*) FROM exchanges", [], |r| r.get(0))?)
    }

    /// The newest exchange id, 0 when nothing is captured yet.
    pub fn max_id(&self) -> Result<i64> {
        Ok(self.conn.lock().unwrap().query_row("SELECT coalesce(max(id), 0) FROM exchanges", [], |r| r.get(0))?)
    }

    pub fn distinct_hosts(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT DISTINCT host FROM exchanges")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Searches traffic, newest first. Returns the page and the total match count.
    pub fn search(&self, query: &Query, rules: &ScopeRules, limit: usize, offset: usize) -> Result<(Vec<ExchangeSummary>, i64)> {
        self.search_sorted(query, rules, None, limit, offset)
    }

    /// Like [`Store::search`], ordered by a Traffic column instead: `status`
    /// sorts ascending, `-status` descending, ties newest first. Unknown
    /// columns fall back to newest first.
    pub fn search_sorted(&self, query: &Query, rules: &ScopeRules, sort: Option<&str>, limit: usize, offset: usize) -> Result<(Vec<ExchangeSummary>, i64)> {
        let order = sort_clause(sort);
        let scope_hosts: Vec<String> = self.distinct_hosts()?.into_iter().filter(|h| rules.in_scope(h)).collect();
        let (clause, mut params) = query.to_sql(&scope_hosts);
        let conn = self.conn.lock().unwrap();
        let total: i64 = conn.query_row(
            &format!("SELECT count(*) FROM exchanges e WHERE {clause}"),
            params_from_iter(params.iter()),
            |r| r.get(0),
        )?;
        params.push((limit as i64).into());
        params.push((offset as i64).into());
        let mut stmt = conn.prepare(&format!(
            "SELECT {SUMMARY_COLS} FROM exchanges e WHERE {clause} ORDER BY {order} LIMIT ? OFFSET ?"
        ))?;
        let rows = stmt.query_map(params_from_iter(params.iter()), |r| {
            let host: String = r.get(4)?;
            Ok(ExchangeSummary {
                id: r.get(0)?,
                ts: r.get(1)?,
                method: r.get(2)?,
                scheme: r.get(3)?,
                in_scope: rules.in_scope(&host),
                host,
                port: r.get(5)?,
                path: r.get(6)?,
                query: r.get(7)?,
                status: r.get(8)?,
                mime: r.get(9)?,
                resp_len: r.get(10)?,
                duration_ms: r.get(11)?,
                source: r.get(12)?,
                edited: r.get(13)?,
                replaced: r.get(14)?,
                server_ip: r.get(15)?,
            })
        })?;
        Ok((rows.collect::<Result<_, _>>()?, total))
    }

    /// Ids of every exchange matching `query`, oldest first (for exports).
    pub fn search_ids(&self, query: &Query, rules: &ScopeRules) -> Result<Vec<i64>> {
        let scope_hosts: Vec<String> = self.distinct_hosts()?.into_iter().filter(|h| rules.in_scope(h)).collect();
        let (clause, params) = query.to_sql(&scope_hosts);
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT e.id FROM exchanges e WHERE {clause} ORDER BY e.id"))?;
        let rows = stmt.query_map(params_from_iter(params.iter()), |r| r.get(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Whether an exchange like `ex` is stored already: same time, method,
    /// URL and status. A HAR file imported twice adds nothing the second time.
    pub fn has_same_exchange(&self, ex: &Exchange) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let found = conn
            .query_row(
                "SELECT 1 FROM exchanges WHERE ts = ?1 AND method = ?2 AND scheme = ?3 AND host = ?4 AND port = ?5 AND path = ?6 AND query = ?7
                 AND status IS ?8 LIMIT 1",
                params![ex.ts, ex.method, ex.scheme, ex.host.to_ascii_lowercase(), ex.port, ex.path, ex.query, ex.status],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn hosts(&self, rules: &ScopeRules) -> Result<Vec<HostSummary>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT host, count(*), min(ts), max(ts) FROM exchanges GROUP BY host ORDER BY count(*) DESC")?;
        let rows = stmt.query_map([], |r| {
            let host: String = r.get(0)?;
            Ok(HostSummary { scope: rules.decide(&host), host, requests: r.get(1)?, first_seen: r.get(2)?, last_seen: r.get(3)? })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Counts over recent traffic that filter suggestions are built from.
    pub fn facets(&self, rules: &ScopeRules) -> Result<Facets> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT host, method, status, mime, source, path FROM exchanges ORDER BY id DESC LIMIT ?1")?;
        let mut rows = stmt.query([Facets::SAMPLE as i64])?;
        let mut f = Facets::default();
        let (mut methods, mut statuses, mut kinds, mut hosts, mut paths, mut other_hosts) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut scope_cache: BTreeMap<String, bool> = BTreeMap::new();
        while let Some(r) = rows.next()? {
            let host: String = r.get(0)?;
            let method: String = r.get(1)?;
            let status: Option<u16> = r.get(2)?;
            let mime: String = r.get(3)?;
            let source: String = r.get(4)?;
            let path: String = r.get(5)?;
            f.sampled += 1;
            let in_scope = *scope_cache.entry(host.clone()).or_insert_with(|| rules.in_scope(&host));
            *methods.entry(method).or_insert(0) += 1;
            let class = match status {
                Some(s) if (100..600).contains(&s) => format!("{}xx", s / 100),
                Some(_) => "other".into(),
                None => "none".into(),
            };
            *statuses.entry(class).or_insert(0) += 1;
            if let Some(kind) = mime_kind(&mime) {
                *kinds.entry(kind).or_insert(0) += 1;
            }
            if source == "replay" {
                f.replays += 1;
            }
            if source == "scan" {
                f.scans += 1;
            }
            if in_scope {
                f.in_scope += 1;
                if let Some(seg) = first_segment(&path) {
                    *paths.entry(seg).or_insert(0) += 1;
                }
                *hosts.entry(host).or_insert(0) += 1;
            } else {
                f.out_of_scope += 1;
                *other_hosts.entry(host).or_insert(0) += 1;
            }
        }
        f.methods = ranked(methods);
        f.statuses = ranked(statuses);
        f.kinds = ranked(kinds);
        f.hosts = ranked(hosts);
        f.paths = ranked(paths);
        f.other_hosts = ranked(other_hosts);
        f.other_hosts.truncate(20);
        Ok(f)
    }

    // ---- saved users ------------------------------------------------------

    /// The saved users for this project, in the order the person arranged
    /// them. Stored in the project database next to everything else it holds.
    pub fn saved_users(&self) -> Result<Vec<crate::users::SavedUser>> {
        let Some(v) = self.view_state("users")? else { return Ok(vec![]) };
        let mut users: Vec<crate::users::SavedUser> = v.get("users").and_then(|u| serde_json::from_value(u.clone()).ok()).unwrap_or_default();
        users.iter_mut().for_each(|u| u.fold_cookie_header());
        Ok(users)
    }

    /// Replaces the saved users. The caller validates them with
    /// [`crate::users::check`] first.
    pub fn set_saved_users(&self, users: &[crate::users::SavedUser]) -> Result<()> {
        let _jar = USERS.lock().unwrap();
        self.set_view_state("users", &serde_json::json!({ "users": users }))
    }

    /// The saved user the person is acting as, if any: browser traffic to
    /// in-scope hosts, new Bench tabs and Scans are sent as this user.
    pub fn acting_user(&self) -> Result<Option<crate::users::SavedUser>> {
        let Some(id) = self.view_state("acting_user")?.and_then(|v| v.get("id").and_then(|i| i.as_str()).map(String::from)) else {
            return Ok(None);
        };
        Ok(self.saved_users()?.into_iter().find(|u| u.id == id))
    }

    pub fn set_acting_user(&self, id: Option<&str>) -> Result<()> {
        self.set_view_state("acting_user", &serde_json::json!({ "id": id }))
    }

    /// Updates one saved user under the same lock that keeps its cookies
    /// fresh, so a session found in traffic is never lost to a cookie the
    /// server set meanwhile. Nothing is saved when `f` turns the change down.
    pub fn update_saved_users<T, E>(&self, f: impl FnOnce(&mut Vec<crate::users::SavedUser>) -> Result<std::result::Result<T, E>>) -> Result<std::result::Result<T, E>> {
        let _jar = USERS.lock().unwrap();
        let mut users = self.saved_users()?;
        let out = f(&mut users)?;
        if out.is_ok() {
            self.set_view_state("users", &serde_json::json!({ "users": users }))?;
        }
        Ok(out)
    }

    /// Takes the cookies a server set, in answer to a request sent to `host`
    /// as saved user `id`, into that user. Does nothing for a user that is
    /// gone or does not keep its cookies fresh.
    pub fn absorb_cookies(&self, id: &str, host: &str, resp_headers: &[(String, String)]) -> Result<()> {
        if !resp_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("set-cookie")) {
            return Ok(());
        }
        let _jar = USERS.lock().unwrap();
        let mut users = self.saved_users()?;
        let Some(u) = users.iter_mut().find(|u| u.id == id && u.keep_fresh) else { return Ok(()) };
        if u.absorb(host, resp_headers, crate::users::now_secs()) {
            self.set_view_state("users", &serde_json::json!({ "users": users }))?;
        }
        Ok(())
    }

    /// Takes the session a saved user's own browser window sent to `host`
    /// into that user (see [`crate::users::SavedUser::learn_sent`]). Does
    /// nothing for a user that is gone or does not keep its cookies fresh.
    pub fn learn_sent(&self, id: &str, host: &str, path: &str, sent: &[(String, String)]) -> Result<()> {
        let _jar = USERS.lock().unwrap();
        let mut users = self.saved_users()?;
        let Some(u) = users.iter_mut().find(|u| u.id == id && u.keep_fresh) else { return Ok(()) };
        if u.learn_sent(host, path, sent, crate::users::now_secs()) {
            self.set_view_state("users", &serde_json::json!({ "users": users }))?;
        }
        Ok(())
    }

    // ---- saved view state -------------------------------------------------

    /// Saved UI state of a view (e.g. its active filters), as JSON.
    pub fn view_state(&self, view: &str) -> Result<Option<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> =
            conn.query_row("SELECT state FROM view_state WHERE view = ?1", [view], |r| r.get(0)).optional()?;
        Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
    }

    pub fn set_view_state(&self, view: &str, state: &serde_json::Value) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO view_state (view, state) VALUES (?1, ?2) ON CONFLICT(view) DO UPDATE SET state = excluded.state",
            params![view, serde_json::to_string(state)?],
        )?;
        Ok(())
    }

    /// Endpoints seen on a host, with numeric/UUID path segments folded into `{id}`.
    ///
    /// Every request to the host counts, however many there are: a long Run or
    /// scan must not push older endpoints off the map. Paths, methods, statuses
    /// and query names come from every request; header and body parameter
    /// names from the newest few of each endpoint, which keeps this quick on
    /// large projects.
    pub fn endpoints(&self, host: &str) -> Result<Vec<Endpoint>> {
        const BODY_SAMPLES: usize = 20;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, method, path, query, status FROM exchanges WHERE host = ?1 ORDER BY id DESC")?;
        let mut map: BTreeMap<(String, String), (Endpoint, BTreeSet<u16>, BTreeSet<String>, Vec<i64>)> = BTreeMap::new();
        let mut rows = stmt.query([host.to_ascii_lowercase()])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let method: String = r.get(1)?;
            let path = fold_path(&r.get::<_, String>(2)?);
            let query: String = r.get(3)?;
            let status: Option<u16> = r.get(4)?;
            let entry = map.entry((path.clone(), method.clone())).or_insert_with(|| {
                (
                    Endpoint { method, path, requests: 0, statuses: vec![], params: vec![], sample_id: id },
                    BTreeSet::new(),
                    BTreeSet::new(),
                    Vec::new(),
                )
            });
            entry.0.requests += 1;
            entry.1.extend(status);
            entry.2.extend(param_names(&query, &Headers::new(), &[]));
            if entry.3.len() < BODY_SAMPLES {
                entry.3.push(id);
            }
        }
        drop(rows);
        let mut body = conn.prepare_cached("SELECT req_headers, req_body FROM exchanges WHERE id = ?1")?;
        for (_, (_, _, params, ids)) in map.iter_mut() {
            for id in ids.iter() {
                let mut rows = body.query([id])?;
                if let Some(r) = rows.next()? {
                    let headers: Headers = serde_json::from_str(&r.get::<_, String>(0)?).unwrap_or_default();
                    let b: Vec<u8> = r.get(1)?;
                    params.extend(param_names("", &headers, &b));
                }
            }
        }
        Ok(map
            .into_values()
            .map(|(mut e, statuses, params, _)| {
                e.statuses = statuses.into_iter().collect();
                e.params = params.into_iter().collect();
                e
            })
            .collect())
    }

    // ---- scope -----------------------------------------------------------

    pub fn rules(&self) -> Result<ScopeRules> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT pattern, include_subdomains, decision, created_at, note FROM scope_rules ORDER BY created_at")?;
        let rows = stmt.query_map([], |r| {
            Ok(Rule {
                pattern: r.get(0)?,
                include_subdomains: r.get(1)?,
                decision: Decision::parse(&r.get::<_, String>(2)?),
                created_at: r.get(3)?,
                note: r.get(4)?,
            })
        })?;
        Ok(ScopeRules { rules: rows.collect::<Result<_, _>>()? })
    }

    pub fn put_rule(&self, rule: &Rule) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO scope_rules (pattern, include_subdomains, decision, created_at, note) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(pattern) DO UPDATE SET include_subdomains = ?2, decision = ?3, note = ?5",
            params![rule.pattern, rule.include_subdomains, rule.decision.as_str(), rule.created_at, rule.note],
        )?;
        Ok(())
    }

    pub fn delete_rule(&self, pattern: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM scope_rules WHERE pattern = ?1", [pattern])? > 0)
    }

    /// Inserts or updates several scope rules in one transaction.
    pub fn put_rules(&self, rules: &[Rule]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for rule in rules {
            tx.execute(
                "INSERT INTO scope_rules (pattern, include_subdomains, decision, created_at, note) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(pattern) DO UPDATE SET include_subdomains = ?2, decision = ?3, note = ?5",
                params![rule.pattern, rule.include_subdomains, rule.decision.as_str(), rule.created_at, rule.note],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes the exclusion rule for one host (a rule an exclusion group owns),
    /// leaving any manually added rule for the same host untouched.
    pub fn delete_group_rule(&self, pattern: &str) -> Result<bool> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM scope_rules WHERE pattern = ?1 AND note LIKE 'group:%'", [pattern])?
            > 0)
    }

    /// Removes every scope rule carrying exactly this note (a program's rules).
    pub fn delete_rules_noted(&self, note: &str) -> Result<usize> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM scope_rules WHERE note = ?1", [note])?)
    }

    /// Removes every exclusion rule a group owns.
    pub fn delete_group_rules(&self, group_id: &str) -> Result<usize> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM scope_rules WHERE note = ?1", [format!("group:{group_id}")])?)
    }

    // ---- custom exclusion groups ----------------------------------------

    pub fn custom_groups(&self) -> Result<Vec<Group>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, name, description, domains FROM exclude_groups ORDER BY created_at")?;
        let rows = stmt.query_map([], |r| {
            let domains: String = r.get(3)?;
            Ok(Group {
                id: r.get(0)?,
                name: r.get(1)?,
                description: r.get(2)?,
                domains: serde_json::from_str(&domains).unwrap_or_default(),
                builtin: false,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn put_custom_group(&self, g: &Group, created_at: i64) -> Result<()> {
        let domains = serde_json::to_string(&g.domains)?;
        self.conn.lock().unwrap().execute(
            "INSERT INTO exclude_groups (id, name, description, domains, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET name = ?2, description = ?3, domains = ?4",
            params![g.id, g.name, g.description, domains, created_at],
        )?;
        Ok(())
    }

    pub fn delete_custom_group(&self, id: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM exclude_groups WHERE id = ?1", [id])? > 0)
    }

    pub fn add_tokens(&self, hashes: &[String], host: &str) -> Result<()> {
        put_tokens(&self.conn.lock().unwrap(), hashes, host)
    }

    pub fn token_owner(&self, hash: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT host FROM session_tokens WHERE hash = ?1", [hash], |r| r.get(0)).ok()
    }

    pub fn add_evidence(&self, ev: &NewEvidence, exchange_id: i64, ts: i64) -> Result<()> {
        put_evidence(&self.conn.lock().unwrap(), ev, Some(exchange_id), ts)
    }

    /// Records scope suggestions that came from a tool rather than captured
    /// traffic (see program.rs), so they carry no originating exchange. Each
    /// is recorded exactly as a traffic-derived suggestion and is subject to
    /// the same user accept/reject decision; nothing is brought into scope.
    pub fn add_suggestions(&self, evidence: &[NewEvidence], ts: i64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for ev in evidence {
            put_evidence(&tx, ev, None, ts)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Writes what scope analysis learned from many exchanges in one
    /// transaction: one write each would cost more than the analysis.
    pub fn add_analysis(&self, learned: &[Learned]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for l in learned {
            put_tokens(&tx, &l.tokens, &l.host)?;
            for ev in &l.evidence {
                put_evidence(&tx, ev, Some(l.exchange_id), l.ts)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drops evidence for any domain the current rules now decide, so the
    /// wait list only ever holds domains still waiting on a decision. Called
    /// whenever a rule is added: a new rule can cover domains that were
    /// pending before it existed. Returns how many were pruned.
    pub fn prune_decided(&self, rules: &ScopeRules) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let domains: Vec<String> = {
            let mut stmt = conn.prepare("SELECT DISTINCT domain FROM evidence")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.filter_map(Result::ok).filter(|d| rules.decide_domain(d) != Decision::Unknown).collect()
        };
        let mut pruned = 0;
        for d in &domains {
            pruned += conn.execute("DELETE FROM evidence WHERE domain = ?1", [d])?;
        }
        Ok(pruned)
    }

    /// Exchanges to these hosts, not counting the `keep` ids.
    pub fn count_for_hosts(&self, hosts: &[String], keep: &BTreeSet<i64>) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let mut n = 0;
        let mut per_host = conn.prepare_cached("SELECT count(*) FROM exchanges WHERE host = ?1")?;
        for h in hosts {
            n += per_host.query_row([h], |r| r.get::<_, i64>(0))?;
        }
        // One lookup per kept exchange, not one per kept exchange and host.
        let doomed: BTreeSet<&str> = hosts.iter().map(String::as_str).collect();
        let mut host_of = conn.prepare_cached("SELECT host FROM exchanges WHERE id = ?1")?;
        for id in keep {
            if let Some(h) = host_of.query_row([id], |r| r.get::<_, String>(0)).optional()?
                && doomed.contains(h.as_str())
            {
                n -= 1;
            }
        }
        Ok(n)
    }

    /// Deletes exchanges to these hosts (and their search index and scope
    /// evidence), except the `keep` ids. Returns how many were deleted.
    pub fn delete_for_hosts(&self, hosts: &[String], keep: &BTreeSet<i64>) -> Result<i64> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS doomed (id INTEGER PRIMARY KEY); DELETE FROM doomed;")?;
        for h in hosts {
            tx.execute("INSERT OR IGNORE INTO doomed SELECT id FROM exchanges WHERE host = ?1", [h])?;
        }
        for id in keep {
            tx.execute("DELETE FROM doomed WHERE id = ?1", [id])?;
        }
        let n = tx.execute("DELETE FROM exchanges WHERE id IN (SELECT id FROM doomed)", [])?;
        tx.execute("DELETE FROM exchanges_fts WHERE rowid IN (SELECT id FROM doomed)", [])?;
        tx.execute("DELETE FROM evidence WHERE exchange_id IN (SELECT id FROM doomed)", [])?;
        tx.execute("DELETE FROM ws_messages WHERE exchange_id IN (SELECT id FROM doomed)", [])?;
        tx.execute("DELETE FROM extension_hits WHERE exchange_id IN (SELECT id FROM doomed)", [])?;
        tx.execute("DELETE FROM script_endpoints WHERE exchange_id IN (SELECT id FROM doomed)", [])?;
        tx.execute("DELETE FROM doomed", [])?;
        tx.commit()?;
        Ok(n as i64)
    }

    /// Rewrites the database without free space, so deleted traffic is
    /// gone from the file (and from the search index and write-ahead log).
    pub fn compact(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("INSERT INTO exchanges_fts(exchanges_fts) VALUES('optimize'); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// Records what a program extension found in each exchange it scanned.
    pub fn put_extension_hits(&self, extension: &str, version: &str, hits: &[(i64, String)]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (id, json) in hits {
            tx.execute(
                "INSERT OR REPLACE INTO extension_hits (exchange_id, extension, version, hits) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, extension, version, json],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What program extensions found in one exchange: (extension, version, hits JSON).
    pub fn extension_hits(&self, exchange_id: i64) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT extension, version, hits FROM extension_hits WHERE exchange_id = ?1 ORDER BY extension")?;
        let rows = stmt.query_map([exchange_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Records endpoints an extension found in one captured script, as
    /// (host they belong to, endpoint). Ones already recorded are kept.
    pub fn put_script_endpoints(&self, exchange_id: i64, extension: &str, found: &[(String, String)]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut added = 0;
        for (host, endpoint) in found {
            added += tx.execute(
                "INSERT OR IGNORE INTO script_endpoints (host, endpoint, exchange_id, extension) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![host.to_ascii_lowercase(), endpoint, exchange_id, extension],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Endpoints found in captured scripts that belong to this host, as
    /// (endpoint, script exchange id, script URL, extension), newest script
    /// first. Scripts that were deleted are left out.
    pub fn script_endpoints(&self, host: &str) -> Result<Vec<(String, i64, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT s.endpoint, s.exchange_id, e.scheme, e.host, e.port, e.path, s.extension
             FROM script_endpoints s JOIN exchanges e ON e.id = s.exchange_id
             WHERE s.host = ?1 ORDER BY s.exchange_id DESC, s.endpoint LIMIT 5000",
        )?;
        let rows = stmt.query_map([host.to_ascii_lowercase()], |r| {
            let (scheme, h, port, path): (String, String, i64, String) = (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?);
            let default = (scheme == "https" && port == 443) || (scheme == "http" && port == 80);
            let url = if default { format!("{scheme}://{h}{path}") } else { format!("{scheme}://{h}:{port}{path}") };
            Ok((r.get(0)?, r.get(1)?, url, r.get(6)?))
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Scripts from other hosts that pages on `host` loaded (their Referer
    /// names it) and that no extension found endpoints in, as (exchange id,
    /// script host), newest first.
    pub fn scripts_loaded_by(&self, host: &str) -> Result<Vec<(i64, String)>> {
        let host = host.to_ascii_lowercase();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, host, req_headers FROM exchanges
             WHERE host != ?1 AND (mime LIKE '%javascript%' OR path LIKE '%.js' OR path LIKE '%.mjs') AND req_headers LIKE ?2
               AND id NOT IN (SELECT exchange_id FROM script_endpoints)
             ORDER BY id DESC LIMIT 2000",
        )?;
        let rows = stmt.query_map(rusqlite::params![host, format!("%{host}%")], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let mut out = vec![];
        for row in rows {
            let (id, script_host, headers) = row?;
            let headers: Headers = serde_json::from_str(&headers).unwrap_or_default();
            let page = crate::model::header(&headers, "referer").map(crate::scope::normalize_host);
            if page.as_deref() == Some(host.as_str()) {
                out.push((id, script_host));
            }
        }
        Ok(out)
    }

    /// Which of these exchanges this version of an extension already scanned.
    pub fn extension_scanned(&self, extension: &str, version: &str, ids: &[i64]) -> Result<BTreeSet<i64>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT 1 FROM extension_hits WHERE exchange_id = ?1 AND extension = ?2 AND version = ?3")?;
        let mut out = BTreeSet::new();
        for id in ids {
            if stmt.exists(rusqlite::params![id, extension, version])? {
                out.insert(*id);
            }
        }
        Ok(out)
    }

    /// Forgets derived scope state so it can be rebuilt by a rescan.
    pub fn clear_analysis(&self) -> Result<()> {
        self.conn.lock().unwrap().execute_batch("DELETE FROM evidence; DELETE FROM session_tokens;")?;
        Ok(())
    }

    /// Pending suggestions (domains with evidence and no decision), best first.
    pub fn suggestions(&self, rules: &ScopeRules) -> Result<Vec<Suggestion>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT domain, kind, via, detail, exchange_id, count, first_seen, last_seen FROM evidence ORDER BY domain, first_seen",
        )?;
        let mut by_domain: BTreeMap<String, Vec<Evidence>> = BTreeMap::new();
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let domain: String = r.get(0)?;
            if rules.decide_domain(&domain) != Decision::Unknown {
                continue;
            }
            let Some(kind) = EvidenceKind::parse(&r.get::<_, String>(1)?) else { continue };
            let via: String = r.get(2)?;
            by_domain.entry(domain).or_default().push(Evidence {
                summary: kind.describe(&via),
                kind,
                via,
                detail: r.get(3)?,
                // Tool-sourced suggestions have no originating exchange; 0 reads as "none".
                exchange_id: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                count: r.get(5)?,
                first_seen: r.get(6)?,
                last_seen: r.get(7)?,
            });
        }
        let mut out: Vec<Suggestion> = by_domain
            .into_iter()
            .map(|(domain, evidence)| {
                let requests = if domain.starts_with("*.") {
                    0
                } else {
                    conn.query_row("SELECT count(*) FROM exchanges WHERE host = ?1", [&domain], |r| r.get(0)).unwrap_or(0)
                };
                Suggestion { score: evidence.iter().map(|e| e.kind.weight()).sum(), domain, requests, evidence }
            })
            .collect();
        out.sort_by(|a, b| b.score.cmp(&a.score).then(b.requests.cmp(&a.requests)).then(a.domain.cmp(&b.domain)));
        Ok(out)
    }

    // ---- findings --------------------------------------------------------

    pub fn add_finding(&self, f: &NewFinding, created_by: &str) -> Result<Finding> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO findings (created_at, title, severity, status, description, exchange_ids, created_by, updated_at)
             VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?1)",
            params![now, f.title, f.severity, f.description, serde_json::to_string(&f.exchange_ids)?, created_by],
        )?;
        Ok(Finding {
            id: conn.last_insert_rowid(),
            created_at: now,
            title: f.title.clone(),
            severity: f.severity.clone(),
            status: "open".into(),
            description: f.description.clone(),
            exchange_ids: f.exchange_ids.clone(),
            created_by: created_by.into(),
            updated_at: now,
        })
    }

    pub fn findings(&self) -> Result<Vec<Finding>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {FINDING_COLS} FROM findings ORDER BY id"))?;
        let rows = stmt.query_map([], row_to_finding)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn finding(&self, id: i64) -> Result<Option<Finding>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {FINDING_COLS} FROM findings WHERE id = ?1"), [id], row_to_finding).optional().map_err(Into::into)
    }

    /// Applies a checked edit (see [`FindingEdit::checked`]). `None` when
    /// there is no such finding.
    pub fn update_finding(&self, id: i64, edit: &FindingEdit) -> Result<Option<Finding>> {
        {
            let conn = self.conn.lock().unwrap();
            let changed = conn.execute(
                "UPDATE findings SET title = coalesce(?2, title), severity = coalesce(?3, severity), status = coalesce(?4, status),
                    description = coalesce(?5, description), updated_at = ?6 WHERE id = ?1",
                params![id, edit.title, edit.severity, edit.status, edit.description, now_ms()],
            )?;
            if changed == 0 {
                return Ok(None);
            }
        }
        self.finding(id)
    }

    /// Deletes a finding. The requests it pointed to stay in the traffic.
    pub fn delete_finding(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM findings WHERE id = ?1", [id])? > 0)
    }

    // ---- client certificates ---------------------------------------------

    /// Client certificates with their keys, oldest first. Only the engine
    /// reads keys; the API shows what [`crate::clientcert::describe`] gives.
    pub fn client_certs(&self) -> Result<Vec<StoredCert>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, host, cert_pem, key_pem, note, created_at FROM client_certs ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(StoredCert { id: r.get(0)?, host: r.get(1)?, cert_pem: r.get(2)?, key_pem: r.get(3)?, note: r.get(4)?, created_at: r.get(5)? })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn add_client_cert(&self, c: &StoredCert) -> Result<StoredCert> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO client_certs (host, cert_pem, key_pem, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![c.host, c.cert_pem, c.key_pem, c.note, c.created_at],
        )?;
        Ok(StoredCert { id: conn.last_insert_rowid(), ..c.clone() })
    }

    pub fn delete_client_cert(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM client_certs WHERE id = ?1", [id])? > 0)
    }

    // ---- match and replace -------------------------------------------------

    /// Every match-and-replace rule, in the order they apply.
    pub fn replace_rules(&self) -> Result<Vec<ReplaceRule>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {RULE_COLS} FROM replace_rules ORDER BY id"))?;
        let rows = stmt.query_map([], row_to_rule)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn replace_rule(&self, id: i64) -> Result<Option<ReplaceRule>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {RULE_COLS} FROM replace_rules WHERE id = ?1"), [id], row_to_rule).optional().map_err(Into::into)
    }

    /// Adds a checked rule (see [`crate::replace::RuleInput::new_rule`]) at the end.
    pub fn add_replace_rule(&self, r: &ReplaceRule) -> Result<ReplaceRule> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO replace_rules (target, pattern, replacement, regex, enabled, in_scope_only, note, kind, browser, bench, scans, cond)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![r.target.as_str(), r.pattern, r.replace, r.regex, r.enabled, r.in_scope_only, r.note, r.kind.as_str(), r.browser, r.bench, r.scans, r.when],
        )?;
        Ok(ReplaceRule { id: conn.last_insert_rowid(), ..r.clone() })
    }

    /// Saves a changed rule. False when there is no such rule.
    pub fn update_replace_rule(&self, r: &ReplaceRule) -> Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE replace_rules SET target = ?2, pattern = ?3, replacement = ?4, regex = ?5, enabled = ?6, in_scope_only = ?7, note = ?8,
             kind = ?9, browser = ?10, bench = ?11, scans = ?12, cond = ?13 WHERE id = ?1",
            params![r.id, r.target.as_str(), r.pattern, r.replace, r.regex, r.enabled, r.in_scope_only, r.note, r.kind.as_str(), r.browser, r.bench, r.scans, r.when],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_replace_rule(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM replace_rules WHERE id = ?1", [id])? > 0)
    }
}

const RULE_COLS: &str = "id, target, pattern, replacement, regex, enabled, in_scope_only, note, kind, browser, bench, scans, cond";

fn row_to_rule(r: &Row) -> rusqlite::Result<ReplaceRule> {
    let target: String = r.get(1)?;
    Ok(ReplaceRule {
        id: r.get(0)?,
        target: crate::replace::Target::parse(&target).unwrap_or(crate::replace::Target::RequestHeader),
        pattern: r.get(2)?,
        replace: r.get(3)?,
        regex: r.get(4)?,
        enabled: r.get(5)?,
        in_scope_only: r.get(6)?,
        note: r.get(7)?,
        kind: crate::replace::Kind::parse(&r.get::<_, String>(8)?).unwrap_or_default(),
        browser: r.get(9)?,
        bench: r.get(10)?,
        scans: r.get(11)?,
        when: r.get(12)?,
    })
}

const FINDING_COLS: &str = "id, created_at, title, severity, status, description, exchange_ids, created_by, updated_at";

fn row_to_finding(r: &Row) -> rusqlite::Result<Finding> {
    Ok(Finding {
        id: r.get(0)?,
        created_at: r.get(1)?,
        title: r.get(2)?,
        severity: r.get(3)?,
        status: r.get(4)?,
        description: r.get(5)?,
        exchange_ids: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
        created_by: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn schema_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

/// Brings a database up to the last of `steps`, one step at a time. Each
/// step runs in its own write transaction that first re-reads the version,
/// so two processes opening the same file never apply a step twice. A
/// database from a newer build is refused rather than half understood.
fn migrate(conn: &mut Connection, steps: &[Migration]) -> Result<()> {
    let latest = steps.last().map_or(0, |m| m.version);
    let found = schema_version(conn)?;
    if found > latest {
        bail!(
            "this project's database was written by a newer version of Plonix (schema version {found}; this version knows up to {latest}). \
             Update Plonix to open it; the file was not changed"
        );
    }
    for step in steps.iter().filter(|m| m.version > found) {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if schema_version(&tx)? >= step.version {
            continue;
        }
        (step.run)(&tx).with_context(|| format!("upgrading the database to schema version {} ({})", step.version, step.what))?;
        tx.pragma_update(None, "user_version", step.version)?;
        tx.commit()?;
    }
    Ok(())
}

fn row_to_exchange(r: &Row) -> rusqlite::Result<Exchange> {
    let json = |i: usize| -> rusqlite::Result<String> { r.get(i) };
    Ok(Exchange {
        id: r.get(0)?,
        ts: r.get(1)?,
        scheme: r.get(2)?,
        host: r.get(3)?,
        port: r.get(4)?,
        method: r.get(5)?,
        path: r.get(6)?,
        query: r.get(7)?,
        req_headers: serde_json::from_str(&json(8)?).unwrap_or_default(),
        req_body: r.get(9)?,
        status: r.get(10)?,
        resp_headers: serde_json::from_str(&json(11)?).unwrap_or_default(),
        resp_body: r.get(12)?,
        duration_ms: r.get(13)?,
        error: r.get(14)?,
        tls_sans: serde_json::from_str(&json(15)?).unwrap_or_default(),
        source: Some(Source::parse(&r.get::<_, String>(16)?)),
        initiator: r.get(17)?,
        req_truncated: r.get(18)?,
        req_size: r.get(19)?,
        resp_truncated: r.get(20)?,
        resp_size: r.get(21)?,
        http_version: r.get(22)?,
        edited: r.get(23)?,
        original_request: r.get(24)?,
        original_response: r.get(25)?,
        replaced: r.get::<_, Option<String>>(26)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
        client_cert: r.get(27)?,
        server_ip: r.get(28)?,
    })
}

/// `/users/42/orders/9f1c...` → `/users/{id}/orders/{id}`
fn ranked(map: BTreeMap<String, i64>) -> Vec<Count> {
    let mut v: Vec<Count> = map.into_iter().map(|(value, count)| Count { value, count }).collect();
    v.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    v
}

/// What scope analysis learned from one exchange: session tokens its host
/// owns and evidence about other domains. See [`Store::add_analysis`].
#[derive(Debug, Default)]
pub struct Learned {
    pub exchange_id: i64,
    pub ts: i64,
    /// The exchange's host, which owns `tokens`.
    pub host: String,
    pub tokens: Vec<String>,
    pub evidence: Vec<NewEvidence>,
}

/// Remembers session tokens as `host`'s; the first host to show a token keeps it.
fn put_tokens(conn: &Connection, hashes: &[String], host: &str) -> Result<()> {
    let mut stmt = conn.prepare_cached("INSERT OR IGNORE INTO session_tokens (hash, host) VALUES (?1, ?2)")?;
    for h in hashes {
        stmt.execute(params![h, host])?;
    }
    Ok(())
}

fn put_evidence(conn: &Connection, ev: &NewEvidence, exchange_id: Option<i64>, ts: i64) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO evidence (domain, kind, via, detail, exchange_id, count, first_seen, last_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)
         ON CONFLICT(domain, kind, via) DO UPDATE SET count = count + 1, last_seen = max(last_seen, ?6)",
    )?
    .execute(params![ev.domain, ev.kind.as_str(), ev.via, ev.detail, exchange_id, ts])?;
    Ok(())
}

/// Inserts one exchange and its search index entry inside `tx`.
fn insert_one(tx: &rusqlite::Transaction, ex: &Exchange) -> Result<i64> {
    let req_text = format!(
        "{} {}{}\n{}\n{}",
        ex.method,
        ex.path,
        if ex.query.is_empty() { String::new() } else { format!("?{}", ex.query) },
        codec::headers_text(&ex.req_headers),
        codec::body_text(&ex.req_headers, &ex.req_body).unwrap_or_default()
    );
    let resp_text = format!(
        "{}\n{}\n{}",
        ex.status.map(|s| s.to_string()).unwrap_or_default(),
        codec::headers_text(&ex.resp_headers),
        codec::body_text(&ex.resp_headers, &ex.resp_body).unwrap_or_default()
    );
    tx.prepare_cached(
        "INSERT INTO exchanges (ts, scheme, host, port, method, path, query, req_headers, req_body, status,
            resp_headers, resp_body, resp_len, mime, duration_ms, error, tls_sans, source, initiator,
            req_truncated, req_size, resp_truncated, resp_size, http_version, edited, original_request, original_response, replaced, client_cert, server_ip)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30)",
    )?
    .execute(params![
        ex.ts,
        ex.scheme,
        ex.host.to_ascii_lowercase(),
        ex.port,
        ex.method,
        ex.path,
        ex.query,
        serde_json::to_string(&ex.req_headers)?,
        ex.req_body,
        ex.status,
        serde_json::to_string(&ex.resp_headers)?,
        ex.resp_body,
        ex.resp_len(),
        ex.mime(),
        ex.duration_ms,
        ex.error,
        serde_json::to_string(&ex.tls_sans)?,
        ex.source.unwrap_or(Source::Proxy).as_str(),
        ex.initiator,
        ex.req_truncated,
        ex.req_size,
        ex.resp_truncated,
        ex.resp_size,
        ex.http_version,
        ex.edited,
        ex.original_request,
        ex.original_response,
        if ex.replaced.is_empty() { None } else { Some(serde_json::to_string(&ex.replaced)?) },
        ex.client_cert,
        ex.server_ip,
    ])?;
    let id = tx.last_insert_rowid();
    tx.prepare_cached("INSERT INTO exchanges_fts (rowid, url, req, resp) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![id, ex.url(), req_text, resp_text])?;
    Ok(id)
}

/// A response content type, as one of the kinds `mime:` filters are useful for.
pub fn mime_kind(mime: &str) -> Option<String> {
    let m = mime.to_ascii_lowercase();
    let kind = if m.contains("json") {
        "json"
    } else if m.contains("html") {
        "html"
    } else if m.contains("javascript") || m.contains("ecmascript") {
        "javascript"
    } else if m.contains("xml") && !m.starts_with("image/") {
        "xml"
    } else if m.contains("css") {
        "css"
    } else if m.starts_with("image/") {
        "image"
    } else if m.starts_with("font/") || m.contains("woff") || m.contains("font") {
        "font"
    } else if m.starts_with("text/") {
        "text"
    } else {
        return None;
    };
    Some(kind.into())
}

/// `/api/users/7` → `/api`. Skips files and ids, which make poor filters.
fn first_segment(path: &str) -> Option<String> {
    let seg = path.trim_start_matches('/').split(['/', '?']).next()?;
    let folded = fold_path(seg);
    if seg.is_empty() || seg.contains('.') || folded.starts_with('{') || seg.len() > 40 {
        return None;
    }
    Some(format!("/{seg}"))
}

pub fn fold_path(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            let numeric = !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit());
            let hexish = seg.len() >= 16 && seg.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
            if numeric || hexish {
                "{id}"
            } else if is_token(seg) {
                "{token}"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A long opaque segment such as a signed link, a session token or a JWT, as
/// opposed to a readable name like `latest-delivery-notifications`.
fn is_token(seg: &str) -> bool {
    if seg.len() < 20 {
        return false;
    }
    let jwt = seg.starts_with("eyJ") && seg.matches('.').count() == 2;
    let charset = seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='));
    if !(jwt || charset) {
        return false;
    }
    let upper = seg.chars().any(|c| c.is_ascii_uppercase());
    let lower = seg.chars().any(|c| c.is_ascii_lowercase());
    let digit = seg.chars().any(|c| c.is_ascii_digit());
    jwt || (upper && lower && digit) || (digit && (upper || lower) && !seg.contains('-'))
}

fn param_names(query: &str, headers: &Headers, body: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = query
        .split('&')
        .filter_map(|p| p.split('=').next())
        .filter(|k| !k.is_empty())
        .map(|k| format!("query:{k}"))
        .collect();
    let ct = header(headers, "content-type").unwrap_or("").to_ascii_lowercase();
    if ct.contains("x-www-form-urlencoded") {
        out.extend(
            String::from_utf8_lossy(body)
                .split('&')
                .filter_map(|p| p.split('=').next().map(str::to_string))
                .filter(|k| !k.is_empty())
                .map(|k| format!("body:{k}")),
        );
    } else if ct.contains("json") {
        if let Ok(serde_json::Value::Object(m)) = serde_json::from_slice::<serde_json::Value>(body) {
            out.extend(m.keys().map(|k| format!("json:{k}")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_segments_fold_into_tokens() {
        let f = |p: &str| fold_path(p);
        assert_eq!(f("/v1/orders/1042/invoice.pdf"), "/v1/orders/{id}/invoice.pdf");
        assert_eq!(f("/dl/aW52b2ljZXMtMjAyNS0wOS1icmlnaHRjYXJ0/orders.csv"), "/dl/{token}/orders.csv");
        assert_eq!(f("/s/k3j2h5g6l1m0n9b8v7c6x5z4"), "/s/{token}");
        assert_eq!(f("/a/eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl"), "/a/{token}");
        for readable in ["/v1/carrier-updates/latest-delivery-attempt-notifications", "/p/trail-running-shoes-2025-edition", "/v1/openapi.json", "/brightcart-orders-export-2025-09.csv"] {
            assert_eq!(f(readable), readable);
        }
    }

    fn sample(host: &str, method: &str, path: &str, status: u16, body: &str) -> Exchange {
        Exchange {
            ts: now_ms(),
            scheme: "https".into(),
            host: host.into(),
            port: 443,
            method: method.into(),
            path: path.into(),
            query: "q=1&page=2".into(),
            req_headers: vec![("Host".into(), host.into()), ("Content-Type".into(), "application/json".into())],
            req_body: br#"{"user":"alice","password":"hunter2"}"#.to_vec(),
            status: Some(status),
            resp_headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            resp_body: body.as_bytes().to_vec(),
            source: Some(Source::Proxy),
            ..Default::default()
        }
    }

    fn seeded(store: &Store) -> ScopeRules {
        store
            .put_rule(&Rule { pattern: "example.com".into(), include_subdomains: true, decision: Decision::Accepted, created_at: 0, note: String::new() })
            .unwrap();
        store.rules().unwrap()
    }

    #[test]
    fn insert_get_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        let mut ex = sample("www.example.com", "POST", "/login", 302, "<b>welcome</b>");
        ex.tls_sans = vec!["www.example.com".into()];
        ex.resp_body.extend_from_slice(&[0, 159, 146, 150]);
        let id = s.insert_exchange(&ex).unwrap();
        let got = s.get_exchange(id).unwrap().unwrap();
        assert_eq!(got.id, id);
        assert_eq!(got.req_body, ex.req_body);
        assert_eq!(got.resp_body, ex.resp_body);
        assert_eq!(got.req_headers, ex.req_headers);
        assert_eq!(got.tls_sans, ex.tls_sans);
        assert_eq!(got.url(), "https://www.example.com/login?q=1&page=2");
        assert!(s.get_exchange(id + 1).unwrap().is_none());
    }

    #[test]
    fn truncated_bodies_keep_their_full_size() {
        let s = Store::open_in_memory().unwrap();
        let mut ex = sample("www.example.com", "GET", "/big", 200, "<b>start of a long page");
        ex.resp_truncated = true;
        ex.resp_size = Some(50_000_000);
        ex.http_version = "HTTP/2".into();
        let id = s.insert_exchange(&ex).unwrap();
        let got = s.get_exchange(id).unwrap().unwrap();
        assert_eq!(got.http_version, "HTTP/2");
        assert!(got.resp_truncated && !got.req_truncated);
        assert_eq!((got.resp_size, got.req_size), (Some(50_000_000), None));
        let (hits, _) = s.search(&Query::parse("start of a long").unwrap(), &ScopeRules::default(), 10, 0).unwrap();
        assert_eq!(hits[0].resp_len, 50_000_000, "listings show the size as sent");
    }

    #[test]
    fn websocket_messages_follow_their_exchange() {
        let s = Store::open_in_memory().unwrap();
        let keep = s.insert_exchange(&sample("www.example.com", "GET", "/socket", 101, "")).unwrap();
        let gone = s.insert_exchange(&sample("cdn.other.test", "GET", "/socket", 101, "")).unwrap();
        let msg = |exchange_id, direction: &str, payload: &[u8]| WsMessage {
            exchange_id,
            ts: now_ms(),
            direction: direction.into(),
            opcode: "text".into(),
            payload: payload.to_vec(),
            size: payload.len() as i64,
            ..Default::default()
        };
        s.insert_ws_messages(&[msg(keep, "to_server", b"hello"), msg(keep, "to_client", b"hi"), msg(gone, "to_server", b"x")]).unwrap();
        let (list, total) = s.ws_messages(keep, 10, 0).unwrap();
        assert_eq!(total, 2);
        assert_eq!((list[0].direction.as_str(), list[0].payload.as_slice()), ("to_server", &b"hello"[..]));
        assert_eq!(list[1].text().as_deref(), Some("hi"));
        assert_eq!(s.ws_messages(keep, 10, 1).unwrap().0.len(), 1);
        s.delete_for_hosts(&["cdn.other.test".into()], &BTreeSet::new()).unwrap();
        assert_eq!(s.ws_messages(gone, 10, 0).unwrap().1, 0, "deleting traffic deletes its messages");
        assert_eq!(s.ws_messages(keep, 10, 0).unwrap().1, 2);
    }

    #[test]
    fn reading_goes_on_while_traffic_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("traffic.db")).unwrap();
        let first = s.insert_exchange(&sample("www.example.com", "GET", "/", 200, "hello")).unwrap();
        // The recorder is in the middle of a long write...
        let mut rec = s.recorder.as_ref().unwrap().lock().unwrap();
        let tx = rec.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        insert_one(&tx, &sample("www.example.com", "GET", "/big.js", 200, "x")).unwrap();
        // ...and the rest of the app still reads at once.
        let started = std::time::Instant::now();
        assert!(s.get_exchange(first).unwrap().is_some());
        assert!(s.view_state("traffic").unwrap().is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        tx.commit().unwrap();
        drop(rec);
        assert_eq!(s.exchange_keys_for_host("www.example.com", 10).unwrap().len(), 2, "what it recorded is there");
    }

    #[test]
    fn older_databases_gain_the_new_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            // A database from before these columns, with traffic in it.
            let mut conn = Connection::open(&path).unwrap();
            migrate(&mut conn, &MIGRATIONS[..2]).unwrap();
            let s = Store { conn: Mutex::new(conn), recorder: None };
            assert!(s.insert_exchange(&sample("a.test", "GET", "/", 200, "x")).is_err(), "the old table lacks the columns");
            s.conn.lock().unwrap().execute_batch(
                "INSERT INTO exchanges (ts, scheme, host, port, method, path, query, req_headers, req_body, status, resp_headers, resp_body,
                    resp_len, mime, duration_ms, tls_sans, source) VALUES (1, 'https', 'old.test', 443, 'GET', '/', '', '[]', x'', 200, '[]', x'', 0, '', 0, '[]', 'proxy')",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
        let old = s.get_exchange(1).unwrap().unwrap();
        assert!(!old.resp_truncated && old.resp_size.is_none() && old.http_version.is_empty(), "older captures read as whole");
        assert_eq!(s.ws_messages(1, 10, 0).unwrap().1, 0, "the messages table is there");
        s.insert_exchange(&sample("a.test", "GET", "/", 200, "x")).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(s.count().unwrap(), 2, "opening again changes nothing");
    }

    #[test]
    fn facets_only_list_what_occurs() {
        let s = Store::open_in_memory().unwrap();
        let rules = seeded(&s);
        let mut json = sample("api.example.com", "POST", "/api/v1/users", 201, "{}");
        json.resp_headers = vec![("Content-Type".into(), "application/json".into())];
        s.insert_exchange(&json).unwrap();
        s.insert_exchange(&sample("api.example.com", "GET", "/api/v1/users/7", 500, "err")).unwrap();
        s.insert_exchange(&sample("www.example.com", "GET", "/favicon.ico", 200, "")).unwrap();
        s.insert_exchange(&sample("cdn.other.net", "GET", "/static/app.js", 404, "")).unwrap();

        let f = s.facets(&rules).unwrap();
        assert_eq!((f.sampled, f.in_scope, f.out_of_scope, f.replays), (4, 3, 1, 0));
        assert_eq!(f.methods, vec![Count { value: "GET".into(), count: 3 }, Count { value: "POST".into(), count: 1 }]);
        let statuses: Vec<&str> = f.statuses.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(statuses, vec!["2xx", "4xx", "5xx"]);
        assert_eq!(f.kinds[0], Count { value: "html".into(), count: 3 });
        assert!(f.kinds.iter().any(|c| c.value == "json"));
        assert!(!f.kinds.iter().any(|c| c.value == "image"));
        // Only in-scope traffic, and files are not path filters.
        assert_eq!(f.paths, vec![Count { value: "/api".into(), count: 2 }]);
        assert_eq!(f.hosts[0], Count { value: "api.example.com".into(), count: 2 });
        assert!(!f.hosts.iter().any(|c| c.value == "cdn.other.net"));
    }

    #[test]
    fn search_filters_and_full_text() {
        let s = Store::open_in_memory().unwrap();
        let rules = seeded(&s);
        s.insert_exchange(&sample("www.example.com", "GET", "/", 200, "Hello Dashboard")).unwrap();
        s.insert_exchange(&sample("api.example.com", "POST", "/api/v1/users", 201, "{\"id\":7}")).unwrap();
        s.insert_exchange(&sample("cdn.other.net", "GET", "/static/app.js", 404, "not found")).unwrap();
        s.insert_exchange(&sample("api.example.com", "DELETE", "/api/v1/users/7", 500, "Internal Error")).unwrap();

        let run = |q: &str| -> Vec<String> {
            let (rows, total) = s.search(&Query::parse(q).unwrap(), &rules, 50, 0).unwrap();
            assert_eq!(rows.len() as i64, total);
            rows.into_iter().map(|r| format!("{} {}", r.method, r.path)).collect()
        };
        assert_eq!(run("").len(), 4);
        assert_eq!(run("host:example.com").len(), 3);
        assert_eq!(run("host:api.example.com method:post"), vec!["POST /api/v1/users"]);
        assert_eq!(run("status:5xx"), vec!["DELETE /api/v1/users/7"]);
        assert_eq!(run("scope:out"), vec!["GET /static/app.js"]);
        assert_eq!(run("scope:in -host:api.example.com"), vec!["GET /"]);
        // Substring, case-insensitive, over decoded bodies, headers and URL.
        assert_eq!(run("dashb"), vec!["GET /"]);
        assert_eq!(run("hunter2").len(), 4);
        assert_eq!(run("\"internal error\""), vec!["DELETE /api/v1/users/7"]);
        assert_eq!(run("path:/api -status:500"), vec!["POST /api/v1/users"]);
        assert_eq!(run("7}"), vec!["POST /api/v1/users"], "short terms fall back to a scan");
        assert_eq!(run("other.net/static"), vec!["GET /static/app.js"]);
        let (page, total) = s.search(&Query::parse("").unwrap(), &rules, 2, 1).unwrap();
        assert_eq!((page.len(), total), (2, 4));
        assert!(page[0].id > page[1].id, "newest first");

        let sorted = |sort: &str| -> Vec<Option<u16>> {
            let (rows, _) = s.search_sorted(&Query::parse("").unwrap(), &rules, Some(sort), 50, 0).unwrap();
            rows.into_iter().map(|r| r.status).collect()
        };
        assert_eq!(sorted("status"), vec![Some(200), Some(201), Some(404), Some(500)]);
        assert_eq!(sorted("-status"), vec![Some(500), Some(404), Some(201), Some(200)]);
        assert_eq!(sorted("id; DROP TABLE exchanges"), sorted("-n"), "unknown sorts fall back to newest first");
        let (hosts, _) = s.search_sorted(&Query::parse("").unwrap(), &rules, Some("host"), 50, 0).unwrap();
        assert_eq!(hosts.first().map(|r| r.host.as_str()), Some("api.example.com"));
        assert_eq!(hosts.last().map(|r| r.host.as_str()), Some("www.example.com"));
    }

    #[test]
    fn include_and_exclude_filters() {
        let s = Store::open_in_memory().unwrap();
        let rules = seeded(&s);
        let with_type = |host: &str, path: &str, status: u16, ct: &str| {
            let mut ex = sample(host, "GET", path, status, "");
            ex.resp_headers = vec![("Content-Type".into(), ct.into())];
            ex
        };
        s.insert_exchange(&with_type("www.example.com", "/", 200, "text/html")).unwrap();
        s.insert_exchange(&with_type("www.example.com", "/app.JS", 200, "application/javascript")).unwrap();
        s.insert_exchange(&with_type("www.example.com", "/logo", 200, "image/png")).unwrap();
        s.insert_exchange(&with_type("www.example.com", "/fonts/a.woff2", 304, "")).unwrap();
        s.insert_exchange(&with_type("api.example.com", "/api/me", 302, "application/json")).unwrap();
        s.insert_exchange(&with_type("tracker.ads.net", "/collect", 204, "")).unwrap();
        let mut failed = sample("api.example.com", "POST", "/api/upload", 0, "");
        failed.status = None;
        failed.resp_headers.clear();
        s.insert_exchange(&failed).unwrap();

        let run = |q: &str| -> Vec<String> {
            let (rows, _) = s.search(&Query::parse(q).unwrap(), &rules, 50, 0).unwrap();
            let mut v: Vec<String> = rows.into_iter().map(|r| r.path).collect();
            v.sort();
            v
        };
        assert_eq!(run("-kind:static"), vec!["/", "/api/me", "/api/upload", "/collect"]);
        assert_eq!(run("kind:static"), vec!["/app.JS", "/fonts/a.woff2", "/logo"]);
        assert_eq!(run("ext:js,woff2"), vec!["/app.JS", "/fonts/a.woff2"]);
        assert_eq!(run("status:2xx,3xx -host:www.example.com"), vec!["/api/me", "/collect"]);
        assert_eq!(run("-host:www.example.com,tracker.ads.net"), vec!["/api/me", "/api/upload"]);
        // Excluding a status class keeps requests that got no response.
        assert_eq!(run("host:api.example.com -status:3xx"), vec!["/api/upload"]);
        assert_eq!(run("host:api.example.com -mime:json"), vec!["/api/upload"]);
        assert_eq!(s.facets(&rules).unwrap().other_hosts, vec![Count { value: "tracker.ads.net".into(), count: 1 }]);
    }

    #[test]
    fn server_ip_is_kept_listed_and_searchable() {
        let s = Store::open_in_memory().unwrap();
        let rules = seeded(&s);
        for (path, ip) in [("/a", Some("203.0.113.7")), ("/b", Some("2001:db8::1")), ("/c", None)] {
            let mut ex = sample("www.example.com", "GET", path, 200, "");
            ex.server_ip = ip.map(String::from);
            s.insert_exchange(&ex).unwrap();
        }
        let run = |q: &str| -> Vec<(String, Option<String>)> {
            let (rows, _) = s.search(&Query::parse(q).unwrap(), &rules, 50, 0).unwrap();
            let mut v: Vec<_> = rows.into_iter().map(|r| (r.path, r.server_ip)).collect();
            v.sort();
            v
        };
        assert_eq!(run("ip:203.0.113.7"), vec![("/a".into(), Some("203.0.113.7".into()))]);
        assert_eq!(run("ip:203.0.").len(), 1);
        assert_eq!(run("ip:2001:DB8:").len(), 1);
        assert_eq!(run("ip:*:*").len(), 1);
        assert_eq!(run("ip:203.0"), vec![], "without a trailing dot the address must match whole");
        // Hiding an address keeps the requests that have none.
        assert_eq!(run("-ip:203.0.113.7").iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), vec!["/b", "/c"]);
        let full = s.get_exchange(1).unwrap().unwrap();
        assert_eq!(full.server_ip.as_deref(), Some("203.0.113.7"));
        assert!(Query::parse("ip:203.0.").unwrap().matches(&full, true));
        assert!(!Query::parse("ip:10.").unwrap().matches(&full, true));
        let (sorted, _) = s.search_sorted(&Query::default(), &rules, Some("ip"), 50, 0).unwrap();
        assert_eq!(sorted.last().unwrap().server_ip, None, "rows with no address sort last");
    }

    #[cfg(unix)]
    #[test]
    fn the_database_is_readable_only_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("traffic.db");
        let s = Store::open(&db).unwrap();
        s.insert_exchange(&sample("www.example.com", "GET", "/", 200, "")).unwrap();
        for f in std::fs::read_dir(dir.path()).unwrap() {
            let f = f.unwrap();
            let mode = f.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{:?}", f.file_name());
        }
        drop(s);
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();
        Store::open(&db).unwrap();
        assert_eq!(std::fs::metadata(&db).unwrap().permissions().mode() & 0o777, 0o600, "an older database is tightened");
    }

    #[test]
    fn view_state_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.view_state("traffic").unwrap(), None);
        let v = serde_json::json!({ "filters": [{ "term": "kind:static", "mode": "exclude" }] });
        s.set_view_state("traffic", &v).unwrap();
        s.set_view_state("traffic", &v).unwrap();
        assert_eq!(s.view_state("traffic").unwrap(), Some(v));
    }

    #[test]
    fn site_map_folds_ids_and_collects_params() {
        let s = Store::open_in_memory().unwrap();
        s.insert_exchange(&sample("api.example.com", "GET", "/users/1", 200, "")).unwrap();
        s.insert_exchange(&sample("api.example.com", "GET", "/users/2", 404, "")).unwrap();
        s.insert_exchange(&sample("api.example.com", "POST", "/users", 201, "")).unwrap();
        let eps = s.endpoints("api.example.com").unwrap();
        assert_eq!(eps.len(), 2);
        let get = eps.iter().find(|e| e.path == "/users/{id}").unwrap();
        assert_eq!(get.requests, 2);
        assert_eq!(get.statuses, vec![200, 404]);
        assert!(get.params.contains(&"query:page".to_string()));
        assert!(get.params.contains(&"json:password".to_string()));
    }

    #[test]
    fn site_map_keeps_endpoints_behind_a_long_run() {
        let s = Store::open_in_memory().unwrap();
        s.insert_exchange(&sample("api.example.com", "GET", "/admin/users", 200, "")).unwrap();
        for _ in 0..20_005 {
            s.insert_exchange(&sample("api.example.com", "GET", "/search", 200, "")).unwrap();
        }
        let eps = s.endpoints("api.example.com").unwrap();
        assert_eq!(eps.len(), 2, "the endpoint seen before the run is still on the map");
        assert_eq!(eps.iter().find(|e| e.path == "/search").unwrap().requests, 20_005);
    }

    #[test]
    fn suggestions_aggregate_and_hide_decided() {
        let s = Store::open_in_memory().unwrap();
        let rules = seeded(&s);
        let ev = |d: &str, k: EvidenceKind, via: &str| NewEvidence { domain: d.into(), kind: k, via: via.into(), detail: "x".into() };
        s.add_evidence(&ev("cdn.net", EvidenceKind::LinkedFrom, "www.example.com"), 1, 10).unwrap();
        s.add_evidence(&ev("cdn.net", EvidenceKind::LinkedFrom, "www.example.com"), 2, 20).unwrap();
        s.add_evidence(&ev("auth.idp.io", EvidenceKind::SharesSession, "www.example.com"), 3, 30).unwrap();
        s.add_evidence(&ev("auth.idp.io", EvidenceKind::RequestedFrom, "app.example.com"), 4, 40).unwrap();
        let sug = s.suggestions(&rules).unwrap();
        assert_eq!(sug[0].domain, "auth.idp.io");
        assert_eq!(sug[0].score, 7);
        assert_eq!(sug[1].evidence[0].count, 2);
        s.put_rule(&Rule { pattern: "cdn.net".into(), include_subdomains: false, decision: Decision::Rejected, created_at: 1, note: String::new() })
            .unwrap();
        let sug = s.suggestions(&s.rules().unwrap()).unwrap();
        assert_eq!(sug.len(), 1);
    }

    #[test]
    fn adding_a_covering_rule_clears_matching_pending_items() {
        let s = Store::open_in_memory().unwrap();
        let ev = |d: &str, k: EvidenceKind, via: &str| NewEvidence { domain: d.into(), kind: k, via: via.into(), detail: "x".into() };
        // Three domains wait on a decision: a subdomain, a wildcard under the
        // same base, and an unrelated sibling.
        s.add_evidence(&ev("api.shop.test", EvidenceKind::RequestedFrom, "shop.test"), 1, 10).unwrap();
        s.add_evidence(&ev("*.cdn.shop.test", EvidenceKind::LinkedFrom, "shop.test"), 2, 20).unwrap();
        s.add_evidence(&ev("auth.other.test", EvidenceKind::SharesSession, "shop.test"), 3, 30).unwrap();
        assert_eq!(s.suggestions(&ScopeRules::default()).unwrap().len(), 3);

        // Accepting shop.test with its subdomains covers the first two. Pruning
        // against the new rule set drops exactly those from the wait list.
        s.put_rule(&Rule { pattern: "shop.test".into(), include_subdomains: true, decision: Decision::Accepted, created_at: 1, note: String::new() }).unwrap();
        let pruned = s.prune_decided(&s.rules().unwrap()).unwrap();
        assert_eq!(pruned, 2);
        let left: Vec<_> = s.suggestions(&s.rules().unwrap()).unwrap().into_iter().map(|x| x.domain).collect();
        assert_eq!(left, vec!["auth.other.test"]);

        // A later rejection of the sibling clears the wait list entirely, and
        // pruning is idempotent once nothing matches.
        s.put_rule(&Rule { pattern: "auth.other.test".into(), include_subdomains: false, decision: Decision::Rejected, created_at: 2, note: String::new() }).unwrap();
        assert_eq!(s.prune_decided(&s.rules().unwrap()).unwrap(), 1);
        assert_eq!(s.prune_decided(&s.rules().unwrap()).unwrap(), 0);
        assert!(s.suggestions(&s.rules().unwrap()).unwrap().is_empty());
    }

    #[test]
    fn fresh_database_gets_the_latest_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.db");
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
        s.insert_exchange(&sample("www.example.com", "GET", "/", 200, "hi")).unwrap();
        drop(s);
        // Opening again changes nothing and keeps the data.
        let s = Store::open(&path).unwrap();
        assert_eq!((s.schema_version().unwrap(), s.count().unwrap()), (SCHEMA_VERSION, 1));
    }

    #[test]
    fn unversioned_database_is_taken_up_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.db");
        {
            // A project from before schema versions: the tables, user_version 0.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(V1_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO findings (created_at, title, severity, status, description, exchange_ids, created_by)
                 VALUES (5, 'Old finding', 'low', 'open', 'kept', '[1]', 'cli')",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO scope_rules (pattern, include_subdomains, decision, created_at) VALUES ('example.com', 1, 'accepted', 1)", [])
                .unwrap();
            assert_eq!(schema_version(&conn).unwrap(), 0);
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
        let f = &s.findings().unwrap()[0];
        assert_eq!((f.title.as_str(), f.description.as_str(), f.exchange_ids.clone()), ("Old finding", "kept", vec![1]));
        assert_eq!(f.updated_at, 5, "edit time starts at the creation time");
        assert!(s.rules().unwrap().in_scope("www.example.com"));
        s.insert_exchange(&sample("www.example.com", "GET", "/", 200, "hi")).unwrap();
    }

    #[test]
    fn newer_database_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.db");
        drop(Store::open(&path).unwrap());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
        let e = format!("{:#}", Store::open(&path).err().expect("a newer schema must be refused"));
        assert!(e.contains("newer version of Plonix") && e.contains(&format!("schema version {}", SCHEMA_VERSION + 1)), "{e}");
        assert_eq!(schema_version(&Connection::open(&path).unwrap()).unwrap(), SCHEMA_VERSION + 1);
    }

    #[test]
    fn each_migration_step_runs_once_and_in_order() {
        fn one(tx: &rusqlite::Transaction) -> Result<()> {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS ran (step INTEGER); INSERT INTO ran VALUES (1);")?;
            Ok(())
        }
        fn two(tx: &rusqlite::Transaction) -> Result<()> {
            tx.execute_batch("INSERT INTO ran VALUES (2);")?;
            Ok(())
        }
        fn broken(tx: &rusqlite::Transaction) -> Result<()> {
            tx.execute_batch("INSERT INTO ran VALUES (3);")?;
            bail!("step failed")
        }
        let steps = [Migration { version: 1, what: "one", run: one }, Migration { version: 2, what: "two", run: two }];
        let mut conn = Connection::open_in_memory().unwrap();
        let ran = |c: &Connection| -> Vec<i64> {
            let mut st = c.prepare("SELECT step FROM ran ORDER BY rowid").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        };
        migrate(&mut conn, &steps[..1]).unwrap();
        assert_eq!((schema_version(&conn).unwrap(), ran(&conn)), (1, vec![1]));
        migrate(&mut conn, &steps).unwrap();
        migrate(&mut conn, &steps).unwrap();
        assert_eq!((schema_version(&conn).unwrap(), ran(&conn)), (2, vec![1, 2]));

        // A failing step is rolled back whole and leaves the version alone.
        let with_broken = [steps[0], steps[1], Migration { version: 3, what: "broken", run: broken }];
        let e = format!("{:#}", migrate(&mut conn, &with_broken).unwrap_err());
        assert!(e.contains("schema version 3 (broken)") && e.contains("step failed"), "{e}");
        assert_eq!((schema_version(&conn).unwrap(), ran(&conn)), (2, vec![1, 2]));
    }

    #[test]
    fn finding_edit_time_migration_is_idempotent() {
        // A version 1 database where the column already exists (a step that
        // was interrupted after the change, or added by hand) still upgrades.
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &MIGRATIONS[..1]).unwrap();
        conn.execute_batch(
            "ALTER TABLE findings ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
             INSERT INTO findings (created_at, title, severity, status, description, exchange_ids, created_by) VALUES (7, 't', 'low', 'open', '', '[]', 'cli');",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
        assert_eq!(conn.query_row("SELECT updated_at FROM findings", [], |r| r.get::<_, i64>(0)).unwrap(), 7);
    }

    #[test]
    fn findings_can_be_edited_and_deleted() {
        let s = Store::open_in_memory().unwrap();
        let f = s.add_finding(&NewFinding { title: "XSS".into(), severity: "low".into(), description: "first".into(), exchange_ids: vec![3] }, "gui").unwrap();
        let edit = FindingEdit { status: Some("false positive".into()), ..Default::default() }.checked().unwrap();
        let g = s.update_finding(f.id, &edit).unwrap().unwrap();
        assert_eq!((g.status.as_str(), g.title.as_str(), g.severity.as_str(), g.description.as_str()), ("false_positive", "XSS", "low", "first"));
        assert!(g.updated_at >= f.updated_at);
        let edit = FindingEdit { title: Some("  Stored XSS ".into()), severity: Some("High".into()), description: Some(String::new()), status: None };
        let g = s.update_finding(f.id, &edit.checked().unwrap()).unwrap().unwrap();
        assert_eq!((g.status.as_str(), g.title.as_str(), g.severity.as_str(), g.description.as_str()), ("false_positive", "Stored XSS", "high", ""));
        assert_eq!(g.exchange_ids, vec![3]);
        assert!(s.update_finding(f.id + 1, &edit_status("fixed")).unwrap().is_none());
        assert!(s.delete_finding(f.id).unwrap());
        assert!(!s.delete_finding(f.id).unwrap());
        assert!(s.finding(f.id).unwrap().is_none() && s.findings().unwrap().is_empty());
    }

    fn edit_status(st: &str) -> FindingEdit {
        FindingEdit { status: Some(st.into()), ..Default::default() }.checked().unwrap()
    }

    #[test]
    fn finding_edits_are_checked() {
        let bad = |e: FindingEdit| e.checked().unwrap_err();
        assert!(bad(FindingEdit::default()).contains("nothing to change"));
        assert!(bad(FindingEdit { title: Some("  ".into()), ..Default::default() }).contains("title"));
        assert!(bad(FindingEdit { severity: Some("urgent".into()), ..Default::default() }).contains("severity must be one of"));
        assert!(bad(FindingEdit { status: Some("done".into()), ..Default::default() }).contains("open, confirmed, false_positive, fixed"));
        for (typed, stored) in [("Confirmed", "confirmed"), ("false-positive", "false_positive"), ("fp", "false_positive"), (" fixed ", "fixed")] {
            assert_eq!(edit_status(typed).status.as_deref(), Some(stored));
        }
    }

    #[test]
    fn findings_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        let f = s
            .add_finding(&NewFinding { title: "IDOR".into(), severity: "high".into(), description: "d".into(), exchange_ids: vec![1, 2] }, "mcp")
            .unwrap();
        let all = s.findings().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, f.id);
        assert_eq!(all[0].exchange_ids, vec![1, 2]);
        assert_eq!(all[0].created_by, "mcp");
    }
}
