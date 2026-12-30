# Local speech-to-text for WorkDive

WorkDive's voice input needs a transcriber behind `routing.speech`. This
launcher runs [whisper.cpp](https://github.com/ggerganov/whisper.cpp) on
loopback and exposes the OpenAI `/v1/audio/transcriptions` contract, so
WorkDive needs no cloud provider and no API key. Audio never leaves the
machine.

## Why not the system Speech framework

macOS gates `SFSpeechRecognizer` behind a Speech Recognition grant that only
a signed, user-launched app can obtain — and on macOS 26 the recognizer
assets were absent entirely, so `authorizationStatus()` stayed `0`
(`notDetermined`) no matter how the helper was launched. whisper.cpp needs no
such permission, runs offline, and is the path this tool takes.

## Start it

```sh
tools/stt/start.sh            # 127.0.0.1:18180
PORT=18190 tools/stt/start.sh # another port

# Bundled desktop build: whisper.cpp launcher (manual model download)
tools/stt/whisper.sh          # 127.0.0.1:18180, model in ~/.config/workdive/models
```

`tools/stt/whisper.sh` is what `scripts/build-dmg.sh` puts inside `WorkDive.app`:
when `~/.config/workdive/models/ggml-medium-q5_0.bin` is missing it **refuses to
start** and tells you to download the 539 MB model from the settings window
(which runs it with `WORKDIVE_STT_DOWNLOAD=1`). Whisper is never fetched
automatically. The download prefers ModelScope (魔搭, domestic CDN) and falls
back to `hf-mirror.com` / `huggingface.co`; it pulls the GGUF with four
parallel HTTP Range connections (one CDN connection is throttled), checks its
SHA-256 and resumes any partial `.part` file instead of starting over (`WORKDIVE_STT_CONNS=1`
disables the parallel fetch). Override the model with `STT_MODEL=ggml-small-q5_1.bin`
or point `WORKDIVE_STT_URL` at a mirror.

`tools/stt/sensevoice.sh` is the other bundled launcher. The app never starts
it as a server: recognition runs in-process through sherpa-onnx
(`src/models/speech/local.rs`). This script only ensures the 228 MB int8 ONNX
checkpoint is on disk, and the app calls it automatically with
`WORKDIVE_STT_DOWNLOAD=1` the first time a `sensevoice` route is bound; it can
also be run by hand. It fetches the sherpa-onnx int8 export of
`FunAudioLLM/SenseVoiceSmall` (one 228 MB graph + `tokens.txt`, no Python, no
virtualenv) into `~/.config/workdive/models/sense-voice/`, checksum-verified
and resumable, then runs offline.

`bin/whisper-server` is not committed. Build it once:

```sh
git clone --depth 1 https://github.com/ggerganov/whisper.cpp /tmp/whisper.cpp
cmake -B /tmp/whisper.cpp/build -S /tmp/whisper.cpp \
      -DCMAKE_BUILD_TYPE=Release -DWHISPER_BUILD_TESTS=OFF -DGGML_METAL=ON
cmake --build /tmp/whisper.cpp/build -j8
cp /tmp/whisper.cpp/build/bin/whisper-server /tmp/whisper.cpp/build/bin/lib*.dylib tools/stt/bin/
```

The default model is an existing `ggml-base-q5_1.bin`; override with
`MODEL=/path/to/model.bin`. Larger models (`small`, `medium`) transcribe
Chinese noticeably better — `base` sometimes emits traditional characters.

## Point WorkDive at it

```toml
# ~/.config/workdive/workdive.toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18180/v1"
model = "whisper-1"
# Style + vocabulary hint, forwarded as the whisper `prompt` form field.
prompt = "以下是普通话的句子，使用简体中文，注意常见词：纪要、截图、文件夹、备忘录、计算器、浏览器、窗口。"

[routing]
speech = "local-stt"
```

`model = "whisper-1"` keeps WorkDive on the non-streaming upload path, which
is all this server implements. `prompt` is optional: absent for cloud
OpenAI-compatible endpoints that reject unknown fields, present for whisper.
It is the single biggest lever on Chinese quality — see the benchmark below. Then run `workdive run` and speak: the pill
echoes the recognised text while listening and submits it as a command when
you stop talking.

Verify end to end without speaking:

```sh
say -v Tingting -o /tmp/p.aiff "帮我打开计算器"
ffmpeg -y -loglevel error -i /tmp/p.aiff -ar 16000 -ac 1 -c:a pcm_s16le /tmp/p.wav
curl -s -F file=@/tmp/p.wav -F model=whisper-1 \
     http://127.0.0.1:18180/v1/audio/transcriptions
# {"text":"帮我打开计算器\n"}
```

## Options

| Variable | Default | Meaning |
| --- | --- | --- |
| `PORT` | `18180` | Loopback port |
| `MODEL` | Opensky's `ggml-base-q5_1.bin` | Whisper model |
| `LANG_CODE` | `zh` | Recognition language |

`--inference-path` maps `/v1/audio/transcriptions` onto whisper.cpp's
`/inference` handler, which is why the OpenAI-shaped URL works.

## Accuracy: measured on this machine

Nine Mandarin plus one code-mixed clip, `say -v Tingting` (clean, fast
dictation), scored by character error rate after punctuation/half-width
normalisation. Same machine, same WAVs, Metal-enabled whisper.cpp:

| Config | CER | exact | avg latency |
| --- | --- | --- | --- |
| `base-q5_1` (old default) | 25.2% | 1/9 | 0.21 s |
| `small-q5_1` | 9.5% | 4/9 | 0.51 s |
| `small-q5_1` + prompt | 3.5% | 6/9 | 0.55 s |
| `medium-q5_0` + prompt | **0.5%** | **8/9** | 1.60 s |
| `large-v3-turbo-q5_0` | 4.0% | 5/9 | 2.25 s |
| SenseVoice-Small (int8, own frontend) | 3.3% | 7/9 | 0.84 s |

What the failures looked like with `base`: every line came back in
traditional characters (`幫我打開計算器`), and nouns drifted
(`拖→脱`, `截图→接图`, `文件夹→文件加`). Whisper's `prompt` fixes the
character set for free; `medium` fixes the nouns.

Downloads prefer ModelScope (魔搭, domestic CDN) and fall back to `hf-mirror.com`
/ `huggingface.co`:

```sh
curl -L -o tools/stt/models/ggml-medium-q5_0.bin \
  https://www.modelscope.cn/models/cjc1887415157/whisper.cpp/resolve/master/ggml-medium-q5_0.bin
curl -L -o tools/stt/models/ggml-medium-q5_0.bin \
  https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-medium-q5_0.bin
```

## Alternative: SenseVoice (better Chinese, faster)

[FunAudioLLM/SenseVoice](https://github.com/FunAudioLLM/SenseVoice) is a
non-autoregressive Chinese/Cantonese-focused recogniser; upstream benchmarks
put its Chinese CER at roughly half of Whisper-large-v3. Measured here on the
same clips, `funasr-server` answered **9/9 exactly in ~0.2 s per clip** — both
more accurate and ~8x faster than whisper-medium.

`workdive run` now starts this launcher itself whenever `routing.speech`
points at a loopback endpoint nothing is listening on, and stops it again on
exit. Launching the app is enough; start the script by hand only to run the
server independently (or to watch its log in the foreground).

Local, via the packaged OpenAI-compatible server:

```sh
python3 -m venv "$PWD/.workbuddy-data/stt-venv"
"$PWD/.workbuddy-data/stt-venv/bin/pip" install "funasr==1.4.14" \
    fastapi uvicorn python-multipart soundfile kaldi-native-fbank torch
tools/stt/sensevoice.sh            # 127.0.0.1:18190
```

Then:

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"
```

The `model` field is the **server's** model name (`sensevoice`,
`paraformer`, `fun-asr-nano`), not a hub id — sending
`FunAudioLLM/SenseVoiceSmall` is rejected with the list of valid names.

`kaldi-native-fbank` (or a matching `torchaudio`) is required: without a
feature-extraction backend every request fails with HTTP 500.

Cloud, zero setup — SiliconFlow serves the same model behind the same
contract, free with a verified account:

```toml
[providers.stt-cloud]
kind = "openai-transcribe"
endpoint = "https://api.siliconflow.cn/v1"
model = "FunAudioLLM/SenseVoiceSmall"
api_key_env = "SILICONFLOW_API_KEY"
```

Either way WorkDive only needs `routing.speech` to name the profile, and the
`prompt` field is unnecessary: SenseVoice answers in simplified Chinese by
itself and adds its own punctuation.
