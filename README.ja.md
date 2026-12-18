# lomcp

<div align="center">

**監査可能なドキュメント自動化のための Rust ネイティブ DOCX エンジン + MCP サーバー**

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

**開発ステータス：** lomcp は本番環境を目標としていますが、本番リリースの全ゲートはまだ通過していません。Rust ネイティブ DOCX エンジン、MCP stdio サービス、永続ジョブストア、ストレージバックエンド、既定で無効な LLM 提案ワークフロー、デュアルアーキテクチャのオフラインインストーラーは実装済みで、コンポーネントおよび実プロセスレベルで検証されています。LibreOffice/Firecracker 変換、Word/WPS/LibreOffice の視覚互換性、HTTP 認証とテナント、性能ベンチマーク、その他いくつかの当初範囲の項目は未完了です。最新の状態は[要件マトリクス](docs/requirements/matrix.md)と[配信記録](docs/delivery/README.md)を正とします。

---

## 📖 lomcp とは？

**lomcp** は DOCX をオフィススイートの裏にあるブラックボックスとして扱わず、プログラムから正確に操作できる一級のドキュメント形式として扱います。決定論的テンプレートエンジンは Rust で実装され、LibreOffice や LLM を必要とせず、変更を許可されていないすべてのパーツのバイト列を保持します。Model Context Protocol（MCP）サーバーがその上に永続ジョブ、権限を限定したワークスペース、内容アドレス型アーティファクト、監査可能な編集操作を提供し、AI エージェントが実際の業務文書を安全に扱えるようにします。

> 「文書の充填はまず決定論的な Rust で行い、変換が本当に必要な箇所だけ重量級のオフィスランタイムを隔離して呼び出す。」

### この設計の理由

| 課題 | lomcp のアプローチ |
|------|-------------------|
| テンプレート充填がデスクトップのオフィスプロセスに依存しがち | 純粋な Rust OOXML エンジン。解析、充填、読み取り、編集、作成に LibreOffice 不要 |
| 単純な XML 検索置換は無関係な書式を壊す | 実際のノードに基づくバイトパッチ書き込み。読み取り専用パーツのバイト一致と構造ガードを保証 |
| エージェントは再試行、切断、バッチ途中のキャンセルを行う | 永続ジョブ、安定した冪等キー、キャンセル、TTL、再起動後の復旧 |
| 不正なアップロードがワークスペース外へ逃げる可能性 | 権限を限定したプライベートディレクトリ、不変 CAS、有界 ZIP/XML 解析、厳格なパッケージ検証 |
| LLM 提案が文書を無断で書き換える可能性 | 既定で無効。明示的 opt-in、正確なタグ許可リスト、リスクポリシー、プライベート監査、最終確認 |
| 文書ストレージが単一マシンの容量を超える | ローカルまたは S3 互換ストレージ（RustFS/MinIO）、既定は SQLite、PostgreSQL/MariaDB アダプター、移植可能な SQL サブセット |

---

## 🔧 主なハイライト

### 1. 決定論的 DOCX 充填 — LibreOffice 不要
テンプレートを解析し、任意の Run 分割をまたぐタグを特定して、生のバイトパッチで充填します。変更しないパーツは展開後のバイト列が完全に一致します。タグは Run をまたいで一致し、中国語、snake_case、camelCase、ドット区切り名、カスタム区切り文字に対応します。

### 2. 型付きリッチ値
`lo_fill` は `text`、`text_lines`、`date`、`number`、`bool`、`choice`、`image`、`list`、およびブロック用 `rows` を受け付けます。数値はバイナリ浮動小数ではなく正確な十進丸めを使用します。日付は ISO 入力と en-US/en-GB、zh-CN/TW/HK、de-DE、fr-FR のロケール形式をサポートします。

### 3. コンテンツコントロールと構造化テンプレート
プレーンテキスト、日付、ドロップダウン、コンボボックス、Office 2010 チェックボックス、画像のコンテンツコントロール（SDT）をネイティブサポートします。明示的な `each`/`if` ブロックは 2 階層の入れ子と条件に対応し、構造ガードを持ちます。リスト値はテンプレートの番号付けと段落スタイルを継承します。

