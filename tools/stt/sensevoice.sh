#!/bin/sh
# Local SenseVoice speech recognition for WorkDive — model download only.
#
# Recognition runs in-process through sherpa-onnx, linked into the app (see
# src/models/speech/local.rs): no Python runtime, no virtualenv, no loopback
# server. This script only ensures the checkpoint is on disk, which is what the
# settings window's "download" button and the first-launch warm-up call.
#
# The checkpoint is the sherpa-onnx int8 export of FunAudioLLM/SenseVoiceSmall:
# one 228 MB ONNX graph plus a tokens file, unpacked into
# `$WORKDIVE_CONFIG_DIR/models/sense-voice/` (default `~/.config/workdive`).
# The app talks to the same directory, so downloading here is all it takes.
#
# Sources, in order (China mainland first):
#   1. ModelScope (魔搭, domestic CDN)  pengzhendong/sherpa-onnx-sense-voice-...
#   2. hf-mirror.com
#   3. huggingface.co
#   4. GitHub release tarball (original upstream archive)
# Every source serves byte-identical files, so the SHA-256 check is the same
# and an interrupted download resumes against whichever source answers next.
#
# Usage:
#   WORKDIVE_STT_DOWNLOAD=1 ./sensevoice.sh     # fetch (resumable, verified)
#                   ./sensevoice.sh             # report whether it is present
#
# Environment:
#   WORKDIVE_CONFIG_DIR  config directory (default ~/.config/workdive)
#   WORKDIVE_STT_MIRROR  optional base URL instead of the built-in list
#                        (a base serving model.int8.onnx / tokens.txt)
#   WORKDIVE_STT_CONNS   parallel connections per file (default 4, 1 disables)
set -eu

MODEL_DIR_NAME="sense-voice"
PKG="sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
MODELSCOPE_BASE="https://www.modelscope.cn/models/pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue/resolve/master"
HFMIRROR_BASE="https://hf-mirror.com/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main"
HUGGING_BASE="https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main"
GITHUB_BASE="https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models"
MODEL_SHA="c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51"
MODEL_BYTES=239233841
TOKENS_SHA="f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc"
TOKENS_BYTES=315894

CONFIG_DIR="${WORKDIVE_CONFIG_DIR:-$HOME/.config/workdive}"
MODEL_DIR="$CONFIG_DIR/models/$MODEL_DIR_NAME"
MODEL="$MODEL_DIR/model.int8.onnx"
TOKENS="$MODEL_DIR/tokens.txt"

say() { printf '%s\n' "$*" >&2; }

file_size() {
    if stat -f %z "$1" >/dev/null 2>&1; then
        stat -f %z "$1"
    else
        wc -c <"$1" | tr -d ' '
    fi
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        return 1
    fi
}

ready() {
    [ -f "$MODEL" ] && [ -f "$TOKENS" ] &&
        [ "$(file_size "$MODEL")" = "$MODEL_BYTES" ] &&
        [ "$(file_size "$TOKENS")" = "$TOKENS_BYTES" ]
}

if ready; then
    say "SenseVoice 模型已就绪：$MODEL_DIR"
    exit 0
fi

if [ "${WORKDIVE_STT_DOWNLOAD:-0}" != "1" ]; then
    say "SenseVoice 模型尚未安装：$MODEL_DIR"
    say "设置窗口点击下载，或运行 WORKDIVE_STT_DOWNLOAD=1 $0"
    exit 2
fi

mkdir -p "$MODEL_DIR"
TMP="$CONFIG_DIR/models/.sense-voice-download"
mkdir -p "$TMP"

