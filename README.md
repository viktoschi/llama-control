# Llama Control

**A native Windows app for running local LLMs with llama.cpp, with memory planning, automatic model switching and one
endpoint for all your models.** It also runs ComfyUI for images and videos and audio.cpp for speech and music. Written in Rust
(egui). No browser UI.

[Deutsche Fassung](README.de.md) · [Download](https://github.com/viktoschi/llama-control/releases/latest) · [MITNC-1.0 license](LICENSE)

![Model view with memory plan](docs/models.png)

> The user interface is currently in German.

## What it does

- **Tells you whether a model fits before you start it.** Reads the GGUF header and shows how weights, experts, KV cache,
  vision part and buffers will fill GPU and RAM. After each start it measures the real values and plans with those next time.
  It also warns you when Windows could run out of committed memory (RAM plus page file), which makes other programs crash.
- **Loads the right model on demand.** Programs talk to one OpenAI-compatible endpoint. If they ask for a model that is not
  loaded, Llama Control switches to it. Running answers are finished first.
- **Frees your GPU when you are done.** Unused models are unloaded after a time you choose (30 minutes by default). A switch
  turns automatic loading off, for example when other programs need the GPU.
- **Runs search models next to the chat model.** Embedding and reranking models are found automatically, run on the CPU and start
  with the first request to `/v1/embeddings` or `/v1/rerank`, so the GPU stays free for the language model.
- **Finds and downloads models.** Search Hugging Face for GGUF models and see for each version whether it fits your GPU before you
  download it. Downloads can be paused and continue after a lost connection, standby or a restart.
- **Compares profiles.** Loads each profile of a model in turn and measures reading and writing speed, GPU and RAM. If you like, each one
  also has to solve twelve small jobs with tools, such as planning a meeting or finding a mistake in a delivery. Files, calendar and
  contacts for these jobs are made up and exist only in memory.
- **Faster answers with MTP or DFlash2.** Several words are guessed ahead and checked in one step, without changing the quality of the
  answer. MTP is built into some models. For DFlash2, put the draft GGUF into the folder of its model (the file name must contain
  `dflash`). Llama Control checks that both belong together and then uses it by default. Needs llama.cpp b13382 or newer.
- **Quick chat from any program.** A hotkey opens a small chat window with the loaded model. Off by default, and full-screen programs
  keep the key.
- **Works with Claude Code and Codex.** Ready-made lines connect them to your local model without touching your account settings.
- **Combines local and cloud models.** It manages a local [LiteLLM](https://github.com/BerriAI/litellm) proxy, so tools such as
  OpenCode see local models, cloud providers and image models in one list. Everything is set up with forms, not config files.
- **Shows what you use.** Requests and tokens per day and model. Only numbers are stored, never your conversations.
- **Starter models.** No model yet? Download MiniCPM5 1B (0.7 GB) or 2B (1.6 GB) with one click.
- **Optional agent mode in the chat.** The model can read and write files in one working folder. Leaving it or running commands
  needs a second, explicit checkbox. Off by default, and the chat asks before each call.
- **Optional images in the chat.** Ask your text model for a picture; ComfyUI paints it and it shows up in the chat.
- **Optional web search in the chat.** One switch adds Exa search to the browser chat, no account or setup needed. Off by default,
  because search queries leave your PC.
- **Chat extras per profile.** A profile can turn web search, images and agent mode off, for example one that only programs use.
  It then never has to sleep to make room for a picture.
- **Generates images** through ComfyUI. The language model is unloaded first and ComfyUI is started when needed.
- **Templates for videos, images, music and 3D.** Browse the workflows that ship with ComfyUI, see what fits your PC, download the
  missing models into the right folders and open the template in the browser.
- **Speech, transcription, singing and music** through [audio.cpp](https://github.com/0xShug0/audio.cpp). One tab lists models by purpose,
  each with a button to download, load or unload it. Pick a voice and listen to it; programs that don't name one get the same voice.
  Use the models in its web page or with the OpenAI endpoints for speech and transcription (WAV files). TinyASR is tiny and runs
  without a GPU; it does not detect the language, so if a program names none, the proxy fills in the Windows language or the
  first language of the pack.
- **One GPU for everything.** Language model, ComfyUI and audio.cpp make room for each other. Work that has started is finished first.
- **Installs and updates llama.cpp, LiteLLM, ComfyUI, audio.cpp and itself** with one click.
- **Can be controlled by AI agents** through a built-in MCP server.

![ComfyUI templates with the size of their models](docs/templates.png)

![Models for speech, transcription and music](docs/audio.png)

![Usage per day and model](docs/usage.png)

<sub>The screenshots show example data.</sub>

## Requirements

- Windows 10 or 11
- An NVIDIA GPU (memory planning reads NVML; updates fetch the CUDA build of llama.cpp)
- Disk space: about 1 GB for llama.cpp, 1 GB for LiteLLM, 14 GB for ComfyUI, 2 GB for audio.cpp, plus your models

## Getting started

1. Download the zip from the [latest release](https://github.com/viktoschi/llama-control/releases/latest) and unpack it into
   its own folder. Everything the app installs goes below this folder unless you choose another one.
2. Start `LlamaControl.exe`. Windows may warn about an unknown publisher, because the exe is not signed. A SHA-256 file is
   included with every release.
3. Follow the setup:

| Step | What happens |
|---|---|
| llama.cpp | Downloads the build that fits your GPU driver, including the CUDA runtime (Vulkan without an NVIDIA GPU) |
| Models | Put GGUF files into the `modelle` folder or pick your own, then search. Image and embedding files are skipped |
| LiteLLM, optional | Installs the recommended version with its own Python. Nothing needs to be installed beforehand |
| ComfyUI, optional | Downloads the portable build for NVIDIA cards, or uses one you already have |
| audio.cpp, optional | Downloads the build that fits your GPU driver (Vulkan without an NVIDIA GPU) |

Startup options for ComfyUI, including a separate folder for all image models, are in the **Startoptionen** tab. Every GitHub download is checked against its SHA-256 checksum. Each step also accepts an existing installation.

New to local models? Info icons explain every setting in plain language with a recommendation, and each tab has a short
introduction. The **?** button in the header turns this help off and on. Once a model is running, **Im Browser chatten** opens
the chat page that comes with llama.cpp.

Closing the window keeps the app running in the notification area. Right-click the icon to quit.

### Updates

The app looks for new versions of llama.cpp, LiteLLM, ComfyUI, audio.cpp and itself at startup and once a day. It installs only when
you click.

- **Llama Control** downloads its new release, checks the SHA-256 checksum, replaces its exe and restarts. A running model (with
  its profile), LiteLLM and ComfyUI are started again.
- **llama.cpp:** the previous build is kept. If the new one does not start, it comes back on its own, and **Zurück zu b…** ("back
  to b…") switches to it at any time. Older downloads are removed.
- **LiteLLM** versions are recommended after 7 days on PyPI. If a new version does not start, the previous one is restored with
  all its packages, and the failed one is not recommended again. After each update the venv is checked for unknown `.pth` files,
  the way the compromised releases of March 2026 spread. If one is found, LiteLLM stays off.
  A switch lets LiteLLM start only when a program connects. That saves about 450 MB; the first request then takes some 15 seconds longer.

## Endpoints

All servers listen on `127.0.0.1` only.

| Port | Purpose |
|---|---|
| 4000 | LiteLLM: all local, cloud and image models |
| 8098 | Gateway: OpenAI-compatible, loads the requested local model (`/v1/models`, `/v1/chat/completions`, `/v1/images/generations`, `/v1/audio/speech`, `/v1/audio/transcriptions`). Also speaks the Claude (`/v1/messages`) and Responses (`/v1/responses`) formats |
| 8097 | audio.cpp: its web page and all of its endpoints |
| 8099 | Control API: `/status`, `/modelle`, `/start`, `/wechsel` (switch), `/stopp`, `/neustart`, `/auto_laden` |
| 8080 | llama-server itself (port set per profile) |

```
your tool ─► LiteLLM :4000 ─┬─► cloud providers
                            └─► gateway :8098 ─┬─► llama-server (loads the model)
                                               ├─► ComfyUI (images)
                                               └─► audio.cpp (speech, transcription)
```

**Speech arrives while it is being computed.** With `"stream": true, "stream_format": "audio", "response_format": "pcm"`,
`/v1/audio/speech` sends raw audio piece by piece; Pocket TTS and Supertonic can do this, for example. A program that can speak by
itself if need be adds the header `X-Only-On-Free-GPU: 1`. Then nothing is unloaded for it, and it never has to wait: if the model is
not loaded yet, it gets a 503 right away, and the model loads in the background, provided it fits next to everything else and no other
program keeps the GPU busy.

**Websites are kept out.** Browsers let any website send requests to your own PC. The gateway and the control API refuse them and
accept only pages served from this PC. llama-server accepts only its own chat page; to let another web front end talk to it directly,
add `--cors-origins http://…` to the extra arguments of the profile.

### Claude Code, Codex and other tools

**Einstellungen → Programme anschließen** ("connect programs") gives you lines to paste into PowerShell. They apply to that one window
(Claude Code) or to a separate profile (Codex), so your normal setup stays as it is. Use a profile with at least 32K context, better
64K. If a tool asks for a reasoning effort the model does not know, the gateway picks the closest one that works. Everything else can
use `http://127.0.0.1:8098/v1` with any API key.

### MCP server

```
claude mcp add --scope user llama-control -- "C:\path\to\LlamaControl.exe" --mcp
```

Tools cover status, models, memory plan, profiles, start, switch, stop, logs and a test prompt.

## Privacy

- Everything runs on your PC. The app connects to the internet only to check GitHub and PyPI for updates, to download what you install,
  to look up models on Hugging Face when you ask it to, and to reach the cloud providers you add.
- API keys stay in `litellm\.env` or in your Windows user variables.
- The usage file contains model names and counts, no text. The log (`logs\llama-control.log`) contains no conversations either, and
  quick chats are never saved.

## Building

```
bauen.cmd          release build, copies the exe next to the sources
bauen.cmd debug
cargo test
```

The code and its comments are in German. [README.de.md](README.de.md) describes the modules and the design rules.
Every push to `main` builds and tests on GitHub Actions and publishes a new release.
