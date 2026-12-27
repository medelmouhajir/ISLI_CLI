use reqwest::Client;
use serde::Deserialize;
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HardwareReport {
    pub gpu_name: Option<String>,
    pub vram_mb: u64,
    pub ram_gb: u64,
    pub ollama_running: bool,
    pub installed_models: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SlmOption {
    pub model: &'static str,
    pub num_ctx: usize,
    pub note: &'static str,
}

#[derive(Debug, Clone)]
pub struct SlmRecommendation {
    pub recommended: SlmOption,
    pub alternatives: Vec<SlmOption>,
}

#[derive(Deserialize)]
struct OllamaTagsResp {
    #[serde(default)]
    models: Vec<OllamaTag>,
}

#[derive(Deserialize)]
struct OllamaTag {
    name: String,
}

pub async fn detect_hardware(ollama_host: &str) -> HardwareReport {
    let (gpu_name, vram_mb) = detect_nvidia_gpu();
    let ram_gb = detect_system_ram_gb();
    let (ollama_running, installed_models) = detect_ollama(ollama_host).await;

    HardwareReport {
        gpu_name,
        vram_mb,
        ram_gb,
        ollama_running,
        installed_models,
    }
}

pub fn recommend_slm(vram_mb: u64, _ram_gb: u64) -> SlmRecommendation {
    if vram_mb >= 10_000 {
        SlmRecommendation {
            recommended: SlmOption {
                model: "granite4:tiny-h",
                num_ctx: 131_072,
                note: "Fastest Mamba-hybrid (~1s/call, 6.1 GB VRAM @ 128k ctx)",
            },
            alternatives: vec![
                SlmOption {
                    model: "qwen3.5:9b",
                    num_ctx: 131_072,
                    note: "Higher reasoning quality (~9.9 GB VRAM @ 128k ctx)",
                },
                SlmOption {
                    model: "qwen3.5:4b",
                    num_ctx: 131_072,
                    note: "Lightweight hybrid (~5–7 GB VRAM @ 128k ctx)",
                },
            ],
        }
    } else if vram_mb >= 6_000 {
        SlmRecommendation {
            recommended: SlmOption {
                model: "granite4:tiny-h",
                num_ctx: 65_536,
                note: "Fastest Mamba-hybrid (~5.2 GB VRAM @ 64k ctx)",
            },
            alternatives: vec![
                SlmOption {
                    model: "qwen3.5:4b",
                    num_ctx: 65_536,
                    note: "Good all-rounder (~4.5 GB VRAM @ 64k ctx)",
                },
                SlmOption {
                    model: "qwen3.5:2b",
                    num_ctx: 65_536,
                    note: "Minimal VRAM (~2.5 GB)",
                },
            ],
        }
    } else if vram_mb >= 3_800 {
        SlmRecommendation {
            recommended: SlmOption {
                model: "qwen3.5:4b",
                num_ctx: 32_768,
                note: "Fits 4 GB VRAM @ 32k ctx",
            },
            alternatives: vec![SlmOption {
                model: "qwen3.5:2b",
                num_ctx: 32_768,
                note: "Lighter (~2 GB VRAM)",
            }],
        }
    } else {
        SlmRecommendation {
            recommended: SlmOption {
                model: "qwen3.5:2b",
                num_ctx: 16_384,
                note: "Low VRAM / CPU fallback (~1.9 GB)",
            },
            alternatives: vec![SlmOption {
                model: "none",
                num_ctx: 0,
                note: "Disable local SLM (use Tier-0 deterministic rules + cloud Brain only)",
            }],
        }
    }
}

fn detect_nvidia_gpu() -> (Option<String>, u64) {
    let Ok(out) = Command::new("nvidia-smi")
        .args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"])
        .output()
    else {
        return (None, 0);
    };
    if !out.status.success() {
        return (None, 0);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(first) = text.lines().next() else {
        return (None, 0);
    };
    let mut parts = first.splitn(2, ',');
    let name = parts.next().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let vram = parts
        .next()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    (name, vram)
}

fn detect_system_ram_gb() -> u64 {
    if cfg!(windows) {
        if let Ok(out) = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "[math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)",
            ])
            .output()
        {
            if let Ok(gb) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
                return gb;
            }
        }
    } else if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kb: u64 = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                return kb / (1024 * 1024);
            }
        }
    }
    0
}

async fn detect_ollama(host: &str) -> (bool, Vec<String>) {
    let Ok(client) = Client::builder().timeout(Duration::from_secs(3)).build() else {
        return (false, vec![]);
    };
    let url = format!("{}/api/tags", host.trim_end_matches('/'));
    let Ok(resp) = client.get(&url).send().await else {
        return (false, vec![]);
    };
    if !resp.status().is_success() {
        return (false, vec![]);
    }
    let parsed: OllamaTagsResp = resp.json().await.unwrap_or(OllamaTagsResp { models: vec![] });
    let names = parsed.models.into_iter().map(|m| m.name).collect();
    (true, names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommends_slm_by_vram_tier() {
        assert_eq!(recommend_slm(12_288, 64).recommended.model, "granite4:tiny-h");
        assert_eq!(recommend_slm(12_288, 64).recommended.num_ctx, 131_072);
        assert_eq!(recommend_slm(4_096, 16).recommended.model, "qwen3.5:4b");
        assert_eq!(recommend_slm(0, 16).recommended.model, "qwen3.5:2b");
    }
}
