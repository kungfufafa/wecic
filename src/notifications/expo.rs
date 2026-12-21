use laravel::http::client::{self, Client};
use laravel::time::SignedDuration;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::config::services::ServicesConfig;

use super::payload::{StoredNotification, Urgency, internal_url};

const SEND_BATCH: usize = 100;
const RECEIPT_BATCH: usize = 1000;

pub struct ExpoPush {
    client: Client,
    push_url: String,
    receipts_url: String,
    access_token: Option<String>,
}

#[derive(Debug)]
pub enum PushError {
    Transport(client::Error),
    RetryableStatus(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingReceipt {
    pub id: String,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub error: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Default)]
pub struct Delivery {
    pub accepted: usize,
    pub pending: Vec<PendingReceipt>,
    pub unregistered: BTreeSet<String>,
    pub rejections: Vec<Rejection>,
    pub refused_statuses: Vec<u16>,
    pub failure: Option<PushError>,
    pub unattempted: usize,
}

impl Delivery {
    fn rejected(&mut self, token: &str, entry: &Value) {
        let error = entry["details"]["error"].as_str();
        if error == Some("DeviceNotRegistered") {
            self.unregistered.insert(token.to_owned());
        } else {
            self.rejections.push(Rejection {
                error: error.map(str::to_owned),
                message: entry["message"].as_str().map(str::to_owned),
            });
        }
    }
}

impl ExpoPush {
    pub fn new(services: &ServicesConfig) -> Self {
        let expo = &services.expo;
        let receipts_url = expo.push_url.rsplit_once('/').map_or_else(
            || format!("{}/getReceipts", expo.push_url),
            |(parent, _)| format!("{parent}/getReceipts"),
        );
        Self {
            client: Client::new()
                .connect_timeout(SignedDuration::from_secs(5))
                .timeout(SignedDuration::from_secs(
                    i64::try_from(expo.timeout).unwrap_or(i64::MAX),
                )),
            push_url: expo.push_url.clone(),
            receipts_url,
            access_token: expo.access_token.clone().filter(|token| !token.is_empty()),
        }
    }

    pub async fn send(
        &self,
        notifications: &[StoredNotification],
        tokens: &[String],
        unread_badge: usize,
    ) -> Delivery {
        let mut delivery = Delivery::default();
        let messages: Vec<_> = notifications
            .iter()
            .flat_map(|notification| {
                tokens
                    .iter()
                    .map(move |token| Message::new(notification, token, unread_badge))
            })
            .collect();

        for (index, batch) in messages.chunks(SEND_BATCH).enumerate() {
            let response = match self.post(&self.push_url, batch).await {
                Ok(response) => response,
                Err(error) => {
                    delivery.failure = Some(error);
                    delivery.unattempted = messages.len() - index * SEND_BATCH - batch.len();
                    break;
                }
            };
            if !response.successful() {
                delivery.refused_statuses.push(response.status().as_u16());
                continue;
            }
            if let Ok(payload) = response.json::<Value>()
                && let Some(tickets) = payload["data"].as_array()
            {
                for (message, ticket) in batch.iter().zip(tickets) {
                    match ticket["status"].as_str() {
                        Some("ok") => {
                            delivery.accepted += 1;
                            if let Some(id) = ticket["id"].as_str().filter(|id| !id.is_empty()) {
                                delivery.pending.push(PendingReceipt {
                                    id: id.to_owned(),
                                    token: message.to.to_owned(),
                                });
                            }
                        }
                        Some("error") => delivery.rejected(message.to, ticket),
                        _ => {}
                    }
                }
            }
        }
        delivery
    }

    pub async fn receipts(&self, pending: &[PendingReceipt]) -> Delivery {
        let mut delivery = Delivery::default();
        for (index, batch) in pending.chunks(RECEIPT_BATCH).enumerate() {
            let ids: Vec<_> = batch.iter().map(|receipt| &receipt.id).collect();
            let response = match self.post(&self.receipts_url, json!({ "ids": ids })).await {
                Ok(response) => response,
                Err(error) => {
                    delivery.failure = Some(error);
                    delivery.unattempted = pending.len() - index * RECEIPT_BATCH - batch.len();
                    delivery
                        .pending
                        .extend_from_slice(&pending[index * RECEIPT_BATCH..]);
                    break;
                }
            };
            if !response.successful() {
                delivery.refused_statuses.push(response.status().as_u16());
                continue;
            }
            let payload = response.json::<Value>().unwrap_or_default();
            for receipt in batch {
                let entry = &payload["data"][&receipt.id];
                match entry["status"].as_str() {
                    Some("ok") => delivery.accepted += 1,
                    Some("error") => delivery.rejected(&receipt.token, entry),
                    _ => delivery.pending.push(receipt.clone()),
                }
            }
        }
        delivery
    }

