//! 試用シナリオ: 記録と履歴の SQLite。
//! - 評価（`evaluations`）は追記のみ。UPDATE / DELETE はトリガで拒否する。
//! - `PRAGMA user_version` で移行を管理。秘密は保存しない。

use super::github::{FetchResult, FetchedFile, Skipped};
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const SCHEMA_VERSION: i64 = 9;

/// 版 8: 外向きの通信の記録。実行ごとに、押したボタンの道具（`egress_tools`・NULL なら、1 つも押していない）と、
/// 記録の上限で落とした新しい拒否の数（`egress_dropped`）、宛先ごとの ALLOW・DENY（`run_egress`・追記のみ）
const MIGRATION_V8: &str = "
ALTER TABLE runs ADD COLUMN egress_tools TEXT;
ALTER TABLE runs ADD COLUMN egress_dropped INTEGER NOT NULL DEFAULT 0;
CREATE TABLE run_egress (
    id INTEGER PRIMARY KEY,
    run_id INTEGER NOT NULL REFERENCES runs(id),
    verdict TEXT NOT NULL CHECK (verdict IN ('allow', 'deny')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    reason TEXT,
    count INTEGER NOT NULL,
    first_at TEXT NOT NULL,
    last_at TEXT NOT NULL
);
CREATE INDEX run_egress_run ON run_egress(run_id);
CREATE TRIGGER run_egress_no_update BEFORE UPDATE ON run_egress
BEGIN SELECT RAISE(ABORT, 'run_egress は追記のみです'); END;
CREATE TRIGGER run_egress_no_delete BEFORE DELETE ON run_egress
BEGIN SELECT RAISE(ABORT, 'run_egress は追記のみです'); END;
";

/// 版 9: 評価の深さ（`evaluations.depth`）。1＝評価 1（README が中心。今の `eval`）、2＝評価 2（評価 1 ＋ 設定・説明ファイルの必須読み）。
/// 既存の評価は、すべて 1。`evaluations` は追記のみ（UPDATE・DELETE はトリガで拒否）だが、列の追加は、トリガに止められない
const MIGRATION_V9: &str = "ALTER TABLE evaluations ADD COLUMN depth INTEGER NOT NULL DEFAULT 1;";

/// 版 7: 見本の実行の結果（写したファイルの一覧と置き場）
const MIGRATION_V7: &str = "ALTER TABLE runs ADD COLUMN sample_json TEXT;";

/// 版 6: サーバー型で、本人が入れた内容（コンテナのポート・足した引数）。次の入力の候補に使う
const MIGRATION_V6: &str = "
ALTER TABLE runs ADD COLUMN serve_container_port INTEGER;
ALTER TABLE runs ADD COLUMN serve_extra_json TEXT;
";

/// 版 3: 品目の削除は、消さずに印を付ける（`removed_at`）。評価・取得・実行の記録は、追記のみのまま残る。
/// 版 4: サーバー型の実行（公開したポート・応答までの時間・ログの末尾・止めた理由）。
/// 版 5: README の翻訳。原文の指紋（`source_hash`）が同じなら、取り直しても使える
const MIGRATION_V5: &str = "
CREATE TABLE translations (
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id),
    path TEXT NOT NULL,
    lang TEXT NOT NULL,
    source_hash TEXT NOT NULL,
    text TEXT NOT NULL,
    model TEXT NOT NULL,
    cost_usd REAL,
    created_at TEXT NOT NULL
);
";

const MIGRATION_V4: &str = "
ALTER TABLE runs ADD COLUMN mode TEXT NOT NULL DEFAULT 'direct';
ALTER TABLE runs ADD COLUMN published_port INTEGER;
ALTER TABLE runs ADD COLUMN ready_ms INTEGER;
ALTER TABLE runs ADD COLUMN server_log_tail TEXT;
ALTER TABLE runs ADD COLUMN stop_reason TEXT;
";

const MIGRATION_V3: &str = "ALTER TABLE items ADD COLUMN removed_at TEXT;"; 

/// 版 2: 隔離での実行の記録（`runs` / `run_commands`）。コマンドの記録は追記のみ。実行の行は、状態が進むので更新できるが、消せない。
const MIGRATION_V2: &str = "
CREATE TABLE runs (
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id),
    evaluation_id INTEGER REFERENCES evaluations(id),
    backend TEXT NOT NULL,
    image TEXT NOT NULL,
    container TEXT NOT NULL DEFAULT '',
    approval_hash TEXT NOT NULL,
    approved_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    status TEXT NOT NULL,
    data_size_before_kb INTEGER,
    data_size_after_kb INTEGER,
    cleanup TEXT NOT NULL DEFAULT 'pending',
    error TEXT
);
CREATE TABLE run_commands (
    id INTEGER PRIMARY KEY,
    run_id INTEGER NOT NULL REFERENCES runs(id),
    seq INTEGER NOT NULL,
    argv_json TEXT NOT NULL,
    exit_code INTEGER,
    timed_out INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL,
    stdout_tail TEXT NOT NULL,
    stderr_tail TEXT NOT NULL,
    UNIQUE (run_id, seq)
);
CREATE TRIGGER runs_no_delete BEFORE DELETE ON runs
BEGIN SELECT RAISE(ABORT, 'runs は消せません'); END;
CREATE TRIGGER run_commands_no_update BEFORE UPDATE ON run_commands
BEGIN SELECT RAISE(ABORT, 'run_commands は追記のみです'); END;
CREATE TRIGGER run_commands_no_delete BEFORE DELETE ON run_commands
BEGIN SELECT RAISE(ABORT, 'run_commands は追記のみです'); END;
";

const MIGRATION_V1: &str = "
CREATE TABLE sessions (
    id INTEGER PRIMARY KEY,
    created_at TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT ''
);
CREATE TABLE items (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES sessions(id),
    url TEXT NOT NULL,
    repo TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'registered',
    created_at TEXT NOT NULL,
    UNIQUE (session_id, repo)
);
CREATE TABLE fetches (
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id),
    ref_sha TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    description TEXT,
    license TEXT,
    fetched_at TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    truncated INTEGER NOT NULL,
    meta_json TEXT NOT NULL
);
CREATE TABLE fetch_files (
    id INTEGER PRIMARY KEY,
    fetch_id INTEGER NOT NULL REFERENCES fetches(id),
    path TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    content TEXT NOT NULL
);
CREATE TABLE evaluations (
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id),
    fetch_id INTEGER NOT NULL REFERENCES fetches(id),
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    model TEXT NOT NULL,
    prompt_hash TEXT NOT NULL,
    schema_version INTEGER NOT NULL,
    result_json TEXT,
    injection_level TEXT,
    duration_ms INTEGER,
    cost_usd REAL,
    ok INTEGER NOT NULL,
    error TEXT,
    UNIQUE (item_id, version)
);
CREATE TRIGGER evaluations_no_update BEFORE UPDATE ON evaluations
BEGIN SELECT RAISE(ABORT, 'evaluations は追記のみです'); END;
CREATE TRIGGER evaluations_no_delete BEFORE DELETE ON evaluations
BEGIN SELECT RAISE(ABORT, 'evaluations は追記のみです'); END;
CREATE INDEX idx_items_repo ON items(repo);
CREATE INDEX idx_fetches_item ON fetches(item_id);
CREATE INDEX idx_evaluations_item ON evaluations(item_id);
";

pub struct TryDb {
    conn: Connection,
}

#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: i64,
    pub created_at: String,
    pub note: String,
    pub item_count: i64,
}

#[derive(Debug, Clone)]
pub struct ItemRow {
    pub id: i64,
    pub session_id: i64,
    pub url: String,
    pub repo: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct FetchRow {
    pub id: i64,
    pub item_id: i64,
    pub ref_sha: String,
    pub default_branch: String,
    pub description: Option<String>,
    pub license: Option<String>,
    pub fetched_at: String,
    pub bytes: i64,
    pub truncated: bool,
    pub meta: FetchMeta,
}

/// `fetches.meta_json` に入れる、取得の付帯情報。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FetchMeta {
    pub tree_truncated: bool,
    pub skipped: Vec<Skipped>,
    pub listing: Vec<String>,
    pub listing_total: usize,
    /// 前の版の記録には、無い
    #[serde(default)]
    pub topics: Vec<String>,
    /// 評価 2 の上限（設定・説明のファイルを必ず読む）で取った取得。前の版の記録には無い（＝評価 1 の取得）
    #[serde(default)]
    pub required_reads: bool,
}

