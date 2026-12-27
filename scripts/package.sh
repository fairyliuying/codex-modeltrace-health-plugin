#!/usr/bin/env bash
# 构建前端与后端，并用宿主插件 CLI 打包。
# 用法：./scripts/package.sh [target-triple]
set -euo pipefail

cd "$(dirname "$0")/.."
plugin_target="${1:-$(rustc -vV | awk '/^host: / {print $2}')}"
plugin_cli="${PLUGIN_CLI:-cpr-plugin}"

case "$plugin_target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin) ;;
  *)
    echo "不支持的插件目标平台：$plugin_target" >&2
    exit 1
    ;;
esac

if ! command -v "$plugin_cli" >/dev/null 2>&1; then
  echo "未找到插件 CLI（cpr-plugin），请按宿主 SDK 文档安装，或通过 PLUGIN_CLI 指定路径" >&2
  exit 1
fi

pnpm --dir frontend install --frozen-lockfile 2>/dev/null || pnpm --dir frontend install
pnpm --dir frontend build
cargo build --release --target "$plugin_target" --manifest-path backend/Cargo.toml
"$plugin_cli" package \
  --manifest plugin.json \
  --binary "backend/target/$plugin_target/release/codex-modeltrace-health-plugin" \
  --target "$plugin_target" \
  --resource-map web=frontend/dist \
  --output-dir dist