### 4. 画像、ブックマーク、文書編集
PNG/JPEG 画像は検証・正規化され、ジオメトリとライセンスメタデータ付きで挿入されます。ブックマークは一覧化でき、入力 SHA と正確な期待テキストを条件にパーツ/名前で編集できます。`lo_document.edit` は任意の Run 書式付きで原子的なインライン編集を実行します。`edit_blocks` は段落と表の挿入・置換・削除、および段落をまたぐブックマーク置換の限定的な安全サブセットに対応します。

### 5. ネイティブ文書ライフサイクル
型付きの段落、スタイル、リスト、表、ヘッダー、フッター、ページ設定から DOCX を作成します。論理内容とブックマークを不変でページング可能な NDJSON スナップショットとして読み取ります。楽観的リビジョン検査付きで、開く・一覧・保存・別名保存を行います。共有テンプレートは常に読み取り専用で、充填のたびに独立したアーティファクトを生成します。

### 6. 永続ジョブとワークスペース
すべてのネイティブ解析・充填・文書操作に永続ジョブ ID があります。`sync`、`auto`、`async` は同じジョブを共有し、`lo_job` で状態、結果、キャンセル、ページング一覧を扱えます。ワークスペースはプライベートディレクトリ、不変 CAS、リース、冪等性、キャンセル所有権、クォータ、TTL クリーンアップを備えます。

### 7. 差し替え可能なストレージとメタデータ
メタデータは既定で SQLite を使い、移植可能な SQL:1999 共通サブセットを通じて PostgreSQL と MariaDB に対応します。文書バイトは権限を限定したローカルストレージまたは S3 互換オブジェクトストレージ（RustFS、MinIO を含む）に保存でき、復旧フェンスと整合性検査を備えます。

### 8. 標準 MCP インターフェース
stdio サーバーは公式 Rust MCP SDK（`rmcp`）で構築され、8 個の検出可能なツール、リソース、プロンプトを公開します。機能は `lomcp://config` で動的に検出され、未実装操作は成功したふりをせず明示的な利用不可エラーを返します。大きな結果は上限で制限されるか、カーソルでページングされます。

### 9. 既定で無効、監査可能な LLM 提案
LLM 実行はフェイルクローズで、既定では無効です。管理者がプロバイダーを有効化した場合でも、`lo_fill.preview` には `opt_in=true` と正確なタグ許可リストが必要です。高リスク値は自動採用されません。`lo_fill.generate` は元の preview ジョブと承認済み値に束縛され、永続予算、プライベート監査、キャッシュ要求、最終認可を備えます。

### 10. 隔離された LibreOffice パス
`lo-bridge` は有界ワーカープールと、Firecracker/KVM/Linux バックエンド向けのサンドボックス文書チャネルおよび Rust mTLS クライアントを提供します。ホストの `soffice` へのフォールバックは有効にしません。サンドボックス文書チャネルとクリーンアップの受入が完了するまで、`lo_convert` は明示的に利用不可のままです。

### 11. オフライン・デュアルアーキテクチャ配布
現在のアプリケーションスナップショットは、mimalloc を使った x86_64 および aarch64 向けの静的 musl 実行ファイルとしてビルドされます。オフラインインストーラーはパッケージ整合性を検証し、プライベートディレクトリへインストールし、スキーマ互換性を確認し、ネットワークなしで更新、ロールバック、状態確認、アンインストールをサポートします。

### 12. エージェント向けサンプルと統一 Skill
配布可能な [Agent Skill](skills/lomcp/SKILL.md)、依存関係をロックした Python MCP SDK サンプル、バッチワークフロースクリプト、明示的なレガシーハンドシェイクのガイダンス、各操作の契約により、実際のエージェントが隠れたホストパスなしで安全に利用できます。

---

## 🏗️ アーキテクチャ

