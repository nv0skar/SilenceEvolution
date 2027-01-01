// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

use backend::test_generator::*;

use databases::*;
use http_executor::{request_cx::*, *};

#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("Tests generator.")]
pub struct EndpointTestsGenerator(pub(crate) EndpointTestsGeneratorOperation);

#[derive(Clone, Serialize, Deserialize, BoxedAny, Display, Debug)]
pub enum EndpointTestsGeneratorOperation {
    /// Returns the generated tests without saving them.
    Preview,
    /// Saves the generated tests into the `target_file` (tests whose name already exists are skipped).
    Save,
}

impl AnyExt for EndpointTestsGenerator {
    fn name(&self) -> &str {
        "silence_endpoint_tests_generator"
    }
}

/// Generates tests for the endpoint given at the `endpoint_id` route param (see `backend::test_generator`).
#[typetag::serde(name = "EndpointTestsGenerator")]
#[async_trait]
impl AnyHttpExecutor for EndpointTestsGenerator {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let PipelineCx {
            mut request,
            response,
        } = cx;

        let RequestCx { request_params, .. } = &mut request;

        let mut response = response.unwrap_or_default();

        *response.body_mut() = None; // Empty the response body set by previous execution steps.

        let endpoint_id = match request_params.get("endpoint_id") {
            Some(ParamValue::Client(Some(id))) => id.to_owned(),
            _ => Err(RequestError::new(
                StatusCode::BAD_REQUEST,
                "Endpoint's id was not specified.".into(),
            ))?,
        };

        let endpoint_tests = generate_tests(&endpoint_id)
            .await
            .map_err(|err| RequestError::new(StatusCode::BAD_REQUEST, err.to_compact_string()))?;

        let EndpointTestsGenerator(operation) = self;

        match operation {
            EndpointTestsGeneratorOperation::Preview => {
                let res =
                    serde_json::to_value(endpoint_tests).wrap_err("Cannot serialize tests.")?;

                *response.body_mut() = Some(BodyValue::Json(res));
            }
            EndpointTestsGeneratorOperation::Save => {
                let target_file = match request_params.get("target_file") {
                    Some(ParamValue::Client(Some(target_file))) => target_file.to_owned(),
                    _ => "generated.json".to_compact_string(),
                };

                let (mut added, mut skipped) = (
                    CheapVec::<CompactString>::new(),
                    CheapVec::<CompactString>::new(),
                );

                for endpoint_test in endpoint_tests {
                    let name = endpoint_test.name().to_owned();

                    match AppCx::acquire().get_test(name.to_owned()).await? {
                        Some(_) => skipped.push(name),
                        None => {
                            AppCx::acquire()
                                .add_test(target_file.to_owned(), endpoint_test)
                                .await
                                .map_err(|err| {
                                    RequestError::new(
                                        StatusCode::BAD_REQUEST,
                                        format!(
                                            "{}. Operation might have been partially completed.",
                                            err
                                        )
                                        .to_compact_string(),
                                    )
                                })?;

                            added.push(name);
                        }
                    }
                }

                *response.body_mut() = Some(BodyValue::Json(json!({
                    "added": added,
                    "skipped": skipped,
                })));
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
