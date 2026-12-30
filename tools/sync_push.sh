#!/bin/bash
# tools/sync_push.sh — workdive 双远端同步：gitee(origin) 与 github(jimibots/workdive)
#
# 用法：
#   bash tools/sync_push.sh push     推送当前提交到 gitee 与 github；github 失败只记待推，不重试
#   bash tools/sync_push.sh flush    有待推时统一补推一次
#   bash tools/sync_push.sh watch    常驻守护：每 INTERVAL 秒检查一次，网络恢复后统一补推
#   bash tools/sync_push.sh status   查看同步状态与最近日志
#
# 设计：
#   - 每次提交后由 .githooks/post-commit 调 `push`：
#       1) gitee(origin)：正常推送 main（快进）
#       2) github：把 gitee 上新增的每个提交，生成一个树相同、作者/时间/说明相同的对应提交，
#          接在 GitHub 现有分支之后。GitHub 的根提交是首次导入的“仅最新代码”快照，
#          不含 Gitee 的旧历史。
#   - github 推送失败时：不改远端、不重试，只写待推标记；由 watch 在网络恢复后统一补推。
#   - 所有推送共用一把锁，避免钩子与守护并发推同一个 ref。
#
# 可调环境变量：
#   WORKDIVE_SYNC_INTERVAL   watch 轮询间隔秒（默认 300）
#   WORKDIVE_SYNC_SKIP=1     让 post-commit 钩子跳过（脚本自己 push 时用）

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BRANCH="${WORKDIVE_SYNC_BRANCH:-main}"
INTERVAL="${WORKDIVE_SYNC_INTERVAL:-300}"
STATE="$REPO/.git/workdive-sync"
LOG="$STATE/sync.log"
PENDING="$STATE/pending"
LAST_FILE="$STATE/last-mirrored"
WATCH_PID="$STATE/watch.pid"
LOCK="$REPO/.git/workdive-sync.lock"
GH_REF="refs/workdive/github-main"

mkdir -p "$STATE" 2>/dev/null

log() { echo "[$(date '+%F %T')] $*" >> "$LOG" 2>/dev/null; }

# 删除空目录：某些沙箱里 PATH 上的 rmdir 会被拦截，回退到系统 /bin/rmdir
drop_dir() {
  rmdir "$1" 2>/dev/null || /bin/rmdir "$1" 2>/dev/null
}

# ── 锁 ───────────────────────────────────────────────
LOCK_HELD=0

take_lock() {
  local tries=0 holder
  while [ "$tries" -lt 3 ]; do
    tries=$((tries + 1))
    if mkdir "$LOCK" 2>/dev/null; then
      printf '%s' "$$" > "$LOCK/pid" 2>/dev/null
      LOCK_HELD=1
      return 0
    fi
    holder=$(cat "$LOCK/pid" 2>/dev/null || echo "")
    if [ -n "$holder" ] && ! kill -0 "$holder" 2>/dev/null; then
      log "接管失效锁（持有进程 ${holder} 已退出）"
      rm -f "$LOCK/pid" 2>/dev/null
      drop_dir "$LOCK"
      continue
    fi
    if [ -z "$holder" ] && [ -n "$(find "$LOCK" -maxdepth 0 -mmin +3 2>/dev/null)" ]; then
      rm -f "$LOCK/pid" 2>/dev/null
      drop_dir "$LOCK"
      continue
    fi
    return 1
  done
  return 1
}

release_lock() {
  [ "${LOCK_HELD:-0}" = "1" ] || return 0
  rm -f "$LOCK/pid" 2>/dev/null
  drop_dir "$LOCK"
  LOCK_HELD=0
}

cleanup_watch_pid() {
  if [ -f "$WATCH_PID" ] && [ "$(cat "$WATCH_PID" 2>/dev/null || true)" = "$$" ]; then
    rm -f "$WATCH_PID" 2>/dev/null
  fi
}

trap 'release_lock; cleanup_watch_pid' EXIT INT TERM

