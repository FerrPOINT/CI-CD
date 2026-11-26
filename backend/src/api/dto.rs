//! Shared HTTP DTOs.

use super::ApiError;
use serde::Deserialize;
use uuid::Uuid;

pub(crate) fn trim_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct ProjectMembershipInput {
    pub(crate) user_id: Uuid,
    pub(crate) role: String,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub(crate) struct PageParams {
    /// Max items (1..=200, default 50).
    #[serde(default)]
    pub(crate) limit: Option<i64>,
    /// Offset (default 0).
    #[serde(default)]
    pub(crate) offset: Option<i64>,
}

impl PageParams {
    pub(crate) fn bounded(&self) -> (i64, i64) {
        let limit = self.limit.unwrap_or(50).clamp(1, 200);
        let offset = self.offset.unwrap_or(0).max(0);
        (limit, offset)
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ResourceListParams {
    #[param(minimum = 1, maximum = 101)]
    limit: Option<i64>,
    #[param(minimum = 0)]
    offset: Option<i64>,
    #[param(max_length = 200)]
    q: Option<String>,
}

impl ResourceListParams {
    pub(crate) fn bounds(&self) -> Result<(i64, i64, &str), ApiError> {
        let limit = self.limit.unwrap_or(100);
        let offset = self.offset.unwrap_or(0);
        let search = self.q.as_deref().unwrap_or("").trim();
        if !(1..=101).contains(&limit) || offset < 0 || search.chars().count() > 200 {
            return Err(ApiError::bad_request("invalid list query"));
        }
        Ok((limit, offset, search))
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ResourceStatusParam {
    pub(crate) status: Option<String>,
}
