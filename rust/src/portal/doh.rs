use super::PortalError;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, Url, redirect};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

const DNS_MESSAGE: &str = "application/dns-message";
const A: u16 = 1;
const AAAA: u16 = 28;

#[derive(Clone)]
pub(super) struct DohResolver {
    endpoint: Url,
    bootstrap: Client,
}

impl DohResolver {
    pub(super) fn new(endpoint: &str, timeout: Duration) -> Result<Option<Self>, PortalError> {
        let Ok(endpoint) = Url::parse(endpoint.trim()) else {
            return Ok(None);
        };
        if endpoint.scheme() != "https"
            || endpoint.host().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.fragment().is_some()
        {
            return Ok(None);
        }
        let bootstrap = Client::builder()
            .timeout(timeout)
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        Ok(Some(Self {
            endpoint,
            bootstrap,
        }))
    }

    async fn lookup(&self, host: &str, kind: u16) -> Option<Vec<SocketAddr>> {
        let query = query(host, kind)?;
        let mut response = self
            .bootstrap
            .post(self.endpoint.clone())
            .header("content-type", DNS_MESSAGE)
            .header("accept", DNS_MESSAGE)
            .body(query.clone())
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut message = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if message.len() + chunk.len() > usize::from(u16::MAX) {
                return None;
            }
            message.extend_from_slice(&chunk);
        }
        addresses(&message, &query, kind)
    }
}

impl Resolve for DohResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = self.clone();
        Box::pin(async move {
            let (ipv4, ipv6) = tokio::join!(
                resolver.lookup(name.as_str(), A),
                resolver.lookup(name.as_str(), AAAA),
            );
            let mut addresses = ipv4
                .into_iter()
                .flatten()
                .chain(ipv6.into_iter().flatten())
                .peekable();
            if addresses.peek().is_none() {
                return Err(io::Error::other("DoH lookup returned no addresses").into());
            }
            Ok(Box::new(addresses) as Addrs)
        })
    }
}

fn query(host: &str, kind: u16) -> Option<Vec<u8>> {
    let mut query = vec![0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    if query.len() - 12 >= 255 {
        return None;
    }
    query.push(0);
    query.extend_from_slice(&kind.to_be_bytes());
    query.extend_from_slice(&1u16.to_be_bytes());
    Some(query)
}

fn addresses(message: &[u8], query: &[u8], kind: u16) -> Option<Vec<SocketAddr>> {
    let read = |offset| {
        let bytes: [u8; 2] = message.get(offset..offset + 2)?.try_into().ok()?;
        Some(u16::from_be_bytes(bytes))
    };
    if read(0)? != 0
        || read(2)? & 0xfa0f != 0x8000
        || read(4)? != 1
        || !message
            .get(12..query.len())?
            .eq_ignore_ascii_case(&query[12..])
    {
        return None;
    }
    let mut offset = query.len();
    let mut addresses = Vec::new();
    for _ in 0..read(6)? {
        loop {
            let length = *message.get(offset)?;
            offset += 1;
            match length {
                0 => break,
                1..=63 => offset += usize::from(length),
                192..=255 => {
                    offset += 1;
                    break;
                }
                _ => return None,
            }
        }
        let record_type = read(offset)?;
        let class = read(offset + 2)?;
        let length = usize::from(read(offset + 8)?);
        offset += 10;
        let data = message.get(offset..offset + length)?;
        offset += length;
        if record_type == kind && class == 1 {
            let address = match kind {
                A => Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?).into(),
                AAAA => Ipv6Addr::from(<[u8; 16]>::try_from(data).ok()?).into(),
                _ => return None,
            };
            addresses.push(SocketAddr::new(address, 0));
        }
    }
    Some(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::portal::PortalConfig;
    use laravel::config::Env;
    use wiremock::matchers::{body_bytes, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[laravel::test(app = crate::testing::create)]
    async fn secure_dns_config_and_binary_lookup(_app: laravel::Application) {
        let config = |url| {
            let env: Env = [("CAMPUS_SECURE_DNS_URL", url)].into_iter().collect();
            PortalConfig::from_env(&env)
        };
        assert_eq!(
            PortalConfig::from_env(&Env::default())
                .scraping
                .secure_dns_url,
            "https://chrome.cloudflare-dns.com/dns-query"
        );
        let configured = config("  https://resolver.example/dns-query  ");
        let timeout = Duration::from_secs(2);
        let mut resolver = DohResolver::new(&configured.scraping.secure_dns_url, timeout)
            .unwrap()
            .unwrap();
        assert_eq!(
            resolver.endpoint.as_str(),
            "https://resolver.example/dns-query"
        );
        for disabled in [" ", "off", "http://resolver.example/dns-query"] {
            assert!(
                DohResolver::new(&config(disabled).scraping.secure_dns_url, timeout)
                    .unwrap()
                    .is_none()
            );
        }

        let server = MockServer::start().await;
        resolver.endpoint = format!("{}/dns-query", server.uri()).parse().unwrap();
        let question = b"\0\0\x01\0\0\x01\0\0\0\0\0\0\x06portal\x07example\0\0\x01\0\x01";
        let mut answer = question.to_vec();
        answer[2] = 0x81;
        answer[3] = 0x80;
        answer[7] = 1;
        answer.extend_from_slice(b"\xc0\x0c\0\x01\0\x01\0\0\0\x3c\0\x04\x7f\0\0\x01");
        Mock::given(method("POST"))
            .and(path("/dns-query"))
            .and(header("content-type", DNS_MESSAGE))
            .and(body_bytes(question.as_slice()))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(answer))
            .expect(1)
            .mount(&server)
            .await;
        let mut ipv6_question = question.to_vec();
        ipv6_question[question.len() - 3] = AAAA as u8;
        let mut ipv6_answer = ipv6_question.clone();
        ipv6_answer[2] = 0x81;
        ipv6_answer[3] = 0x80;
        Mock::given(method("POST"))
            .and(path("/dns-query"))
            .and(body_bytes(ipv6_question))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(ipv6_answer))
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/campus"))
            .respond_with(ResponseTemplate::new(200).set_body_string("Fixture"))
            .expect(1)
            .mount(&server)
            .await;
        let url = format!("http://portal.example:{}/campus", server.address().port());
        let response = Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(resolver))
            .timeout(timeout)
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "Fixture");
    }
}