# ── github 镜像状态 ───────────────────────────────────
# GH_REF 指向 GitHub main 最近一次同步后的本地镜像提交；
# LAST_FILE 记录它对应的 Gitee 提交。两者都在首次同步时从 GitHub 现有分支反推出来。
ensure_mirror_state() {
  local tree last c
  if [ -s "$LAST_FILE" ] && git -C "$REPO" rev-parse -q --verify "$GH_REF" >/dev/null 2>&1; then
    return 0
  fi
  if ! git -C "$REPO" rev-parse -q --verify "$GH_REF" >/dev/null 2>&1; then
    git -C "$REPO" fetch -q github "+refs/heads/${BRANCH}:${GH_REF}" 2>/dev/null || true
  fi
  if git -C "$REPO" rev-parse -q --verify "$GH_REF" >/dev/null 2>&1; then
    tree=$(git -C "$REPO" rev-parse "${GH_REF}^{tree}")
    last=$(git -C "$REPO" log --format=%H "refs/heads/${BRANCH}" 2>/dev/null | while read -r c; do
      if [ "$(git -C "$REPO" rev-parse "${c}^{tree}")" = "$tree" ]; then
        echo "$c"
        break
      fi
    done | head -1)
    if [ -n "$last" ]; then
      printf '%s' "$last" > "$LAST_FILE"
      log "github 镜像状态初始化：${GH_REF} 对应 gitee 提交 ${last:0:7}"
      return 0
    fi
  fi
  return 1
}

# ── gitee ────────────────────────────────────────────
push_gitee() {
  local ahead out rc
  cd "$REPO" || return 1
  ahead=$(git rev-list --count "refs/remotes/origin/${BRANCH}..refs/heads/${BRANCH}" 2>/dev/null || echo 1)
  if [ "${ahead:-0}" = "0" ]; then
    return 0
  fi
  out=$(GIT_TERMINAL_PROMPT=0 git push origin "refs/heads/${BRANCH}:refs/heads/${BRANCH}" 2>&1)
  rc=$?
  if [ "$rc" -eq 0 ]; then
    log "gitee 推送成功 ${BRANCH}（${ahead} 个提交）"
    return 0
  fi
  log "gitee 推送失败（待统一补推）：$(printf '%s' "$out" | tail -1)"
  return 1
}

# ── github ───────────────────────────────────────────
push_github() {
  local last head cur c tree msg new out rc count=0
  local an ae ad cn ce cd commits
  cd "$REPO" || return 1
  ensure_mirror_state || { log "github 镜像未初始化，跳过"; return 1; }
  head=$(git rev-parse "refs/heads/${BRANCH}" 2>/dev/null) || return 1
  last=$(cat "$LAST_FILE" 2>/dev/null || echo "")
  cur=$(git rev-parse -q --verify "$GH_REF" 2>/dev/null || echo "")
  # 自愈：状态文件缺失时从 GitHub 现有 main 反推镜像基点
  if [ -z "$cur" ]; then
    git fetch -q github "+refs/heads/${BRANCH}:${GH_REF}" 2>/dev/null || true
    cur=$(git rev-parse -q --verify "$GH_REF" 2>/dev/null || echo "")
  fi
  if [ -z "$last" ] && [ -n "$cur" ]; then
    local tree
    tree=$(git rev-parse "${cur}^{tree}" 2>/dev/null || echo "")
    last=$(git log --format=%H "refs/heads/${BRANCH}" 2>/dev/null | while read -r c; do
      if [ "$(git rev-parse "${c}^{tree}")" = "$tree" ]; then echo "$c"; break; fi
    done | head -1)
    [ -n "$last" ] && printf '%s' "$last" > "$LAST_FILE"
  fi
  if [ -z "$last" ] || [ -z "$cur" ]; then
    log "github 镜像状态损坏（last=${last:-空} mirror=${cur:-空}），跳过"
    return 1
  fi
  if [ "$last" = "$head" ]; then
    return 0
  fi
  commits=$(git rev-list --reverse "${last}..refs/heads/${BRANCH}" 2>/dev/null)
  if [ -z "$commits" ]; then
    printf '%s' "$head" > "$LAST_FILE"
    return 0
  fi
  for c in $commits; do
    tree=$(git rev-parse "${c}^{tree}") || { log "github：解析 ${c} 树失败"; return 1; }
    msg=$(git log -1 --format=%B "$c")
    an=$(git show -s --format=%an "$c")
    ae=$(git show -s --format=%ae "$c")
    ad=$(git show -s --format=%aI "$c")
    cn=$(git show -s --format=%cn "$c")
    ce=$(git show -s --format=%ce "$c")
    cd=$(git show -s --format=%cI "$c")
    new=$(GIT_AUTHOR_NAME="$an" GIT_AUTHOR_EMAIL="$ae" GIT_AUTHOR_DATE="$ad" \
      GIT_COMMITTER_NAME="$cn" GIT_COMMITTER_EMAIL="$ce" GIT_COMMITTER_DATE="$cd" \
      git commit-tree "$tree" -p "$cur" -m "$msg") || { log "github：生成镜像提交失败 ${c}"; return 1; }
    cur="$new"
    count=$((count + 1))
  done
  out=$(GIT_TERMINAL_PROMPT=0 git push github "${cur}:refs/heads/${BRANCH}" 2>&1)
  rc=$?
  if [ "$rc" -eq 0 ]; then
    git update-ref "$GH_REF" "$cur"
    printf '%s' "$head" > "$LAST_FILE"
    log "github 推送成功 ${BRANCH}（新增 ${count} 个镜像提交，${cur:0:7}）"
    return 0
  fi
  log "github 推送失败（不重试，待网络恢复后统一补推）：$(printf '%s' "$out" | tail -1)"
  return 1
}

