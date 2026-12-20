use laravel::broadcast::{Broadcast, Channel};
use laravel::event::Event;
use serde_json::{Map, Value};

macro_rules! portal_broadcast {
    ($event:ident, $name:literal) => {
        #[derive(Event)]
        #[event(broadcast(immediately))]
        pub struct $event {
            session_id: String,
            payload: Map<String, Value>,
        }

        impl $event {
            pub fn new(session_id: impl Into<String>, payload: Map<String, Value>) -> Self {
                Self {
                    session_id: session_id.into(),
                    payload,
                }
            }
        }

        impl Broadcast for $event {
            fn broadcast_on(&self) -> laravel::Result<Vec<Channel>> {
                Ok(vec![Channel::private(format!(
                    "portal.session.{}",
                    self.session_id
                ))?])
            }

            fn broadcast_as(&self) -> &str {
                $name
            }

            fn broadcast_with(&self) -> laravel::Result<Value> {
                Ok(Value::Object(self.payload.clone()))
            }
        }
    };
}

portal_broadcast!(PortalDataInvalidated, "portal.data.invalidated");
portal_broadcast!(PortalNotificationSent, "portal.notification");
portal_broadcast!(PortalSessionNoticeSent, "portal.session.notice");
portal_broadcast!(PortalSyncStatusUpdated, "portal.sync.status");
portal_broadcast!(PortalUploadProgressed, "portal.upload.progress");

#[cfg(test)]
mod tests;
