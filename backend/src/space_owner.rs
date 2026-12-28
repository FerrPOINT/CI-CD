//! Admin-owned Space lifecycle and the current Git-group attachment.
use crate::api::{ApiError, AppState};
use axum::{
    Extension, Json, Router,
    extract::{Path, Request, State},
    middleware::Next,
    response::Response,
};
use pdlc_shared::{
    resource_context::{ResourceKind, ResourceRef},
    space_access::{CentralIdentity, SpaceRef},
    space_lifecycle::{
        DesiredSpaceState, SpaceOwnerAuthority, SpaceOwnerCommandV2, SpaceOwnerReadbackV2,
    },
};
use sqlx::{PgConnection, PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

fn current(authority: &SpaceOwnerAuthority) -> Result<(), ApiError> {
    if authority.is_current() {
        Ok(())
    } else {
        Err(ApiError::unauthorized())
    }
}
#[derive(Debug, thiserror::Error)]
#[error("space_owner_not_configured")]
pub struct OwnerConfigError;

pub(crate) fn configured(key: &str) -> Result<Uuid, OwnerConfigError> {
    std::env::var(key)
        .ok()
        .and_then(|s| s.parse::<Uuid>().ok())
        .filter(|id| !id.is_nil())
        .ok_or(OwnerConfigError)
}
fn database(error: sqlx::Error) -> ApiError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("23505" | "23514" | "42501" | "40001" | "40P01") => {
            ApiError::conflict("space_owner_state_conflict")
        }
        _ => ApiError::internal(error),
    }
}
fn value<T: serde::Serialize>(value: &T) -> Result<serde_json::Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|_| ApiError::service_unavailable("invalid_space_owner_value"))
}
fn parse<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, ApiError> {
    serde_json::from_value(value)
        .map_err(|_| ApiError::service_unavailable("invalid_space_owner_receipt"))
}
async fn lock_space(connection: &mut PgConnection, space: &SpaceRef) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!(
            "shared-space:{}:{}",
            space.registry_instance_id, space.space_id
        ))
        .execute(connection)
        .await
        .map_err(database)?;
    Ok(())
}

async fn lock_group(connection: &mut PgConnection, group: Uuid) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(group.to_string())
        .execute(connection)
        .await
        .map_err(database)?;
    Ok(())
}

async fn registered_write_auth(
    mut req: Request,
    next: Next,
    subjects: &str,
) -> Result<Response, ApiError> {
    let token = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(ApiError::unauthorized)?;
    let verified = crate::central_auth::try_verified_central(token)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let ctx = &verified.context;
    let registered = std::env::var(subjects)
        .unwrap_or_default()
        .split(',')
        .any(|s| !s.trim().is_empty() && s.trim() == ctx.user_id);
    if verified.subject_kind != pdlc_auth_core::service_bridge::VerifiedSubjectKind::Service
        || !pdlc_auth_core::is_personal_token(token)
        || ctx.session_id.is_some()
        || !registered
        || !ctx.has_scope("ci-cd:write")
        || crate::delegated_credentials::has_grant(ctx)
    {
        return Err(ApiError::forbidden());
    }
    let validity = verified
        .confirmation_validity()
        .map_err(|_| ApiError::unauthorized())?;
    let mut proof = SpaceOwnerAuthority::confirmed(
        CentralIdentity {
            issuer: verified.issuer,
            subject: verified.context.user_id,
        },
        validity,
    )
    .ok_or_else(ApiError::unauthorized)?;
    if let Some(deadline) = verified.lifetime.monotonic_deadline() {
        proof = proof.restrict_deadline(deadline);
    }
    current(&proof)?;
    req.extensions_mut().insert(proof);
    Ok(next.run(req).await)
}

async fn owner_auth(req: Request, next: Next) -> Result<Response, ApiError> {
    registered_write_auth(req, next, "CICD_NAMESPACE__OWNER_SUBJECTS").await
}

pub(crate) async fn planned_source_auth(req: Request, next: Next) -> Result<Response, ApiError> {
    registered_write_auth(req, next, "CICD_NAMESPACE__PLANNED_SOURCE_SUBJECTS").await
}