# Fetch $1 -> $2 (size $3, sha256 $4).
#
# One connection is rate-limited by the CDN; four HTTP ranges in parallel pull
# the 228 MB graph about 3x faster. The result is written to `.part` first so a
# kill at any point never leaves a half-written model at the destination. If
# the ranged download fails (mirror ignores Range, one segment errors) it
# falls back to one resumable curl against the same URL.
fetch_file() {
    url="$1"; target="$2"; size="$3"; sha="$4"
    if [ -f "$target" ] && [ "$(file_size "$target")" = "$size" ] &&
        [ "$(sha256_of "$target" || true)" = "$sha" ]; then
        return 0
    fi
    part="$target.part"
    if [ -f "$part" ] && [ "$(file_size "$part")" -gt "$size" ]; then
        rm -f "$part"
    fi

    conns="${WORKDIVE_STT_CONNS:-4}"
    fetched=0
    if [ "$conns" -gt 1 ]; then
        segdir="$TMP/seg"
        rm -rf "$segdir"
        mkdir -p "$segdir"
        chunk=$(( (size + conns - 1) / conns ))
        i=0
        while [ "$i" -lt "$conns" ]; do
            start=$((i * chunk))
            end=$((start + chunk - 1))
            if [ "$end" -ge "$size" ]; then end=$((size - 1)); fi
            curl -fsSL --connect-timeout 15 --retry 3 --retry-delay 2 \
                -r "$start-$end" -o "$segdir/$i" "$url" </dev/null &
            i=$((i + 1))
        done
        wait
        good=1
        i=0
        while [ "$i" -lt "$conns" ]; do
            start=$((i * chunk))
            end=$((start + chunk - 1))
            if [ "$end" -ge "$size" ]; then end=$((size - 1)); fi
            want=$((end - start + 1))
            if [ ! -f "$segdir/$i" ] || [ "$(file_size "$segdir/$i")" != "$want" ]; then
                good=0
            fi
            i=$((i + 1))
        done
        if [ "$good" = "1" ]; then
            : >"$part"
            i=0
            while [ "$i" -lt "$conns" ]; do
                cat "$segdir/$i" >>"$part"
                i=$((i + 1))
            done
            fetched=1
        fi
        rm -rf "$segdir"
    fi

    if [ "$fetched" != "1" ]; then
        # Single stream, resumable: -C - continues a partial file; -f turns an
        # HTTP error into a failure instead of saving an error page.
        curl -fsSL --connect-timeout 15 --retry 5 --retry-delay 2 -C - \
            -o "$part" "$url" </dev/null || true
        if [ -f "$part" ] && [ "$(file_size "$part")" = "$size" ]; then
            fetched=1
        fi
    fi

    if [ "$fetched" != "1" ]; then
        return 1
    fi
    actual=$(sha256_of "$part" || true)
    if [ "$actual" != "$sha" ]; then
        say "校验失败（期望 $sha，实际 $actual），已删除下载文件。"
        rm -f "$part"
        return 1
    fi
    mv -f "$part" "$target"
}

# File-based mirrors, domestic CDN first.
if [ -n "${WORKDIVE_STT_MIRROR:-}" ]; then
    bases="$WORKDIVE_STT_MIRROR"
else
    bases="$MODELSCOPE_BASE $HFMIRROR_BASE $HUGGING_BASE"
fi

say "首次使用 SenseVoice：正在下载模型（约 228 MB，国内源优先，可断点续传）…"
ok=0
for base in $bases; do
    say "下载源：$base"
    if fetch_file "$base/tokens.txt" "$TOKENS" "$TOKENS_BYTES" "$TOKENS_SHA" &&
        fetch_file "$base/model.int8.onnx" "$MODEL" "$MODEL_BYTES" "$MODEL_SHA"; then
        ok=1
        break
    fi
    say "下载源不可用，尝试下一个：$base"
done

if [ "$ok" != "1" ]; then
    # Last resort: the upstream GitHub release tarball (often slow, but authoritative).
    say "下载源：$GITHUB_BASE/$PKG.tar.bz2"
    ARCHIVE="$TMP/model.tar.bz2"
    if curl -fsSL --connect-timeout 15 --retry 5 --retry-delay 2 -C - \
        -o "$ARCHIVE" "$GITHUB_BASE/$PKG.tar.bz2" </dev/null; then
        say "解压…"
        tar xjf "$ARCHIVE" -C "$TMP"
        cp "$TMP/$PKG/model.int8.onnx" "$MODEL" 2>/dev/null || true
        cp "$TMP/$PKG/tokens.txt" "$TOKENS" 2>/dev/null || true
    fi
    rm -f "$ARCHIVE"
fi
rm -rf "$TMP"

if ready; then
    say "SenseVoice 模型已就绪：$MODEL_DIR"
else
    say "SenseVoice 模型下载失败：所有下载源都不可用。检查网络后重试。"
    exit 1
fi
