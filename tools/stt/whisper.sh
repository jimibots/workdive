#!/bin/sh
# Local speech recognition for WorkDive, backed by whisper.cpp.
#
# Bundled with WorkDive.app: `bin/` next to this script holds whisper-server
# and its dylibs, while the model is downloaded on request (settings window
# Download button, `WORKDIVE_STT_DOWNLOAD=1`) into ~/.config/workdive/models
# and reused offline afterwards. It is not fetched automatically: 539 MB is too
# big to download just because the app launched. That keeps the DMG small.
#
# The server exposes the OpenAI /v1/audio/transcriptions contract on loopback,
# so WorkDive needs no cloud provider and no API key:
#
#   [providers.local-stt]
#   kind = "openai-transcribe"
#   endpoint = "http://127.0.0.1:18180/v1"
#   model = "whisper-1"
#
#   [routing]
#   speech = "local-stt"
#
# Environment:
#   PORT                 loopback port (default 18180)
#   LANG_CODE            recognition language (default zh)
#   STT_MODEL            model file name (default ggml-medium-q5_0.bin; also
#                        ggml-small-q5_1.bin and ggml-base-q5_1.bin)
#   MODEL                explicit model path (skips the download)
#   WORKDIVE_STT_URL     override the download URL tried first
#   WORKDIVE_STT_CONNS   parallel HTTP range connections (default 4, 1 disables)
#   WORKDIVE_CONFIG_DIR  config directory holding models/ (~/.config/workdive)
set -eu

HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
BIN="$HERE/bin/whisper-server"
PORT="${PORT:-18180}"
LANG_CODE="${LANG_CODE:-zh}"
MODEL_NAME="${STT_MODEL:-ggml-medium-q5_0.bin}"
CONFIG_DIR="${WORKDIVE_CONFIG_DIR:-$HOME/.config/workdive}"
MODELS_DIR="$CONFIG_DIR/models"
# Domestic CDN first (ModelScope 魔搭), then the Hugging Face mirrors. Every
# source serves the same GGUF bytes, so the size/SHA-256 check is identical.
BASE_URL_DOMESTIC="https://www.modelscope.cn/models/cjc1887415157/whisper.cpp/resolve/master"
BASE_URL_DEFAULT="https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main"
BASE_URL_FALLBACK="https://huggingface.co/ggerganov/whisper.cpp/resolve/main"

if [ ! -x "$BIN" ]; then
    echo "Missing $BIN. Rebuild the app bundle with scripts/build-dmg.sh." >&2
    exit 1
fi

# Size and sha256 of the official GGUFs, used to verify a download before it
# replaces a working model. Medium is the default: on Mandarin dictation it
# scored 0.5% CER against 9.5% for small (tools/stt/README.md).
MODEL_SHA=""
MODEL_SIZE=""
case "$MODEL_NAME" in
    ggml-medium-q5_0.bin)
        MODEL_SHA="19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f"
        MODEL_SIZE=539212467
        ;;
    ggml-small-q5_1.bin)
        MODEL_SHA="ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"
        MODEL_SIZE=190085487
        ;;
    ggml-base-q5_1.bin)
        MODEL_SHA="422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898"
        MODEL_SIZE=59707625
        ;;
esac

# Checkout layout: a cargo run from a clone reuses the model the developer
# already pulled into .workbuddy-data instead of downloading a second copy.
DEV_MODEL="$HERE/../../.workbuddy-data/stt-models/$MODEL_NAME"

if [ -z "${MODEL:-}" ]; then
    MODEL="$MODELS_DIR/$MODEL_NAME"
    if [ ! -f "$MODEL" ] && [ -f "$DEV_MODEL" ]; then
        MODEL="$DEV_MODEL"
    fi
fi

file_size() {
    if stat -f %z "$1" >/dev/null 2>&1; then
        stat -f %z "$1"
    else
        wc -c <"$1" | tr -d ' '
    fi
}

# Parallel HTTP range fetch of $1 into $2 (size $3, $4 connections). Each
# connection fills its own slice; all slices must complete to the byte or the
# attempt is discarded so a partial file never looks finished.
fetch_ranges() {
    url="$1"; part="$2"; size="$3"; conns="$4"
    segdir="$part.seg"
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
    else
        rm -f "$part"
    fi
    rm -rf "$segdir"
    [ "$good" = "1" ]
}

sha256_of() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        return 1
    fi
}

# A zero-byte or truncated leftover is worse than no model, so a cached file
# with the wrong size is dropped and fetched again.
if [ -f "$MODEL" ] && [ -n "$MODEL_SIZE" ] && [ "$(file_size "$MODEL")" != "$MODEL_SIZE" ]; then
    echo "模型文件 $MODEL 大小不符（$(file_size "$MODEL") 字节，应为 ${MODEL_SIZE}），将重新下载。" >&2
    rm -f "$MODEL"
fi

