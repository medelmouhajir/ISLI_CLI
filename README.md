# ISLI CLI (`my-isli`)

A fast, token-efficient terminal coding agent built in Rust.  
ISLI pairs a **cloud Brain** (DeepSeek / GLM via OpenRouter) with a **local GPU Worker** (Ollama, e.g. `granite4:tiny-h` or `qwen3.5`) and a **cache-first prompt architecture** to cut input tokens by **3.7–6×** and run **~5× faster**.

## Key Features
- **L1 Cache-First Context:** Byte-stable frozen prefix (`system + sorted tools + ISLI.md`), append-only history, `reasoning_details` passthrough, and a prefix-hash cache-bust detector.
- **Local GPU Worker (VRAM):** Keeps a hybrid SLM (`granite4:tiny-h`, `keep_alive: -1`) resident on your GPU for:
  - `scout`: local `grep`/`glob`/`read` exploration with `file:line` citations.
  - `verify`: runs test/build commands and extracts only failures.
  - `context_pack`: pre-loads relevant files before Turn 1.
  - `compress`: summarizes noisy tool outputs & `web_fetch` pages before they enter Brain history.
  - `compact`: incremental rolling session compaction (`/compact`).
  - **Auto Mode:** routes simple read-only Q&A locally for **$0.00**, and safety-classifies shell commands in `/mode auto`.
- **L3 Content-Hash Caches:** blake3 file-read deduplication (stubs unchanged re-reads) and raw output store (`read_output`).
- **Safety, Extensibility & TUI:**
  - Per-turn file checkpoints + `/rewind [N]`
  - `@file` fuzzy picker, `↑`/`↓` input history, `Ctrl+J`/`Shift+Enter` multiline input, markdown & diff highlighting
  - `SKILL.md` progressive skills (`/skills`, `/skill <name>`), custom slash commands, `pre_tool_use`/`post_tool_use` hooks
  - Deferred-loading MCP client (`tool_search` + `mcp_call` from `.mcp.json`)
  - Parallel isolated subagents (`task`, with optional `git worktree`) and background shell tasks (`bg_run`, `bg_manage`)
  - JSONL session persistence (`--resume latest`, `/resume`)

## Quick Start

### 1. Prerequisites
- **Rust** (`stable`)
- **OpenRouter API key** (`OPENROUTER_API_KEY` or `~/.isli/config.toml`)
- **Ollama** (optional, recommended for local GPU Worker):
  ```bash
  ollama pull granite4:tiny-h
  ```

### 2. Install & Setup
**Option A — Prebuilt binaries:** download the latest archive from [GitHub Releases](https://github.com/medelmouhajir/ISLI_CLI/releases), put `my-isli` on your `PATH`, and run `my-isli setup`.

**Option B — Build from source:**
**Windows (PowerShell):**
```powershell
git clone https://github.com/medelmouhajir/ISLI_CLI.git
cd ISLI_CLI
.\scripts\install.ps1
```
**Linux / macOS:**
```bash
git clone https://github.com/medelmouhajir/ISLI_CLI.git
cd ISLI_CLI
./scripts/install.sh
```
Or run `cargo install --path crates/isli-cli --force && my-isli setup` directly.

The `my-isli setup` wizard validates your OpenRouter API key, lets you pick your Brain model, **inspects your GPU VRAM / RAM / Ollama** to recommend and pull the right local SLM, and writes `~/.isli/config.toml` (you can also run `my-isli setup --check` to preview hardware detection).

### 4. Run anywhere
```bash
my-isli                  # interactive TUI
my-isli -m glm-flash     # switch Brain model
my-isli --resume latest  # resume last session
my-isli -p "explain this repo"
```

## Slash Commands
`/help` · `/clear` · `/model <alias|id>` · `/mode <auto|ask|plan>` · `/context` · `/cost` · `/cache` · `/worker` · `/compact` · `/rewind [N|list]` · `/resume [id]` · `/skills` · `/mcp` · `/bg` · `/quit`

## Benchmark (8 tasks on `fixtures/bench-repo` + local HTTP doc server)
| Runner | Pass | Total Input | Cached (Hit%) | Uncached Input | Output | Total Cost | Total Time |
|---|---:|---:|---:|---:|---:|---:|---:|
| **`my-isli(deepseek)`** | **8/8** | **104,189** | **72,064 (69%)** | **32,125** | **4,517** | **$0.00334** | **56.2s** |
| **`my-isli(glm-flash)`** | **8/8** | **161,255** | **141,760 (88%)** | **19,495** | **5,243** | **$0.02440** | **119.5s** |
| **`agy`** *(default model)* | 7/8 | 383,765 | 231,727 (60%) | 152,038 | 7,428 | *(not reported)* | 273.9s |

*Measured on Windows 11 (RTX 3060 12 GB, `granite4:tiny-h` local Worker). `my-isli` ran DeepSeek / GLM-Flash via OpenRouter; `agy` ran its default model. `agy` timed out at 92.1s on `t6_local_qa` while `my-isli` handled it locally in 1.1–1.3s for $0.00.*

Run it yourself:
```bash
cargo run -p isli-bench -- --competitors my-isli
cargo run -p isli-bench -- --worker-bakeoff
```

## License
MIT