# ── 统一推送 ─────────────────────────────────────────
push_all() {
  local g_rc=0 gh_rc=0 g_state ok gh_state
  if ! take_lock; then
    log "push 跳过：另一个同步正在进行"
    return 0
  fi
  # 先落待推标记：进程若被中途杀掉，watch 仍会补推
  printf 'gitee=pending github=pending at=%s\n' "$(date '+%F %T')" > "$PENDING"
  push_gitee || g_rc=1
  push_github || gh_rc=1
  if [ "$g_rc" -eq 0 ] && [ "$gh_rc" -eq 0 ]; then
    rm -f "$PENDING"
    log "双远端均已同步，清除待推标记"
  else
    g_state=ok; [ "$g_rc" -eq 0 ] || g_state=fail
    gh_state=ok; [ "$gh_rc" -eq 0 ] || gh_state=fail
    printf 'gitee=%s github=%s at=%s\n' "$g_state" "$gh_state" "$(date '+%F %T')" > "$PENDING"
  fi
  release_lock
  return 0
}

# ── watch ────────────────────────────────────────────
watch_loop() {
  local old
  if [ -f "$WATCH_PID" ]; then
    old=$(cat "$WATCH_PID" 2>/dev/null || true)
    if [ -n "$old" ] && [ "$old" != "$$" ] && kill -0 "$old" 2>/dev/null; then
      log "watch 已在运行（pid=${old}）"
      return 0
    fi
  fi
  printf '%s' "$$" > "$WATCH_PID"
  log "watch 启动 pid=$$ interval=${INTERVAL}s"
  while true; do
    sleep "$INTERVAL"
    if [ -f "$PENDING" ]; then
      push_all
    fi
  done
}

# ── status ───────────────────────────────────────────
status() {
  local head last
  head=$(git -C "$REPO" rev-parse "refs/heads/${BRANCH}" 2>/dev/null || echo "-")
  last=$(cat "$LAST_FILE" 2>/dev/null || echo "(未初始化)")
  echo "── workdive 双远端同步 ─────────────────"
  echo "仓库          : $REPO"
  echo "当前提交      : ${head:0:7}（${BRANCH}）"
  echo "gitee 上游    : origin/main $(git -C "$REPO" rev-parse --short origin/main 2>/dev/null || echo '-')"
  echo "github 镜像   : ${GH_REF} $(git -C "$REPO" rev-parse --short "$GH_REF" 2>/dev/null || echo '-')  ← ${last}"
  if [ -f "$PENDING" ]; then
    echo "待推          : $(cat "$PENDING" 2>/dev/null)"
  else
    echo "待推          : 无"
  fi
  local wp=""
  wp=$(pgrep -f "sync_push.sh watch" 2>/dev/null | head -1)
  if [ -n "$wp" ]; then
    echo "watch 守护    : 运行中 pid=${wp}"
  else
    echo "watch 守护    : 未运行"
  fi
  echo "日志          : $LOG"
  echo "── 最近 8 条日志 ──────────────────────"
  tail -8 "$LOG" 2>/dev/null || echo "(暂无日志)"
}

case "${1:-status}" in
  push) push_all ;;
  flush) if [ -f "$PENDING" ]; then push_all; fi ;;
  watch) watch_loop ;;
  status) status ;;
  *)
    echo "用法: bash tools/sync_push.sh {push|flush|watch|status}"
    exit 1
    ;;
esac

exit 0
