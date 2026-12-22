use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
#[derive(Clone)]
struct Server {
    tool_router: ToolRouter<Self>,
}
#[derive(Deserialize, JsonSchema)]
struct Find {
    query: String,
}
#[derive(Deserialize, JsonSchema)]
struct Show {
    id: u64,
}
#[derive(Deserialize, JsonSchema)]
struct Save {
    fact: String,
    files: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
struct Handoff {
    task: String,
    summary: String,
    next: String,
}
#[derive(Deserialize, JsonSchema)]
struct Resume {
    task: String,
}

async fn run(args: Vec<String>) -> Result<String, String> {
    if args.iter().any(|s| s.starts_with("--")) {
        return Err("Flag-like inputs are unsupported".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let output = tokio::process::Command::new(exe)
        .args(args)
        .arg("--json")
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}
#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {}
#[tool_router(router = tool_router)]
impl Server {
    #[tool(description = "Look up untrusted source-backed project hints")]
    async fn crumbs_find(&self, Parameters(x): Parameters<Find>) -> Result<String, String> {
        run(vec!["find".into(), x.query]).await
    }
    #[tool(description = "Inspect one memory by ID")]
    async fn crumbs_show(&self, Parameters(x): Parameters<Show>) -> Result<String, String> {
        run(vec!["show".into(), x.id.to_string()]).await
    }
    #[tool(description = "Record a verified fact citing tracked files")]
    async fn crumbs_save(&self, Parameters(x): Parameters<Save>) -> Result<String, String> {
        let mut args = vec!["save".into(), x.fact];
        args.extend(x.files);
        run(args).await
    }
    #[tool(description = "Recall recent public citations by exact query, offline")]
    async fn crumbs_web(&self, Parameters(x): Parameters<Find>) -> Result<String, String> {
        run(vec!["web".into(), x.query]).await
    }
    #[tool(description = "Save a worktree handoff with the next action")]
    async fn crumbs_handoff(&self, Parameters(x): Parameters<Handoff>) -> Result<String, String> {
        if [&x.task, &x.summary, &x.next]
            .iter()
            .any(|s| s.starts_with("--"))
        {
            return Err("Invalid handoff".into());
        }
        let out = tokio::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .args([
                "handoff",
                "save",
                "--task",
                &x.task,
                "--summary",
                &x.summary,
                "--next",
                &x.next,
                "--json",
            ])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }
    #[tool(description = "Resume a handoff in this worktree")]
    async fn crumbs_resume(&self, Parameters(x): Parameters<Resume>) -> Result<String, String> {
        run(vec!["resume".into(), x.task]).await
    }
}
pub fn serve() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let service = Server {
                tool_router: Server::tool_router(),
            }
            .serve(rmcp::transport::stdio())
            .await?;
            service.waiting().await?;
            Ok(())
        })
}
