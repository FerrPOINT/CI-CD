use super::ApiClient;
use pdlc_cli_core::response;
use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::time::Duration;

pub fn parse_variable(raw: &str) -> std::result::Result<(String, String), String> {
    let (key, value) = raw.split_once('=').ok_or("Ожидается KEY=VALUE")?;
    if key.is_empty() {
        return Err("Пустое имя переменной".into());
    }
    Ok((key.to_string(), value.to_string()))
}
fn enc(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}
#[derive(Args)]
pub struct Page {
    #[arg(long)]
    limit: Option<u32>,
    #[arg(long)]
    offset: Option<u32>,
    #[arg(long)]
    search: Option<String>,
}
impl Page {
    fn pairs(self) -> Vec<(&'static str, Option<String>)> {
        vec![
            ("limit", self.limit.map(|v| v.to_string())),
            ("offset", self.offset.map(|v| v.to_string())),
            ("search", self.search),
        ]
    }
}
#[derive(Subcommand)]
pub enum WorkCommand {
    /// Task-bound workspace and delivery API; no local executor or automatic replay.
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    Repository {
        #[command(subcommand)]
        command: RepositoryCommand,
    },
    Pr {
        #[command(subcommand)]
        command: PrCommand,
    },
}

#[derive(Args)]
pub struct WorkspaceTarget {
    #[arg(long)]
    project: uuid::Uuid,
    #[arg(long)]
    operation_key: String,
}
impl WorkspaceTarget {
    fn path(&self) -> Result<String> {
        operation_key(&self.operation_key)?;
        Ok(format!(
            "/projects/{}/sdlc/workspace-operations/{}",
            self.project,
            enc(&self.operation_key)
        ))
    }
}
#[derive(Subcommand)]
pub enum WorkspaceCommand {
    Prepare {
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long)]
        from_file: String,
    },
    Readback {
        #[command(flatten)]
        target: WorkspaceTarget,
        #[arg(long)]
        from_file: String,
    },
    CandidateEvidence {
        #[command(flatten)]
        target: WorkspaceTarget,
        #[arg(long)]
        from_file: String,
    },
    Delivery {
        #[command(flatten)]
        target: WorkspaceTarget,
        /// Exact DeliveryCommand JSON, including taskFence; '-' reads stdin.
        #[arg(long)]
        from_file: String,
    },
    DeliveryReadback {
        #[command(flatten)]
        target: WorkspaceTarget,
        #[arg(long)]
        delivery_key: String,
        #[arg(long)]
        from_file: String,
    },
}

fn operation_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.len() > 128
        || matches!(key, "." | "..")
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
    {
        bail!("Некорректный original operation key");
    }
    Ok(())
}

