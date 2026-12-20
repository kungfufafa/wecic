use std::collections::BTreeMap;

use laravel::config::Section;
use laravel::console::{Console, clap, command};

use crate::config::portal::{PortalConfig, PortalEndpointConfig};

/// Lists or inspects configured campus portal endpoints (`portal:endpoints`).
///
/// Mirrors `App\Console\Commands\PortalEndpointsCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:endpoints",
    about = "List or inspect configured campus portal endpoints"
)]
pub struct PortalEndpointsCommand {
    /// Inspect a single endpoint by its registry key.
    #[arg(long)]
    pub key: Option<String>,

    /// Filter endpoints by category.
    #[arg(long)]
    pub category: Option<String>,
}

#[command]
impl PortalEndpointsCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        if let Some(key) = self.key.as_deref().filter(|value| !value.trim().is_empty()) {
            let Some(endpoint) = config.endpoints.get(key) else {
                console.error(format!("Unknown endpoint key: {key}"));
                return Ok(1);
            };

            console.info(format!("Endpoint: {key}"));
            console.line(format!("  Method:           {}", endpoint.method));
            console.line(format!("  URL:              {}", endpoint.url));
            console.line(format!("  Category:         {}", endpoint.category));
            console.line(format!("  Priority:         {}", endpoint.priority));
            console.line(format!(
                "  Requires Session: {}",
                if endpoint.requires_session {
                    "yes"
                } else {
                    "no"
                }
            ));
            console.line(format!("  Description:      {}", endpoint.description));
            let params = if endpoint.required_params.is_empty() {
                "none".to_owned()
            } else {
                endpoint.required_params.join(", ")
            };
            console.line(format!("  Required Params:  {params}"));
            return Ok(0);
        }

        let category_filter = self
            .category
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());

        let mut grouped: BTreeMap<&str, Vec<(&str, &PortalEndpointConfig)>> = BTreeMap::new();
        for (key, endpoint) in &config.endpoints {
            if let Some(filter) = category_filter
                && !endpoint.category.eq_ignore_ascii_case(filter)
            {
                continue;
            }
            grouped
                .entry(endpoint.category.as_str())
                .or_default()
                .push((key.as_str(), endpoint));
        }

        if grouped.is_empty() {
            if let Some(filter) = category_filter {
                console.warn(format!("No endpoints found for category: {filter}"));
            } else {
                console.warn("No portal endpoints configured.");
            }
            return Ok(0);
        }

        for (category, entries) in grouped {
            console.info(format!("[{category}]"));
            for (key, endpoint) in entries {
                console.line(format!(
                    "  {:<28} {:<6} {:<8} {}",
                    key, endpoint.method, endpoint.priority, endpoint.description
                ));
            }
        }

        Ok(0)
    }
}
