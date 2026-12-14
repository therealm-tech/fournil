use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use validator::Validate;

/// Which page of a collection to return. A handler takes it as a query of its own, beside its
/// filters: `serde_urlencoded` cannot read numbers through `#[serde(flatten)]`.
#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase")]
pub struct PageQuery {
    /// 1-based, 1 by default.
    #[validate(range(min = 1))]
    pub page: Option<u32>,
    /// 50 by default, at most 100.
    #[validate(range(min = 1, max = 100))]
    pub per_page: Option<u32>,
}

/// One page of a collection.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::struct_field_names,
    reason = "`page` and `perPage` are the wire names of every paginated API"
)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub page: u32,
    pub per_page: u32,
    /// How many items match the filters, across every page.
    pub total: u64,
}

/// An instant, in RFC 3339 and UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Time(pub jiff::Timestamp);

impl JsonSchema for Time {
    fn schema_name() -> Cow<'static, str> {
        "Time".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "format": "date-time",
            "description": "An instant, in RFC 3339 and UTC.",
        })
    }
}

/// What runs spent, as the engines estimate it at API prices.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostResponse {
    pub usd: f64,
    /// False when a run it counts is still going, or ended before its engine reported what it
    /// spent: the real cost may be higher.
    pub complete: bool,
}

/// The attempts a ticket used, of those the operator allows.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttemptsResponse {
    pub used: u32,
    pub limit: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_page_larger_than_the_maximum() {
        let query = PageQuery {
            page: Some(1),
            per_page: Some(101),
        };

        let checked = query.validate();

        assert!(checked.is_err());
    }
}
