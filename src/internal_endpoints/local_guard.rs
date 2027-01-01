// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

//!
//! Guards Silence's internal endpoints against requests forged by other websites:
//! - DNS rebinding: a malicious website resolving its own domain to `127.0.0.1` would be able to reach
//! the internal endpoints (which don't require authentication when listening on a loopback address).
//! Those requests will carry the malicious domain in the `Host` header, so it is checked against
//! the allowed hosts (`Config::allowed_hosts` or, if empty and listening on a loopback address, `localhost`).
//! - CSRF: browsers attach the `Origin` header on cross-site requests, which must match the `Host` header.
//! Requests without the `Origin` header (e.g. `curl`) are allowed.
//!

use crate::*;

use databases::*;
use http_executor::{request_cx::*, *};

/// Hostnames accepted when listening on a loopback address.
const LOOPBACK_HOSTS: &[&str] = &["localhost", "127.0.0.1", "[::1]"];

/// Executor which rejects requests that might have been forged by other websites.
/// NOTE: this executor is prepended to all internal endpoints' execution pipelines when building the runtime's endpoints.
#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("Local guard.")]
pub struct LocalGuard;

impl AnyExt for LocalGuard {
    fn name(&self) -> &str {
        "silence_local_guard"
    }
}

impl LocalGuard {
    /// Wraps the given execution pipeline, so the guard is executed before it.
    pub fn wrap(execution_pipeline: ExecutionAtom) -> ExecutionAtom {
        ExecutionAtom::new(
            None,
            Arc::new(LocalGuard),
            CheapVec::from_iter([Arc::new(execution_pipeline)]),
        )
    }

    /// Checks whether the request's `Host` and `Origin` headers are allowed.
    pub async fn check(request: &Request<ConnBody>) -> Result<(), RequestError> {
        // HTTP/2 requests carry the host at the URI's authority.
        let host = match request
            .headers()
            .get(hyper::header::HOST)
            .map(|host| host.to_str())
        {
            Some(Ok(host)) => Some(host.to_lowercase()),
            Some(Err(_)) => Err(RequestError::new(
                StatusCode::BAD_REQUEST,
                "The `Host` header is not valid.".into(),
            ))?,
            None => request
                .uri()
                .authority()
                .map(|authority| authority.as_str().to_lowercase()),
        };

        // Check the `Host` header.
        {
            let config_guard = AppCx::acquire().config().read().await;

            let allowed = match (config_guard.allowed_hosts().is_empty(), host.to_owned()) {
                (false, Some(host)) => config_guard
                    .allowed_hosts()
                    .iter()
                    .any(|allowed_host| allowed_host.eq_ignore_ascii_case(&host)),
                (false, None) => false,
                (true, host) => match config_guard.listening_addr() {
                    Some(listening_addr) if listening_addr.ip().is_loopback() => host
                        .map(|host| LOOPBACK_HOSTS.contains(&Self::hostname(&host)))
                        .unwrap_or(false),
                    _ => true, // the internal endpoints require authentication when not listening on a loopback address.
                },
            };

            if !allowed {
                Err(RequestError::new(
                    StatusCode::FORBIDDEN,
                    format!(
                        "The host `{}` is not allowed.",
                        host.to_owned().unwrap_or_default()
                    )
                    .into(),
                ))?;
            }
        }

        // Check the `Origin` header.
        if let Some(origin) = request.headers().get(hyper::header::ORIGIN) {
            let origin_authority = origin
                .to_str()
                .ok()
                .and_then(|origin| origin.split_once("://"))
                .map(|(_, authority)| authority.trim_end_matches('/').to_lowercase());

            match (origin_authority, host) {
                (Some(origin_authority), Some(host)) if origin_authority == host => (),
                _ => Err(RequestError::new(
                    StatusCode::FORBIDDEN,
                    "Cross-origin requests to internal endpoints are not allowed.".into(),
                ))?,
            }
        }

        Ok(())
    }

    /// Strips the port from the given host.
    fn hostname(host: &str) -> &str {
        match host.rsplit_once(':') {
            Some((hostname, port))
                if !hostname.is_empty()
                    && port.chars().all(|char| char.is_ascii_digit())
                    && (!hostname.contains(':') || hostname.ends_with(']')) =>
            {
                hostname
            }
            _ => host,
        }
    }
}

/// Rejects requests whose `Host` is not allowed (DNS rebinding) or whose `Origin` doesn't match it (CSRF).
#[typetag::serde(name = "LocalGuard")]
#[async_trait]
impl AnyHttpExecutor for LocalGuard {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let RequestCx { request, .. } = &cx.request;

        Self::check(request).await?;

        Ok((cx, PipelineAction::Continue(None)))
    }
}