async fn workspace(api: &ApiClient, command: WorkspaceCommand) -> Result<Value> {
    let (path, file, post) = match command {
        WorkspaceCommand::Prepare { project, from_file } => (
            format!("/projects/{project}/sdlc/workspace-operations"),
            from_file,
            true,
        ),
        WorkspaceCommand::Readback { target, from_file } => (target.path()?, from_file, false),
        WorkspaceCommand::CandidateEvidence { target, from_file } => (
            format!("{}/candidate-evidence", target.path()?),
            from_file,
            false,
        ),
        WorkspaceCommand::Delivery { target, from_file } => (
            format!("{}/delivery-operations", target.path()?),
            from_file,
            true,
        ),
        WorkspaceCommand::DeliveryReadback {
            target,
            delivery_key,
            from_file,
        } => {
            operation_key(&delivery_key)?;
            (
                format!(
                    "{}/delivery-operations/{}",
                    target.path()?,
                    enc(&delivery_key)
                ),
                from_file,
                false,
            )
        }
    };
    let raw = pdlc_cli_core::command::read_text(&file)?;
    if raw.len() > 16 * 1024 {
        bail!("Workspace JSON превышает лимит16KiB");
    }
    let body: Value =
        serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("Некорректный workspace JSON"))?;
    let object = body
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("Ожидается workspace JSON object"))?;
    if post {
        // Authority and typed request validation remain server-owned. Never synthesize keys/fences.
        return api.json(api.post(&path)?.json(&body)).await;
    }
    let fields = [
        "requestHash",
        "taskId",
        "rootTaskId",
        "assignmentId",
        "executionId",
        "fencingToken",
    ];
    if object.len() != fields.len() || fields.iter().any(|key| !object.contains_key(*key)) {
        bail!("Нужен точный WorkspaceOperationLookup без дополнительных полей");
    }
    let mut pairs = Vec::new();
    for key in fields {
        let value = if key == "fencingToken" {
            object[key]
                .as_i64()
                .filter(|v| *v > 0)
                .map(|v| v.to_string())
        } else {
            object[key]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        }
        .ok_or_else(|| anyhow::anyhow!("Некорректный WorkspaceOperationLookup"))?;
        pairs.push((key, Some(value)));
    }
    get(api, &path, pairs).await
}
#[derive(Subcommand)]
pub enum RepositoryCommand {
    /// Read metadata for one repository UUID within the credential's project.
    Get {
        #[arg(long)]
        id: uuid::Uuid,
    },
    /// Prepare an own-task checkout using the private run-bound Fleet request child.
    PrepareCheckout {
        #[arg(long)]
        access_file: std::path::PathBuf,
        #[arg(long)]
        checkout: std::path::PathBuf,
    },
    /// Prepare an exact candidate CAS after a real local commit; does not push.
    PrepareCandidate {
        #[arg(long)]
        access_file: std::path::PathBuf,
        #[arg(long)]
        checkout: std::path::PathBuf,
        #[arg(long)]
        old_oid: String,
    },
    PushCandidate {
        #[arg(long)]
        context_file: std::path::PathBuf,
        #[arg(long)]
        child_token_file: std::path::PathBuf,
        #[arg(long)]
        checkout: std::path::PathBuf,
        #[arg(long)]
        readback: bool,
    },
    List,
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        visibility: Option<String>,
    },
    Delete {
        #[arg(long)]
        name: String,
    },
    Refs {
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        page: Page,
        #[arg(long)]
        kind: Option<String>,
    },
    Commits {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        offset: Option<u32>,
    },
    Tree {
        #[arg(long, help = "Qualified public_name returned by repository get")]
        repo: String,
        #[arg(long)]
        git_ref: Option<String>,
        #[arg(long)]
        path: Option<String>,
        #[command(flatten)]
        page: Page,
    },
    Blob {
        #[arg(long, help = "Qualified public_name returned by repository get")]
        repo: String,
        #[arg(long)]
        git_ref: Option<String>,
        #[arg(long)]
        path: String,
    },
    Tags {
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        page: Page,
    },
    Compare {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
}
#[derive(Subcommand)]
pub enum PrCommand {
    /// Read every PR linked to the task, across all authorized repositories and statuses.
    ForTask {
        #[arg(long)]
        tracker_instance_id: uuid::Uuid,
        #[arg(long)]
        task_id: uuid::Uuid,
    },
    ReviewContext {
        #[arg(long)]
        repository_id: uuid::Uuid,
        #[arg(long)]
        number: u32,
    },
    Checks {
        #[arg(long)]
        repository_id: uuid::Uuid,
        #[arg(long)]
        number: u32,
        #[arg(long)]
        head_sha: String,
        #[command(flatten)]
        page: Page,
    },
    Comments {
        #[arg(long)]
        repository_id: uuid::Uuid,
        #[arg(long)]
        number: u32,
        #[arg(long)]
        operation_id: Option<uuid::Uuid>,
        #[command(flatten)]
        page: Page,
    },
    Comment {
        #[arg(long)]
        repository_id: uuid::Uuid,
        #[arg(long)]
        number: u32,
        #[arg(long)]
        from_file: String,
    },
    Patch {
        #[arg(long)]
        repository_id: uuid::Uuid,
        #[arg(long)]
        number: u32,
        #[arg(long)]
        base_sha: String,
        #[arg(long)]
        head_sha: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        output: std::path::PathBuf,
    },
    LinkTask {
        #[arg(long)]
        repository_id: uuid::Uuid,
        #[arg(long)]
        number: u32,
        #[arg(long)]
        tracker_instance_id: uuid::Uuid,
        #[arg(long)]
        task_id: uuid::Uuid,
        #[arg(long)]
        primary: bool,
    },
    List {
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        page: Page,
        #[arg(long)]
        status: Option<String>,
    },
    Get {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        number: u32,
    },
    Create {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        tracker_instance_id: uuid::Uuid,
        #[arg(long)]
        task_id: uuid::Uuid,
        #[arg(long)]
        title: String,
        #[arg(long)]
        source_branch: String,
        #[arg(long)]
        target_branch: String,
        #[arg(long, conflicts_with = "from_file")]
        description: Option<String>,
        #[arg(long)]
        from_file: Option<String>,
    },
    Merge {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        number: u32,
    },
    Close {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        number: u32,
    },
    Reopen {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        number: u32,
    },
}
async fn get(api: &ApiClient, path: &str, pairs: Vec<(&str, Option<String>)>) -> Result<Value> {
    api.json(api.get_query(path, &pairs)?).await
}
async fn action(api: &ApiClient, repo: &str, number: u32, action: &str) -> Result<Value> {
    api.json(
        api.post_segments(&["repos", repo, "pulls", &number.to_string(), "action"])?
            .json(&json!({"action":action})),
    )
    .await
}
pub async fn execute(api: &ApiClient, command: WorkCommand) -> Result<Value> {
    match command {
        WorkCommand::Workspace { command } => workspace(api, command).await,
        WorkCommand::Repository {command}=>match command {
            RepositoryCommand::Get {id}=>api.json(api.get(&format!("/catalog/repositories/{id}"))?).await,
            RepositoryCommand::PrepareCheckout {..}|RepositoryCommand::PrepareCandidate {..}|RepositoryCommand::PushCandidate {..}=>bail!("Task Git requires private child dispatch"),
            RepositoryCommand::List=>api.json(api.get("/repositories")?).await,
            RepositoryCommand::Create {name,visibility}=>api.json(api.post("/repositories")?.json(&json!({"name":name,"visibility":visibility}))).await,
            RepositoryCommand::Delete {name}=>api.json(api.delete(&format!("/repositories/{}",enc(&name)))?).await,
            RepositoryCommand::Refs {repo,page,kind}=>{let mut pairs=page.pairs();pairs.push(("kind",kind));api.json(api.get_segments(&["repos",&repo,"refs"],&pairs)?).await},
            RepositoryCommand::Commits {repo,branch,limit,offset}=>api.json(api.get_segments(&["repos",&repo,"commits"],&[("branch",branch),("limit",limit.map(|v|v.to_string())),("offset",offset.map(|v|v.to_string()))])?).await,
            RepositoryCommand::Tree {repo,git_ref,path,page}=>{let mut pairs=page.pairs();pairs.extend([("ref",git_ref),("path",path)]);api.json(api.get_segments(&["repos",&repo,"tree"],&pairs)?).await},
            RepositoryCommand::Blob {repo,git_ref,path}=>api.json(api.get_segments(&["repos",&repo,"blob"],&[("ref",git_ref),("path",Some(path))])?).await,
            RepositoryCommand::Tags {repo,page}=>api.json(api.get_segments(&["repos",&repo,"tags"],&page.pairs())?).await,
            RepositoryCommand::Compare {repo,from,to}=>api.json(api.get_segments(&["repos",&repo,"compare"],&[("from",Some(from)),("to",Some(to))])?).await,
        },
        WorkCommand::Pr {command}=>match command {
            PrCommand::ForTask{tracker_instance_id,task_id}=>{
                let mut all=Vec::new();let mut offset=0u64;
                let mut seen=std::collections::BTreeSet::new();
                loop {
                    let page=api.json(api.get("/task-pulls")?.query(&json!({"tracker_instance_id":tracker_instance_id,"task_id":task_id,"offset":offset,"limit":100}))).await?;
                    let items=page["items"].as_array().ok_or_else(||anyhow::anyhow!("Некорректная страница PR"))?;
                    let total=page["total"].as_u64().ok_or_else(||anyhow::anyhow!("Нет размера каталога PR"))?;
                    if items.is_empty(){
                        if offset<total {bail!("Неполный каталог PR; повторите чтение");}
                        break;
                    }
                    for item in items {
                        let id=item["id"].as_str().ok_or_else(||anyhow::anyhow!("Нет ID PR"))?;
                        if !seen.insert(id.to_owned()){bail!("Состав PR изменился при чтении; повторите чтение");}
                    }
                    offset+=items.len() as u64;all.extend(items.iter().cloned());
                    if offset>=total{break;}
                }
                Ok(json!({"items":all}))
            },
            PrCommand::ReviewContext{repository_id,number}=>api.json(api.get(&format!("/catalog/repositories/{repository_id}/pulls/{number}/review-context"))?).await,
            PrCommand::Checks{repository_id,number,head_sha,page}=>{
                let mut pairs=page.pairs();pairs.push(("head_sha",Some(head_sha)));
                get(api,&format!("/catalog/repositories/{repository_id}/pulls/{number}/checks"),pairs).await
            },
            PrCommand::Comments{repository_id,number,operation_id,page}=>{
                let mut pairs=page.pairs();pairs.push(("operation_id",operation_id.map(|id|id.to_string())));
                get(api,&format!("/catalog/repositories/{repository_id}/pulls/{number}/comments"),pairs).await
            },
            PrCommand::Comment{repository_id,number,from_file}=>{
                let body:Value=serde_json::from_str(&pdlc_cli_core::command::read_text(&from_file)?)?;
                api.json(api.post(&format!("/catalog/repositories/{repository_id}/pulls/{number}/comments"))?.json(&body)).await
            },
            PrCommand::Patch{repository_id,number,base_sha,head_sha,path,output}=>{
                let mut request=api.get(&format!("/catalog/repositories/{repository_id}/pulls/{number}/patch"))?
                    .query(&[("base_sha",base_sha),("head_sha",head_sha)]);
                if let Some(path)=path {request=request.query(&[("path",path)]);}
                let bytes=api.download(request).await?;
                pdlc_cli_core::command::save_download(&output,&bytes,false)?;
                Ok(json!({"output":output,"bytes":bytes.len()}))
            },
            PrCommand::LinkTask{repository_id,number,tracker_instance_id,task_id,primary}=>api.json(api.post(
                &format!("/catalog/repositories/{repository_id}/pulls/{number}/tasks"))?.json(&json!({"tracker_instance_id":tracker_instance_id,"task_id":task_id,"primary":primary}))).await,
            PrCommand::List { repo, page, status } => {
                let mut pairs = page.pairs();
                pairs.push(("status", status));
                api.json(api.get_segments(&["repos", &repo, "pulls", "page"], &pairs)?)
                    .await
            }
            PrCommand::Get { repo, number } => {
                api.json(api.get_segments(&["repos", &repo, "pulls", &number.to_string()], &[])?)
                    .await
            }
            PrCommand::Create {
                repo,
                tracker_instance_id,
                task_id,
                title,
                source_branch,
                target_branch,
                description,
                from_file,
            } => {
                let request = api.post_segments(&["repos", &repo, "pulls"])?;
                api.json(request.json(&json!({
                    "repository_name": repo,
                    "primary_task": { "tracker_instance_id": tracker_instance_id, "task_id": task_id },
                    "title": title,
                    "source_branch": source_branch,
                    "target_branch": target_branch,
                    "description": pdlc_cli_core::command::text_input(description, from_file)?,
                })))
                .await
            }
            PrCommand::Merge {repo,number}=>action(api,&repo,number,"merge").await,
            PrCommand::Close {repo,number}=>action(api,&repo,number,"close").await,
            PrCommand::Reopen {repo,number}=>action(api,&repo,number,"reopen").await,
        }
    }
}
pub async fn wait_pipeline(
    api: &ApiClient,
    id: &str,
    timeout: u64,
    interval: u64,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_secs(timeout))
        .ok_or_else(|| anyhow::anyhow!("Слишком большое время ожидания"))?;
    loop {
        let now = tokio::time::Instant::now();
        let http_deadline = now.checked_add(api.request_timeout).unwrap_or(deadline);
        let wait_limited = deadline <= http_deadline;
        let request_deadline = std::cmp::min(deadline, http_deadline);
        let request = api
            .get(&format!("/pipelines/{}", enc(id)))?
            .timeout(request_deadline.saturating_duration_since(now));
        let result = tokio::time::timeout_at(request_deadline, api.json(request)).await;
        if tokio::time::Instant::now() >= request_deadline {
            return Err(pipeline_timeout(wait_limited));
        }
        let value = match result {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                if error.chain().any(|cause| {
                    cause
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(reqwest::Error::is_timeout)
                }) {
                    return Err(pipeline_timeout(wait_limited));
                }
                return Err(error);
            }
            Err(_) => return Err(pipeline_timeout(wait_limited)),
        };
        match value
            .get("pipeline")
            .and_then(|p| p.get("status"))
            .and_then(Value::as_str)
        {
            Some("success" | "failed" | "canceled") => return Ok(value),
            Some("queued" | "running") => {}
            _ => bail!("Неизвестный статус pipeline"),
        }
        tokio::time::sleep(std::cmp::min(
            Duration::from_secs(interval),
            deadline.saturating_duration_since(tokio::time::Instant::now()),
        ))
        .await;
        if tokio::time::Instant::now() >= deadline {
            return Err(pipeline_timeout(true));
        }
    }
}

fn pipeline_timeout(wait_limited: bool) -> anyhow::Error {
    response::ApiFailure {
        status: None,
        code: Some(
            if wait_limited {
                "WAIT_TIMEOUT"
            } else {
                "TRANSPORT_ERROR"
            }
            .into(),
        ),
        message: if wait_limited {
            "Превышено время ожидания; pipeline не отменён"
        } else {
            "Превышено время HTTP-запроса; pipeline не отменён"
        }
        .into(),
        request_id: None,
    }
    .into()
}
