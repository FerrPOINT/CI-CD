//! HTTP reads of the Forge audit log.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Query, State},
};
use cicd_infra::audit_log::{self, AuditCursor, AuditEvent, AuditLogPage};
use serde::Deserialize;

use super::dto::trim_optional;
use super::{ApiError, ApiResult, AppState, pool};

#[utoipa::path(get, path = "/api/v1/audit-log", tag = "audit", responses((status = 200, body = [AuditEvent])))]
pub(crate) async fn list_audit_log(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Vec<AuditEvent>> {
    audit_log::recent(pool(&state)?)
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct AuditLogParams {
    /// Maximum number of events to return.
    #[param(nullable = true, default = 20, minimum = 1, maximum = 200)]
    limit: Option<i64>,
    /// Number of matching events to skip.
    #[param(default = 0, minimum = 0, maximum = 2147483647)]
    offset: Option<i64>,
    /// Opaque continuation from an earlier page. Mutually exclusive with offset.
    #[param(max_length = 6000)]
    cursor: Option<String>,
    /// Optional exact action filter.
    #[param(nullable = true, max_length = 128)]
    action: Option<String>,
    /// Optional case-insensitive literal search across raw event fields.
    #[param(nullable = true, max_length = 128)]
    q: Option<String>,
}

struct NormalizedAuditLogParams {
    limit: u32,
    offset: u32,
    cursor: Option<AuditCursor>,
    action: Option<String>,
    query: Option<String>,
}

impl AuditLogParams {
    fn normalize(self) -> Result<NormalizedAuditLogParams, ApiError> {
        let limit = self.limit.unwrap_or(20);
        if !(1..=200).contains(&limit) {
            return Err(ApiError::bad_request("limit must be between 1 and 200"));
        }
        let offset = self.offset.unwrap_or(0);
        if !(0..=i64::from(i32::MAX)).contains(&offset) {
            return Err(ApiError::bad_request(
                "offset must be between 0 and 2147483647",
            ));
        }
        if self.cursor.is_some() && self.offset.is_some() {
            return Err(ApiError::bad_request(
                "cursor and offset cannot be combined",
            ));
        }
        let cursor = self
            .cursor
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| ApiError::bad_request("invalid audit cursor"))
            })
            .transpose()?;
        let action = trim_optional(self.action);
        if action
            .as_ref()
            .is_some_and(|value| value.chars().count() > 128)
        {
            return Err(ApiError::bad_request(
                "action must not exceed 128 characters",
            ));
        }
        let query = trim_optional(self.q);
        if query
            .as_ref()
            .is_some_and(|value| value.chars().count() > 128)
        {
            return Err(ApiError::bad_request("q must not exceed 128 characters"));
        }
        Ok(NormalizedAuditLogParams {
            limit: limit as u32,
            offset: offset as u32,
            cursor,
            action,
            query,
        })
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/audit-log/page",
    tag = "audit",
    params(AuditLogParams),
    responses((status = 200, body = AuditLogPage), (status = 400)),
)]
pub(crate) async fn list_audit_log_page(
    State(state): State<Arc<AppState>>,
    Query(params): Query<AuditLogParams>,
) -> ApiResult<AuditLogPage> {
    let db = pool(&state)?;
    let params = params.normalize()?;
    let page = audit_log::page(
        db,
        params.limit,
        params.offset,
        params.action.as_deref(),
        params.query.as_deref(),
        params.cursor,
    )
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(|| ApiError::bad_request("audit cursor belongs to an earlier database session"))?;
    Ok(Json(page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_params_are_normalized() {
        let params = AuditLogParams {
            limit: Some(25),
            offset: Some(50),
            action: Some(" auth.login_failed ".to_string()),
            q: Some(r" actor_%\name ".to_string()),
            ..Default::default()
        }
        .normalize()
        .unwrap();

        assert_eq!(params.limit, 25);
        assert_eq!(params.offset, 50);
        assert_eq!(params.action.as_deref(), Some("auth.login_failed"));
        assert_eq!(params.query.as_deref(), Some(r"actor_%\name"));
    }
    #[test]
    fn audit_log_cursor_accepts_a_postgres_snapshot() {
        let value = "1:0:5:AAAAAAAAAAAAAAAMAAAAAAAAAA0";
        assert!(
            AuditLogParams {
                cursor: Some(value.into()),
                ..Default::default()
            }
            .normalize()
            .unwrap()
            .cursor
            .is_some()
        );
        assert!(
            AuditLogParams {
                cursor: Some(format!("{value}A")),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
    }

    #[test]
    fn audit_log_params_reject_invalid_bounds() {
        assert!(
            AuditLogParams {
                offset: Some(0),
                cursor: Some("12:0:5".into()),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
        for value in ["bad", "12:0:15", "12:0:0", "12:0:5:ignored"] {
            assert!(
                AuditLogParams {
                    cursor: Some(value.into()),
                    ..Default::default()
                }
                .normalize()
                .is_err()
            );
        }
        assert!(
            AuditLogParams {
                limit: Some(0),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
        assert!(
            AuditLogParams {
                offset: Some(-1),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
        assert!(
            AuditLogParams {
                offset: Some(i64::from(i32::MAX) + 1),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
        assert!(
            AuditLogParams {
                action: Some("a".repeat(129)),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
        assert!(
            AuditLogParams {
                q: Some("СЏ".repeat(129)),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
    }
}
