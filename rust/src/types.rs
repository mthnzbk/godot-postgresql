use std::error::Error;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use godot::builtin::{
    GString, PackedByteArray, PackedFloat32Array, PackedFloat64Array, PackedInt32Array,
    PackedInt64Array, PackedStringArray, VarArray, VarDictionary, Variant, VariantType,
};
use godot::meta::ToGodot;
use rust_decimal::Decimal;
use serde_json::Value as JsonValue;
use tokio_postgres::types::{FromSql, IsNull, Kind, ToSql, Type};
use tokio_postgres::Row;
use uuid::Uuid;

/// Thread-safe intermediate value for crossing between the Godot main thread and Tokio workers.
#[derive(Debug, Clone)]
pub enum PgValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    Json(JsonValue),
    Array(Vec<PgValue>),
    Object(Vec<(String, PgValue)>),
}

/// Wrapper for custom PostgreSQL ENUM values (whose binary wire format is UTF-8 text).
#[derive(Debug, Clone)]
struct PgEnumText(Option<String>);

impl ToSql for PgEnumText {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut tokio_postgres::types::private::BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        match &self.0 {
            None => Ok(IsNull::Yes),
            Some(s) => {
                out.extend_from_slice(s.as_bytes());
                Ok(IsNull::No)
            }
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(ty.kind(), Kind::Enum(_))
            || matches!(
                *ty,
                Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN
            )
    }

    tokio_postgres::types::to_sql_checked!();
}

/// Wrapper for safely reading unknown or enum columns as raw bytes / UTF-8 text without panicking.
struct RawCell(Option<Vec<u8>>);

impl<'a> FromSql<'a> for RawCell {
    fn from_sql(_ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        Ok(RawCell(Some(raw.to_vec())))
    }

    fn from_sql_null(_ty: &Type) -> Result<Self, Box<dyn Error + Sync + Send>> {
        Ok(RawCell(None))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

/// Converts a Godot `VarArray` of query parameters into thread-safe `Vec<PgValue>`.
pub fn variants_to_pg_values(arr: &VarArray) -> Vec<PgValue> {
    let mut out = Vec::with_capacity(arr.len());
    for v in arr.iter_shared() {
        out.push(variant_to_pg_value(&v));
    }
    out
}

/// Converts a single Godot `Variant` into a thread-safe `PgValue`.
pub fn variant_to_pg_value(v: &Variant) -> PgValue {
    match v.get_type() {
        VariantType::NIL => PgValue::Null,
        VariantType::BOOL => PgValue::Bool(v.to::<bool>()),
        VariantType::INT => PgValue::Int(v.to::<i64>()),
        VariantType::FLOAT => PgValue::Float(v.to::<f64>()),
        VariantType::STRING | VariantType::STRING_NAME | VariantType::NODE_PATH => {
            PgValue::String(v.to::<GString>().to_string())
        }
        VariantType::PACKED_BYTE_ARRAY => {
            let bytes = v.to::<PackedByteArray>();
            PgValue::Bytes(bytes.to_vec())
        }
        VariantType::PACKED_INT32_ARRAY => {
            let a = v.to::<PackedInt32Array>();
            PgValue::Array(a.as_slice().iter().map(|&x| PgValue::Int(x as i64)).collect())
        }
        VariantType::PACKED_INT64_ARRAY => {
            let a = v.to::<PackedInt64Array>();
            PgValue::Array(a.as_slice().iter().map(|&x| PgValue::Int(x)).collect())
        }
        VariantType::PACKED_FLOAT32_ARRAY => {
            let a = v.to::<PackedFloat32Array>();
            PgValue::Array(a.as_slice().iter().map(|&x| PgValue::Float(x as f64)).collect())
        }
        VariantType::PACKED_FLOAT64_ARRAY => {
            let a = v.to::<PackedFloat64Array>();
            PgValue::Array(a.as_slice().iter().map(|&x| PgValue::Float(x)).collect())
        }
        VariantType::PACKED_STRING_ARRAY => {
            let a = v.to::<PackedStringArray>();
            PgValue::Array(
                a.as_slice()
                    .iter()
                    .map(|s| PgValue::String(s.to_string()))
                    .collect(),
            )
        }
        VariantType::ARRAY => {
            let a = v.to::<VarArray>();
            let items = a.iter_shared().map(|item| variant_to_pg_value(&item)).collect();
            PgValue::Array(items)
        }
        VariantType::DICTIONARY => {
            let d = v.to::<VarDictionary>();
            let mut entries = Vec::with_capacity(d.len());
            for (k, val) in d.iter_shared() {
                let key_str = k.stringify().to_string();
                entries.push((key_str, variant_to_pg_value(&val)));
            }
            PgValue::Object(entries)
        }
        _ => PgValue::String(v.stringify().to_string()),
    }
}

/// Converts a `PgValue` back to a Godot `Variant` (must be called on the Godot main thread).
pub fn pg_value_to_variant(val: &PgValue) -> Variant {
    match val {
        PgValue::Null => Variant::nil(),
        PgValue::Bool(b) => b.to_variant(),
        PgValue::Int(i) => i.to_variant(),
        PgValue::Float(f) => f.to_variant(),
        PgValue::String(s) => GString::from(s.as_str()).to_variant(),
        PgValue::Bytes(bytes) => PackedByteArray::from(bytes.as_slice()).to_variant(),
        PgValue::Json(j) => json_to_variant(j),
        PgValue::Array(items) => {
            let mut arr = VarArray::new();
            for item in items {
                arr.push(&pg_value_to_variant(item));
            }
            arr.to_variant()
        }
        PgValue::Object(entries) => {
            let mut dict = VarDictionary::new();
            for (k, v) in entries {
                dict.set(&GString::from(k.as_str()), &pg_value_to_variant(v));
            }
            dict.to_variant()
        }
    }
}

fn json_to_variant(j: &JsonValue) -> Variant {
    match j {
        JsonValue::Null => Variant::nil(),
        JsonValue::Bool(b) => b.to_variant(),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_variant()
            } else if let Some(u) = n.as_u64() {
                (u as i64).to_variant()
            } else if let Some(f) = n.as_f64() {
                f.to_variant()
            } else {
                GString::from(n.to_string().as_str()).to_variant()
            }
        }
        JsonValue::String(s) => GString::from(s.as_str()).to_variant(),
        JsonValue::Array(items) => {
            let mut arr = VarArray::new();
            for item in items {
                arr.push(&json_to_variant(item));
            }
            arr.to_variant()
        }
        JsonValue::Object(map) => {
            let mut dict = VarDictionary::new();
            for (k, v) in map {
                dict.set(&GString::from(k.as_str()), &json_to_variant(v));
            }
            dict.to_variant()
        }
    }
}

