//! 把费用接口包装成 MCP 工具，定义模型可见的输入结构及 HTTP 请求。

use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Deserialize, Serialize, JsonSchema)]
struct ExpenseInput {
    description: String,
    amount: f64,
    category: String,
    /// Date in YYYY-MM-DD format.
    date: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct UpdateInput {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amount: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct IdInput {
    id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Filter {
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    /// Month in YYYY-MM format.
    #[serde(skip_serializing_if = "Option::is_none")]
    month: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct SummaryFilter {
    /// Month in YYYY-MM format.
    #[serde(skip_serializing_if = "Option::is_none")]
    month: Option<String>,
}

#[derive(Clone)]
struct ExpenseServer {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl ExpenseServer {
    async fn send(&self, request: reqwest::RequestBuilder) -> Result<String, String> {
        let response = request
            .header("x-api-key", &self.api_key)
            .send()
            .await
            .map_err(|e| format!("Expense API unavailable: {e}"))?;
        let status = response.status();
        let body = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("Expense API returned {status}: {body}"));
        }
        Ok(if body.is_empty() {
            "Deleted successfully".into()
        } else {
            body
        })
    }

    fn expense_url(&self, id: &str) -> Result<String, String> {
        let id = uuid::Uuid::parse_str(id).map_err(|_| "Invalid expense ID".to_string())?;
        Ok(format!("{}/expenses/{id}", self.base_url))
    }
}

#[tool_router]
impl ExpenseServer {
    fn new() -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()?,
            base_url: std::env::var("EXPENSE_API_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:3000".into())
                .trim_end_matches('/')
                .to_string(),
            api_key: std::env::var("EXPENSE_API_KEY").unwrap_or_else(|_| "dev-secret-key".into()),
        })
    }

    /// Create an expense. Amount is in currency units, date is YYYY-MM-DD.
    #[tool]
    async fn add_expense(
        &self,
        Parameters(args): Parameters<ExpenseInput>,
    ) -> Result<String, String> {
        self.send(
            self.client
                .post(format!("{}/expenses", self.base_url))
                .json(&args),
        )
        .await
    }

    /// List expenses, optionally filtered by category and month (YYYY-MM).
    #[tool]
    async fn list_expenses(&self, Parameters(args): Parameters<Filter>) -> Result<String, String> {
        self.send(
            self.client
                .get(format!("{}/expenses", self.base_url))
                .query(&args),
        )
        .await
    }

    /// Get one expense by UUID.
    #[tool]
    async fn get_expense(&self, Parameters(args): Parameters<IdInput>) -> Result<String, String> {
        self.send(self.client.get(self.expense_url(&args.id)?))
            .await
    }

    /// Update the specified fields of an expense.
    #[tool]
    async fn update_expense(
        &self,
        Parameters(args): Parameters<UpdateInput>,
    ) -> Result<String, String> {
        self.send(self.client.put(self.expense_url(&args.id)?).json(&args))
            .await
    }

    /// Delete an expense by UUID.
    #[tool]
    async fn delete_expense(
        &self,
        Parameters(args): Parameters<IdInput>,
    ) -> Result<String, String> {
        self.send(self.client.delete(self.expense_url(&args.id)?))
            .await
    }

    /// Summarize expenses, optionally for a month (YYYY-MM).
    #[tool]
    async fn summarize_expenses(
        &self,
        Parameters(args): Parameters<SummaryFilter>,
    ) -> Result<String, String> {
        self.send(
            self.client
                .get(format!("{}/expenses/summary", self.base_url))
                .query(&args),
        )
        .await
    }
}

#[tool_handler]
impl ServerHandler for ExpenseServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Manage expenses through the expense tracker API.")
    }
}

pub(super) async fn serve() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::WARN)
        .init();
    ExpenseServer::new()?
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