#[derive(Debug, Clone)]
pub struct EvaluationRow {
    pub id: i64,
    pub item_id: i64,
    pub fetch_id: i64,
    pub version: i64,
    pub created_at: String,
    pub model: String,
    pub prompt_hash: String,
    pub schema_version: i64,
    pub result_json: Option<String>,
    pub injection_level: Option<String>,
    pub duration_ms: Option<i64>,
    pub cost_usd: Option<f64>,
    pub ok: bool,
    pub error: Option<String>,
    /// 評価の深さ。1＝評価 1（README が中心）、2＝評価 2（設定・説明ファイルの必須読みを足したもの）
    pub depth: i64,
}

pub struct NewRun<'a> {
    pub item_id: i64,
    pub evaluation_id: Option<i64>,
    pub backend: &'a str,
    pub image: &'a str,
    pub approval_hash: &'a str,
}

#[derive(Debug, Clone)]
pub struct RunRow {
    pub id: i64,
    pub item_id: i64,
    pub evaluation_id: Option<i64>,
    pub backend: String,
    pub image: String,
    pub container: String,
    pub approval_hash: String,
    pub approved_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub status: String,
    pub data_size_before_kb: Option<i64>,
    pub data_size_after_kb: Option<i64>,
    pub cleanup: String,
    pub error: Option<String>,
    /// direct / serve
    pub mode: String,
    pub published_port: Option<i64>,
    pub ready_ms: Option<i64>,
    pub server_log_tail: Option<String>,
    pub stop_reason: Option<String>,
}

/// 外向きの通信の記録（実行ごと）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressRecord {
    /// 押したボタンの道具（押していなければ、空）
    pub tools: Vec<String>,
    /// 上限で落とした、新しい拒否の数
    pub dropped: i64,
    pub entries: Vec<EgressRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressRow {
    /// `allow` / `deny`
    pub verdict: String,
    pub host: String,
    pub port: i64,
    pub reason: Option<String>,
    pub count: i64,
    pub first_at: String,
    pub last_at: String,
}

