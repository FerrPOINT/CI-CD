use axum::{
    Json,
    http::{HeaderMap, StatusCode},
    routing::{MethodRouter, post},
};
use pdlc_shared::space_access::SpaceRef;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) fn readback<S: Clone + Send + Sync + 'static>(
    token: &'static str,
    space: SpaceRef,
    tracker: Uuid,
    project: Uuid,
    task: Uuid,
) -> MethodRouter<S> {
    post(move |headers: HeaderMap, Json(query): Json<Value>| {
        let space = space.clone();
        async move {
            assert_eq!(headers["authorization"], format!("Bearer {token}"));
            let task = json!({"tracker_instance_id":tracker,"task_id":task});
            if query != json!({"space":space,"selector":{"kind":"task","task":task}}) {
                return Err(StatusCode::NOT_FOUND);
            }
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            Ok(Json(
                json!({"space":space,"project":{"tracker_instance_id":tracker,"project_id":project},
                "task":task,"task_key":"QA-1","links_revision":1,"lifecycle_revision":1,"archived":false,
                "validity":{"observed_at":now,"valid_until":now+30}}),
            ))
        }
    })
}
