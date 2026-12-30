#!/usr/bin/env bash
# Local speech-to-text for WorkDive, backed by whisper.cpp.
#
#   tools/stt/start.sh                     # 127.0.0.1:18178, Chinese
#   PORT=18180 MODEL=/path/to/ggml.bin tools/stt/start.sh
#
# Exposes the OpenAI `/v1/audio/transcriptions` contract on loopback, so
# WorkDive needs no cloud provider and no API key:
#
#   [providers.local-stt]
#   kind = "openai-transcribe"
#   endpoint = "http://127.0.0.1:18178/v1"
#   model = "whisper-1"
#
#   [routing]
#   speech = "local-stt"
#
# macOS gates SFSpeechRecognizer behind a Speech Recognition grant that a
# headless CLI cannot obtain; whisper.cpp needs no such permission and runs
# fully offline, which is why this launcher no longer uses the system API.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && /bin/pwd)"
cd "$HERE"

PORT="${PORT:-18180}"
# medium transcribes Chinese far better than base (0.5% vs 25.2% CER in the
# README benchmark); fall back to the bundled base only if it is absent.
HERE_MODEL="$HERE/../../.workbuddy-data/stt-models/ggml-medium-q5_0.bin"
MODEL="${MODEL:-$( [ -f "$HERE_MODEL" ] && echo "$HERE_MODEL" || echo /Applications/Opensky.app/Contents/Resources/whisper/ggml-base-q5_1.bin )}"
# base transcribes in traditional characters and drops common nouns; the
# README benchmarks medium-q5_0 at 0.5% CER against 25.2% for base.
LANG_CODE="${LANG_CODE:-zh}"
BIN="bin/whisper-server"

if [ ! -x "$BIN" ]; then
    echo "Missing $BIN." >&2
    echo "Build it with:" >&2
    echo "  git clone --depth 1 https://github.com/ggerganov/whisper.cpp /tmp/whisper.cpp" >&2
    echo "  cmake -B /tmp/whisper.cpp/build -S /tmp/whisper.cpp -DCMAKE_BUILD_TYPE=Release" >&2
    echo "  cp /tmp/whisper.cpp/build/bin/whisper-server /tmp/whisper.cpp/build/bin/lib*.dylib bin/" >&2
    exit 1
fi

if [ ! -f "$MODEL" ]; then
    echo "Missing model $MODEL." >&2
    echo "Download one with: bin/whisper-server --help  (or see whisper.cpp/models)" >&2
    exit 1
fi

export DYLD_LIBRARY_PATH="$PWD/bin:${DYLD_LIBRARY_PATH:-}"

# The prompt belongs to the caller (WorkDive sends it as a `prompt` form
# field), so a curl smoke test gets the same simplified-character behaviour.
exec "$BIN" \
    --model "$MODEL" \
    --host 127.0.0.1 \
    --port "$PORT" \
    --inference-path /v1/audio/transcriptions \
    --language "$LANG_CODE"