```mermaid
flowchart LR
    Agent["AI エージェント / MCP クライアント"] -->|"stdio JSON-RPC"| Server["mcp-server<br/>8 ツール · リソース · プロンプト"]
    Server --> Runtime["lomcp-runtime<br/>ワーカー · 永続ジョブ · LLM 提案"]
    Runtime --> Engine["docx-template<br/>ネイティブ OOXML エンジン"]
    Runtime --> Jobs["job-store<br/>SQLite / PostgreSQL / MariaDB"]
    Runtime --> Workspace["workspace<br/>プライベート CAS · ローカル / S3"]
    Runtime --> Suggest["lomcp-suggest<br/>プロバイダー · 予算 · 監査"]
    Runtime --> Bridge["lo-bridge<br/>LO プール · サンドボックス mTLS"]
    Bridge -. "受入まで予約" .-> Sandbox["Firecracker/KVM/Linux<br/>LibreOffice チャネル"]
    CLI["lomcp-cli<br/>CLI + serve"] --> Server
    CLI --> Engine
    Installer["lomcp-installer<br/>オフライン導入 / 検証 / 復旧"] --> CLI
```

| Crate | 役割 |
|-------|------|
| `docx-template` | 有界 DOCX 解析、分析、充填、編集、画像、ブロック、リスト、パッケージセキュリティ |
| `mcp-server` | MCP stdio トランスポート、ツールスキーマ、リソース、プロンプト、機能検出 |
| `lomcp-runtime` | 監督付きネイティブワーカー、永続ジョブ調整、メンテナンス、LLM ワークフロー |
| `job-store` | トランザクション型ジョブ/ファイルメタデータ、スキーマ移行、リース、冪等性、プライベート監査 |
| `workspace` | 権限限定プライベートディレクトリ、不変 CAS、ローカルおよび S3 互換ストレージ |
| `lomcp-config` | CLI、サービス、ワーカーで共有する検証済み運用設定 |
| `lo-bridge` | 有界 LibreOffice ワーカープールとサンドボックス文書トランスポート |
| `lomcp-suggest` | LLM プロバイダープロトコル、コンテキスト予算、レシート、提案ポリシー |
| `lomcp-cli` | `lomcp` コマンドラインエンジンと `lomcp serve --config FILE.toml` |
| `lomcp-installer` | オフラインバンドル検証、スキーマ認識アクティベーション、原子的インストール/ロールバック |
| `allocator-policy` | 静的 musl 実行ファイル向けの固定 mimalloc v2 回収ポリシー |

---

## 🚀 クイックスタート

### 要件

- `rust-toolchain.toml` で指定された Rust ツールチェーン（現在 1.94.1）
- 完全な stdio/ワークスペースワークフローには Linux が必要（Windows のワークスペースは同等の ACL とディレクトリ永続性が実装されるまで意図的に起動を拒否します）
- 任意：Python 3.11+ と `examples/agent-requirements.txt` のロック済み依存関係（エージェントサンプル用）

### ビルドとネイティブエンジンの試用

```bash
git clone https://github.com/doiito/libreoffice-mcp.git
cd libreoffice-mcp

cargo build --locked -p lomcp-cli

# 合成デモ用テンプレート、値、ローカルワークスペースを作成
python3 examples/create_demo.py /tmp/lomcp-demo

# LibreOffice なしで解析、充填、情報取得、テキスト抽出を実行
cargo run --locked -p lomcp-cli -- analyze /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- fill \
  /tmp/lomcp-demo/template.docx \
  /tmp/lomcp-demo/values.json \
  /tmp/lomcp-demo/output.docx
cargo run --locked -p lomcp-cli -- info /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- extract-text \
  /tmp/lomcp-demo/template.docx /tmp/lomcp-demo/content.jsonl
```

CLI は既存の出力ファイルへの上書きを拒否します。`--options FILE.json` で区切り文字、リッチ値の既定値、ロケール、`dry_run`、リソース上限を設定できます。

### MCP サーバーの起動

```bash
cp config/lomcp.example.toml config/lomcp.toml
# 必要に応じてワークスペースルートや運用設定を編集

cargo run --locked -p lomcp-cli -- serve --config config/lomcp.toml
```

