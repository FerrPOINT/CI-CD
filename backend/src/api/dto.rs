//! Shared project/pipeline DTOs (ADR-0012 vertical split).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub(crate) struct Project {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) repository_url: String,
    pub(crate) default_branch: String,
    /// K4.3 dispatch cap: null = unlimited.
    pub(crate) max_running_jobs: Option<i32>,
    pub(crate) created_at: DateTime<Utc>,
}
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateProject {
    pub(crate) name: String,
    pub(crate) repository_url: String,
    pub(crate) default_branch: Option<String>,
    /// Target-model tenancy (AUTHORIZATION): optional during backfill.
    pub(crate) tenant_id: Option<Uuid>,
}
#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub(crate) struct ProjectMembership {
    pub(crate) project_id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) username: String,
    pub(crate) user_enabled: bool,
    pub(crate) role: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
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
