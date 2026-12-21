//! Preserve deletion recovery identity without importing old matching evidence.
use dupesift_core::{Error, NormalizedPath, Result};
use dupesift_db::map_err;
use dupesift_db::repo::SystemMetadataRepo;
use rusqlite::{Connection, params_from_iter, types::Value};

pub(crate) const GROUP_FLOOR_KEY: &str = "rebuild_history_group_floor";

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    conn.prepare(&format!("PRAGMA table_info({table})"))
        .map_err(map_err)?
        .query_map([], |r| r.get(1))
        .map_err(map_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(map_err)
}

struct Table {
    name: &'static str,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

impl Table {
    fn read(
        conn: &Connection,
        name: &'static str,
        fields: &[&str],
        filter: &str,
        order: &str,
    ) -> Result<Self> {
        let available = columns(conn, name)?;
        let columns: Vec<_> = fields
            .iter()
            .filter(|f| available.iter().any(|c| c == **f))
            .map(|f| (*f).to_owned())
            .collect();
        let rows = if columns.is_empty() {
            Vec::new()
        } else {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {} FROM {name} {filter} ORDER BY {order}",
                    columns.join(",")
                ))
                .map_err(map_err)?;
            stmt.query_map([], |r| (0..columns.len()).map(|i| r.get(i)).collect())
                .map_err(map_err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(map_err)?
        };
        Ok(Self {
            name,
            columns,
            rows,
        })
    }

    fn restore(&self, conn: &Connection) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let mut stmt = conn
            .prepare(&format!(
                "INSERT INTO {} ({}) VALUES ({})",
                self.name,
                self.columns.join(","),
                dupesift_db::placeholders(self.columns.len())
            ))
            .map_err(map_err)?;
        for row in &self.rows {
            stmt.execute(params_from_iter(row)).map_err(map_err)?;
        }
        Ok(())
    }

    fn verify(&self, conn: &Connection) -> Result<bool> {
        if self.columns.is_empty() {
            return Ok(true);
        }
        let order = if self.name == "delete_batch_files" {
            "batch_id,file_id"
        } else {
            "id"
        };
        let fields: Vec<_> = self.columns.iter().map(String::as_str).collect();
        let actual = Self::read(conn, self.name, &fields, "", order)?;
        Ok(actual.rows == self.rows)
    }
}

fn reencode_legacy_history_paths(
    conn: &Connection,
    files: &mut Table,
    members: &mut Table,
) -> Result<()> {
    let legacy_paths = crate::path_profile::requires_rebuild(conn)?;
    for row in &mut files.rows {
        let Value::Text(path) = &row[1] else {
            return Err(Error::Database("Invalid journal file path".into()));
        };
        let stored_path = if legacy_paths {
            NormalizedPath::new(path).as_str().to_owned()
        } else {
            path.clone()
        };
        row[1] = Value::Text(stored_path.clone());
        row.push(Value::Text(
            NormalizedPath::from_storage(stored_path).compare_key(),
        ));
    }
    if legacy_paths {
        let path_column = members
            .columns
            .iter()
            .position(|column| column == "path")
            .ok_or_else(|| Error::Database("Journal path column is missing".into()))?;
        for row in &mut members.rows {
            let Value::Text(path) = &row[path_column] else {
                return Err(Error::Database("Invalid journal member path".into()));
            };
            row[path_column] = Value::Text(NormalizedPath::new(path).as_str().to_owned());
        }
    }
    Ok(())
}

pub(crate) struct DeleteHistory {
    files: Table,
    batches: Table,
    members: Table,
    group_floor: i64,
}

impl DeleteHistory {
    pub(crate) fn read(conn: &Connection) -> Result<Self> {
        let batch_columns = columns(conn, "delete_batches")?;
        if batch_columns.iter().any(|c| c == "status") {
            let pending: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM delete_batches WHERE status='PENDING'",
                    [],
                    |r| r.get(0),
                )
                .map_err(map_err)?;
            if pending != 0 {
                return Err(Error::Database("Unresolved pending deletions block rebuild; resolve recovery in the previous version before retrying".into()));
            }
        }
        let batches = Table::read(
            conn,
            "delete_batches",
            &[
                "id",
                "group_id",
                "trust_level",
                "non_transitive",
                "best_file_id",
                "group_dropped",
                "mode",
                "created_at",
                "status",
                "batch_kind",
                "link_kind",
                "undone_at",
            ],
            "",
            "id",
        )?;
        let mut members = Table::read(
            conn,
            "delete_batch_files",
            &["batch_id", "file_id", "path", "role"],
            "",
            "batch_id,file_id",
        )?;
        let mut files = Table::read(
            conn,
            "files",
            &[
                "id",
                "path",
                "size_bytes",
                "mtime_ns",
                "inode",
                "content_hash",
                "first_seen_at",
                "last_seen_at",
                "deleted_at",
            ],
            if batch_columns.is_empty() {
                "WHERE 0"
            } else {
                "WHERE id IN (SELECT file_id FROM delete_batch_files UNION SELECT best_file_id FROM delete_batches WHERE best_file_id IS NOT NULL)"
            },
            "id",
        )?;
        files.columns.push("path_key".into());
        reencode_legacy_history_paths(conn, &mut files, &mut members)?;
        let group_floor = if batch_columns.is_empty() {
            0
        } else {
            conn.query_row(
                "SELECT COALESCE(MAX(group_id),0) FROM delete_batches",
                [],
                |r| r.get(0),
            )
            .map_err(map_err)?
        };
        Ok(Self {
            files,
            batches,
            members,
            group_floor,
        })
    }

    pub(crate) fn restore(&self, conn: &Connection) -> Result<()> {
        self.files.restore(conn)?;
        self.batches.restore(conn)?;
        self.members.restore(conn)?;
        if self.group_floor > 0 {
            // Historic IDs belong to undo records, not newly computed groups.
            conn.execute("INSERT INTO sqlite_sequence(name,seq) SELECT 'duplicate_groups',?1 WHERE NOT EXISTS(SELECT 1 FROM sqlite_sequence WHERE name='duplicate_groups')", [self.group_floor]).map_err(map_err)?;
            conn.execute(
                "UPDATE sqlite_sequence SET seq=MAX(seq,?1) WHERE name='duplicate_groups'",
                [self.group_floor],
            )
            .map_err(map_err)?;
            SystemMetadataRepo::new(conn).set(GROUP_FLOOR_KEY, &self.group_floor.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn verify(&self, conn: &Connection) -> Result<bool> {
        Ok(self.files.verify(conn)? && self.batches.verify(conn)? && self.members.verify(conn)?)
    }
}

pub(crate) fn is_historic_group(conn: &Connection, group_id: i64) -> Result<bool> {
    Ok(SystemMetadataRepo::new(conn)
        .get(GROUP_FLOOR_KEY)?
        .and_then(|v| v.parse::<i64>().ok())
        .is_some_and(|floor| group_id <= floor))
}
