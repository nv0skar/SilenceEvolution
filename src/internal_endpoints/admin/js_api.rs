// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

use databases::*;
use http_executor::*;

#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("JS API manager.")]
pub struct JsApiManager(pub(crate) JsApiManagerOperation);

#[derive(Clone, Serialize, Deserialize, BoxedAny, Display, Debug)]
pub enum JsApiManagerOperation {
    /// Returns whether the project's JS API files are in sync.
    Status,
    /// Generates the project's JS API.
    Generate,
}

impl AnyExt for JsApiManager {
    fn name(&self) -> &str {
        "silence_js_api"
    }
}

/// Manages the project's front-end JS API (see `backend::js_api`).
#[typetag::serde(name = "JsApiManager")]
#[async_trait]
impl AnyHttpExecutor for JsApiManager {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let PipelineCx { request, response } = cx;

        let mut response = response.unwrap_or_default();

        *response.body_mut() = None; // Empty the response body set by previous execution steps.

        let JsApiManager(operation) = self;

        let (web_dir, files) = match operation {
            JsApiManagerOperation::Status => js_api::status().await,
            JsApiManagerOperation::Generate => js_api::generate().await,
        }
        .map_err(|err| RequestError::new(StatusCode::BAD_REQUEST, err.to_compact_string()))?;

        let workspace_root = AppCx::acquire().workspace_root().to_owned();

        *response.body_mut() = Some(BodyValue::Json(json!({
            "folder": web_dir.strip_prefix(&workspace_root).unwrap_or(&web_dir),
            "files": files,
        })));

        Ok((
            PipelineCx {
                request,
                response: Some(response),
            },
            PipelineAction::Continue(None),
        ))
    }
}