download_model() {
    target="$1"
    part="$target.part"
    if [ -n "$MODEL_SIZE" ]; then
        echo "正在下载 Whisper 模型 ${MODEL_NAME}（约 $((MODEL_SIZE / 1000000)) MB），下载完成后即可离线使用…" >&2
    else
        echo "正在下载 Whisper 模型 ${MODEL_NAME}…" >&2
    fi
    if [ -n "${WORKDIVE_STT_URL:-}" ]; then
        urls="$WORKDIVE_STT_URL"
    else
        urls="$BASE_URL_DOMESTIC/$MODEL_NAME $BASE_URL_DEFAULT/$MODEL_NAME $BASE_URL_FALLBACK/$MODEL_NAME"
    fi
    fetched=0
    for url in $urls; do
        echo "下载源：$url" >&2
        if [ -f "$part" ]; then
            # A leftover at or past the expected size cannot be resumed.
            if [ -n "$MODEL_SIZE" ] && [ "$(file_size "$part")" -ge "$MODEL_SIZE" ]; then
                rm -f "$part"
            fi
        fi
        # Parallel HTTP ranges first: one connection is throttled by the CDN,
        # four of them pull the 539 MB GGUF several times faster. Falls back
        # to the single resumable stream below if any segment fails.
        if [ -n "$MODEL_SIZE" ] && [ ! -f "$part" ]; then
            conns="${WORKDIVE_STT_CONNS:-4}"
            if [ "$conns" -gt 1 ] && fetch_ranges "$url" "$part" "$MODEL_SIZE" "$conns"; then
                fetched=1
                break
            fi
        fi
        if [ -f "$part" ]; then
            # Resume a partial file from an earlier attempt or launch. nohup:
            # a closed terminal or a daemon restart must not abort 500 MB;
            # the next launch resumes from wherever this stopped.
            nohup curl -fsSL --connect-timeout 15 --retry 3 --retry-delay 2 -C - -o "$part" "$url" </dev/null || true
        else
            nohup curl -fsSL --connect-timeout 15 --retry 3 --retry-delay 2 -o "$part" "$url" </dev/null || true
        fi
        if [ -s "$part" ] && { [ -z "$MODEL_SIZE" ] || [ "$(file_size "$part")" = "$MODEL_SIZE" ]; }; then
            fetched=1
            break
        fi
        echo "下载源未完成传输：$url" >&2
    done
    if [ "$fetched" -ne 1 ]; then
        echo "语音模型下载失败：所有下载源都不可用。检查网络后重新启动，或手动把 $MODEL_NAME 放到 ${target}。" >&2
        exit 1
    fi
    if [ -n "$MODEL_SHA" ]; then
        actual=$(sha256_of "$part" || true)
        if [ "$actual" != "$MODEL_SHA" ]; then
            rm -f "$part"
            echo "语音模型校验失败（sha256 ${actual}，应为 ${MODEL_SHA}），已删除下载文件，请重试。" >&2
            exit 1
        fi
    fi
    mv -f "$part" "$target"
    echo "语音模型下载完成：$target" >&2
}

if [ ! -f "$MODEL" ]; then
    # Whisper's GGUF is never fetched automatically: 539 MB is too big to pull
    # as a side effect of launching. The settings window's Download button
    # (or `WORKDIVE_STT_DOWNLOAD=1`) runs this same script to fetch it.
    if [ "${WORKDIVE_STT_DOWNLOAD:-0}" != "1" ]; then
        echo "Whisper 模型尚未下载：$MODEL" >&2
        echo "请在设置窗口点击下载（约 539 MB），或运行 WORKDIVE_STT_DOWNLOAD=1 $0" >&2
        exit 2
    fi
    mkdir -p "$MODELS_DIR"
    chmod 700 "$MODELS_DIR" 2>/dev/null || true
    LOCK="$MODELS_DIR/.$MODEL_NAME.lock"
    if mkdir "$LOCK" 2>/dev/null; then
        # Keep a partial download across interruptions: the next launch resumes
        # it with curl -C - instead of starting the 500 MB over.
        trap 'rmdir "$LOCK" 2>/dev/null || true' EXIT
        trap 'exit 1' INT TERM
        download_model "$MODEL"
        rmdir "$LOCK" 2>/dev/null || true
        trap - EXIT INT TERM
    else
        # Another WorkDive process is already fetching the same model.
        echo "另一个进程正在下载语音模型，等待完成…" >&2
        waited=0
        while [ ! -f "$MODEL" ] && [ "$waited" -lt 900 ]; do
            sleep 1
            waited=$((waited + 1))
        done
        if [ ! -f "$MODEL" ]; then
            echo "等待语音模型超时：$MODEL 未出现，请重新启动。" >&2
            exit 1
        fi
    fi
fi

# Settings-window download: fetch the model and exit without starting the
# server, so the settings page can show the downloaded state.
if [ "${WORKDIVE_STT_DOWNLOAD:-}" = "1" ]; then
    echo "语音模型已下载：$MODEL" >&2
    exit 0
fi

export DYLD_LIBRARY_PATH="$HERE/bin:${DYLD_LIBRARY_PATH:-}"

# The prompt belongs to the caller (WorkDive sends it as a `prompt` form
# field), so a curl smoke test gets the same simplified-character behaviour.
exec "$BIN" \
    --model "$MODEL" \
    --host 127.0.0.1 \
    --port "$PORT" \
    --inference-path /v1/audio/transcriptions \
    --language "$LANG_CODE"
