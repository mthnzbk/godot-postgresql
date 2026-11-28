use godot::builtin::{GString, PackedStringArray, VarArray, VarDictionary, Variant};
use godot::prelude::*;
use tokio_postgres::Row;

use crate::types::{pg_value_to_variant, row_to_pg_values, PgValue};

/// Thread-safe PostgreSQL error details.
#[derive(Debug, Clone)]
pub struct PgErrorInfo {
    pub message: String,
    pub code: String,
    pub detail: String,
}

impl PgErrorInfo {
    pub fn simple(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            code: String::new(),
            detail: String::new(),
        }
    }

    pub fn from_pg_error(err: &tokio_postgres::Error) -> Self {
        if let Some(db_err) = err.as_db_error() {
            Self {
                message: db_err.message().to_string(),
                code: db_err.code().code().to_string(),
                detail: db_err.detail().unwrap_or_default().to_string(),
            }
        } else {
            Self {
                message: err.to_string(),
                code: String::new(),
                detail: String::new(),
            }
        }
    }
}

/// Thread-safe query result produced on a Tokio worker and materialized on the Godot main thread.
#[derive(Debug, Clone)]
pub struct RawQueryResult {
    pub ok: bool,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<PgValue>>,
    pub affected_rows: i64,
    pub error: Option<PgErrorInfo>,
}

impl RawQueryResult {
    pub fn ok_empty(affected_rows: u64) -> Self {
        Self {
            ok: true,
            columns: Vec::new(),
            rows: Vec::new(),
            affected_rows: affected_rows as i64,
            error: None,
        }
    }

    pub fn from_rows(pg_rows: &[Row]) -> Self {
        let columns: Vec<String> = pg_rows
            .first()
            .map(|r| r.columns().iter().map(|c| c.name().to_string()).collect())
            .unwrap_or_default();

        let rows: Vec<Vec<PgValue>> = pg_rows.iter().map(row_to_pg_values).collect();
        let count = rows.len() as i64;

        Self {
            ok: true,
            columns,
            rows,
            affected_rows: count,
            error: None,
        }
    }

    pub fn from_error(err: PgErrorInfo) -> Self {
        Self {
            ok: false,
            columns: Vec::new(),
            rows: Vec::new(),
            affected_rows: 0,
            error: Some(err),
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self::from_error(PgErrorInfo::simple(msg))
    }

    pub fn pg_err(err: &tokio_postgres::Error) -> Self {
        Self::from_error(PgErrorInfo::from_pg_error(err))
    }
}

/// Result object returned to GDScript for every PostgreSQL query or command.
#[derive(GodotClass)]
#[class(base=RefCounted)]
pub struct PostgresResult {
    base: Base<RefCounted>,
    #[var]
    pub ok: bool,
    #[var]
    pub rows: VarArray,
    #[var]
    pub columns: PackedStringArray,
    #[var]
    pub affected_rows: i64,
    #[var]
    pub error_message: GString,
    #[var]
    pub error_code: GString,
    #[var]
    pub error_detail: GString,
}

#[godot_api]
impl IRefCounted for PostgresResult {
    fn init(base: Base<RefCounted>) -> Self {
        Self {
            base,
            ok: false,
            rows: VarArray::new(),
            columns: PackedStringArray::new(),
            affected_rows: 0,
            error_message: GString::new(),
            error_code: GString::new(),
            error_detail: GString::new(),
        }
    }
}

impl PostgresResult {
    /// Materializes a thread-safe `RawQueryResult` into a Godot `Gd<PostgresResult>`
    /// (must be called on the Godot main thread).
    pub fn from_raw(raw: &RawQueryResult) -> Gd<Self> {
        let mut columns = PackedStringArray::new();
        for col in &raw.columns {
            columns.push(&GString::from(col.as_str()));
        }

        let mut rows = VarArray::new();
        for row_vals in &raw.rows {
            let mut dict = VarDictionary::new();
            for (col_name, val) in raw.columns.iter().zip(row_vals.iter()) {
                dict.set(&GString::from(col_name.as_str()), &pg_value_to_variant(val));
            }
            rows.push(&dict.to_variant());
        }

        let (error_message, error_code, error_detail) = match &raw.error {
            Some(e) => (
                GString::from(e.message.as_str()),
                GString::from(e.code.as_str()),
                GString::from(e.detail.as_str()),
            ),
            None => (GString::new(), GString::new(), GString::new()),
        };

        Gd::from_init_fn(|base| Self {
            base,
            ok: raw.ok,
            rows,
            columns,
            affected_rows: raw.affected_rows,
            error_message,
            error_code,
            error_detail,
        })
    }
}

#[godot_api]
impl PostgresResult {
    /// Returns true if the operation succeeded without errors.
    #[func]
    pub fn is_ok(&self) -> bool {
        self.ok
    }

    /// Returns true if there are no rows in the result set.
    #[func]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Returns the number of rows returned by the query.
    #[func]
    pub fn row_count(&self) -> i64 {
        self.rows.len() as i64
    }

    /// Returns the first row as a Dictionary, or null if no rows were returned.
    #[func]
    pub fn first(&self) -> Variant {
        if self.rows.is_empty() {
            Variant::nil()
        } else {
            self.rows.at(0)
        }
    }

    /// Returns the first column value of the first row (e.g. for `SELECT COUNT(*)`), or null.
    #[func]
    pub fn scalar(&self) -> Variant {
        if self.rows.is_empty() || self.columns.is_empty() {
            return Variant::nil();
        }
        let first_row = self.rows.at(0);
        if let Ok(dict) = first_row.try_to::<VarDictionary>() {
            let first_col = self.columns.get(0).unwrap_or_default();
            dict.get(&first_col).unwrap_or_else(Variant::nil)
        } else {
            Variant::nil()
        }
    }

    /// Serializes this result summary into a Dictionary (useful for logging/debugging).
    #[func]
    pub fn to_dict(&self) -> VarDictionary {
        let mut dict = VarDictionary::new();
        dict.set("ok", self.ok);
        dict.set("row_count", self.rows.len() as i64);
        dict.set("affected_rows", self.affected_rows);
        dict.set("columns", &self.columns);
        dict.set("rows", &self.rows);
        dict.set("error_message", &self.error_message);
        dict.set("error_code", &self.error_code);
        dict.set("error_detail", &self.error_detail);
        dict
    }
}
