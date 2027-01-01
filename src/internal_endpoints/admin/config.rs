// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

use config::*;

use databases::*;
use http_executor::{request_cx::*, *};

#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("Config manager.")]
pub struct ConfigManager;

impl AnyExt for ConfigManager {
    fn name(&self) -> &str {
        "silence_config"
    }
}

/// Gets (GET) or patches (PUT) Silence app's settings. Fields in `Config::RESTART_FIELDS` cannot be patched, and patching
/// fields in `Config::RELOAD_FIELDS` reloads the runtime's endpoints.
#[typetag::serde(name = "ConfigManager")]
#[async_trait]
impl AnyHttpExecutor for ConfigManager {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let PipelineCx {
            mut request,
            response,
        } = cx;

        let RequestCx {
            request: body,
            method,
            ..
        } = &mut request;

        let mut response = response.unwrap_or_default();

        *response.body_mut() = None; // Empty the response body set by previous execution steps.

        match method {
            HttpMethod::Get => {
                let config = AppCx::acquire().config().read().await.to_owned();

                let res = serde_json::to_value(config).wrap_err("Cannot serialize endpoints")?;

                *response.body_mut() = Some(BodyValue::Json(res));
            }
            HttpMethod::Put => {
                let patch = serde_json::from_slice::<serde_json::Value>(
                    &body
                        .collect()
                        .await
                        .map_err(|err| {
                            RequestError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                format!("Cannot get request's body. {}", err).into(),
                            )
                        })?
                        .to_bytes(),
                )
                .map_err(|err| {
                    RequestError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Cannot deserialize config's patch. {}", err).to_compact_string(),
                    )
                })?;

                let reload_endpoints = {
                    let mut config_guard = AppCx::acquire().config().write().await;

                    let current_config = serde_json::to_value(&*config_guard)
                        .wrap_err("Cannot serialize config.")?;

                    // Whether the patch changes the given field.
                    let changes = |field: &str| match patch.get(field) {
                        Some(value) => Some(value) != current_config.get(field),
                        None => false,
                    };

                    if let Some(field) = Config::RESTART_FIELDS.iter().find(|field| changes(field))
                    {
                        Err(RequestError::new(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "`{}` cannot be changed while Silence is running, edit `config.json` and restart Silence.",
                                field
                            )
                            .into(),
                        ))?;
                    }

                    let reload_endpoints = Config::RELOAD_FIELDS.iter().any(|field| changes(field));

                    let config_patch =
                        serde_json::from_value::<ConfigPatch>(patch).map_err(|err| {
                            RequestError::new(
                                StatusCode::BAD_REQUEST,
                                format!("Cannot deserialize config's patch. {}", err)
                                    .to_compact_string(),
                            )
                        })?;

                    config_guard.apply(config_patch);

                    reload_endpoints
                };

                AppCx::acquire().set_config().await?;

                if reload_endpoints {
                    AppCx::acquire().reload_endpoints().await?;
                }
            }
            _ => unreachable!(),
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
