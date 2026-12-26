use std::{sync::OnceLock, time::Duration};

use sqlx::{PgPool, postgres::PgListener};
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;
use uuid::Uuid;

pub const RUNNER_WORK_CHANNEL: &str = "runner_work_available";
pub(crate) const WORKSPACE_OPERATION_CHANNEL: &str = "workspace_operation_changed";
const OUTBOX_DELIVERY_CHANNEL: &str = "outbox_delivery_changed";
const LISTENER_RECONNECT_DELAY: Duration = Duration::from_secs(1);

static RUNNER_WORK_NOTIFY: OnceLock<Notify> = OnceLock::new();

#[derive(Clone, Copy, Debug)]
pub(crate) struct WorkspaceChange {
    workspace_id: Uuid,
    operation_id: Uuid,
}

fn workspace_operations() -> &'static broadcast::Sender<Option<WorkspaceChange>> {
    static OPERATIONS: OnceLock<broadcast::Sender<Option<WorkspaceChange>>> = OnceLock::new();
    OPERATIONS.get_or_init(|| broadcast::channel(256).0)
}

pub(crate) fn subscribe_workspace_operations() -> broadcast::Receiver<Option<WorkspaceChange>> {
    workspace_operations().subscribe()
}

fn outbox_deliveries() -> &'static broadcast::Sender<Option<Uuid>> {
    static DELIVERIES: OnceLock<broadcast::Sender<Option<Uuid>>> = OnceLock::new();
    DELIVERIES.get_or_init(|| broadcast::channel(256).0)
}

pub(crate) fn subscribe_outbox_deliveries() -> broadcast::Receiver<Option<Uuid>> {
    outbox_deliveries().subscribe()
}

pub(crate) async fn workspace_changed(
    changes: &mut broadcast::Receiver<Option<WorkspaceChange>>,
    workspace_id: Uuid,
    operation_id: Option<Uuid>,
) -> Result<(), crate::api::ApiError> {
    use broadcast::error::RecvError;
    loop {
        match changes.recv().await {
            Ok(Some(change))
                if change.workspace_id != workspace_id
                    || operation_id.is_some_and(|id| id != change.operation_id) =>
            {
                continue;
            }
            Ok(_) | Err(RecvError::Lagged(_)) => return Ok(()),
            Err(RecvError::Closed) => {
                return Err(crate::api::ApiError::service_unavailable(
                    "workspace_operation_events_unavailable",
                ));
            }
        }
    }
}

pub(crate) fn runner_work_notifier() -> &'static Notify {
    RUNNER_WORK_NOTIFY.get_or_init(Notify::new)
}

pub fn notify_runner_work_available() {
    runner_work_notifier().notify_waiters();
}

pub fn spawn_runner_work_listener(pool: PgPool) -> JoinHandle<()> {
    tokio::spawn(runner_work_listener_loop(pool, None))
}

pub async fn spawn_ready_runner_work_listener(pool: PgPool) -> Result<JoinHandle<()>, sqlx::Error> {
    let listener = connect_runner_work_listener(&pool).await?;
    Ok(tokio::spawn(runner_work_listener_loop(
        pool,
        Some(listener),
    )))
}

async fn runner_work_listener_loop(pool: PgPool, mut listener: Option<PgListener>) {
    if listener.is_none() {
        tracing::info!(
            channel = RUNNER_WORK_CHANNEL,
            "runner work notification listener starting"
        );
    }
    while !pool.is_closed() {
        let ready_listener = match listener.take() {
            Some(listener) => listener,
            None => match connect_runner_work_listener(&pool).await {
                Ok(listener) => listener,
                Err(error) if pool.is_closed() => {
                    tracing::debug!(?error, "runner work notification listener stopped");
                    return;
                }
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        "runner work notification listener could not connect; retrying"
                    );
                    tokio::time::sleep(LISTENER_RECONNECT_DELAY).await;
                    continue;
                }
            },
        };

        let _ = workspace_operations().send(None);
        let _ = outbox_deliveries().send(None);
        match listen_runner_work_notifications(ready_listener).await {
            Ok(()) => return,
            Err(error) if pool.is_closed() => {
                tracing::debug!(?error, "runner work notification listener stopped");
                return;
            }
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "runner work notification listener disconnected; retrying"
                );
                tokio::time::sleep(LISTENER_RECONNECT_DELAY).await;
            }
        }
    }
}

async fn connect_runner_work_listener(pool: &PgPool) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener
        .listen_all([
            RUNNER_WORK_CHANNEL,
            WORKSPACE_OPERATION_CHANNEL,
            OUTBOX_DELIVERY_CHANNEL,
        ])
        .await?;
    tracing::info!(
        channel = RUNNER_WORK_CHANNEL,
        "runner work notification listener started"
    );
    Ok(listener)
}

async fn listen_runner_work_notifications(mut listener: PgListener) -> Result<(), sqlx::Error> {
    loop {
        let Some(notification) = listener.try_recv().await? else {
            return Err(sqlx::Error::Protocol(
                "dispatch notification connection ended".into(),
            ));
        };
        match notification.channel() {
            RUNNER_WORK_CHANNEL => notify_runner_work_available(),
            OUTBOX_DELIVERY_CHANNEL => {
                if let Ok(project_id) = Uuid::parse_str(notification.payload()) {
                    let _ = outbox_deliveries().send(Some(project_id));
                }
            }
            WORKSPACE_OPERATION_CHANNEL => {
                if let Some((workspace, operation)) = notification.payload().split_once(':')
                    && let (Ok(workspace_id), Ok(operation_id)) =
                        (Uuid::parse_str(workspace), Uuid::parse_str(operation))
                {
                    let _ = workspace_operations().send(Some(WorkspaceChange {
                        workspace_id,
                        operation_id,
                    }));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RUNNER_WORK_CHANNEL, runner_work_notifier};

    #[tokio::test]
    async fn workspace_reader_waits_for_its_original_operation() {
        use super::{WorkspaceChange, workspace_changed};
        use std::time::Duration;
        use tokio::sync::broadcast;
        use uuid::Uuid;

        let (sender, mut changes) = broadcast::channel(8);
        let workspace = Uuid::new_v4();
        let original = Uuid::new_v4();
        sender
            .send(Some(WorkspaceChange {
                workspace_id: Uuid::new_v4(),
                operation_id: original,
            }))
            .unwrap();
        sender
            .send(Some(WorkspaceChange {
                workspace_id: workspace,
                operation_id: Uuid::new_v4(),
            }))
            .unwrap();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(10),
                workspace_changed(&mut changes, workspace, Some(original))
            )
            .await
            .is_err()
        );

        sender
            .send(Some(WorkspaceChange {
                workspace_id: workspace,
                operation_id: original,
            }))
            .unwrap();
        workspace_changed(&mut changes, workspace, Some(original))
            .await
            .unwrap();

        sender.send(None).unwrap();
        workspace_changed(&mut changes, workspace, None)
            .await
            .unwrap();
    }

    #[test]
    fn runner_work_channel_name_is_stable_for_migration_and_docs() {
        assert_eq!(RUNNER_WORK_CHANNEL, "runner_work_available");
    }

    #[test]
    fn runner_work_notifier_is_process_wide() {
        let first = runner_work_notifier() as *const _;
        let second = runner_work_notifier() as *const _;
        assert_eq!(first, second);
    }
}