fn pg_value_to_json(val: &PgValue) -> Result<JsonValue, String> {
    match val {
        PgValue::Null => Ok(JsonValue::Null),
        PgValue::Bool(b) => Ok(JsonValue::Bool(*b)),
        PgValue::Int(i) => Ok(JsonValue::Number((*i).into())),
        PgValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(JsonValue::Number)
            .ok_or_else(|| format!("Float value {} cannot be represented in JSON", f)),
        PgValue::String(s) => {
            // If the string is already valid JSON object/array/primitive, parse it; otherwise treat as JSON string
            match serde_json::from_str::<JsonValue>(s) {
                Ok(parsed) => Ok(parsed),
                Err(_) => Ok(JsonValue::String(s.clone())),
            }
        }
        PgValue::Bytes(b) => Ok(JsonValue::Array(
            b.iter().map(|&byte| JsonValue::Number(byte.into())).collect(),
        )),
        PgValue::Json(j) => Ok(j.clone()),
        PgValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(pg_value_to_json(item)?);
            }
            Ok(JsonValue::Array(out))
        }
        PgValue::Object(entries) => {
            let mut map = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                map.insert(k.clone(), pg_value_to_json(v)?);
            }
            Ok(JsonValue::Object(map))
        }
    }
}

fn parse_naive_datetime(s: &str) -> Result<NaiveDateTime, String> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.naive_utc());
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Ok(dt);
        }
    }
    Err(format!(
        "Cannot parse '{}' as TIMESTAMP (expected ISO-8601 e.g. '2026-01-15T12:30:00')",
        s
    ))
}

fn parse_utc_datetime(s: &str) -> Result<DateTime<Utc>, String> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }
    parse_naive_datetime(s).map(|ndt| ndt.and_utc())
}

