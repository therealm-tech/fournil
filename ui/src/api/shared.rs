use std::borrow::Cow;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use validator::Validate;

/// The request's JSON body, validated: 422 for a body of the wrong shape or values outside
/// their rules, 400 for anything that is not JSON.
pub fn body<T: Validate>(
    body: Result<Json<T>, JsonRejection>,
) -> Result<T, crate::error::ApiError> {
    let Json(value) = body.map_err(|rejection| match rejection {
        JsonRejection::JsonDataError(error) => {
            crate::error::ApiError::InvalidBody(error.body_text())
        }
        other => crate::error::ApiError::BadRequest(other.body_text()),
    })?;
    value.validate()?;
    Ok(value)
}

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

const DEFAULT_PER_PAGE: u32 = 50;

impl PageQuery {
    /// The page as the database reads it.
    #[must_use]
    pub fn window(self) -> store_postgres::accounts::Window {
        let per_page = self.per_page.unwrap_or(DEFAULT_PER_PAGE);
        store_postgres::accounts::Window {
            limit: i64::from(per_page),
            offset: i64::from(self.page.unwrap_or(1).saturating_sub(1)) * i64::from(per_page),
        }
    }

    /// The positions of the items on the page, from 0.
    #[must_use]
    pub fn positions(self) -> std::ops::Range<u64> {
        let per_page = u64::from(self.per_page.unwrap_or(DEFAULT_PER_PAGE));
        let start = u64::from(self.page.unwrap_or(1).saturating_sub(1)) * per_page;
        start..start + per_page
    }

    /// The page made of `items`, those at its positions among `total`.
    #[must_use]
    pub fn holding<T>(self, items: Vec<T>, total: u64) -> Page<T> {
        Page {
            items,
            page: self.page.unwrap_or(1),
            per_page: self.per_page.unwrap_or(DEFAULT_PER_PAGE),
            total,
        }
    }

    /// The page the database answered, each item turned into what the API answers.
    pub fn answer<R, T>(
        self,
        page: store_postgres::accounts::Page<R>,
        answer: impl FnMut(R) -> T,
    ) -> Page<T> {
        Page {
            items: page.items.into_iter().map(answer).collect(),
            page: self.page.unwrap_or(1),
            per_page: self.per_page.unwrap_or(DEFAULT_PER_PAGE),
            total: u64::try_from(page.total).unwrap_or(0),
        }
    }

    /// The page of `items` it asks for, each turned into what the API answers only once it
    /// is on the page.
    pub fn page<R, T>(self, items: Vec<R>, answer: impl FnMut(R) -> T) -> Page<T> {
        let page = self.page.unwrap_or(1);
        let per_page = self.per_page.unwrap_or(DEFAULT_PER_PAGE);
        let total = items.len() as u64;
        let skip = (page.saturating_sub(1) as usize).saturating_mul(per_page as usize);
        Page {
            items: items
                .into_iter()
                .skip(skip)
                .take(per_page as usize)
                .map(answer)
                .collect(),
            page,
            per_page,
            total,
        }
    }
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

/// What runs spent: the tokens of every run, and the dollars of those whose model has a price,
/// as the engines estimate them. The two are never added up.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostResponse {
    /// What the runs with a price spent; `null`, which reads `n/a`, when none of the runs it
    /// counts has one.
    pub usd: Option<f64>,
    /// Every token the runs' models read or wrote.
    pub tokens: u64,
    /// The runs it counts whose model has no price, which `usd` leaves out.
    pub unpriced_runs: u32,
    /// False when a run it counts is still going, or ended before its engine reported what it
    /// spent: the real cost may be higher.
    pub complete: bool,
}

impl From<crate::view::Spent> for CostResponse {
    fn from(spent: crate::view::Spent) -> Self {
        let none_priced = spent.runs > 0 && spent.unpriced == spent.runs;
        Self {
            usd: (!none_priced).then_some(spent.usd),
            tokens: spent.tokens,
            unpriced_runs: spent.unpriced,
            complete: spent.complete,
        }
    }
}

/// The attempts a ticket used, of those its profile or the defaults allow.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttemptsResponse {
    pub used: u32,
    /// `null` while the workspace has no defaults.
    pub limit: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_the_page_asked_for_and_counts_every_item() {
        let query = PageQuery {
            page: Some(2),
            per_page: Some(2),
        };

        let page = query.page(vec![1, 2, 3, 4, 5], |n| n * 10);

        assert_eq!(page.items, [30, 40]);
        assert_eq!(page.total, 5);
    }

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
