use laravel::broadcast::Channels;
use laravel::http::Request;
use laravel::routing::Params;
use serde::Deserialize;

use crate::auth::broadcast::PortalSessionChannelAuthorizer;

#[derive(Deserialize)]
struct Channel {
    session_id: String,
}

pub fn routes(channels: &mut Channels) {
    channels.private(
        "portal.session.{session_id}",
        |Params(channel): Params<Channel>, request: Request| async move {
            PortalSessionChannelAuthorizer::authorize(&request, &channel.session_id)
        },
    );
}