/// Adapts GDScript parameter values to match the exact PostgreSQL parameter types
/// inferred by `prepare_cached(sql)`.
pub fn bind_params(
    values: &[PgValue],
    param_types: &[Type],
) -> Result<Vec<Box<dyn ToSql + Sync + Send>>, String> {
    if values.len() != param_types.len() {
        return Err(format!(
            "Parameter count mismatch: SQL expects {} parameter(s), but {} were provided",
            param_types.len(),
            values.len()
        ));
    }

    let mut bound: Vec<Box<dyn ToSql + Sync + Send>> = Vec::with_capacity(values.len());

    for (idx, (val, ty)) in values.iter().zip(param_types.iter()).enumerate() {
        let pos = idx + 1;
        let boxed: Box<dyn ToSql + Sync + Send> = match *ty {
            Type::BOOL => {
                let v: Option<bool> = match val {
                    PgValue::Null => None,
                    PgValue::Bool(b) => Some(*b),
                    PgValue::Int(i) => Some(*i != 0),
                    PgValue::String(s) => match s.to_ascii_lowercase().as_str() {
                        "true" | "t" | "1" => Some(true),
                        "false" | "f" | "0" => Some(false),
                        _ => return Err(format!("Param ${}: cannot convert '{}' to BOOL", pos, s)),
                    },
                    _ => return Err(format!("Param ${}: expected BOOL", pos)),
                };
                Box::new(v)
            }
            Type::INT2 => {
                let v: Option<i16> = match val {
                    PgValue::Null => None,
                    PgValue::Int(i) => Some(
                        i16::try_from(*i)
                            .map_err(|_| format!("Param ${}: {} overflows INT2 (smallint)", pos, i))?,
                    ),
                    PgValue::Float(f) => Some(*f as i16),
                    PgValue::String(s) => Some(
                        s.parse::<i16>()
                            .map_err(|_| format!("Param ${}: cannot parse '{}' as INT2", pos, s))?,
                    ),
                    _ => return Err(format!("Param ${}: expected INT2", pos)),
                };
                Box::new(v)
            }
            Type::INT4 => {
                let v: Option<i32> = match val {
                    PgValue::Null => None,
                    PgValue::Int(i) => Some(
                        i32::try_from(*i)
                            .map_err(|_| format!("Param ${}: {} overflows INT4 (integer)", pos, i))?,
                    ),
                    PgValue::Float(f) => Some(*f as i32),
                    PgValue::String(s) => Some(
                        s.parse::<i32>()
                            .map_err(|_| format!("Param ${}: cannot parse '{}' as INT4", pos, s))?,
                    ),
                    _ => return Err(format!("Param ${}: expected INT4", pos)),
                };
                Box::new(v)
            }
            Type::INT8 => {
                let v: Option<i64> = match val {
                    PgValue::Null => None,
                    PgValue::Int(i) => Some(*i),
                    PgValue::Float(f) => Some(*f as i64),
                    PgValue::String(s) => Some(
                        s.parse::<i64>()
                            .map_err(|_| format!("Param ${}: cannot parse '{}' as INT8", pos, s))?,
                    ),
                    _ => return Err(format!("Param ${}: expected INT8", pos)),
                };
                Box::new(v)
            }
            Type::FLOAT4 => {
                let v: Option<f32> = match val {
                    PgValue::Null => None,
                    PgValue::Float(f) => Some(*f as f32),
                    PgValue::Int(i) => Some(*i as f32),
                    PgValue::String(s) => Some(
                        s.parse::<f32>()
                            .map_err(|_| format!("Param ${}: cannot parse '{}' as FLOAT4", pos, s))?,
                    ),
                    _ => return Err(format!("Param ${}: expected FLOAT4", pos)),
                };
                Box::new(v)
            }
            Type::FLOAT8 => {
                let v: Option<f64> = match val {
                    PgValue::Null => None,
                    PgValue::Float(f) => Some(*f),
                    PgValue::Int(i) => Some(*i as f64),
                    PgValue::String(s) => Some(
                        s.parse::<f64>()
                            .map_err(|_| format!("Param ${}: cannot parse '{}' as FLOAT8", pos, s))?,
                    ),
                    _ => return Err(format!("Param ${}: expected FLOAT8", pos)),
                };
                Box::new(v)
            }
            Type::NUMERIC => {
                let v: Option<Decimal> = match val {
                    PgValue::Null => None,
                    PgValue::Int(i) => Some(Decimal::from(*i)),
                    PgValue::Float(f) => Some(
                        Decimal::try_from(*f)
                            .map_err(|e| format!("Param ${}: invalid NUMERIC {}: {}", pos, f, e))?,
                    ),
                    PgValue::String(s) => Some(
                        s.parse::<Decimal>()
                            .map_err(|e| format!("Param ${}: invalid NUMERIC '{}': {}", pos, s, e))?,
                    ),
                    _ => return Err(format!("Param ${}: expected NUMERIC", pos)),
                };
                Box::new(v)
            }
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
                let v: Option<String> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => Some(s.clone()),
                    PgValue::Int(i) => Some(i.to_string()),
                    PgValue::Float(f) => Some(f.to_string()),
                    PgValue::Bool(b) => Some(b.to_string()),
                    PgValue::Json(j) => Some(j.to_string()),
                    PgValue::Object(_) | PgValue::Array(_) => {
                        Some(pg_value_to_json(val)?.to_string())
                    }
                    PgValue::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
                };
                Box::new(v)
            }
            Type::BYTEA => {
                let v: Option<Vec<u8>> = match val {
                    PgValue::Null => None,
                    PgValue::Bytes(b) => Some(b.clone()),
                    PgValue::String(s) => Some(s.as_bytes().to_vec()),
                    _ => return Err(format!("Param ${}: expected PackedByteArray (BYTEA)", pos)),
                };
                Box::new(v)
            }
            Type::JSON | Type::JSONB => {
                let v: Option<JsonValue> = match val {
                    PgValue::Null => None,
                    other => Some(pg_value_to_json(other)?),
                };
                Box::new(v)
            }
            Type::UUID => {
                let v: Option<Uuid> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => Some(
                        Uuid::parse_str(s)
                            .map_err(|e| format!("Param ${}: invalid UUID '{}': {}", pos, s, e))?,
                    ),
                    PgValue::Bytes(b) if b.len() == 16 => {
                        let arr: [u8; 16] = b.as_slice().try_into().unwrap();
                        Some(Uuid::from_bytes(arr))
                    }
                    _ => return Err(format!("Param ${}: expected UUID string", pos)),
                };
                Box::new(v)
            }
            Type::TIMESTAMP => {
                let v: Option<NaiveDateTime> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => Some(parse_naive_datetime(s)?),
                    PgValue::Int(secs) => Some(
                        DateTime::from_timestamp(*secs, 0)
                            .ok_or_else(|| format!("Param ${}: invalid unix timestamp {}", pos, secs))?
                            .naive_utc(),
                    ),
                    _ => return Err(format!("Param ${}: expected ISO-8601 string or unix int for TIMESTAMP", pos)),
                };
                Box::new(v)
            }
            Type::TIMESTAMPTZ => {
                let v: Option<DateTime<Utc>> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => Some(parse_utc_datetime(s)?),
                    PgValue::Int(secs) => Some(
                        DateTime::from_timestamp(*secs, 0)
                            .ok_or_else(|| format!("Param ${}: invalid unix timestamp {}", pos, secs))?,
                    ),
                    _ => return Err(format!("Param ${}: expected RFC3339 string or unix int for TIMESTAMPTZ", pos)),
                };
                Box::new(v)
            }
            Type::DATE => {
                let v: Option<NaiveDate> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => Some(
                        NaiveDate::parse_from_str(s, "%Y-%m-%d")
                            .map_err(|e| format!("Param ${}: invalid DATE '{}' (expected YYYY-MM-DD): {}", pos, s, e))?,
                    ),
                    _ => return Err(format!("Param ${}: expected YYYY-MM-DD string for DATE", pos)),
                };
                Box::new(v)
            }
            Type::TIME => {
                let v: Option<NaiveTime> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => {
                        let parsed = NaiveTime::parse_from_str(s, "%H:%M:%S%.f")
                            .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M:%S"))
                            .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M"))
                            .map_err(|e| format!("Param ${}: invalid TIME '{}': {}", pos, s, e))?;
                        Some(parsed)
                    }
                    _ => return Err(format!("Param ${}: expected HH:MM:SS string for TIME", pos)),
                };
                Box::new(v)
            }
            Type::BOOL_ARRAY => {
                let v = extract_array(val, pos, "BOOL[]", |item| match item {
                    PgValue::Bool(b) => Ok(*b),
                    PgValue::Int(i) => Ok(*i != 0),
                    _ => Err("expected bool".to_string()),
                })?;
                Box::new(v)
            }
            Type::INT2_ARRAY => {
                let v = extract_array(val, pos, "INT2[]", |item| match item {
                    PgValue::Int(i) => i16::try_from(*i).map_err(|_| "INT2 overflow".to_string()),
                    _ => Err("expected int".to_string()),
                })?;
                Box::new(v)
            }
            Type::INT4_ARRAY => {
                let v = extract_array(val, pos, "INT4[]", |item| match item {
                    PgValue::Int(i) => i32::try_from(*i).map_err(|_| "INT4 overflow".to_string()),
                    _ => Err("expected int".to_string()),
                })?;
                Box::new(v)
            }
            Type::INT8_ARRAY => {
                let v = extract_array(val, pos, "INT8[]", |item| match item {
                    PgValue::Int(i) => Ok(*i),
                    _ => Err("expected int".to_string()),
                })?;
                Box::new(v)
            }
            Type::FLOAT4_ARRAY => {
                let v = extract_array(val, pos, "FLOAT4[]", |item| match item {
                    PgValue::Float(f) => Ok(*f as f32),
                    PgValue::Int(i) => Ok(*i as f32),
                    _ => Err("expected float".to_string()),
                })?;
                Box::new(v)
            }
            Type::FLOAT8_ARRAY => {
                let v = extract_array(val, pos, "FLOAT8[]", |item| match item {
                    PgValue::Float(f) => Ok(*f),
                    PgValue::Int(i) => Ok(*i as f64),
                    _ => Err("expected float".to_string()),
                })?;
                Box::new(v)
            }
            Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => {
                let v = extract_array(val, pos, "TEXT[]", |item| match item {
                    PgValue::String(s) => Ok(s.clone()),
                    PgValue::Int(i) => Ok(i.to_string()),
                    PgValue::Float(f) => Ok(f.to_string()),
                    PgValue::Bool(b) => Ok(b.to_string()),
                    _ => Err("expected string".to_string()),
                })?;
                Box::new(v)
            }
            Type::UUID_ARRAY => {
                let v = extract_array(val, pos, "UUID[]", |item| match item {
                    PgValue::String(s) => Uuid::parse_str(s).map_err(|e| e.to_string()),
                    _ => Err("expected UUID string".to_string()),
                })?;
                Box::new(v)
            }
            _ if matches!(ty.kind(), Kind::Enum(_)) => {
                let v = match val {
                    PgValue::Null => PgEnumText(None),
                    PgValue::String(s) => PgEnumText(Some(s.clone())),
                    _ => return Err(format!("Param ${}: expected String for PostgreSQL ENUM '{}'", pos, ty.name())),
                };
                Box::new(v)
            }
            _ => {
                // Fallback to text for unknown/domain types
                let v: Option<String> = match val {
                    PgValue::Null => None,
                    PgValue::String(s) => Some(s.clone()),
                    PgValue::Int(i) => Some(i.to_string()),
                    PgValue::Float(f) => Some(f.to_string()),
                    PgValue::Bool(b) => Some(b.to_string()),
                    _ => return Err(format!("Param ${}: unsupported PostgreSQL type '{}'", pos, ty.name())),
                };
                Box::new(v)
            }
        };

        bound.push(boxed);
    }

    Ok(bound)
}

