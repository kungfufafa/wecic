use laravel::broadcast::Channels;
use laravel::http::Request;
use laravel::routing::Params;
use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::http::middleware::PortalSession;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalBroadcastActor(String);

impl PortalBroadcastActor {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self(session_id.into())
    }

    pub fn auth_identifier(&self) -> &str {
        &self.0
    }
}

pub struct PortalSessionChannelAuthorizer;

impl PortalSessionChannelAuthorizer {
    pub fn authorize(request: &Request, session_id: &str) -> bool {
        let Some(session) = PortalSession::of(request).filter(|session| session.has_campus_token())
        else {
            return false;
        };
        let id = request
            .extension::<PortalBroadcastActor>()
            .map_or_else(|| session.id(), |actor| actor.auth_identifier().to_owned());
        bool::from(id.as_bytes().ct_eq(session_id.as_bytes()))
    }
}

#[derive(Deserialize)]
struct Channel {
    session_id: String,
}

pub fn register_portal_channels(channels: &mut Channels) {
    channels.private(
        "portal.session.{session_id}",
        |Params(channel): Params<Channel>, request: Request| async move {
            PortalSessionChannelAuthorizer::authorize(&request, &channel.session_id)
        },
    );
}