#[derive(Debug, Clone)]
pub struct RunCommandRow {
    pub seq: i64,
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: i64,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

pub struct NewEvaluation<'a> {
    pub item_id: i64,
    pub fetch_id: i64,
    pub model: &'a str,
    pub prompt_hash: &'a str,
    pub schema_version: i64,
    pub result_json: Option<&'a str>,
    pub injection_level: Option<&'a str>,
    pub duration_ms: Option<i64>,
    pub cost_usd: Option<f64>,
    pub ok: bool,
    pub error: Option<&'a str>,
    /// 評価の深さ（1＝評価 1、2＝評価 2）
    pub depth: i64,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

impl TryDb {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| crate::tf!("フォルダを作れませんでした: {}", "Could not create the folder: {}", parent.display()))?;
            }
        }
        let conn = Connection::open(path).with_context(|| crate::tf!("DB を開けませんでした: {}", "Could not open the database: {}", path.display()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let db = TryDb { conn };
        db.migrate()?;
        Ok(db)
    }

    fn user_version(&self) -> Result<i64> {
        Ok(self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    fn migrate(&self) -> Result<()> {
        let v = self.user_version()?;
        if v > SCHEMA_VERSION {
            bail!(
                "{}", crate::tf!("この DB は新しい版（{}）で作られています。この版の MrTrial は {} までです", "This database was made by a newer version ({}). This MrTrial supports up to {}",
                v,
                SCHEMA_VERSION));
        }
        if v < 1 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V1)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 1))?;
            tx.commit()?;
        }
        if self.user_version()? < 2 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V2)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 2))?;
            tx.commit()?;
        }
        if self.user_version()? < 3 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V3)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 3))?;
            tx.commit()?;
        }
        if self.user_version()? < 4 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V4)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 4))?;
            tx.commit()?;
        }
        if self.user_version()? < 5 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V5)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 5))?;
            tx.commit()?;
        }
        if self.user_version()? < 6 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V6)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 6))?;
            tx.commit()?;
        }
        if self.user_version()? < 7 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V7)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 7))?;
            tx.commit()?;
        }
        if self.user_version()? < 8 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V8)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 8))?;
            tx.commit()?;
        }
        if self.user_version()? < 9 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_V9)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", 9))?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i64> {
        self.user_version()
    }

    pub fn create_session(&self, note: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions (created_at, note) VALUES (?1, ?2)",
            params![now(), note],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_translation(&self, item_id: i64, path: &str, lang: &str, source_hash: &str, text: &str, model: &str, cost_usd: Option<f64>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO translations (item_id, path, lang, source_hash, text, model, cost_usd, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![item_id, path, lang, source_hash, text, model, cost_usd, now()],
        )?;
        Ok(())
    }

    /// 同じ原文の、最新の訳（言語ごと）。戻り値は (言語, 訳文)
    pub fn translations(&self, item_id: i64, path: &str, source_hash: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT lang, text FROM translations WHERE id IN (SELECT MAX(id) FROM translations \
             WHERE item_id = ?1 AND path = ?2 AND source_hash = ?3 GROUP BY lang) ORDER BY id",
        )?;
        let rows = stmt.query_map(params![item_id, path, source_hash], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn latest_session_id(&self) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM sessions ORDER BY id DESC LIMIT 1", [], |r| r.get(0))
            .optional()?)
    }

    pub fn session_exists(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM sessions WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// 同じセッションの同じリポジトリは、重ねて登録しない（既存の id を返す）。
    /// 削除済み（印あり）のものを、もう一度登録したときは、印を外して戻す（取得・評価の記録は、そのまま使える）。2 つ目の値は、新しく増えた（戻した）か。
    pub fn add_item(&self, session_id: i64, url: &str, repo: &str) -> Result<(i64, bool)> {
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO items (session_id, url, repo, status, created_at) VALUES (?1, ?2, ?3, 'registered', ?4)",
            params![session_id, url, repo, now()],
        )?;
        let id: i64 = self.conn.query_row(
            "SELECT id FROM items WHERE session_id = ?1 AND repo = ?2",
            params![session_id, repo],
            |r| r.get(0),
        )?;
        let restored = self
            .conn
            .execute("UPDATE items SET removed_at = NULL WHERE id = ?1 AND removed_at IS NOT NULL", [id])?;
        Ok((id, inserted > 0 || restored > 0))
    }

    /// 同じリポジトリの品目を、全セッションをまたいで探す（外していないものを優先）。2 つ目の値は、外してあるか
    pub fn find_item_by_repo(&self, repo: &str) -> Result<Option<(ItemRow, bool)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, session_id, url, repo, status, created_at, removed_at IS NOT NULL FROM items WHERE repo = ?1 \
                 ORDER BY (removed_at IS NULL) DESC, id DESC LIMIT 1",
                [repo],
                |r| Ok((Self::map_item(r)?, r.get::<_, bool>(6)?)),
            )
            .optional()?)
    }

    /// 外した品目を、一覧に戻す（取得・評価の記録は、そのまま使える）
    pub fn restore_item(&self, item_id: i64) -> Result<bool> {
        Ok(self.conn.execute("UPDATE items SET removed_at = NULL WHERE id = ?1 AND removed_at IS NOT NULL", [item_id])? > 0)
    }

    /// 品目を、一覧から外す（消さない。履歴は残る）。外した → true、すでに外してある・無い → false
    pub fn remove_item(&self, item_id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("UPDATE items SET removed_at = ?1 WHERE id = ?2 AND removed_at IS NULL", params![now(), item_id])?
            > 0)
    }

    pub fn set_item_status(&self, item_id: i64, status: &str) -> Result<()> {
        self.conn
            .execute("UPDATE items SET status = ?1 WHERE id = ?2", params![status, item_id])?;
        Ok(())
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.created_at, s.note, (SELECT COUNT(*) FROM items i WHERE i.session_id = s.id AND i.removed_at IS NULL)
             FROM sessions s ORDER BY s.id DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(SessionRow {
                    id: r.get(0)?,
                    created_at: r.get(1)?,
                    note: r.get(2)?,
                    item_count: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn map_item(r: &rusqlite::Row) -> rusqlite::Result<ItemRow> {
        Ok(ItemRow {
            id: r.get(0)?,
            session_id: r.get(1)?,
            url: r.get(2)?,
            repo: r.get(3)?,
            status: r.get(4)?,
            created_at: r.get(5)?,
        })
    }

    /// 外していない品目を、全セッションをまたいで、新しい順に（窓の一覧）
    pub fn list_all_items(&self) -> Result<Vec<ItemRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, url, repo, status, created_at FROM items WHERE removed_at IS NULL ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], Self::map_item)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 品目の評価の履歴（新しい版が先）
    pub fn list_evaluations(&self, item_id: i64) -> Result<Vec<EvaluationRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM evaluations e WHERE e.item_id = ?1 ORDER BY e.version DESC",
            Self::EVAL_COLS
        ))?;
        let rows = stmt.query_map([item_id], Self::map_eval)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn list_items(&self, session_id: i64) -> Result<Vec<ItemRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, session_id, url, repo, status, created_at FROM items WHERE session_id = ?1 AND removed_at IS NULL ORDER BY id")?;
        let rows = stmt
            .query_map([session_id], Self::map_item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_item(&self, item_id: i64) -> Result<Option<ItemRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, session_id, url, repo, status, created_at FROM items WHERE id = ?1",
                [item_id],
                Self::map_item,
            )
            .optional()?)
    }

    /// 取得の結果を保存する（ファイルの中身も）。品目の状態を `fetched` にする。
    pub fn save_fetch(&self, item_id: i64, r: &FetchResult) -> Result<i64> {
        self.save_fetch_with(item_id, r, false)
    }

    /// 取得を保存する。`required_reads` は、評価 2 の上限（`Limits::depth2()`）で取ったもの。評価 1 の取得と区別して残す
    pub fn save_fetch_with(&self, item_id: i64, r: &FetchResult, required_reads: bool) -> Result<i64> {
        let meta = FetchMeta {
            tree_truncated: r.tree_truncated,
            skipped: r.skipped.clone(),
            listing: r.listing.clone(),
            listing_total: r.listing_total,
            topics: r.topics.clone(),
            required_reads,
        };
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO fetches (item_id, ref_sha, default_branch, description, license, fetched_at, bytes, truncated, meta_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                item_id,
                r.ref_sha,
                r.default_branch,
                r.description,
                r.license,
                now(),
                r.total_bytes() as i64,
                r.truncated as i64,
                serde_json::to_string(&meta)?
            ],
        )?;
        let fetch_id = tx.last_insert_rowid();
        for f in &r.files {
            tx.execute(
                "INSERT INTO fetch_files (fetch_id, path, bytes, content) VALUES (?1, ?2, ?3, ?4)",
                params![fetch_id, f.path, f.bytes as i64, f.content],
            )?;
        }
        // 評価 2 の取得は、品目の状態を下げない（評価済みの品目を「取得済み」に戻さない）。まだ取得していない品目だけ、取得済みにする
        tx.execute(
            "UPDATE items SET status = 'fetched' WHERE id = ?1 AND (?2 = 0 OR status IN ('registered', 'fetch_failed'))",
            params![item_id, required_reads as i64],
        )?;
        tx.commit()?;
        Ok(fetch_id)
    }

    fn query_fetch(&self, where_clause: &str, param: i64) -> Result<Option<FetchRow>> {
        let row = self
            .conn
            .query_row(
                &format!(
                    "SELECT id, item_id, ref_sha, default_branch, description, license, fetched_at, bytes, truncated, meta_json
                     FROM fetches WHERE {}",
                    where_clause
                ),
                [param],
                |r| {
                    Ok((
                        FetchRow {
                            id: r.get(0)?,
                            item_id: r.get(1)?,
                            ref_sha: r.get(2)?,
                            default_branch: r.get(3)?,
                            description: r.get(4)?,
                            license: r.get(5)?,
                            fetched_at: r.get(6)?,
                            bytes: r.get(7)?,
                            truncated: r.get::<_, i64>(8)? != 0,
                            meta: FetchMeta::default(),
                        },
                        r.get::<_, String>(9)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((mut f, meta_json)) => {
                f.meta = serde_json::from_str(&meta_json)
                    .map_err(|e| anyhow!("{}", crate::tf!("fetches.meta_json を読めませんでした: {}", "Could not read fetches.meta_json: {}", e)))?;
                Ok(Some(f))
            }
        }
    }

    pub fn latest_fetch(&self, item_id: i64) -> Result<Option<FetchRow>> {
        self.query_fetch("item_id = ?1 ORDER BY id DESC LIMIT 1", item_id)
    }

    /// 評価の深さに合う、最新の取得。深さ 2 は、評価 2 の上限で取ったもの（`required_reads`）、深さ 1 は、それ以外（前の版の記録を含む）。
    /// 評価 1 が、評価 2 の取得（40 件）を読まないように、区別する
    pub fn latest_fetch_at_depth(&self, item_id: i64, depth: i64) -> Result<Option<FetchRow>> {
        let want = if depth >= 2 { 1 } else { 0 };
        self.query_fetch(
            &format!("item_id = ?1 AND COALESCE(json_extract(meta_json, '$.required_reads'), 0) = {want} ORDER BY id DESC LIMIT 1"),
            item_id,
        )
    }

    pub fn fetch_by_id(&self, fetch_id: i64) -> Result<Option<FetchRow>> {
        self.query_fetch("id = ?1", fetch_id)
    }

    pub fn fetch_files(&self, fetch_id: i64) -> Result<Vec<FetchedFile>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, bytes, content FROM fetch_files WHERE fetch_id = ?1 ORDER BY id")?;
        let rows = stmt
            .query_map([fetch_id], |r| {
                Ok(FetchedFile {
                    path: r.get(0)?,
                    bytes: r.get::<_, i64>(1)? as u64,
                    content: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 評価を追記する。版は、品目ごとに 1 から連番。
    // ---- 隔離での実行の記録 ----

    pub fn create_run(&self, r: &NewRun) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO runs (item_id, evaluation_id, backend, image, approval_hash, approved_at, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'approved')",
            params![r.item_id, r.evaluation_id, r.backend, r.image, r.approval_hash, now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn start_run(&self, id: i64, container: &str, size_before_kb: Option<i64>) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET status = 'running', container = ?2, started_at = ?3, data_size_before_kb = ?4 WHERE id = ?1",
            params![id, container, now(), size_before_kb],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_run_command(
        &self,
        run_id: i64,
        seq: i64,
        argv: &[String],
        exit_code: Option<i32>,
        timed_out: bool,
        duration_ms: i64,
        stdout_tail: &str,
        stderr_tail: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO run_commands (run_id, seq, argv_json, exit_code, timed_out, duration_ms, stdout_tail, stderr_tail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![run_id, seq, serde_json::to_string(argv)?, exit_code, timed_out as i64, duration_ms, stdout_tail, stderr_tail],
        )?;
        Ok(())
    }

    /// 外向きの通信の記録を、実行に結びつけて保存する（1 回だけ・1 つの取引）。2 回目は、エラー（追記のみ）
    pub fn save_egress(&self, run_id: i64, tools: &[String], dropped: i64, entries: &[EgressRow]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        if tx.query_row("SELECT COUNT(*) FROM run_egress WHERE run_id = ?1", [run_id], |r| r.get::<_, i64>(0))? > 0
            || tx.query_row("SELECT egress_tools IS NOT NULL FROM runs WHERE id = ?1", [run_id], |r| r.get::<_, i64>(0))? != 0
        {
            anyhow::bail!("{}", crate::tf!("実行 {} の外向きの通信の記録は、すでにあります", "The outbound-traffic record of run {} already exists", run_id));
        }
        let n = tx.execute("UPDATE runs SET egress_tools = ?2, egress_dropped = ?3 WHERE id = ?1", params![run_id, tools.join(","), dropped])?;
        if n != 1 {
            anyhow::bail!("{}", crate::tf!("実行 {} がありません", "There is no run {}", run_id));
        }
        for e in entries {
            tx.execute(
                "INSERT INTO run_egress (run_id, verdict, host, port, reason, count, first_at, last_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![run_id, e.verdict, e.host, e.port, e.reason, e.count, e.first_at, e.last_at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 実行の、外向きの通信の記録。ボタンを押さなかった実行・古い実行は、None
    pub fn run_egress(&self, run_id: i64) -> Result<Option<EgressRecord>> {
        let (tools, dropped): (Option<String>, i64) = self.conn.query_row("SELECT egress_tools, egress_dropped FROM runs WHERE id = ?1", [run_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let Some(tools) = tools else { return Ok(None) };
        let mut stmt = self.conn.prepare("SELECT verdict, host, port, reason, count, first_at, last_at FROM run_egress WHERE run_id = ?1 ORDER BY id")?;
        let entries = stmt
            .query_map([run_id], |r| Ok(EgressRow { verdict: r.get(0)?, host: r.get(1)?, port: r.get(2)?, reason: r.get(3)?, count: r.get(4)?, first_at: r.get(5)?, last_at: r.get(6)? }))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Some(EgressRecord { tools: tools.split(',').filter(|t| !t.is_empty()).map(String::from).collect(), dropped, entries }))
    }

    /// 見本の実行で、インストールが通った
    pub fn mark_sample(&self, id: i64) -> Result<()> {
        self.conn.execute("UPDATE runs SET mode = 'sample' WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn set_sample_record(&self, id: i64, json: &str) -> Result<()> {
        self.conn.execute("UPDATE runs SET sample_json = ?2 WHERE id = ?1", params![id, json])?;
        Ok(())
    }

    pub fn sample_record(&self, id: i64) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT sample_json FROM runs WHERE id = ?1", [id], |r| r.get(0))?)
    }

    /// 記録のファイルの場所（メモリ上の記録なら None）
    pub fn file_path(&self) -> Option<std::path::PathBuf> {
        self.conn.path().filter(|p| !p.is_empty()).map(std::path::PathBuf::from)
    }

    pub fn finish_run(&self, id: i64, status: &str, error: Option<&str>, size_after_kb: Option<i64>, cleanup: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET status = ?2, error = ?3, data_size_after_kb = ?4, cleanup = ?5, finished_at = ?6 WHERE id = ?1",
            params![id, status, error, size_after_kb, cleanup, now()],
        )?;
        Ok(())
    }

    /// サーバー型の実行にする（公開するホスト側のポートも記録する）
    pub fn mark_serve(&self, id: i64, host_port: u16) -> Result<()> {
        self.conn.execute("UPDATE runs SET mode = 'serve', published_port = ?2 WHERE id = ?1", params![id, host_port as i64])?;
        Ok(())
    }

    pub fn set_serve_input(&self, id: i64, container_port: u16, extra: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET serve_container_port = ?2, serve_extra_json = ?3 WHERE id = ?1",
            params![id, container_port as i64, serde_json::to_string(extra)?],
        )?;
        Ok(())
    }

    /// この品目で、サーバーが応答した、いちばん新しい実行の入力（コンテナのポート・足した引数）
    pub fn last_served_input(&self, item_id: i64) -> Result<Option<(i64, Vec<String>)>> {
        let row: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT serve_container_port, serve_extra_json FROM runs
                 WHERE item_id = ?1 AND ready_ms IS NOT NULL AND serve_container_port IS NOT NULL AND serve_extra_json IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(port, json)| serde_json::from_str(&json).ok().map(|a| (port, a))))
    }

    /// 応答を確認した時点で、先に記録する（窓が「起動中」と見せるため）。止めたあとの `finish_serve` が、上書きする
    pub fn mark_ready(&self, id: i64, ready_ms: i64) -> Result<()> {
        self.conn.execute("UPDATE runs SET ready_ms = ?2 WHERE id = ?1", params![id, ready_ms])?;
        Ok(())
    }

    /// サーバー型の結果（応答までの時間・ログの末尾・止めた理由）
    pub fn finish_serve(&self, id: i64, ready_ms: Option<i64>, log_tail: &str, stop_reason: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET ready_ms = ?2, server_log_tail = ?3, stop_reason = ?4 WHERE id = ?1",
            params![id, ready_ms, log_tail, stop_reason],
        )?;
        Ok(())
    }

    pub fn get_run(&self, id: i64) -> Result<Option<RunRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, item_id, evaluation_id, backend, image, container, approval_hash, approved_at, started_at, finished_at,
                        status, data_size_before_kb, data_size_after_kb, cleanup, error,
                        mode, published_port, ready_ms, server_log_tail, stop_reason FROM runs WHERE id = ?1",
                [id],
                |r| {
                    Ok(RunRow {
                        id: r.get(0)?,
                        item_id: r.get(1)?,
                        evaluation_id: r.get(2)?,
                        backend: r.get(3)?,
                        image: r.get(4)?,
                        container: r.get(5)?,
                        approval_hash: r.get(6)?,
                        approved_at: r.get(7)?,
                        started_at: r.get(8)?,
                        finished_at: r.get(9)?,
                        status: r.get(10)?,
                        data_size_before_kb: r.get(11)?,
                        data_size_after_kb: r.get(12)?,
                        cleanup: r.get(13)?,
                        error: r.get(14)?,
                        mode: r.get(15)?,
                        published_port: r.get(16)?,
                        ready_ms: r.get(17)?,
                        server_log_tail: r.get(18)?,
                        stop_reason: r.get(19)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn list_runs(&self, item_id: i64) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare("SELECT id FROM runs WHERE item_id = ?1 ORDER BY id")?;
        let ids = stmt.query_map([item_id], |r| r.get(0))?.collect::<std::result::Result<Vec<i64>, _>>()?;
        Ok(ids)
    }

    pub fn list_run_commands(&self, run_id: i64) -> Result<Vec<RunCommandRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, argv_json, exit_code, timed_out, duration_ms, stdout_tail, stderr_tail FROM run_commands WHERE run_id = ?1 ORDER BY seq",
        )?;
        let rows = stmt
            .query_map([run_id], |r| {
                let argv_json: String = r.get(1)?;
                Ok(RunCommandRow {
                    seq: r.get(0)?,
                    argv: serde_json::from_str(&argv_json).unwrap_or_default(),
                    exit_code: r.get(2)?,
                    timed_out: r.get::<_, i64>(3)? != 0,
                    duration_ms: r.get(4)?,
                    stdout_tail: r.get(5)?,
                    stderr_tail: r.get(6)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn add_evaluation(&self, e: &NewEvaluation) -> Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO evaluations
             (item_id, fetch_id, version, created_at, model, prompt_hash, schema_version, result_json, injection_level, duration_ms, cost_usd, ok, error, depth)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(version), 0) + 1 FROM evaluations WHERE item_id = ?1),
                     ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                e.item_id,
                e.fetch_id,
                now(),
                e.model,
                e.prompt_hash,
                e.schema_version,
                e.result_json,
                e.injection_level,
                e.duration_ms,
                e.cost_usd,
                e.ok as i64,
                e.error,
                e.depth
            ],
        )?;
        let id = tx.last_insert_rowid();
        if e.ok {
            tx.execute("UPDATE items SET status = 'evaluated' WHERE id = ?1", [e.item_id])?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn map_eval(r: &rusqlite::Row) -> rusqlite::Result<EvaluationRow> {
        Ok(EvaluationRow {
            id: r.get(0)?,
            item_id: r.get(1)?,
            fetch_id: r.get(2)?,
            version: r.get(3)?,
            created_at: r.get(4)?,
            model: r.get(5)?,
            prompt_hash: r.get(6)?,
            schema_version: r.get(7)?,
            result_json: r.get(8)?,
            injection_level: r.get(9)?,
            duration_ms: r.get(10)?,
            ok: r.get::<_, i64>(11)? != 0,
            error: r.get(12)?,
            cost_usd: r.get(13)?,
            depth: r.get(14)?,
        })
    }

    const EVAL_COLS: &'static str = "e.id, e.item_id, e.fetch_id, e.version, e.created_at, e.model, e.prompt_hash, e.schema_version, e.result_json, e.injection_level, e.duration_ms, e.ok, e.error, e.cost_usd, e.depth";

    /// 最後に「成功した」評価（読める結果があるもの）。あとの再評価が失敗しても、前の成功した評価は、隠れない
    pub fn latest_ok_evaluation(&self, item_id: i64) -> Result<Option<EvaluationRow>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM evaluations e WHERE e.item_id = ?1 AND e.ok = 1 AND e.result_json IS NOT NULL ORDER BY e.version DESC LIMIT 1",
                    Self::EVAL_COLS
                ),
                [item_id],
                Self::map_eval,
            )
            .optional()?)
    }

    /// 全品目の、最後に成功した評価を、1 回の問い合わせで取る（一覧用。品目ごとの問い合わせを繰り返さない）
    pub fn latest_ok_evaluations(&self) -> Result<std::collections::HashMap<i64, EvaluationRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM evaluations e WHERE e.ok = 1 AND e.result_json IS NOT NULL \
             AND e.version = (SELECT MAX(x.version) FROM evaluations x WHERE x.item_id = e.item_id AND x.ok = 1 AND x.result_json IS NOT NULL)",
            Self::EVAL_COLS
        ))?;
        let rows = stmt.query_map([], Self::map_eval)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().map(|r| (r.item_id, r)).collect())
    }

    pub fn latest_evaluation(&self, item_id: i64) -> Result<Option<EvaluationRow>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM evaluations e WHERE e.item_id = ?1 ORDER BY e.version DESC LIMIT 1",
                    Self::EVAL_COLS
                ),
                [item_id],
                Self::map_eval,
            )
            .optional()?)
    }

    /// 「主の評価」（決めたこと 20）: 評価 2 があれば最新の評価 2、なければ最新の評価 1。
    /// ただし、**直近の評価（深さを問わない）が失敗のときは、その失敗**を返す（`latest_evaluation` と同じ使い方: 失敗は、直近として見え、前の成功は `main_ok_evaluation` に残る）。
    /// 古い失敗は、あとの成功を隠さない（評価 2 が 1 回失敗したあとに、評価 1 が成功したら、主は、その成功）。
    /// 画面・`report`・計画は、これを使う。評価を今保存した直後に、その版を読むときは、`latest_evaluation`（最新）を使う
    pub fn main_evaluation(&self, item_id: i64) -> Result<Option<EvaluationRow>> {
        let newest = self.latest_evaluation(item_id)?;
        Ok(match newest {
            Some(n) if !n.ok => Some(n),
            _ => self.main_ok_evaluation(item_id)?.or(newest),
        })
    }

    /// 「主の評価」のうち、成功したもの（読める結果があるもの）。評価 2 の成功があれば、あとの評価 1 の成功より優先する。
    /// 評価 2 のやり直しが失敗しても、前の成功した評価 2 は、隠れない
    pub fn main_ok_evaluation(&self, item_id: i64) -> Result<Option<EvaluationRow>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM evaluations e WHERE e.item_id = ?1 AND e.ok = 1 AND e.result_json IS NOT NULL ORDER BY e.depth DESC, e.version DESC LIMIT 1",
                    Self::EVAL_COLS
                ),
                [item_id],
                Self::map_eval,
            )
            .optional()?)
    }

    /// 全品目分の `main_ok_evaluation`（1 回の問い合わせ）
    pub fn main_ok_evaluations(&self) -> Result<std::collections::HashMap<i64, EvaluationRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM evaluations e WHERE e.ok = 1 AND e.result_json IS NOT NULL ORDER BY e.item_id, e.depth DESC, e.version DESC",
            Self::EVAL_COLS
        ))?;
        let rows = stmt.query_map([], Self::map_eval)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = std::collections::HashMap::new();
        for r in rows {
            out.entry(r.item_id).or_insert(r); // 並びの先頭（その品目の主）だけを残す
        }
        Ok(out)
    }

    /// 同じリポジトリの評価の履歴（セッションをまたぐ）。新しい順。
    pub fn history(&self, repo: &str) -> Result<Vec<(i64, EvaluationRow)>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT i.session_id, {} FROM evaluations e JOIN items i ON i.id = e.item_id
             WHERE i.repo = ?1 ORDER BY e.created_at DESC, e.id DESC",
            Self::EVAL_COLS
        ))?;
        let rows = stmt
            .query_map([repo], |r| {
                let session_id: i64 = r.get(0)?;
                // 先頭の列を 1 つ飛ばして読むため、番号を 1 ずらした行を作る
                Ok((
                    session_id,
                    EvaluationRow {
                        id: r.get(1)?,
                        item_id: r.get(2)?,
                        fetch_id: r.get(3)?,
                        version: r.get(4)?,
                        created_at: r.get(5)?,
                        model: r.get(6)?,
                        prompt_hash: r.get(7)?,
                        schema_version: r.get(8)?,
                        result_json: r.get(9)?,
                        injection_level: r.get(10)?,
                        duration_ms: r.get(11)?,
                        ok: r.get::<_, i64>(12)? != 0,
                        error: r.get(13)?,
                        cost_usd: r.get(14)?,
                        depth: r.get(15)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    #[cfg(test)]
    pub fn raw(&self) -> &Connection {
        &self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::github::tests::{fake_repo, SHA};
    use crate::trial::github::{fetch_repo, Limits};

    fn fetched() -> FetchResult {
        let (http, repo) = fake_repo();
        fetch_repo(&http, &repo, &Limits::default()).unwrap()
    }

    fn new_eval(item_id: i64, fetch_id: i64, ok: bool) -> NewEvaluation<'static> {
        NewEvaluation { depth: 1,
            item_id,
            fetch_id,
            model: "test-model",
            prompt_hash: "abc",
            schema_version: 1,
            result_json: Some("{}"),
            injection_level: Some("none"),
            duration_ms: Some(10),
            cost_usd: None,
            ok,
            error: None,
        }
    }

    fn egress_row(verdict: &str, host: &str, count: i64) -> EgressRow {
        EgressRow { verdict: verdict.into(), host: host.into(), port: 443, reason: None, count, first_at: "2026-12-16T00:00:00+00:00".into(), last_at: "2026-12-16T00:00:05+00:00".into() }
    }

    fn a_run(db: &TryDb) -> i64 {
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        db.create_run(&NewRun { item_id: item, evaluation_id: None, backend: "b", image: "i", approval_hash: "h" }).unwrap()
    }

    /// 記録は、実行と結びついて読める。ボタンを押さなかった実行（保存していない）は None。押したが 1 件も通信が無い実行は、空の一覧
    #[test]
    fn egress_records_are_tied_to_their_run_and_unpressed_runs_have_none() {
        let db = TryDb::open_in_memory().unwrap();
        let (r1, r2, r3) = (a_run(&db), a_run(&db), a_run(&db));
        let mut deny = egress_row("deny", "evil.test", 3);
        deny.reason = Some("許可リストに無い".into());
        let rows = vec![egress_row("allow", "pypi.org", 2), deny];
        db.save_egress(r1, &["pip".to_string(), "npm".to_string()], 4, &rows).unwrap();
        db.save_egress(r2, &["uvx".to_string()], 0, &[]).unwrap();
        let got = db.run_egress(r1).unwrap().unwrap();
        assert_eq!(got, EgressRecord { tools: vec!["pip".into(), "npm".into()], dropped: 4, entries: rows });
        assert_eq!(db.run_egress(r2).unwrap(), Some(EgressRecord { tools: vec!["uvx".into()], dropped: 0, entries: vec![] }));
        assert_eq!(db.run_egress(r3).unwrap(), None, "押さなかった実行");
        // 追記のみ: 2 回目の保存・更新・削除は、できない
        assert!(db.save_egress(r1, &["pip".to_string()], 0, &[]).is_err());
        assert!(db.save_egress(r2, &["uvx".to_string()], 0, &[egress_row("allow", "x.test", 1)]).is_err());
        assert_eq!(db.run_egress(r2).unwrap().unwrap().entries.len(), 0, "失敗した 2 回目は、何も残さない");
        assert!(db.raw().execute("UPDATE run_egress SET host = 'x'", []).is_err());
        assert!(db.raw().execute("DELETE FROM run_egress", []).is_err());
        // 無い実行・不正な結果の値
        assert!(db.save_egress(9999, &["pip".to_string()], 0, &[]).is_err());
        assert!(db.save_egress(r3, &["pip".to_string()], 0, &[egress_row("maybe", "a.test", 1)]).is_err());
        assert_eq!(db.run_egress(r3).unwrap(), None, "途中で失敗したら、押した道具も残さない");
    }

    /// 版 7 の古い DB は、移行後も読めて、古い実行の記録は None
    #[test]
    fn a_version_7_database_is_upgraded_and_old_runs_have_no_egress_record() {
        let db = TryDb::open_in_memory().unwrap();
        let r = a_run(&db);
        db.raw().execute_batch(
            "DROP TRIGGER run_egress_no_update; DROP TRIGGER run_egress_no_delete; DROP TABLE run_egress;
             ALTER TABLE runs DROP COLUMN egress_tools; ALTER TABLE runs DROP COLUMN egress_dropped; ALTER TABLE evaluations DROP COLUMN depth; PRAGMA user_version = 7;",
        ).unwrap();
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(db.run_egress(r).unwrap(), None);
        assert_eq!(db.get_run(r).unwrap().unwrap().id, r, "古い実行が読める");
        db.save_egress(r, &["pip".to_string()], 0, &[egress_row("allow", "pypi.org", 1)]).unwrap();
        assert_eq!(db.run_egress(r).unwrap().unwrap().entries.len(), 1);
    }

    #[test]
    fn v1_database_is_upgraded_to_latest_without_losing_data() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("x").unwrap();
        db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        // 版 1 の状態に戻す（版 2 の表を消して、版を 1 に）
        db.raw().execute_batch(
            "DROP TRIGGER run_egress_no_update; DROP TRIGGER run_egress_no_delete; DROP TABLE run_egress;
             DROP TRIGGER runs_no_delete; DROP TRIGGER run_commands_no_update; DROP TRIGGER run_commands_no_delete;
             DROP TABLE run_commands; DROP TABLE runs; ALTER TABLE items DROP COLUMN removed_at; DROP TABLE translations; ALTER TABLE evaluations DROP COLUMN depth; PRAGMA user_version = 1;",
        ).unwrap();
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(db.list_items(s).unwrap().len(), 1, "既存の記録が残る");
        // 移行後の既存の品目は「外していない」状態（外した印が付かない）。一覧が空にならない
        assert_eq!(db.list_all_items().unwrap().len(), 1);
        assert_eq!(db.conn.query_row("SELECT COUNT(*) FROM items WHERE removed_at IS NOT NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        // 移行を、もう一度実行しても、エラーにならず、何も変わらない
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(db.list_all_items().unwrap().len(), 1);
        assert!(db.list_runs(1).unwrap().is_empty());
    }

    #[test]
    fn latest_ok_evaluations_picks_the_newest_successful_one_per_item_in_one_query() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (a, _) = db.add_item(s, "https://github.com/o/a", "o/a").unwrap();
        let (b, _) = db.add_item(s, "https://github.com/o/b", "o/b").unwrap();
        let (c, _) = db.add_item(s, "https://github.com/o/c", "o/c").unwrap();
        let ev = |item: i64, ok: bool, json: Option<&'static str>| {
            let fid = db.save_fetch(item, &fetched()).unwrap();
            db.add_evaluation(&NewEvaluation { depth: 1, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 1,
                result_json: json, injection_level: None, duration_ms: None, cost_usd: None, ok, error: if ok { None } else { Some("x") } }).unwrap();
        };
        ev(a, true, Some("{\"v\":1}")); // a: 版 1 成功
        ev(a, true, Some("{\"v\":2}")); // a: 版 2 成功
        ev(a, false, None);              // a: 版 3 失敗（版 2 が、最後の成功）
        ev(b, false, None);              // b: 失敗だけ
        let m = db.latest_ok_evaluations().unwrap();
        assert_eq!(m.get(&a).unwrap().version, 2);
        assert!(!m.contains_key(&b) && !m.contains_key(&c));
        assert_eq!(db.latest_ok_evaluation(a).unwrap().unwrap().version, 2);
        assert!(db.latest_ok_evaluation(b).unwrap().is_none());
        assert_eq!(db.latest_evaluation(a).unwrap().unwrap().version, 3, "直近は、失敗のまま");
    }

    #[test]
    fn find_item_by_repo_prefers_an_active_row_then_the_newest_across_sessions() {
        let db = TryDb::open_in_memory().unwrap();
        assert!(db.find_item_by_repo("o/x").unwrap().is_none(), "未登録は、何も無し");
        let s1 = db.create_session("").unwrap();
        let s2 = db.create_session("").unwrap();
        let (old, _) = db.add_item(s1, "https://github.com/o/x", "o/x").unwrap();
        let (new, _) = db.add_item(s2, "https://github.com/o/x", "o/x").unwrap();
        assert_ne!(old, new);
        // 古い方は有効・新しい方は外した → 古い方・外していない
        db.remove_item(new).unwrap();
        let (it, removed) = db.find_item_by_repo("o/x").unwrap().unwrap();
        assert_eq!((it.id, removed), (old, false));
        // 両方外した → 最新・外した
        db.remove_item(old).unwrap();
        let (it, removed) = db.find_item_by_repo("o/x").unwrap().unwrap();
        assert_eq!((it.id, removed), (new, true));
        // 新しい方を戻した → 新しい方・外していない
        assert!(db.restore_item(new).unwrap());
        let (it, removed) = db.find_item_by_repo("o/x").unwrap().unwrap();
        assert_eq!((it.id, removed), (new, false));
        // 戻すものが無い（外していない）ときは、false
        assert!(!db.restore_item(new).unwrap());
        // 別のリポジトリは、混ざらない
        assert!(db.find_item_by_repo("o/other").unwrap().is_none());
    }

    #[test]
    fn list_all_items_spans_sessions_newest_first_and_hides_removed() {
        let db = TryDb::open_in_memory().unwrap();
        let s1 = db.create_session("").unwrap();
        let s2 = db.create_session("").unwrap();
        let (a, _) = db.add_item(s1, "https://github.com/o/a", "o/a").unwrap();
        let (b, _) = db.add_item(s1, "https://github.com/o/b", "o/b").unwrap();
        let (c, _) = db.add_item(s2, "https://github.com/o/c", "o/c").unwrap();
        let ids = |db: &TryDb| db.list_all_items().unwrap().iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(&db), vec![c, b, a], "全セッションをまたいで、新しい順");
        db.remove_item(b).unwrap();
        assert_eq!(ids(&db), vec![c, a], "外したものだけが、消える");
        assert_eq!(db.list_all_items().unwrap().iter().map(|i| i.session_id).collect::<Vec<_>>(), vec![s2, s1]);
        db.remove_item(c).unwrap();
        db.remove_item(a).unwrap();
        assert!(ids(&db).is_empty());
    }

    #[test]
    fn removed_items_leave_the_list_but_keep_their_history_and_can_come_back() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (a, _) = db.add_item(s, "https://github.com/o/a", "o/a").unwrap();
        let (b, _) = db.add_item(s, "https://github.com/o/b", "o/b").unwrap();
        assert!(db.remove_item(a).unwrap());
        assert!(!db.remove_item(a).unwrap(), "2 回目は、何も起きない");
        assert!(!db.remove_item(9999).unwrap());
        let ids: Vec<i64> = db.list_items(s).unwrap().iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![b]);
        assert_eq!(db.list_sessions().unwrap()[0].item_count, 1, "セッションの件数にも数えない");
        // 履歴（行そのもの・取得・評価）は残る
        assert!(db.get_item(a).unwrap().is_some());
        // もう一度登録すると、同じ id で戻る（重複の行を作らない）
        let (again, changed) = db.add_item(s, "https://github.com/o/a", "o/a").unwrap();
        assert_eq!((again, changed), (a, true));
        assert_eq!(db.list_items(s).unwrap().len(), 2);
        let (same, changed2) = db.add_item(s, "https://github.com/o/a", "o/a").unwrap();
        assert_eq!((same, changed2), (a, false), "削除していないものは、重複");
    }

    #[test]
    fn run_records_roundtrip_and_commands_are_append_only() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let id = db.create_run(&NewRun { item_id: item, evaluation_id: None, backend: "fake", image: "img", approval_hash: "h" }).unwrap();
        assert_eq!(db.get_run(id).unwrap().unwrap().status, "approved");
        db.start_run(id, "c1", Some(100)).unwrap();
        db.add_run_command(id, 0, &["pip".into(), "install".into(), "x y".into()], Some(0), false, 12, "out", "err").unwrap();
        db.finish_run(id, "ok", None, Some(200), "deleted").unwrap();
        let r = db.get_run(id).unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.data_size_before_kb, r.data_size_after_kb), ("ok", "deleted", Some(100), Some(200)));
        assert!(r.started_at.is_some() && r.finished_at.is_some());
        let cmds = db.list_run_commands(id).unwrap();
        assert_eq!(cmds[0].argv, vec!["pip", "install", "x y"], "空白を含む引数も、そのまま残る");
        assert!(db.raw().execute("UPDATE run_commands SET exit_code = 1", []).is_err());
        assert!(db.raw().execute("DELETE FROM run_commands", []).is_err());
        assert!(db.raw().execute("DELETE FROM runs", []).is_err());
        assert!(db.add_run_command(id, 0, &[], None, false, 0, "", "").is_err(), "同じ番号の二重記録は拒否");
    }

    #[test]
    fn migration_sets_version_and_is_idempotent() {
        let db = TryDb::open_in_memory().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn a_v3_db_with_runs_opens_as_v4_and_old_runs_become_direct() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let run = db.create_run(&NewRun { item_id: item, evaluation_id: None, backend: "b", image: "i", approval_hash: "h" }).unwrap();
        // 版 3 の形に戻す（版 4 の列を落とす）
        db.raw()
            .execute_batch(
                "ALTER TABLE evaluations DROP COLUMN depth; ALTER TABLE runs DROP COLUMN mode; ALTER TABLE runs DROP COLUMN published_port; ALTER TABLE runs DROP COLUMN ready_ms;
                 ALTER TABLE runs DROP COLUMN server_log_tail; ALTER TABLE runs DROP COLUMN stop_reason; DROP TABLE translations; ALTER TABLE runs DROP COLUMN serve_container_port; ALTER TABLE runs DROP COLUMN serve_extra_json; ALTER TABLE runs DROP COLUMN sample_json;
                 DROP TRIGGER run_egress_no_update; DROP TRIGGER run_egress_no_delete; DROP TABLE run_egress; ALTER TABLE runs DROP COLUMN egress_tools; ALTER TABLE runs DROP COLUMN egress_dropped; PRAGMA user_version = 3;",
            )
            .unwrap();
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        let r = db.get_run(run).unwrap().unwrap();
        assert_eq!((r.mode.as_str(), r.published_port, r.ready_ms, r.stop_reason), ("direct", None, None, None));
        db.mark_serve(run, 18080).unwrap();
        db.finish_serve(run, Some(1200), "log", "user").unwrap();
        let r = db.get_run(run).unwrap().unwrap();
        assert_eq!((r.mode.as_str(), r.published_port, r.ready_ms, r.stop_reason.as_deref()), ("serve", Some(18080), Some(1200), Some("user")));
    }

    /// 版 8 の古い DB（評価が入っている）は、移行で開き、既存の評価は depth = 1（評価 1）になる。追記のみは、移行後も守られる
    #[test]
    fn a_version_8_database_with_evaluations_is_upgraded_and_old_evaluations_are_depth_1() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let fid = db.save_fetch(item, &fetched()).unwrap();
        db.add_evaluation(&NewEvaluation { depth: 1, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 3,
            result_json: Some("{\"v\":1}"), injection_level: None, duration_ms: None, cost_usd: Some(0.05), ok: true, error: None }).unwrap();
        // 版 8 の形に戻す（depth 列を落とす）
        db.raw().execute_batch("ALTER TABLE evaluations DROP COLUMN depth; PRAGMA user_version = 8;").unwrap();
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), 9);
        let old = db.latest_evaluation(item).unwrap().unwrap();
        assert_eq!((old.depth, old.result_json.as_deref(), old.cost_usd), (1, Some("{\"v\":1}"), Some(0.05)), "既存の評価は、そのまま・depth は 1");
        // 追記のみは、列を足したあとも守られる
        assert!(db.raw().execute("UPDATE evaluations SET depth = 2", []).is_err(), "UPDATE は拒否される");
        assert!(db.raw().execute("DELETE FROM evaluations", []).is_err(), "DELETE は拒否される");
        // 移行をもう一度呼んでも、壊れない
        db.migrate().unwrap();
        assert_eq!(db.list_evaluations(item).unwrap().len(), 1);
    }

    /// 評価の深さは、書いた値のまま、`latest_evaluation`・`list_evaluations`・`history` から読める
    #[test]
    fn the_depth_of_an_evaluation_round_trips_through_every_reader() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let fid = db.save_fetch(item, &fetched()).unwrap();
        for depth in [1, 2] {
            db.add_evaluation(&NewEvaluation { depth, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 3,
                result_json: Some("{}"), injection_level: None, duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
        }
        let list = db.list_evaluations(item).unwrap();
        assert_eq!(list.iter().map(|e| (e.version, e.depth)).collect::<Vec<_>>(), vec![(2, 2), (1, 1)]);
        assert_eq!(db.latest_evaluation(item).unwrap().unwrap().depth, 2);
        assert_eq!(db.latest_ok_evaluation(item).unwrap().unwrap().depth, 2);
        let h = db.history("o/r").unwrap();
        assert_eq!(h.iter().map(|(_, e)| (e.version, e.depth)).collect::<Vec<_>>(), vec![(2, 2), (1, 1)]);
    }

    /// 取得は、評価の深さで区別する。評価 1 は評価 2 の取得を読まず、評価 2 は評価 2 の取得だけを読む。前の版の記録（印なし）は、評価 1
    #[test]
    fn the_latest_fetch_is_chosen_by_depth() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        assert!(db.latest_fetch_at_depth(item, 1).unwrap().is_none());
        let d1_old = db.save_fetch(item, &fetched()).unwrap();
        assert!(db.latest_fetch_at_depth(item, 2).unwrap().is_none(), "評価 2 の取得が無ければ、無い");
        let d2 = db.save_fetch_with(item, &fetched(), true).unwrap();
        let d1_new = db.save_fetch(item, &fetched()).unwrap();
        assert_eq!(db.latest_fetch_at_depth(item, 1).unwrap().unwrap().id, d1_new);
        assert_eq!(db.latest_fetch_at_depth(item, 2).unwrap().unwrap().id, d2);
        assert!(db.latest_fetch_at_depth(item, 2).unwrap().unwrap().meta.required_reads);
        assert_eq!(db.latest_fetch(item).unwrap().unwrap().id, d1_new, "最新の取得（深さを問わない）は、今までどおり");
        // 印のない記録（前の版）は、評価 1 の取得
        db.raw().execute("UPDATE fetches SET meta_json = json_remove(meta_json, '$.required_reads') WHERE id = ?1", [d2]).unwrap();
        assert!(db.latest_fetch_at_depth(item, 2).unwrap().is_none());
        assert!(!db.fetch_by_id(d1_old).unwrap().unwrap().meta.required_reads);
    }

    /// 「主の評価」（決めたこと 20）: 評価 2 があれば最新の評価 2、なければ最新の評価 1。最新（`latest_evaluation`）は、深さを問わない
    #[test]
    fn the_main_evaluation_prefers_depth_2_over_a_newer_depth_1() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let (other, _) = db.add_item(s, "https://github.com/o/other", "o/other").unwrap();
        let fid = db.save_fetch(item, &fetched()).unwrap();
        let fid_o = db.save_fetch(other, &fetched()).unwrap();
        let add = |it: i64, f: i64, depth: i64, ok: bool| {
            db.add_evaluation(&NewEvaluation { depth, item_id: it, fetch_id: f, model: "m", prompt_hash: "h", schema_version: 3,
                result_json: if ok { Some("{}") } else { None }, injection_level: None, duration_ms: None, cost_usd: None, ok, error: if ok { None } else { Some("x") } }).unwrap();
        };
        assert!(db.main_evaluation(item).unwrap().is_none() && db.main_ok_evaluation(item).unwrap().is_none());
        add(item, fid, 1, true); // 版 1
        add(item, fid, 2, true); // 版 2（評価 2）
        add(item, fid, 1, true); // 版 3（あとの評価 1）
        add(other, fid_o, 1, true); // 別の品目は、評価 1 だけ
        assert_eq!(db.latest_evaluation(item).unwrap().unwrap().version, 3, "最新は、深さを問わない");
        assert_eq!(db.main_evaluation(item).unwrap().unwrap().version, 2, "主は、評価 2");
        assert_eq!(db.main_ok_evaluation(item).unwrap().unwrap().version, 2);
        add(item, fid, 2, false); // 版 4: 評価 2 のやり直しが失敗
        assert_eq!(db.main_evaluation(item).unwrap().unwrap().version, 4, "直近の失敗は、直近として見える");
        assert_eq!(db.main_ok_evaluation(item).unwrap().unwrap().version, 2, "前の成功した評価 2 は、隠れない");
        add(item, fid, 1, true); // 版 5: そのあとの評価 1 の成功
        assert_eq!(db.main_evaluation(item).unwrap().unwrap().version, 2, "古い失敗（版 4）は、あとの成功を隠さない。主は、成功した評価 2");
        // 評価 1 の成功の前に、評価 2 が失敗しただけの品目: 古い失敗は、新しい成功を隠さない
        add(other, fid_o, 2, false); // 版 2: 評価 2 が失敗
        assert!(!db.main_evaluation(other).unwrap().unwrap().ok, "直近が失敗なら、その失敗が見える");
        assert_eq!(db.main_ok_evaluation(other).unwrap().unwrap().version, 1, "成功した評価 1 は、残る");
        add(other, fid_o, 1, true); // 版 3: 評価 1 を取り直して成功
        let m = db.main_evaluation(other).unwrap().unwrap();
        assert_eq!((m.ok, m.version, m.depth), (true, 3, 1), "新しい成功が、古い失敗に隠されない");
        let m = db.main_ok_evaluations().unwrap();
        assert_eq!((m.get(&item).unwrap().version, m.get(&item).unwrap().depth), (2, 2));
        assert_eq!(m.get(&other).unwrap().depth, 1, "評価 1 だけの品目は、評価 1");
        assert_eq!(m.len(), 2);
    }

    /// 評価 2 の取得は、評価済みの品目の状態を下げない。まだ取得していない品目は、取得済みにする
    #[test]
    fn a_depth_2_fetch_does_not_downgrade_the_item_status() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (done, _) = db.add_item(s, "https://github.com/o/done", "o/done").unwrap();
        let (fresh, _) = db.add_item(s, "https://github.com/o/fresh", "o/fresh").unwrap();
        db.set_item_status(done, "evaluated").unwrap();
        db.save_fetch_with(done, &fetched(), true).unwrap();
        db.save_fetch_with(fresh, &fetched(), true).unwrap();
        assert_eq!(db.get_item(done).unwrap().unwrap().status, "evaluated");
        assert_eq!(db.get_item(fresh).unwrap().unwrap().status, "fetched");
        db.save_fetch(done, &fetched()).unwrap();
        assert_eq!(db.get_item(done).unwrap().unwrap().status, "fetched", "評価 1 の取得は、今までどおり");
    }

    #[test]
    fn newer_db_version_is_refused() {
        let db = TryDb::open_in_memory().unwrap();
        db.raw().execute_batch("PRAGMA user_version = 99;").unwrap();
        let e = db.migrate().unwrap_err().to_string();
        assert!(e.contains("新しい版"), "{e}");
    }

    #[test]
    fn items_are_deduped_within_session_but_not_across() {
        let db = TryDb::open_in_memory().unwrap();
        let s1 = db.create_session("a").unwrap();
        let s2 = db.create_session("b").unwrap();
        let (a, new_a) = db.add_item(s1, "https://github.com/o/r", "o/r").unwrap();
        let (b, new_b) = db.add_item(s1, "https://github.com/o/r", "o/r").unwrap();
        let (c, new_c) = db.add_item(s2, "https://github.com/o/r", "o/r").unwrap();
        assert_eq!(a, b);
        assert!(new_a && !new_b && new_c);
        assert_ne!(a, c);
        assert_eq!(db.latest_session_id().unwrap(), Some(s2));
        assert_eq!(db.list_items(s1).unwrap().len(), 1);
        assert_eq!(db.list_sessions().unwrap()[0].item_count, 1);
    }

    #[test]
    fn fetch_roundtrip_keeps_sha_files_and_meta() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let r = fetched();
        let fid = db.save_fetch(item, &r).unwrap();
        let f = db.latest_fetch(item).unwrap().unwrap();
        assert_eq!(f.id, fid);
        assert_eq!(f.ref_sha, SHA);
        assert_eq!(f.license.as_deref(), Some("MIT"));
        assert_eq!(f.meta.listing_total, r.listing_total);
        let files = db.fetch_files(fid).unwrap();
        assert_eq!(files, r.files);
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "fetched");
    }

    #[test]
    fn evaluations_get_sequential_versions_and_are_append_only() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let fid = db.save_fetch(item, &fetched()).unwrap();

        db.add_evaluation(&new_eval(item, fid, true)).unwrap();
        db.add_evaluation(&new_eval(item, fid, false)).unwrap();
        let latest = db.latest_evaluation(item).unwrap().unwrap();
        assert_eq!(latest.version, 2);
        assert!(!latest.ok);

        // 上書き・削除はできない
        let upd = db.raw().execute("UPDATE evaluations SET model = 'x'", []);
        assert!(upd.is_err());
        let del = db.raw().execute("DELETE FROM evaluations", []);
        assert!(del.is_err());
        assert_eq!(db.latest_evaluation(item).unwrap().unwrap().model, "test-model");
    }

    #[test]
    fn failed_evaluation_does_not_mark_item_evaluated() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let fid = db.save_fetch(item, &fetched()).unwrap();
        db.add_evaluation(&new_eval(item, fid, false)).unwrap();
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "fetched");
        db.add_evaluation(&new_eval(item, fid, true)).unwrap();
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "evaluated");
    }

    #[test]
    fn history_spans_sessions_for_same_repo() {
        let db = TryDb::open_in_memory().unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let s = db.create_session("").unwrap();
            let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
            let fid = db.save_fetch(item, &fetched()).unwrap();
            db.add_evaluation(&new_eval(item, fid, true)).unwrap();
            ids.push(s);
        }
        let h = db.history("o/r").unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].0, ids[1]);
        assert!(db.history("x/y").unwrap().is_empty());
    }

    #[test]
    fn fetch_by_id_returns_that_fetch_not_the_latest() {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let first = db.save_fetch(item, &fetched()).unwrap();
        let second = db.save_fetch(item, &fetched()).unwrap();
        assert_ne!(first, second);
        assert_eq!(db.latest_fetch(item).unwrap().unwrap().id, second);
        assert_eq!(db.fetch_by_id(first).unwrap().unwrap().id, first);
        assert!(db.fetch_by_id(9999).unwrap().is_none());
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let db = TryDb::open_in_memory().unwrap();
        let r = db.raw().execute(
            "INSERT INTO items (session_id, url, repo, created_at) VALUES (999, 'u', 'r', 't')",
            [],
        );
        assert!(r.is_err());
    }
}