fn extract_array<T, F>(
    val: &PgValue,
    pos: usize,
    type_name: &str,
    convert: F,
) -> Result<Option<Vec<Option<T>>>, String>
where
    F: Fn(&PgValue) -> Result<T, String>,
{
    match val {
        PgValue::Null => Ok(None),
        PgValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                if matches!(item, PgValue::Null) {
                    out.push(None);
                } else {
                    let converted = convert(item)
                        .map_err(|e| format!("Param ${}[{}] ({}): {}", pos, i, type_name, e))?;
                    out.push(Some(converted));
                }
            }
            Ok(Some(out))
        }
        _ => Err(format!("Param ${}: expected Array for {}", pos, type_name)),
    }
}

/// Converts a single PostgreSQL `Row` into a `Vec<PgValue>` aligned with `row.columns()`.
pub fn row_to_pg_values(row: &Row) -> Vec<PgValue> {
    let mut values = Vec::with_capacity(row.len());

    for (i, col) in row.columns().iter().enumerate() {
        let ty = col.type_();
        let val = match *ty {
            Type::BOOL => match row.try_get::<_, Option<bool>>(i) {
                Ok(Some(v)) => PgValue::Bool(v),
                _ => PgValue::Null,
            },
            Type::INT2 => match row.try_get::<_, Option<i16>>(i) {
                Ok(Some(v)) => PgValue::Int(v as i64),
                _ => PgValue::Null,
            },
            Type::INT4 => match row.try_get::<_, Option<i32>>(i) {
                Ok(Some(v)) => PgValue::Int(v as i64),
                _ => PgValue::Null,
            },
            Type::INT8 => match row.try_get::<_, Option<i64>>(i) {
                Ok(Some(v)) => PgValue::Int(v),
                _ => PgValue::Null,
            },
            Type::OID => match row.try_get::<_, Option<u32>>(i) {
                Ok(Some(v)) => PgValue::Int(v as i64),
                _ => PgValue::Null,
            },
            Type::FLOAT4 => match row.try_get::<_, Option<f32>>(i) {
                Ok(Some(v)) => PgValue::Float(v as f64),
                _ => PgValue::Null,
            },
            Type::FLOAT8 => match row.try_get::<_, Option<f64>>(i) {
                Ok(Some(v)) => PgValue::Float(v),
                _ => PgValue::Null,
            },
            Type::NUMERIC => match row.try_get::<_, Option<Decimal>>(i) {
                Ok(Some(d)) => {
                    if let Ok(f) = d.to_string().parse::<f64>() {
                        PgValue::Float(f)
                    } else {
                        PgValue::String(d.to_string())
                    }
                }
                _ => PgValue::Null,
            },
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
                match row.try_get::<_, Option<String>>(i) {
                    Ok(Some(v)) => PgValue::String(v),
                    _ => PgValue::Null,
                }
            }
            Type::BYTEA => match row.try_get::<_, Option<Vec<u8>>>(i) {
                Ok(Some(v)) => PgValue::Bytes(v),
                _ => PgValue::Null,
            },
            Type::JSON | Type::JSONB => match row.try_get::<_, Option<JsonValue>>(i) {
                Ok(Some(v)) => PgValue::Json(v),
                _ => PgValue::Null,
            },
            Type::UUID => match row.try_get::<_, Option<Uuid>>(i) {
                Ok(Some(v)) => PgValue::String(v.to_string()),
                _ => PgValue::Null,
            },
            Type::TIMESTAMP => match row.try_get::<_, Option<NaiveDateTime>>(i) {
                Ok(Some(v)) => PgValue::String(v.format("%Y-%m-%dT%H:%M:%S%.f").to_string()),
                _ => PgValue::Null,
            },
            Type::TIMESTAMPTZ => match row.try_get::<_, Option<DateTime<Utc>>>(i) {
                Ok(Some(v)) => PgValue::String(v.to_rfc3339()),
                _ => PgValue::Null,
            },
            Type::DATE => match row.try_get::<_, Option<NaiveDate>>(i) {
                Ok(Some(v)) => PgValue::String(v.to_string()),
                _ => PgValue::Null,
            },
            Type::TIME => match row.try_get::<_, Option<NaiveTime>>(i) {
                Ok(Some(v)) => PgValue::String(v.to_string()),
                _ => PgValue::Null,
            },
            Type::BOOL_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<bool>>>>(i), PgValue::Bool),
            Type::INT2_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<i16>>>>(i), |x| PgValue::Int(x as i64)),
            Type::INT4_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<i32>>>>(i), |x| PgValue::Int(x as i64)),
            Type::INT8_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<i64>>>>(i), PgValue::Int),
            Type::FLOAT4_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<f32>>>>(i), |x| PgValue::Float(x as f64)),
            Type::FLOAT8_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<f64>>>>(i), PgValue::Float),
            Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => {
                opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<String>>>>(i), PgValue::String)
            }
            Type::UUID_ARRAY => opt_vec_to_pg(row.try_get::<_, Option<Vec<Option<Uuid>>>>(i), |u| {
                PgValue::String(u.to_string())
            }),
            _ => {
                // Safe fallback for PostgreSQL ENUMs, CITEXT, custom domains, or exotic types
                match row.try_get::<_, RawCell>(i) {
                    Ok(RawCell(Some(bytes))) => match String::from_utf8(bytes) {
                        Ok(s) => PgValue::String(s),
                        Err(e) => PgValue::Bytes(e.into_bytes()),
                    },
                    _ => PgValue::Null,
                }
            }
        };

        values.push(val);
    }

    values
}

fn opt_vec_to_pg<T, F>(res: Result<Option<Vec<Option<T>>>, tokio_postgres::Error>, map: F) -> PgValue
where
    F: Fn(T) -> PgValue,
{
    match res {
        Ok(Some(vec)) => PgValue::Array(
            vec.into_iter()
                .map(|item| match item {
                    Some(v) => map(v),
                    None => PgValue::Null,
                })
                .collect(),
        ),
        _ => PgValue::Null,
    }
}
