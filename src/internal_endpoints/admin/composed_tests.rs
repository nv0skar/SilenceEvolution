// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

use databases::*;
use http_executor::{request_cx::*, *};

#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("Composed tests manager.")]
pub struct ComposedTestsManager(pub(crate) ComposedTestsManagerOperation);

#[derive(Clone, Serialize, Deserialize, BoxedAny, Display, Debug)]
pub enum ComposedTestsManagerOperation {
    Get,
    List,
    New,
    Set,
    Delete,
}

impl AnyExt for ComposedTestsManager {
    fn name(&self) -> &str {
        "silence_composed_tests"
    }
}

/// Manages the user-defined composed tests (see `composed_test::ComposedTest`).
/// NOTE: composed tests are executed by the admin panel, not by Silence.
#[typetag::serde(name = "ComposedTestsManager")]
#[async_trait]
impl AnyHttpExecutor for ComposedTestsManager {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let PipelineCx {
            mut request,
            response,
        } = cx;

        let RequestCx {
            request: body,
            request_params,
            ..
        } = &mut request;

        let mut response = response.unwrap_or_default();

        *response.body_mut() = None; // Empty the response body set by previous execution steps.

        let ComposedTestsManager(operation) = self;

        let composed_test_name = match request_params.get("name") {
            Some(ParamValue::Client(Some(name))) => {
                Some(name.replace("%20", " ").to_compact_string())
            }
            _ => None,
        };

        match operation {
            ComposedTestsManagerOperation::Get => {
                let name = composed_test_name.ok_or(RequestError::new(
                    StatusCode::BAD_REQUEST,
                    "Composed test's name was not specified.".into(),
                ))?;

                let composed_test = AppCx::acquire()
                    .get_composed_test(name.to_owned())
                    .await?
                    .ok_or(RequestError::new(
                        StatusCode::NOT_FOUND,
                        format!("Cannot find composed test with name `{}`", name)
                            .to_compact_string(),
                    ))?;

                let res = serde_json::to_value(composed_test)
                    .wrap_err("Cannot serialize composed test.")?;

                *response.body_mut() = Some(BodyValue::Json(res));
            }
            ComposedTestsManagerOperation::List => {
                let composed_tests = AppCx::acquire().get_composed_tests().await?;

                let res = serde_json::to_value(composed_tests)
                    .wrap_err("Cannot serialize composed tests.")?;

                *response.body_mut() = Some(BodyValue::Json(res));
            }
            ComposedTestsManagerOperation::New => {
                let composed_test = serde_json::from_slice::<ComposedTest>(
                    &collect_body(body).await?,
                )
                .map_err(|err| {
                    RequestError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Cannot deserialize composed test. {}", err).to_compact_string(),
                    )
                })?;

                let target_file = match request_params.get("target_file") {
                    Some(ParamValue::Client(Some(target_file))) => target_file.to_owned(),
                    _ => "default.json".to_compact_string(),
                };

                AppCx::acquire()
                    .add_composed_test(target_file, composed_test)
                    .await
                    .map_err(|err| {
                        RequestError::new(
                            StatusCode::BAD_REQUEST,
                            format!("{}. Operation might have been partially completed.", err)
                                .to_compact_string(),
                        )
                    })?;
            }
            ComposedTestsManagerOperation::Set => {
                let name = composed_test_name.ok_or(RequestError::new(
                    StatusCode::BAD_REQUEST,
                    "Composed test's name to modify was not specified.".into(),
                ))?;

                let composed_test_patch =
                    serde_json::from_slice::<ComposedTestPatch>(&collect_body(body).await?)
                        .map_err(|err| {
                            RequestError::new(
                                StatusCode::BAD_REQUEST,
                                format!("Cannot deserialize composed test's patch. {}", err)
                                    .to_compact_string(),
                            )
                        })?;

                AppCx::acquire()
                    .set_composed_test(name, composed_test_patch)
                    .await
                    .map_err(|err| {
                        RequestError::new(
                            StatusCode::BAD_REQUEST,
                            format!("{}. Operation might have been partially completed.", err)
                                .to_compact_string(),
                        )
                    })?;
            }
            ComposedTestsManagerOperation::Delete => {
                let name = composed_test_name.ok_or(RequestError::new(
                    StatusCode::BAD_REQUEST,
                    "Composed test's name to delete was not specified.".into(),
                ))?;

                AppCx::acquire()
                    .delete_composed_test(name)
                    .await
                    .map_err(|err| {
                        RequestError::new(
                            StatusCode::BAD_REQUEST,
                            format!("{}. Operation might have been partially completed.", err)
                                .to_compact_string(),
                        )
                    })?;
            }
        }

        Ok((
            PipelineCx {
                request,
                response: Some(response),
            },
            PipelineAction::Continue(None),
        ))
    }
}

/// Collects the request's body.
async fn collect_body(body: &mut Request<ConnBody>) -> Result<ConnBytes, RequestError> {
    Ok(body
        .collect()
        .await
        .map_err(|err| {
            RequestError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Cannot get request's body. {}", err).into(),
            )
        })?
        .to_bytes())
}
