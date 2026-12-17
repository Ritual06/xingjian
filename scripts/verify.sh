#!/usr/bin/env bash
# 可重复验证脚本：逐项运行检查，记录真实退出码与测试数量。
#
# 用法：
#   bash scripts/verify.sh              # 全量
#   QDC_LONGPATH_FIXTURE="D:\\...\\x.docx" bash scripts/verify.sh   # 附带长路径真机夹具
#
# 产物：docs/evidence/<日期>/A00-verify-<时间戳>/
#   A01-typecheck.log ... A05-longpath.log
#   result.json   —— 结构化结论，字段见 docs/evidence/README.md
#
# 原则：退出码非 0 就是 fail，不因为「看起来没问题」改成 pass；
#       条件不具备的项记为 not-run，缺证据不等于通过。

set -u

cd "$(dirname "$0")/.." || exit 1
ROOT=$(pwd)

DATE=$(date +%Y-%m-%d)
TS=$(date +%Y%m%dT%H%M%S)
COMMIT=$(git rev-parse HEAD 2>/dev/null || echo "unknown")
# 证据目录本身是本次运行的产物，不算「代码有未提交改动」
DIRTY=$(git status --porcelain -- . ':!docs/evidence' 2>/dev/null | head -1 | wc -l | tr -d ' ')
OUT="docs/evidence/$DATE/A00-verify-$TS"
mkdir -p "$OUT"

echo "== Qwen Desktop Companion 验证 =="
echo "commit : $COMMIT"
echo "目录   : $OUT"
[ "$DIRTY" != "0" ] && echo "注意   : 工作区有未提交改动，本结果对应的是工作区内容"
echo

CASES=()
FAILED=0

json_escape() {
  # 只处理 JSON 需要的最小集合；日志摘要都是单行 ASCII/UTF-8 文本
  printf '%s' "$1" | tr -d '\r' | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/\t/ /g'
}

record() {
  local id="$1" name="$2" status="$3" actual="$4" log="$5"
  CASES+=("{\"caseId\":\"$id\",\"name\":\"$(json_escape "$name")\",\"status\":\"$status\",\"actual\":\"$(json_escape "$actual")\",\"log\":\"$(json_escape "$log")\"}")
  printf '   %-4s %-10s %s\n\n' "$id" "$status" "$actual"
  if [ "$status" = "fail" ]; then FAILED=$((FAILED + 1)); fi
}

# run <id> <名称> <工作目录> <命令...>
run() {
  local id="$1" name="$2" workdir="$3"
  shift 3
  echo "▶ $id $name"
  local log="$OUT/$id.log"
  ( cd "$workdir" && NO_COLOR=1 FORCE_COLOR=0 CARGO_TERM_COLOR=never "$@" ) >"$log" 2>&1
  local code=$?
  if [ $code -eq 0 ]; then
    record "$id" "$name" "pass" "exit=0" "$id.log"
  else
    record "$id" "$name" "fail" "exit=$code（详见 $id.log 末尾 20 行）" "$id.log"
    tail -20 "$log"
  fi
}

# 去掉 ANSI 颜色码：测试框架会给自己上色，直接 grep 数字会失败
strip_ansi() {
  if command -v perl >/dev/null 2>&1; then
    perl -pe 's/\e\[[0-9;]*m//g' "$1"
  else
    sed -e 's/\x1b\[[0-9;]*m//g' "$1"
  fi
}

run "A01" "TypeScript 类型检查" "$ROOT" \
  node node_modules/vue-tsc/bin/vue-tsc.js --noEmit

run "A02" "前端生产构建" "$ROOT" \
  node node_modules/vite/bin/vite.js build

run "A03" "前端单元测试" "$ROOT" \
  node node_modules/vitest/vitest.mjs run

run "A04" "Rust 单元测试" "$ROOT/src-tauri" \
  cargo test --locked --offline

FE_TESTS=$(strip_ansi "$OUT/A03.log" 2>/dev/null | grep -oE "Tests +[0-9]+ passed" | grep -oE "[0-9]+" | head -1)
RS_TESTS=$(strip_ansi "$OUT/A04.log" 2>/dev/null | grep -oE "test result: ok\. [0-9]+ passed" | grep -oE "[0-9]+" | head -1)

if [ -n "${QDC_LONGPATH_FIXTURE:-}" ]; then
  echo "▶ A05 长路径真机夹具"
  ( cd "$ROOT/src-tauri" && cargo test --locked --offline -- --ignored long_path_fixture_hit ) >"$OUT/A05.log" 2>&1
  if [ $? -eq 0 ]; then
    record "A05" "长路径夹具（>260 字符真实文件）" "pass" "fixture=$QDC_LONGPATH_FIXTURE" "A05.log"
  else
    record "A05" "长路径夹具（>260 字符真实文件）" "fail" "见 A05.log" "A05.log"
  fi
else
  record "A05" "长路径夹具（>260 字符真实文件）" "not-run" \
    "未设置 QDC_LONGPATH_FIXTURE；本机无夹具时不能算通过" ""
fi

if [ "$FAILED" -eq 0 ]; then
  STATUS="pass"
else
  STATUS="fail"
fi

{
  echo "{"
  echo "  \"caseId\": \"A00-verify\","
  echo "  \"commit\": \"$COMMIT\","
  echo "  \"dirtyWorktree\": $([ "$DIRTY" = "0" ] && echo false || echo true),"
  echo "  \"ranAt\": \"$(date -Iseconds)\","
  echo "  \"environment\": {"
  echo "    \"os\": \"$(uname -srm | tr -d '\"') Windows\","
  echo "    \"node\": \"$(node -v 2>/dev/null)\","
  echo "    \"rustc\": \"$(rustc -V 2>/dev/null | cut -d' ' -f2)\","
  echo "    \"cargo\": \"$(cargo -V 2>/dev/null | cut -d' ' -f2)\""
  echo "  },"
  echo "  \"status\": \"$STATUS\","
  echo "  \"totals\": { \"frontendTests\": ${FE_TESTS:-0}, \"rustTests\": ${RS_TESTS:-0}, \"failedChecks\": $FAILED },"
  echo "  \"cases\": ["
  sep=""
  for c in "${CASES[@]}"; do
    echo "    $sep$c"
    sep=","
  done
  echo "  ]"
  echo "}"
} >"$OUT/result.json"

echo "== 结果：$STATUS（前端 ${FE_TESTS:-?} 项，Rust ${RS_TESTS:-?} 项）=="
echo "证据：$OUT/result.json"

[ "$STATUS" = "pass" ]