async fn apply_on(
    pool: &PgPool,
    command: &SpaceOwnerCommandV2,
    authority: &SpaceOwnerAuthority,
) -> Result<SpaceOwnerReadbackV2, ApiError> {
    current(authority)?;
    let registry = configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let instance = configured("CICD_NAMESPACE__INSTANCE_ID")?;
    if !command.valid_for(registry, instance) {
        return Err(ApiError::bad_request("invalid_space_owner_v2_command"));
    }
    let mut tx = pool.begin().await.map_err(database)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("space-owner-operation:{}", command.operation_id))
        .execute(&mut *tx)
        .await
        .map_err(database)?;
    lock_space(&mut tx, &command.space).await?;
    current(authority)?;
    let mut replay = false;
    if let Some(row) = sqlx::query(
        "SELECT command,readback FROM forge_space_owner_operations WHERE operation_id=$1",
    )
    .bind(command.operation_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(database)?
    {
        let old: SpaceOwnerCommandV2 = parse(row.try_get("command").map_err(database)?)?;
        let ack: SpaceOwnerReadbackV2 = parse(row.try_get("readback").map_err(database)?)?;
        let mut checked = ack.clone();
        checked.drained = true;
        if old != *command
            || !checked.matches(command)
            || ack
                .local_resource
                .as_ref()
                .is_some_and(|r| r.kind != ResourceKind::GitGroup)
        {
            return Err(ApiError::conflict("space_operation_payload_conflict"));
        }
        if ack.matches(command) {
            current(authority)?;
            tx.commit().await.map_err(database)?;
            return Ok(ack);
        }
        replay = true;
    }
    // The Space lock serializes its lifecycle and the one-time attachment.
    // Match the native Git lease's group lock before changing the catalog row.
    let group = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT group_id FROM forge_space_catalog WHERE registry_instance_id=$1 AND space_id=$2",
    )
    .bind(registry)
    .bind(command.space.space_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(database)?
    .flatten();
    if let Some(group) = group {
        lock_group(&mut tx, group).await?;
    }
    current(authority)?;
    let existing=sqlx::query("SELECT command FROM forge_space_catalog WHERE registry_instance_id=$1 AND space_id=$2 FOR UPDATE")
        .bind(registry).bind(command.space.space_id).fetch_optional(&mut *tx).await.map_err(database)?;
    if let Some(row) = existing {
        let previous: SpaceOwnerCommandV2 = parse(row.try_get("command").map_err(database)?)?;
        if !command.follows(&previous) || (replay && previous.operation_id != command.operation_id)
        {
            return Err(ApiError::conflict("space_owner_revision_conflict"));
        }
        if previous.operation_id != command.operation_id {
            let receipt: serde_json::Value = sqlx::query_scalar(
                "SELECT readback FROM forge_space_owner_operations WHERE operation_id=$1",
            )
            .bind(previous.operation_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database)?;
            let receipt: SpaceOwnerReadbackV2 = parse(receipt)?;
            if !receipt.matches(&previous) {
                return Err(ApiError::conflict("space_owner_operation_pending"));
            }
        }
    } else {
        if command.desired_state != DesiredSpaceState::Active {
            return Err(ApiError::conflict("space_catalog_entry_required"));
        }
        sqlx::query("INSERT INTO forge_space_catalog(registry_instance_id,space_id,revision,state,operation_id,command) VALUES($1,$2,$3,'active',$4,$5)")
            .bind(registry).bind(command.space.space_id).bind(command.revision).bind(command.operation_id).bind(value(command)?)
            .execute(&mut *tx).await.map_err(database)?;
    }
    current(authority)?;
    let archived = command.desired_state == DesiredSpaceState::Archived;
    let state = if archived { "archiving" } else { "active" };
    sqlx::query("UPDATE forge_space_catalog SET revision=$3,state=$4,operation_id=$5,command=$6 WHERE registry_instance_id=$1 AND space_id=$2")
        .bind(registry).bind(command.space.space_id).bind(command.revision).bind(state).bind(command.operation_id).bind(value(command)?)
        .execute(&mut *tx).await.map_err(database)?;
    if let Some(group) = group {
        sqlx::query("SET LOCAL pdlc.forge.space_owner='admin_v2'")
            .execute(&mut *tx)
            .await
            .map_err(database)?;
        sqlx::query("UPDATE git_groups SET name=$2 WHERE id=$1")
            .bind(group)
            .bind(&command.metadata.name)
            .execute(&mut *tx)
            .await
            .map_err(database)?;
    }
    let drained = if !archived {
        true
    } else if let Some(group) = group {
        crate::namespace::confirmed_group_drain_on(&mut *tx, group).await?
    } else {
        true
    };
    if archived && drained {
        sqlx::query("UPDATE forge_space_catalog SET state='archived' WHERE registry_instance_id=$1 AND space_id=$2")
            .bind(registry).bind(command.space.space_id).execute(&mut *tx).await.map_err(database)?;
    }
    let ack = SpaceOwnerReadbackV2 {
        schema_version: 2,
        space: command.space.clone(),
        participant_instance_id: instance,
        operation_id: command.operation_id,
        revision: command.revision,
        state: command.desired_state,
        drained,
        local_resource: group.map(|resource_id| ResourceRef {
            kind: ResourceKind::GitGroup,
            instance_id: instance,
            resource_id,
        }),
    };
    if replay {
        sqlx::query("UPDATE forge_space_owner_operations SET readback=$2 WHERE operation_id=$1")
            .bind(command.operation_id)
            .bind(value(&ack)?)
            .execute(&mut *tx)
            .await
            .map_err(database)?;
    } else {
        sqlx::query("INSERT INTO forge_space_owner_operations(operation_id,registry_instance_id,space_id,revision,command,readback,owner_issuer,owner_subject) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(command.operation_id).bind(registry).bind(command.space.space_id).bind(command.revision).bind(value(command)?).bind(value(&ack)?).bind(&authority.identity().issuer).bind(&authority.identity().subject)
            .execute(&mut *tx).await.map_err(database)?;
    }
    current(authority)?;
    tx.commit().await.map_err(database)?;
    Ok(ack)
}

#[utoipa::path(put,operation_id="forge_space_owner_v2_apply",path="/api/v2/spaces/{registry}/{space}/owner-state",tag="spaces-v2",params(("registry"=Uuid,Path),("space"=Uuid,Path)),request_body=SpaceOwnerCommandV2,responses((status=200,body=SpaceOwnerReadbackV2),(status=403,description="Registered service account and exact ci-cd write scope required"),(status=409,description="Original mapping, operation or revision conflict")))]
pub async fn apply(
    State(state): State<Arc<AppState>>,
    Extension(authority): Extension<SpaceOwnerAuthority>,
    Path((registry, space)): Path<(Uuid, Uuid)>,
    Json(command): Json<SpaceOwnerCommandV2>,
) -> Result<Json<SpaceOwnerReadbackV2>, ApiError> {
    if command.space
        != (SpaceRef {
            registry_instance_id: registry,
            space_id: space,
        })
    {
        return Err(ApiError::bad_request("space_owner_path_mismatch"));
    }
    let pool = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?;
    Ok(Json(apply_on(pool, &command, &authority).await?))
}
#[utoipa::path(get,operation_id="forge_space_owner_v2_readback",path="/api/v2/spaces/{registry}/{space}/owner-state",tag="spaces-v2",params(("registry"=Uuid,Path),("space"=Uuid,Path)),responses((status=200,body=SpaceOwnerReadbackV2),(status=404,description="No current v2 operation")))]
pub(crate) async fn readback(
    State(state): State<Arc<AppState>>,
    Extension(authority): Extension<SpaceOwnerAuthority>,
    Path((registry, space)): Path<(Uuid, Uuid)>,
) -> Result<Json<SpaceOwnerReadbackV2>, ApiError> {
    current(&authority)?;
    if registry != configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")? || space.is_nil() {
        return Err(ApiError::bad_request("invalid_space_ref"));
    }
    let pool = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?;
    let row=sqlx::query("SELECT c.command,o.readback FROM forge_space_catalog c JOIN forge_space_owner_operations o ON o.operation_id=c.operation_id WHERE c.registry_instance_id=$1 AND c.space_id=$2")
        .bind(registry).bind(space).fetch_optional(pool).await.map_err(database)?.ok_or_else(ApiError::not_found)?;
    let command: SpaceOwnerCommandV2 = parse(row.try_get("command").map_err(database)?)?;
    let ack: SpaceOwnerReadbackV2 = parse(row.try_get("readback").map_err(database)?)?;
    let mut checked = ack.clone();
    checked.drained = true;
    if !command.valid_for(registry, configured("CICD_NAMESPACE__INSTANCE_ID")?)
        || !checked.matches(&command)
        || command.space.space_id != space
        || ack
            .local_resource
            .as_ref()
            .is_some_and(|r| r.kind != ResourceKind::GitGroup)
    {
        return Err(ApiError::service_unavailable("invalid_space_owner_receipt"));
    }
    current(&authority)?;
    Ok(Json(ack))
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GitGroupAttachment {
    pub group_id: Uuid,
    pub slug: String,
    pub expected_space_revision: i64,
}

#[utoipa::path(put,operation_id="attach_space_git_group",path="/api/v2/spaces/{registry}/{space}/git-group",tag="spaces-v2",
    params(("registry"=Uuid,Path),("space"=Uuid,Path)),request_body=GitGroupAttachment,
    responses((status=200,body=ResourceRef),(status=403,description="Registered Forge owner required"),(status=409,description="Attachment or revision conflict")))]
