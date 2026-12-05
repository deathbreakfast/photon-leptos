//! Cookie → signed-in user, and the actor the delivery gate checks against.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use photon_axum::{PhotonUserExtractor, WsActor};

/// Cookie holding the demo user name (set by the page from `?user=`).
pub const DEMO_USER_COOKIE: &str = "demo_user";

/// The host's actor type. A real host uses the actor its server functions already run as.
#[derive(Clone, Debug)]
pub struct DemoActor {
    /// User name, e.g. `alice`.
    pub name: String,
}

/// Reads [`DEMO_USER_COOKIE`]; supplies both the user key and the actor.
#[derive(Clone, Debug, Default)]
pub struct DemoUserAuth {
    user: Option<String>,
}

impl PhotonUserExtractor for DemoUserAuth {
    fn user_key(&self) -> Option<String> {
        self.user.clone()
    }

    fn actor(&self) -> Option<WsActor> {
        self.user
            .clone()
            .map(|name| WsActor::new(DemoActor { name }))
    }
}

impl<S> FromRequestParts<S> for DemoUserAuth
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            user: cookie_value(&parts.headers, DEMO_USER_COOKIE),
        })
    }
}

/// Parse a cookie value from the `Cookie` header (first match).
pub fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    let cookie = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    cookie.split(';').find_map(|part| {
        part.trim()
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}