`lomcp serve` は stdio で MCP を提供し、stdout は JSON-RPC 専用です。テンプレートを設定済みテナントの inbox（例：`lomcp-data/tenants/local/inbox/`）に置き、エージェントが `lomcp://config` と `tools/list` から実際の機能を検出します。

### エージェントサンプルの実行

```bash
python3.11 -m venv .venv-agent
.venv-agent/bin/python -m pip install --require-hashes -r examples/agent-requirements.txt

.venv-agent/bin/python examples/agent_mcp.py \
  --server target/debug/lomcp \
  --config config/lomcp.toml \
  --template template.docx \
  --records examples/agent-records.example.json
```

バッチ処理、LLM の preview/確認/generate、インライン編集、ブロック編集、画像挿入、リスト充填、ストレージ動作については [examples/AGENT.md](examples/AGENT.md) と [lomcp Skill](skills/lomcp/SKILL.md) を参照してください。

---

## 🧰 MCP サーフェス

| ツール | 操作 | 状態 |
|--------|------|------|
| `lo_template` | `list`、`analyze`、`validate` | 実装済み |
| `lo_fill` | `fill`；LLM 有効時は `preview`、`generate` | 実装済み |
| `lo_document` | `info`、`extract_text`、`bookmarks`、`edit`、`edit_blocks`、`create`、`save`、`save_as`、`open`、`list` | 実装済み；`merge`/`diff` は予約 |
| `lo_job` | `status`、`result`、`cancel`、`list` | 実装済み |
| `lo_convert` | サンドボックスランタイムによる変換 | LibreOffice/Firecracker 受入まで予約 |
| `lo_spreadsheet` | スプレッドシート読み書き | 予約 |
| `lo_presentation` | プレゼンテーション情報/充填 | 予約 |
| `lo_pdf` | PDF 結合/分割/レンダリング/透かし | 予約 |

主なリソース：

- `lomcp://config` — 秘匿情報を除いた有効設定と機能
- `lomcp://templates/{sha256}/tags{?cursor}` — バージョンに束縛されたページング可能なテンプレートタグ情報
- `lomcp://documents/{job_id}/text{?cursor}` — 不変の論理テキストスナップショット
- `lomcp://documents/{job_id}/bookmarks{?cursor}` — 不変のブックマーク一覧
- `lomcp://outputs/{id}?offset=N&length=M` — 有界アーティファクトチャンク
- `lomcp://diagnostics/io` — 有界 I/O アクティビティ診断（有効時）

プロトコルの詳細と既知の制限は[ネイティブ MCP 契約](docs/contracts/mcp-native-v1.md)および[DOCX 操作契約](docs/contracts/document-operations.md)に記載しています。

---

## 🗺️ ロードマップ

**現在 — ネイティブ DOCX と MCP コア**
- 決定論的テンプレート解析/充填、リッチ値、SDT コントロール、`each`/`if` ブロック、画像、リスト
- DOCX の作成/読み取り/編集/保存ライフサイクル（ブックマーク、インライン編集、ブロック編集を含む）
- 永続ジョブ、プライベートワークスペース、SQLite/PostgreSQL/MariaDB メタデータ、ローカル/S3 オブジェクトストレージ
- 既定で無効な監査可能 LLM 提案ワークフロー、Agent Skill とサンプル
- デュアルアーキテクチャのオフラインインストーラースナップショット

**次 — ランタイムと互換性ゲート**
- Firecracker/KVM/Linux LibreOffice 文書チャネルと `lo_convert` の受入
- 実際の Word/WPS/LibreOffice での文書オープンと表示忠実性マトリクス
- 大規模テンプレートとバッチの性能目標および再現可能なベンチマーク
- スキーマをまたぐバックアップ/復旧とロールバック検証

**将来 — 当初の全範囲**
- 認証、テナント、クォータ、レート制限を備えた HTTP トランスポート
- スプレッドシート、プレゼンテーション、PDF モジュール、結合/差分、高度なコントロール
- 完全なリソース通知、監査/メトリクス、孤立ファイル回収、レポートページング
- 全要件を対象とした本番リリースゲート

