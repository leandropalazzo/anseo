//! The deterministic, pin-ready `WidgetSpec` contract.
//! JSON Schema: `widget_spec.schema.json` in this directory.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const WIDGET_SPEC_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Empty,
    SourceUnavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Axis {
    pub field: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Axes {
    pub x: Axis,
    pub y: Axis,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Series {
    pub id: String,
    pub label: String,
    pub points: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kpi {
    pub metric_id: String,
    pub label: String,
    pub value: Option<f64>,
    pub unit: String,
    pub delta: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Definition {
    pub metric_id: String,
    pub version: u32,
    pub definition: String,
    pub grain: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lineage {
    pub metrics: Vec<String>,
    pub sources: Vec<String>,
    pub definitions: Vec<Definition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Freshness {
    /// RFC 3339; null when there is no underlying data.
    pub as_of: Option<String>,
    pub rule: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub sql_hashes: Vec<String>,
    pub row_count: u64,
    pub truncated: bool,
    pub executed_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetSpec {
    pub widget_spec_version: u32,
    pub recipe_id: String,
    pub recipe_version: u32,
    pub catalog_version: String,
    pub title: String,
    pub chart_type: String,
    pub axes: Axes,
    pub series: Vec<Series>,
    pub kpi_summary: Vec<Kpi>,
    pub table: Table,
    pub lineage: Lineage,
    pub freshness: Freshness,
    pub parameters: Value,
    pub provenance: Provenance,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
