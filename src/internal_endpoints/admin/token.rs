// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

use backend::session_manager::*;

use auth::*;
use databases::*;
use http_executor::{request_cx::*, *};

/// Enables admins to issue new tokens for an arbitrary user.
#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("Token issuer.")]
pub struct TokenIssuer;

impl AnyExt for TokenIssuer {
    fn name(&self) -> &str {
        "silence_token_issuer"
    }
}

/// Issues a new session token for the user given at the `id` route param.
#[typetag::serde(name = "TokenIssuer")]
#[async_trait]
impl AnyHttpExecutor for TokenIssuer {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let PipelineCx {
            mut request,
            response,
        } = cx;

        let RequestCx { request_params, .. } = &mut request;

        let mut response = response.unwrap_or_default();

        let user_id = match request_params.get("id") {
            Some(ParamValue::Client(Some(user_id))) => user_id.parse::<UserId>().map_err(|_| {
                RequestError::new(
                    StatusCode::BAD_REQUEST,
                    format!("The user id `{}` is not valid.", user_id).into(),
                )
            })?,
            _ => Err(RequestError::new(
                StatusCode::BAD_REQUEST,
                "The `user_id` wasn't provided.".into(),
            ))?,
        };

        // Issue the new token.
        let token = InMemoryToken
            .new(_db_conns, user_id, Some("main".into()))
            .await?;

        *response.body_mut() = Some(BodyValue::Json(json!({"token": token})));

        Ok((
            PipelineCx {
                request,
                response: Some(response),
            },
            PipelineAction::Continue(None),
        ))
    }
}