---

## 📚 ドキュメント

| トピック | リンク |
|----------|--------|
| 最適化アーキテクチャと範囲 | [docs/architecture/optimized-design.md](docs/architecture/optimized-design.md) |
| 要件とトレーサビリティ | [docs/requirements/matrix.md](docs/requirements/matrix.md) |
| アーキテクチャ決定記録 | [docs/adr/README.md](docs/adr/README.md) |
| バッチ別配信記録 | [docs/delivery/README.md](docs/delivery/README.md) |
| ネイティブ MCP 契約 | [docs/contracts/mcp-native-v1.md](docs/contracts/mcp-native-v1.md) |
| DOCX 操作契約 | [docs/contracts/document-operations.md](docs/contracts/document-operations.md) |
| インライン編集、ブロック編集、テンプレートブロック | [docs/contracts/inline-edit.md](docs/contracts/inline-edit.md)、[docs/contracts/block-edit.md](docs/contracts/block-edit.md)、[docs/contracts/template-blocks.md](docs/contracts/template-blocks.md) |
| 画像、リスト、SDT | [docs/contracts/images.md](docs/contracts/images.md)、[docs/contracts/template-lists.md](docs/contracts/template-lists.md) |
| 文書ストレージ | [docs/contracts/document-storage.md](docs/contracts/document-storage.md) |
| LLM 提案 | [docs/contracts/llm-suggestions.md](docs/contracts/llm-suggestions.md) |
| データベース移植性 | [docs/contracts/database-portability.md](docs/contracts/database-portability.md) |
| サンドボックス文書チャネル | [docs/contracts/sandbox-document-v1.md](docs/contracts/sandbox-document-v1.md)、[docs/contracts/rust-sandbox-client.md](docs/contracts/rust-sandbox-client.md) |
| I/O 診断 | [docs/contracts/io-activity.md](docs/contracts/io-activity.md) |
| Agent Skill とサンプル | [skills/lomcp/SKILL.md](skills/lomcp/SKILL.md)、[examples/AGENT.md](examples/AGENT.md) |
| オフラインインストールとビルド | [deploy/offline/INSTALL.zh-CN.md](deploy/offline/INSTALL.zh-CN.md)、[deploy/offline/BUILD.zh-CN.md](deploy/offline/BUILD.zh-CN.md) |
| 公開リポジトリの境界 | [docs/testing/PUBLICATION.md](docs/testing/PUBLICATION.md) |
| 回帰戦略と実行レイアウト | [docs/testing/regression-strategy.md](docs/testing/regression-strategy.md)、[docs/testing/runtime-layout.md](docs/testing/runtime-layout.md) |

---

## 🤝 コントリビューション

コントリビューションを歓迎します。

- **バグ報告：** [GitHub Issues](https://github.com/doiito/libreoffice-mcp/issues)
- **変更提案：** 要件、契約への影響、検証計画を記載した issue を作成
- **プルリクエスト：** fork → 機能ブランチ → `main` へ PR

```bash
bash scripts/verify.sh core   # fmt、clippy、Rust テスト、Python ゲート
bash scripts/verify.sh docs   # 要件、トレーサビリティ、契約ゲート
```

ローカル受入レポート、ユーザー文書コーパス、秘密鍵、認証情報、開発マシンのパス、内部 IP アドレスをコミットしないでください。リポジトリの公開ゲートがこれらの境界を検査します。

---

## 📄 ライセンス

以下のいずれかを選択できます：

- Apache License, Version 2.0 — [LICENSE-APACHE](LICENSE-APACHE)
- MIT License — [LICENSE-MIT](LICENSE-MIT)

---

<div align="center">

このプロジェクトが役に立ったら Star ⭐ をお願いします。AI エージェントのための信頼できるドキュメントレイヤーを一緒に作りましょう。

[![GitHub stars](https://img.shields.io/badge/GitHub%20Stars-doiito%2Flibreoffice--mcp-blue?style=social)](https://github.com/doiito/libreoffice-mcp)

</div>