pub async fn attach_group(
    State(state): State<Arc<AppState>>,
    Extension(authority): Extension<SpaceOwnerAuthority>,
    Path((registry, space_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<GitGroupAttachment>,
) -> Result<Json<ResourceRef>, ApiError> {
    let space = SpaceRef {
        registry_instance_id: registry,
        space_id,
    };
    if !space.valid()
        || registry != configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?
        || input.group_id.is_nil()
        || !crate::namespace::valid_slug(&input.slug)
        || input.expected_space_revision <= 0
    {
        return Err(ApiError::bad_request("invalid_git_group_attachment"));
    }
    let instance = configured("CICD_NAMESPACE__INSTANCE_ID")?;
    current(&authority)?;
    let pool = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?;
    let mut tx = pool.begin().await.map_err(database)?;
    lock_space(&mut tx, &space).await?;
    lock_group(&mut tx, input.group_id).await?;
    current(&authority)?;
    let (group, revision, status, command): (Option<Uuid>, i64, String, serde_json::Value) =
        sqlx::query_as(
            "SELECT group_id,revision,state,command FROM forge_space_catalog
                        WHERE registry_instance_id=$1 AND space_id=$2 FOR UPDATE",
        )
        .bind(registry)
        .bind(space_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::not_found)?;
    let command: SpaceOwnerCommandV2 = parse(command)?;
    if !command.valid_for(registry, instance) || command.space != space {
        return Err(ApiError::service_unavailable("invalid_space_owner_receipt"));
    }
    if group.is_some_and(|id| id != input.group_id) {
        return Err(ApiError::conflict("space_git_group_already_attached"));
    }
    if group.is_none() {
        if revision != input.expected_space_revision
            || status != "active"
            || command.desired_state != DesiredSpaceState::Active
        {
            return Err(ApiError::conflict(
                "space_git_group_requires_current_active_space",
            ));
        }
        let receipt: serde_json::Value = sqlx::query_scalar(
            "SELECT readback FROM forge_space_owner_operations WHERE operation_id=$1",
        )
        .bind(command.operation_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database)?;
        let receipt: SpaceOwnerReadbackV2 = parse(receipt)?;
        if !receipt.matches(&command) || receipt.local_resource.is_some() {
            return Err(ApiError::conflict(
                "space_git_group_requires_confirmed_owner",
            ));
        }
        sqlx::query(
            "INSERT INTO git_groups(id,slug,name) VALUES($1,$2,$3) ON CONFLICT(id) DO NOTHING",
        )
        .bind(input.group_id)
        .bind(&input.slug)
        .bind(&command.metadata.name)
        .execute(&mut *tx)
        .await
        .map_err(database)?;
    }
    let (slug, managed): (String, bool) =
        sqlx::query_as("SELECT slug,namespace_managed FROM git_groups WHERE id=$1 FOR UPDATE")
            .bind(input.group_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database)?;
    if slug != input.slug || managed != group.is_some() {
        return Err(ApiError::conflict("git_group_attachment_identity_conflict"));
    }
    current(&authority)?;
    if group.is_none() {
        sqlx::query("UPDATE git_groups SET name=$2 WHERE id=$1")
            .bind(input.group_id)
            .bind(&command.metadata.name)
            .execute(&mut *tx)
            .await
            .map_err(database)?;
        sqlx::query("SET LOCAL pdlc.forge.space_owner='git_group_attach'")
            .execute(&mut *tx)
            .await
            .map_err(database)?;
        sqlx::query("UPDATE forge_space_catalog SET group_id=$3 WHERE registry_instance_id=$1 AND space_id=$2")
            .bind(registry).bind(space_id).bind(input.group_id).execute(&mut *tx).await.map_err(database)?;
        cicd_infra::audit_log::record_group_attachment(
            &mut tx,
            input.group_id,
            &authority.identity().subject,
            serde_json::json!({"space": space, "space_revision": revision,
                "slug": input.slug, "owner_issuer": authority.identity().issuer}),
        )
        .await
        .map_err(database)?;
    }
    current(&authority)?;
    tx.commit().await.map_err(database)?;
    Ok(Json(ResourceRef {
        kind: ResourceKind::GitGroup,
        instance_id: instance,
        resource_id: input.group_id,
    }))
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v2/spaces/{registry}/{space}/owner-state",
            axum::routing::get(readback).put(apply),
        )
        .route(
            "/api/v2/spaces/{registry}/{space}/git-group",
            axum::routing::put(attach_group),
        )
        .route_layer(axum::middleware::from_fn(owner_auth))
}
