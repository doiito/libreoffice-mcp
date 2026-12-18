# lomcp

<div align="center">

**Rust-native DOCX engine and MCP server for auditable document automation**

[![Star on GitHub](https://img.shields.io/github/stars/doiito/libreoffice-mcp?style=flat)](https://github.com/doiito/libreoffice-mcp)

[![Rust](https://img.shields.io/badge/Rust-1.94.1-orange.svg)](https://www.rust-lang.org/)
[![MCP](https://img.shields.io/badge/MCP-stdio-blue.svg)](docs/contracts/mcp-native-v1.md)
[![DOCX](https://img.shields.io/badge/DOCX-native%20OOXML-green.svg)](docs/contracts/document-operations.md)
[![SQL99](https://img.shields.io/badge/SQL-SQL%3A1999%20portable-purple.svg)](docs/contracts/database-portability.md)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Status](https://img.shields.io/badge/status-pre--release-orange)](docs/requirements/matrix.md)

[**English**](README.md) · [**中文**](README.zh.md) · [**日本語**](README.ja.md)

</div>

---

**Development status:** lomcp is a production-targeted system that has not yet passed its full production release gate. The native Rust DOCX engine, MCP stdio service, durable job store, storage backends, opt-in LLM suggestion workflow, and dual-architecture offline installers are implemented and tested at component and real-process levels. LibreOffice/Firecracker conversion, Word/WPS/LibreOffice visual compatibility, HTTP authentication and tenancy, performance benchmarks, and several original-scope items remain pending. Treat the [requirements matrix](docs/requirements/matrix.md) and [delivery records](docs/delivery/README.md) as the source of truth.

---

## 📖 What Is lomcp?

**lomcp** treats DOCX as a first-class, machine-editable format instead of a black box behind an office suite. Its deterministic template engine is written in Rust, runs without LibreOffice or an LLM, and preserves the bytes of every part it is not allowed to modify. A Model Context Protocol (MCP) server wraps the engine with durable jobs, scoped workspaces, content-addressed artifacts, and auditable editing operations so AI agents can work with real business documents safely.

> "Fill documents with deterministic Rust first; isolate heavyweight office runtimes only where conversion is actually needed."

### Why This Design?

| Problem | lomcp approach |
|---------|----------------|
| Template filling often depends on a desktop office process | Pure Rust OOXML engine; no LibreOffice needed for analysis, filling, reading, editing, or creation |
| Naive XML search damages unrelated formatting | Node-aware, byte-patch writes with read-only-part byte equality and explicit structural guards |
| Agents retry, disconnect, or cancel mid-batch | Durable jobs, stable idempotency keys, cancellation, TTL, and restart recovery |
| One bad upload can escape the workspace | Capability-scoped private directories, immutable CAS, bounded ZIP/XML parsing, and strict package checks |
| LLM suggestions can silently modify documents | Disabled by default; explicit opt-in, exact tag allowlist, risk policy, private audit, and final confirmation |
| Document storage grows beyond one machine | Local or S3-compatible storage (RustFS/MinIO), SQLite by default, PostgreSQL/MariaDB adapters, portable SQL subset |

---

## 🔧 Key Highlights

### 1. Deterministic DOCX Filling — No LibreOffice Required
Analyze templates, locate tags across arbitrary run splits, and fill them with raw byte patches. Unmodified parts keep their exact decompressed bytes. Tags are matched across runs, including CJK, snake_case, camelCase, dot-separated names, and custom delimiters.

### 2. Rich Typed Values
`lo_fill` accepts `text`, `text_lines`, `date`, `number`, `bool`, `choice`, `image`, `list`, and block `rows`. Numbers use exact decimal rounding rather than binary floating point. Dates support ISO inputs and locale-aware formats for en-US/en-GB, zh-CN/TW/HK, de-DE, and fr-FR.

### 3. Content Controls and Structured Templates
Native support for plain, date, dropdown, combobox, Office 2010 checkbox, and picture content controls (SDT). Explicit `each`/`if` blocks support nested rows and conditions with structural guards. List values inherit template numbering and paragraph styles.

### 4. Images, Bookmarks, and Document Editing
PNG/JPEG images are validated, normalized, and injected with geometry and license metadata. Bookmarks can be inventoried and edited by exact part/name with input SHA and exact expected text. `lo_document.edit` performs atomic inline edits with optional run formatting; `edit_blocks` inserts, replaces, or deletes paragraphs and tables and supports a narrow safe subset of cross-paragraph bookmark replacement.

### 5. Full Native Document Lifecycle
Create typed DOCX files from paragraphs, styles, lists, tables, headers, footers, and page settings. Read logical content and bookmarks as immutable paged NDJSON snapshots. Open, list, save, and save-as versioned files with optimistic revision checks. Shared templates are always read-only; every fill produces a new artifact.

### 6. Durable Jobs and Workspaces
Every native analyze/fill/document operation has a durable job ID. `sync`, `auto`, and `async` modes share the same job; `lo_job` supports status, result, cancel, and paginated listing. Workspaces use private directories, immutable CAS entries, leases, idempotency, cancellation ownership, quotas, and TTL cleanup.

### 7. Pluggable Storage and Metadata Backends
Metadata defaults to SQLite and supports PostgreSQL and MariaDB through a portable SQL:1999 shared subset. Document bytes can live in a capability-scoped local store or S3-compatible object storage, including RustFS and MinIO, with recovery fences and integrity checks.

### 8. Standard MCP Surface
The stdio server is built on the official Rust MCP SDK (`rmcp`) and exposes 8 discoverable tools, resources, and prompts. Capabilities are discovered dynamically through `lomcp://config`; unimplemented operations return an explicit unavailable error instead of pretending to succeed. Large results are bounded or paged by cursor.

### 9. Opt-In, Auditable LLM Suggestions
LLM execution is fail-closed and disabled by default. When an administrator enables a provider, `lo_fill.preview` requires `opt_in=true` and an exact tag allowlist. High-risk values cannot be adopted automatically. `lo_fill.generate` is bound to the original preview job and approved values, with durable budget, private audit, cache claims, and final authorization.

### 10. Isolated LibreOffice Path
`lo-bridge` provides a bounded worker pool and a sandbox document channel with a Rust mTLS client for the Firecracker/KVM/Linux backend. Host `soffice` fallback is not enabled. `lo_convert` stays explicitly unavailable until the sandbox document channel and cleanup acceptance pass.

### 11. Offline, Dual-Architecture Distribution
Current application snapshots build as static musl executables for x86_64 and aarch64 using mimalloc. The offline installer verifies package integrity, installs into private directories, checks schema compatibility, and supports update, rollback, status, and uninstall without network access.

### 12. Agent-Ready Examples and Skill
A distributable [Agent Skill](skills/lomcp/SKILL.md), a locked Python MCP SDK example, batch workflow scripts, explicit legacy handshake guidance, and contracts for every operation make the service usable by real agents without hidden host access.

---

## 🏗️ Architecture

```mermaid
flowchart LR
    Agent["AI Agent / MCP Client"] -->|"stdio JSON-RPC"| Server["mcp-server<br/>8 tools · resources · prompts"]
    Server --> Runtime["lomcp-runtime<br/>workers · durable jobs · suggestions"]
    Runtime --> Engine["docx-template<br/>native OOXML engine"]
    Runtime --> Jobs["job-store<br/>SQLite / PostgreSQL / MariaDB"]
    Runtime --> Workspace["workspace<br/>private CAS · local / S3 storage"]
    Runtime --> Suggest["lomcp-suggest<br/>provider protocol · budget · audit"]
    Runtime --> Bridge["lo-bridge<br/>LO pool · sandbox mTLS client"]
    Bridge -. "reserved until acceptance" .-> Sandbox["Firecracker/KVM/Linux<br/>LibreOffice channel"]
    CLI["lomcp-cli<br/>CLI + serve"] --> Server
    CLI --> Engine
    Installer["lomcp-installer<br/>offline install / verify / rollback"] --> CLI
```

| Crate | Role |
|-------|------|
| `docx-template` | Bounded DOCX parsing, analysis, filling, editing, images, blocks, lists, and package security |
| `mcp-server` | MCP stdio transport, tool schemas, resources, prompts, and capability discovery |
| `lomcp-runtime` | Supervised native workers, durable job orchestration, maintenance, and LLM workflows |
| `job-store` | Transactional job/file metadata, schema migrations, leases, idempotency, and private audit |
| `workspace` | Capability-scoped private directories, immutable CAS, local and S3-compatible storage |
| `lomcp-config` | Validated operator configuration shared by CLI, service, and workers |
| `lo-bridge` | Bounded LibreOffice worker pool and sandbox document transport |
| `lomcp-suggest` | LLM provider protocols, prompt/context budgets, receipts, and suggestion policies |
| `lomcp-cli` | `lomcp` command-line engine plus `lomcp serve --config FILE.toml` |
| `lomcp-installer` | Offline bundle verification, schema-aware activation, and atomic install/rollback |
| `allocator-policy` | Pinned mimalloc v2 reclamation policy for static musl executables |

---

## 🚀 Quick Start

### Requirements

- Rust toolchain from `rust-toolchain.toml` (currently 1.94.1)
- Linux for the full stdio/workspace workflow (Windows workspace startup is intentionally rejected until equivalent ACL and directory durability support exists)
- Optional: Python 3.11+ and the locked dependencies in `examples/agent-requirements.txt` for Agent examples

### Build and Try the Native Engine

```bash
git clone https://github.com/doiito/libreoffice-mcp.git
cd libreoffice-mcp

cargo build --locked -p lomcp-cli

# Create a synthetic demo template, values, and local workspace
python3 examples/create_demo.py /tmp/lomcp-demo

# Analyze, fill, inspect, and extract text without LibreOffice
cargo run --locked -p lomcp-cli -- analyze /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- fill \
  /tmp/lomcp-demo/template.docx \
  /tmp/lomcp-demo/values.json \
  /tmp/lomcp-demo/output.docx
cargo run --locked -p lomcp-cli -- info /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- extract-text \
  /tmp/lomcp-demo/template.docx /tmp/lomcp-demo/content.jsonl
```

The CLI refuses to overwrite existing outputs. Use `--options FILE.json` for delimiters, rich-value defaults, locale, `dry_run`, and resource limits.

### Start the MCP Server

```bash
cp config/lomcp.example.toml config/lomcp.toml
# Edit workspace root and other operator settings as needed.

cargo run --locked -p lomcp-cli -- serve --config config/lomcp.toml
```

`lomcp serve` speaks MCP over stdio; stdout is reserved for JSON-RPC. Place templates in the configured tenant inbox (for example `lomcp-data/tenants/local/inbox/`), then let the Agent discover capabilities from `lomcp://config` and `tools/list`.

### Run the Agent Example

```bash
python3.11 -m venv .venv-agent
.venv-agent/bin/python -m pip install --require-hashes -r examples/agent-requirements.txt

.venv-agent/bin/python examples/agent_mcp.py \
  --server target/debug/lomcp \
  --config config/lomcp.toml \
  --template template.docx \
  --records examples/agent-records.example.json
```

See [examples/AGENT.md](examples/AGENT.md) and the [lomcp Skill](skills/lomcp/SKILL.md) for batch workflows, LLM preview/confirm/generate, inline edits, block edits, image injection, list fill, and storage behavior.

---

## 🧰 MCP Surface

| Tool | Operations | Status |
|------|------------|--------|
| `lo_template` | `list`, `analyze`, `validate` | Implemented |
| `lo_fill` | `fill`; `preview`, `generate` when LLM is enabled | Implemented |
| `lo_document` | `info`, `extract_text`, `bookmarks`, `edit`, `edit_blocks`, `create`, `save`, `save_as`, `open`, `list` | Implemented; `merge`/`diff` reserved |
| `lo_job` | `status`, `result`, `cancel`, `list` | Implemented |
| `lo_convert` | Conversion through the sandbox runtime | Reserved until LibreOffice/Firecracker acceptance |
| `lo_spreadsheet` | Spreadsheet read/write | Reserved |
| `lo_presentation` | Presentation info/fill | Reserved |
| `lo_pdf` | PDF merge/split/render/watermark | Reserved |

Key resources:

- `lomcp://config` — redacted effective configuration and capabilities
- `lomcp://templates/{sha256}/tags{?cursor}` — version-bound, paged template tag metadata
- `lomcp://documents/{job_id}/text{?cursor}` — immutable logical text snapshots
- `lomcp://documents/{job_id}/bookmarks{?cursor}` — immutable bookmark inventories
- `lomcp://outputs/{id}?offset=N&length=M` — bounded artifact chunks
- `lomcp://diagnostics/io` — bounded I/O activity diagnostics (when enabled)

Protocol details and known limits are documented in the [native MCP contract](docs/contracts/mcp-native-v1.md) and [document operations contract](docs/contracts/document-operations.md).

---

## 🗺️ Roadmap

**Current — native DOCX and MCP core**
- Deterministic template analysis/fill, rich values, SDT controls, `each`/`if` blocks, images, and lists
- DOCX create/read/edit/save lifecycle with bookmarks, inline edits, and block edits
- Durable jobs, private workspaces, SQLite/PostgreSQL/MariaDB metadata, local/S3 object storage
- Opt-in audited LLM suggestion workflow and Agent Skill/examples
- Dual-architecture offline installer snapshots

**Next — runtime and compatibility gates**
- Firecracker/KVM/Linux LibreOffice document channel and `lo_convert` acceptance
- Real Word/WPS/LibreOffice document opening and visual fidelity matrix
- Performance targets and repeatable benchmarks for large templates and batches
- Cross-schema backup/restore and rollback verification

**Later — full original scope**
- HTTP transport with authentication, tenancy, quotas, and rate limits
- Spreadsheet, presentation, PDF modules, merge/diff, and advanced controls
- Complete resource notifications, audit/metrics, orphan reclamation, and paged reports
- Production release gate across all requirements

---

## 📚 Documentation

| Topic | Link |
|-------|------|
| Optimized architecture and scope | [docs/architecture/optimized-design.md](docs/architecture/optimized-design.md) |
| Requirements and traceability | [docs/requirements/matrix.md](docs/requirements/matrix.md) |
| Architecture Decision Records | [docs/adr/README.md](docs/adr/README.md) |
| Delivery records by batch | [docs/delivery/README.md](docs/delivery/README.md) |
| MCP native contract | [docs/contracts/mcp-native-v1.md](docs/contracts/mcp-native-v1.md) |
| DOCX operations | [docs/contracts/document-operations.md](docs/contracts/document-operations.md) |
| Inline edit, block edit, templates | [docs/contracts/inline-edit.md](docs/contracts/inline-edit.md), [docs/contracts/block-edit.md](docs/contracts/block-edit.md), [docs/contracts/template-blocks.md](docs/contracts/template-blocks.md) |
| Images, lists, SDT | [docs/contracts/images.md](docs/contracts/images.md), [docs/contracts/template-lists.md](docs/contracts/template-lists.md) |
| Document storage | [docs/contracts/document-storage.md](docs/contracts/document-storage.md) |
| LLM suggestions | [docs/contracts/llm-suggestions.md](docs/contracts/llm-suggestions.md) |
| Database portability | [docs/contracts/database-portability.md](docs/contracts/database-portability.md) |
| Sandbox document channel | [docs/contracts/sandbox-document-v1.md](docs/contracts/sandbox-document-v1.md), [docs/contracts/rust-sandbox-client.md](docs/contracts/rust-sandbox-client.md) |
| I/O diagnostics | [docs/contracts/io-activity.md](docs/contracts/io-activity.md) |
| Agent Skill and examples | [skills/lomcp/SKILL.md](skills/lomcp/SKILL.md), [examples/AGENT.md](examples/AGENT.md) |
| Offline installation and build | [deploy/offline/INSTALL.zh-CN.md](deploy/offline/INSTALL.zh-CN.md), [deploy/offline/BUILD.zh-CN.md](deploy/offline/BUILD.zh-CN.md) |
| Public repository boundary | [docs/testing/PUBLICATION.md](docs/testing/PUBLICATION.md) |
| Regression strategy and runtime layout | [docs/testing/regression-strategy.md](docs/testing/regression-strategy.md), [docs/testing/runtime-layout.md](docs/testing/runtime-layout.md) |

---

## 🤝 Contributing

Contributions are welcome.

- **Report bugs:** [GitHub Issues](https://github.com/doiito/libreoffice-mcp/issues)
- **Propose changes:** open an issue describing the requirement, contract impact, and verification plan
- **Submit pull requests:** fork → feature branch → PR against `main`

```bash
bash scripts/verify.sh core   # fmt, clippy, Rust tests, and Python gates
bash scripts/verify.sh docs   # requirements, traceability, and contract gates
```

Do not commit local acceptance reports, user document corpora, private keys, credentials, development-machine paths, or internal IP addresses. The repository publication gate checks these boundaries.

---

## 📄 License

Licensed under either of:

- Apache License, Version 2.0 — [LICENSE-APACHE](LICENSE-APACHE)
- MIT License — [LICENSE-MIT](LICENSE-MIT)

at your option.

---

<div align="center">

Star ⭐ if you find this useful — and help build a trustworthy document layer for AI agents.

[![GitHub stars](https://img.shields.io/github/stars/doiito/libreoffice-mcp.svg?style=social&label=Star)](https://github.com/doiito/libreoffice-mcp)

</div>
