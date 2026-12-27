use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use directories::BaseDirs;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPricing {
    /// Cost per 1 token (not 1M) in USD, matching OpenRouter's API.
    pub prompt: f64,
    pub completion: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub context_length: usize,
    pub pricing: ModelPricing,
    pub supports_tools: bool,
    pub created: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedCatalog {
    fetched_at: DateTime<Utc>,
    models: Vec<ModelInfo>,
}

#[derive(Deserialize)]
struct ApiResponse {
    data: Vec<ApiModel>,
}

#[derive(Deserialize)]
struct ApiModel {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    context_length: Option<usize>,
    #[serde(default)]
    created: Option<i64>,
    #[serde(default)]
    supported_parameters: Vec<String>,
    pricing: ApiPricing,
}

#[derive(Deserialize)]
struct ApiPricing {
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    completion: Option<String>,
    #[serde(default)]
    input_cache_read: Option<String>,
    #[serde(default)]
    input_cache_write: Option<String>,
}

pub struct ModelCatalog {
    models: Vec<ModelInfo>,
}

impl ModelCatalog {
    pub async fn load_or_fetch(client: &Client, base_url: &str) -> Result<Self> {
        if let Some(cache_path) = catalog_cache_path() {
            if let Ok(raw) = std::fs::read_to_string(&cache_path) {
                if let Ok(cached) = serde_json::from_str::<CachedCatalog>(&raw) {
                    if Utc::now() - cached.fetched_at < Duration::hours(24) && !cached.models.is_empty() {
                        return Ok(Self {
                            models: cached.models,
                        });
                    }
                }
            }
        }

        let url = format!("{}/models", base_url.trim_end_matches('/'));
        let resp: ApiResponse = client
            .get(&url)
            .send()
            .await
            .with_context(|| format!("fetching {url}"))?
            .error_for_status()?
            .json()
            .await?;

        let models: Vec<ModelInfo> = resp
            .data
            .into_iter()
            .map(|m| {
                let parse_f = |s: Option<String>| -> f64 {
                    s.and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0)
                };
                ModelInfo {
                    id: m.id,
                    name: m.name,
                    context_length: m.context_length.unwrap_or(128_000),
                    pricing: ModelPricing {
                        prompt: parse_f(m.pricing.prompt),
                        completion: parse_f(m.pricing.completion),
                        cache_read: parse_f(m.pricing.input_cache_read),
                        cache_write: parse_f(m.pricing.input_cache_write),
                    },
                    supports_tools: m.supported_parameters.iter().any(|p| p == "tools"),
                    created: m.created.unwrap_or(0),
                }
            })
            .collect();

        if let Some(cache_path) = catalog_cache_path() {
            if let Some(parent) = cache_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let cached = CachedCatalog {
                fetched_at: Utc::now(),
                models: models.clone(),
            };
            if let Ok(json) = serde_json::to_string(&cached) {
                let _ = std::fs::write(cache_path, json);
            }
        }

        Ok(Self { models })
    }

    pub fn from_models(models: Vec<ModelInfo>) -> Self {
        Self { models }
    }

    /// Resolve a user alias ("deepseek", "deepseek-pro", "glm", "glm-flash") or full model ID.
    pub fn resolve(&self, spec: &str) -> ModelInfo {
        let trimmed = spec.trim();
        if let Some(exact) = self.models.iter().find(|m| m.id == trimmed) {
            return exact.clone();
        }

        let pick = |predicate: &dyn Fn(&ModelInfo) -> bool| -> Option<ModelInfo> {
            self.models
                .iter()
                .filter(|m| m.supports_tools && predicate(m))
                .max_by_key(|m| m.created)
                .cloned()
        };

        let found = match trimmed {
            "deepseek" => pick(&|m| {
                m.id.starts_with("deepseek/")
                    && !m.id.ends_with(":batch")
                    && !m.id.ends_with(":tee")
                    && m.id.contains("flash")
            })
            .or_else(|| pick(&|m| m.id.starts_with("deepseek/") && !m.id.ends_with(":batch"))),
            "deepseek-pro" => pick(&|m| {
                m.id.starts_with("deepseek/")
                    && m.id.contains("pro")
                    && !m.id.ends_with(":batch")
                    && !m.id.ends_with(":tee")
            }),
            "glm" => pick(&|m| {
                m.id.starts_with("z-ai/glm-")
                    && !m.id.contains("flash")
                    && !m.id.ends_with(":batch")
                    && !m.id.ends_with(":tee")
                    && !m.id.ends_with(":free")
            }),
            "glm-flash" => pick(&|m| {
                m.id.starts_with("z-ai/glm-")
                    && m.id.contains("flash")
                    && !m.id.ends_with(":batch")
                    && !m.id.ends_with(":tee")
            }),
            _ => None,
        };

        found.unwrap_or_else(|| ModelInfo {
            id: match trimmed {
                "deepseek" => "deepseek/deepseek-v4.1-flash-1214".to_string(),
                "deepseek-pro" => "deepseek/deepseek-v4-pro-0813".to_string(),
                "glm" => "z-ai/glm-5.4".to_string(),
                "glm-flash" => "z-ai/glm-5.3-flash".to_string(),
                other => other.to_string(),
            },
            name: trimmed.to_string(),
            context_length: 1_048_576,
            pricing: ModelPricing {
                prompt: 0.0,
                completion: 0.0,
                cache_read: 0.0,
                cache_write: 0.0,
            },
            supports_tools: true,
            created: 0,
        })
    }
}

fn catalog_cache_path() -> Option<PathBuf> {
    BaseDirs::new().map(|b| b.home_dir().join(".isli").join("models_cache.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model(id: &str, created: i64) -> ModelInfo {
        ModelInfo {
            id: id.to_string(),
            name: id.to_string(),
            context_length: 1_048_576,
            pricing: ModelPricing {
                prompt: 0.15e-6,
                completion: 0.6e-6,
                cache_read: 0.003e-6,
                cache_write: 0.0,
            },
            supports_tools: true,
            created,
        }
    }

    #[test]
    fn resolves_aliases_to_latest_non_batch_model() {
        let cat = ModelCatalog::from_models(vec![
            sample_model("deepseek/deepseek-v4.1-flash", 100),
            sample_model("deepseek/deepseek-v4.1-flash-1214", 200),
            sample_model("deepseek/deepseek-v4.1-flash-1214:batch", 300),
            sample_model("z-ai/glm-5.3", 100),
            sample_model("z-ai/glm-5.4", 200),
        ]);
        assert_eq!(cat.resolve("deepseek").id, "deepseek/deepseek-v4.1-flash-1214");
        assert_eq!(cat.resolve("glm").id, "z-ai/glm-5.4");
    }
}
