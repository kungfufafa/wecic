use std::time::Duration;

use super::PortalError;
use crate::config::portal::{PortalConfig, PortalPhpCacheStore};
use jiff::Timestamp;
use laravel::db::col;
use laravel::{db, redis};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

// Reuse the existing legacy identifier digest without widening its visibility.
#[allow(dead_code)]
mod legacy_keys {
    include!("../notifications/legacy_keys.rs");
}

pub(super) async fn read(config: &PortalConfig, key: &str) -> Result<Option<Value>, PortalError> {
    let Some(php) = &config.cache.php else {
        return Ok(None);
    };
    let key = format!("{}{key}", php.prefix);
    let value = match &php.store {
        PortalPhpCacheStore::Database { table, connection } => {
            let mut query = db::table(table.as_str())
                .filter(col("key").eq(key))
                .filter(col("expiration").gt(Timestamp::now().as_second()));
            if let Some(connection) = connection {
                query = query.connection(connection);
            }
            query.value::<String>("value").await
        }
        PortalPhpCacheStore::Redis { url: Some(url), .. } => {
            let read = async {
                let mut connection = redis::client::Client::open(url.as_str())?
                    .get_multiplexed_async_connection()
                    .await?;
                redis::client::cmd("GET")
                    .arg(key)
                    .query_async::<Option<String>>(&mut connection)
                    .await
            };
            let value = tokio::time::timeout(Duration::from_secs(3), read)
                .await
                .map_err(|_| PortalError::SessionStorage)?
                .map_err(|_| PortalError::SessionStorage)?;
            return Ok(value.as_deref().and_then(decode));
        }
        PortalPhpCacheStore::Redis {
            connection,
            url: None,
        } => {
            redis::connection(connection)
                .map_err(|_| PortalError::SessionStorage)?
                .command::<Option<String>>("GET")
                .arg(key)
                .await
        }
    }
    .map_err(|_| PortalError::SessionStorage)?;
    Ok(value.as_deref().and_then(decode))
}

pub(super) async fn owner(
    config: &PortalConfig,
    token: &str,
    username: &str,
) -> Result<Option<String>, PortalError> {
    if config.cache.php.is_none() {
        return Ok(None);
    }
    let key = format!("portal_owner_{:x}", Sha256::digest(token.as_bytes()));
    if let Some(Value::String(owner)) = read(config, &key).await?
        && !owner.is_empty()
    {
        return Ok(Some(owner));
    }
    let app = laravel::config();
    let key = config
        .archive
        .owner_key
        .as_deref()
        .or(app.app.key.as_deref().filter(|key| !key.is_empty()))
        .unwrap_or("campus-observability");
    let username = username.trim().to_ascii_lowercase();
    let hash = hmac_sha256(key.as_bytes(), username.as_bytes());
    Ok(Some(format!("student_{}", hex::encode(&hash[..8]))))
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let digest;
    let key = if key.len() > 64 {
        digest = Sha256::digest(key);
        digest.as_slice()
    } else {
        key
    };
    let mut block = [0; 64];
    block[..key.len()].copy_from_slice(key);
    let inner = Sha256::new()
        .chain_update(block.map(|byte| byte ^ 0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(block.map(|byte| byte ^ 0x5c))
        .chain_update(inner)
        .finalize()
        .into()
}

pub(super) async fn snapshot(
    config: &PortalConfig,
    owner: &str,
    dataset: &str,
) -> Result<Option<Value>, PortalError> {
    // PortalDataCache::paramsHash([]), i.e. md5(json_encode([])).
    let params = "d751713988987e9331980363e24189ce";
    let hash = legacy_keys::md5(&format!("{owner}|{dataset}|{params}"));
    let Some(Value::Object(mut envelope)) =
        read(config, &format!("portal_snapshot_{hash}")).await?
    else {
        return Ok(None);
    };
    Ok(envelope
        .remove("data")
        .filter(|data| data.is_object() || data.is_array()))
}

fn decode(payload: &str) -> Option<Value> {
    let mut parser = Parser(payload);
    let value = parser.value(0)?;
    parser.0.is_empty().then_some(value)
}

// Laravel cache records use PHP serialize(); only accept data types, never objects or references.
struct Parser<'a>(&'a str);

impl<'a> Parser<'a> {
    fn consume(&mut self, prefix: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(prefix)?;
        Some(())
    }

    fn until(&mut self, delimiter: &str) -> Option<&'a str> {
        let (value, tail) = self.0.split_once(delimiter)?;
        self.0 = tail;
        Some(value)
    }

    fn value(&mut self, depth: u8) -> Option<Value> {
        if depth >= 64 {
            return None;
        }
        let kind = self.0.as_bytes().first().copied()?;
        if kind == b'N' {
            self.consume("N;")?;
            return Some(Value::Null);
        }
        self.0 = self.0.get(1..)?;
        self.consume(":")?;
        match kind {
            b'b' => match self.until(";")? {
                "0" => Some(Value::Bool(false)),
                "1" => Some(Value::Bool(true)),
                _ => None,
            },
            b'i' => Some(Value::from(self.until(";")?.parse::<i64>().ok()?)),
            b'd' => Some(Value::from(self.until(";")?.parse::<f64>().ok()?)),
            b's' => {
                let length = self.until(":\"")?.parse::<usize>().ok()?;
                let (value, tail) = self.0.split_at_checked(length)?;
                self.0 = tail;
                self.consume("\";")?;
                Some(Value::from(value))
            }
            b'a' => {
                let count = self.until(":{")?.parse::<usize>().ok()?;
                let mut array = Vec::new();
                let mut object = None;
                for index in 0..count {
                    let key = self.value(depth + 1)?;
                    let value = self.value(depth + 1)?;
                    if object.is_none() && key.as_u64() == Some(index as u64) {
                        array.push(value);
                    } else {
                        let object: &mut Map<String, Value> = object.get_or_insert_with(|| {
                            array
                                .drain(..)
                                .enumerate()
                                .map(|(i, value)| (i.to_string(), value))
                                .collect()
                        });
                        let key = match key {
                            Value::String(key) => key,
                            Value::Number(key) if key.is_i64() => key.to_string(),
                            _ => return None,
                        };
                        object.insert(key, value);
                    }
                }
                self.consume("}")?;
                Some(object.map_or(Value::Array(array), Value::Object))
            }
            _ => None,
        }
    }
}