    async fn post(&self, url: &str, body: impl Serialize) -> Result<client::Response, PushError> {
        let mut request = self.client.post(url).accept_json().json(body);
        if let Some(token) = &self.access_token {
            request = request.token(token);
        }
        let response = request.await.map_err(PushError::Transport)?;
        let status = response.status();
        if status.is_server_error() || status.as_u16() == 429 {
            return Err(PushError::RetryableStatus(status.as_u16()));
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use laravel::{Application, config::Env};

    use super::*;
    use crate::notifications::NotificationPayload;

    fn app() -> Application {
        crate::testing::create()
    }

    fn channel() -> ExpoPush {
        let mut config = ServicesConfig::from_env(&Env::default());
        config.expo.access_token = Some("test-token".into());
        ExpoPush::new(&config)
    }

    fn notification() -> StoredNotification {
        StoredNotification {
            id: 42,
            payload: NotificationPayload {
                kind: "deadline_reminder".into(),
                dataset: Some("assignments".into()),
                record_key: Some("123".into()),
                dedupe_key: "key".into(),
                title: "Deadline".into(),
                body: None,
                url: Some("/dashboard".into()),
                urgency: Urgency::Critical,
            },
        }
    }

    #[laravel::test(app = app)]
    async fn sends_batches_and_checks_receipts() {
        let push = channel();
        let http = client::fake()
            .with(
                &push.push_url,
                client::sequence()
                    .push(json!({"data": [
                        {"status":"ok","id":"done"},
                        {"status":"error","details":{"error":"DeviceNotRegistered"}},
                        {"status":"ok","id":"gone"},
                        {"status":"ok","id":"waiting"},
                        {"status":"error","message":"too large","details":{"error":"MessageTooBig"}}
                    ]}))
                    .push(json!({"data":[{"status":"ok"}]})),
            )
            .with(
                &push.receipts_url,
                json!({"data":{
                    "done":{"status":"ok"},
                    "gone":{"status":"error","details":{"error":"DeviceNotRegistered"}}
                }}),
            )
            .prevent_stray_requests();

        let tokens: Vec<_> = (0..101)
            .map(|index| format!("ExponentPushToken[{index}]"))
            .collect();
        let sent = push.send(&[notification()], &tokens, 0).await;
        assert_eq!(sent.accepted, 4);
        assert_eq!(sent.unregistered, BTreeSet::from([tokens[1].clone()]));
        assert_eq!(sent.rejections[0].error.as_deref(), Some("MessageTooBig"));
        assert!(sent.failure.is_none());
        let receipts = push.receipts(&sent.pending).await;
        assert_eq!(receipts.accepted, 1);
        assert_eq!(receipts.unregistered, BTreeSet::from([tokens[2].clone()]));
        assert_eq!(receipts.pending, [sent.pending[2].clone()]);

        let requests = http.sent();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].has_header("authorization", "Bearer test-token"));
        let body = requests[0].json::<Value>().unwrap();
        assert_eq!(body.as_array().unwrap().len(), 100);
        assert_eq!(
            body[0],
            json!({
                "to": tokens[0], "title": "Deadline", "priority": "high", "badge": 0, "sound": "default",
                "data": {"notification_id": 42, "type":"deadline_reminder","dataset":"assignments","url":"/dashboard","urgency":"critical"}
            })
        );
        assert_eq!(
            requests[1]
                .json::<Value>()
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            requests[2].json::<Value>().unwrap(),
            json!({"ids":["done","gone","waiting"]})
        );
    }

    #[laravel::test(app = app)]
    async fn distinguishes_permanent_http_failure_from_retryable_failure() {
        let push = channel();
        let http = client::fake()
            .with(
                &push.push_url,
                client::sequence()
                    .push(400)
                    .push(429)
                    .push(503)
                    .push(client::failed_connection()),
            )
            .prevent_stray_requests();
        let tokens = vec!["test-device".into(); 201];
        assert_eq!(push.send(&[], &tokens, 1).await.accepted, 0);
        assert!(http.sent().is_empty());
        let result = push.send(&[notification()], &tokens, 1).await;
        assert_eq!(result.refused_statuses, [400]);
        assert!(matches!(
            result.failure,
            Some(PushError::RetryableStatus(429))
        ));
        assert_eq!(result.unattempted, 1);
        assert!(matches!(
            push.send(&[notification()], &tokens[..1], 1).await.failure,
            Some(PushError::RetryableStatus(503))
        ));
        assert!(matches!(
            push.send(&[notification()], &tokens[..1], 1).await.failure,
            Some(PushError::Transport(_))
        ));
    }
}

#[derive(Serialize)]
struct Message<'a> {
    to: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<&'a str>,
    data: Value,
    sound: &'static str,
    badge: usize,
    priority: &'static str,
}

impl<'a> Message<'a> {
    fn new(notification: &'a StoredNotification, to: &'a str, badge: usize) -> Self {
        let payload = &notification.payload;
        Self {
            to,
            title: &payload.title,
            body: payload.body.as_deref().filter(|body| !body.is_empty()),
            data: json!({
                "notification_id": notification.id,
                "type": payload.kind,
                "dataset": payload.dataset,
                "url": payload.url.as_deref().and_then(internal_url),
                "urgency": payload.urgency,
            }),
            sound: "default",
            badge,
            priority: if payload.urgency == Urgency::Critical {
                "high"
            } else {
                "default"
            },
        }
    }
}
