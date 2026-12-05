<p align="center">
  <img src="docs/assets/hero-banner-en.png" alt="Home Mate · XiaoRui (小瑞) — Pure-Rust Edge Voice Brain, Multi-Gateway Ecosystem & Master Family Agent" width="100%" />
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md"><strong>简体中文</strong></a> · <a href="https://harness.fan"><strong>Official Website (harness.fan)</strong></a>
</p>

<p align="center">
  <a href="https://harness.fan"><img src="https://img.shields.io/badge/Website-harness.fan-1f6b45?style=flat-square" alt="Website" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-2e7d4f?style=flat-square" alt="AGPL-3.0" /></a>
  <a href="LICENSE-PROTOCOL-APACHE-2.0"><img src="https://img.shields.io/badge/Protocol_v2_Spec-Apache--2.0-245a8d?style=flat-square" alt="Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/Core-Pure_Rust_%2B_Vue_3_(v0.6.0)-175536?style=flat-square" alt="Pure Rust + Vue 3 v0.6.0" />
  <img src="https://img.shields.io/badge/Gateways-Linux_(Dot2%2FLX06)_%7C_ESP32--S3_(3.5%22%2FCube%2FHeadless)_%7C_Android_(Pet%2FPanel%2FDisplay)-364239?style=flat-square" alt="Supported Gateways" />
</p>

---

## What is Home Mate (XiaoRui / 小瑞)?

**Home Mate (小瑞)** is the next-generation evolution of [rui (小瑞)](https://github.com/yes999zc/rui), rewritten from scratch in **pure Rust** with a three-layer sovereign household architecture:

1. **On-Speaker Sovereign Edge Brain (`hm-core`) — Or NAS Docker Multi-Room Hub**
   - Unlike first-generation `rui`, Home Mate compresses the voice runtime (`hm-core` + Vue 3 Web Console `:8930` + `hm-gateway` + `hm-kws` Zipformer & Silero VAD) to run **100% directly inside ARM64 smart speakers** (Echo Dot 2 & 256 MB Xiaomi LX06) — with zero external streaming server required.
   - The exact same `hm-core` also runs in **Full Docker mode on a NAS / home server** (`linux/amd64` & `linux/arm64`), hosting **128 MB LX06 thin gateways**, **ESP32-S3 smart-display & voice terminals**, and **Android phones, tablets, smart displays, Phicomm R1 speakers, and 86 wall panels** simultaneously — or directly on unrooted Android devices via the standalone **`companion/android-core/`** APK (`libhmcore.so`, see [`docs/android-standalone-core.md`](docs/android-standalone-core.md)).
2. **Master Brain / Family Agent Orchestration (`brain.delegate / status / steer / cancel`)**
   - The edge speaker handles low-latency wake, instant Q&A, music/stories/reminders, and closed-loop Home Assistant control with mandatory post-action readback.
   - Complex long-horizon tasks, cross-tool research, briefings, and fleet diagnostics (`skills/home-mate-fleet`) are **delegated asynchronously to a Household Master Brain Agent** (Hermes / OpenAI-compatible Agent gateway) — never blocking everyday voice turns, with spoken callbacks back to the initiating room.
3. **Edge Brain + Multi-Gateway Strict Isolation (`Northbound Protocol v2`)**
   - A single `hm-core` concurrently manages multiple heterogeneous gateways (Echo Dot 2, LX06 256 MB / 128 MB, ESP32-S3 terminals, and multiple Android devices) with:
     - **Per-device isolated sessions**, retreat context archiving (`退下`), and unified current + archived conversation clear (`DELETE /api/v0/devices/{id}/conversation`);
     - **Per-hardware-family KWS sensitivity isolation** (Dot2 `0.32 / 2.50`, LX06 `0.20 / 2.50`, Android `0.22 / 3.00`, native ESP32-S3 WakeNet9 keyword admission & ASR slicing, with explicit per-device overrides winning — zero cross-family clobbering);
     - **Oneshot `wake_dur_ms` command slicing**, wake-ack tail bridging, millisecond local-exit interruption, and Bearer Token + opt-in private-LAN exemption (`lan_gateway_exempt`) security boundaries.
     - **Latest `v0.6.0` Ecosystem Release — Keyword Classes & Honest Per-Device EQ, Media-Period Wake Slice, Sidecar VAD Alignment, Phicomm R1 Voice Front-End & NEW Standalone Companion Core**:
       - **Keyword classes & self-hear evidence (`hm-core v0.6.0`)**: the `Keyword` frame carries a keyword class (wake / shortcut / retreat) with intent-tagged KWS deploys; playback-period self-heard wakes are vetoed on recorded trigger-audio evidence; `assistant_state` is pushed after every keyword; `/mode` exposes the applied `kws_gain`.
       - **Honest per-device audio EQ (`hm-core v0.6.0`, contract v0.35)**: EQ curves move from one-per-core to one-per-device, with device-declared defaults pushed at boot and every change recorded in `config_history`; with no EQ-capable device the save answers `saved_not_applied` + `reason: "no_eq_capable_device"` — the console no longer reports a placebo `applied`.
       - **Media-period wake slice & `wake_unheard` (`hm-core v0.6.0`)**: an optional per-device slice (default OFF) lets a wake during music keep the music playing (gateway-side duck) with the room light as the ack and a bounded silent close; `wake_unheard` answers a keyword window that closed without hearing anything with one short local cue (default ON). Story auto-advance persists position across restarts, and takeover pause windows auto-resume on a clean close (explicit pause / `退下` never auto-resume).
       - **Linux Gateway `v0.3.0`**: sidecar VAD block alignment (each 80 ms block carries one causal `vad_speech` verdict — speech edges can no longer skew with sidecar timing) + a media-only duck gain (`media_duck_db`: voice stays bit-exact, only the media path attenuates) + the LX06 360° ring wake fix with a soft-limited `--kws-gain` (`2.5` on LX06; Dot2 stays `1.0`, a bit-exact passthrough).
       - **Android Gateway `v2.6.0`**: per-class keyword handling (shortcut words forward without opening a wake window), the retreat self-hear guard, block-aligned gateway Silero VAD (`gateway_vad` capability), honest Core `audio_eq` application with a truthful receipt, and a stable provisioned device id (`provision_r1.py --device-id`) for the Phicomm R1.
       - **NEW Standalone Companion Core (`companion/android-core/`, AGPL-3.0-only)**: one companion APK (`libhmcore.so` + Web Console assets) turns an unrooted **Phicomm R1 speaker, spare Android phone, tablet, or 86 wall panel** into a self-contained all-in-one Home Mate node — `hm-core` + the Android gateway on loopback `:8932` + Web Console `:8930`, with **zero NAS or Docker required** (see **Track F** and [`docs/android-standalone-core.md`](docs/android-standalone-core.md)).

> [!IMPORTANT]
> **Hardware Research Disclaimer & Custom Speaker Roadmap**
> 1. **For Research & Personal Experimentation Only**: Adaptation of third-party commercial speakers (**Xiaomi AI Speaker Pro `LX06`** and **Amazon Echo Dot 2 `RS03QR`**) in this project is provided **strictly for edge-AI architectural research, acoustic arbitration validation, and personal non-commercial experimentation**. All trademarks belong to their respective owners. This project is not affiliated with Xiaomi or Amazon and **does not sell modified third-party brand-name speakers**.
> 2. **First-Party Custom Speaker Under Active Development**: We are actively engineering a **dedicated custom Home Mate (小瑞) smart speaker hardware platform** featuring an open far-field microphone array, tuned acoustic enclosure, and native sovereign Rust firmware out of the box—requiring zero third-party unlock steps.

---

## Supported Device List & Unified 4-Repository Ecosystem (机型支持列表)

<p align="center">
  <img src="docs/assets/architecture-v3-en-light.png" alt="Home Mate Edge Brain, Multi-Gateway Isolation & Master Family Agent Architecture" width="100%" />
</p>

We now maintain and publish the complete **4-repository Home Mate ecosystem**:

| Repository | Latest | Role & Highlights | License |
| :--- | :--- | :--- | :--- |
| **[yes999zc/home-mate](https://github.com/yes999zc/home-mate)** *(this repo)* | [`v0.6.0`](https://github.com/yes999zc/home-mate/releases/tag/v0.6.0) | **Core Edge Brain & Console**: `hm-core` (Full Docker with Silero VAD & `--slim` speaker build), keyword classes with self-hear evidence, honest per-device audio EQ (contract v0.35), media-period wake slice & `wake_unheard` cue, `DisplayImage` screen-cast API & Console card, ESP32 WakeNet9 keyword admission, Master Brain delegation, Multi-Gateway isolation, the standalone `companion/android-core/` APK, `hm-release` Ed25519 OTA, Vue 3 Console (`web/`), and Northbound v2 protocol contract. | `AGPL-3.0` (`Apache-2.0` Protocol v2 Spec) |
| **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)** *(Unified Linux Gateway)* | [`v0.3.0`](https://github.com/yes999zc/home-mate-gateway-linux/releases/tag/v0.3.0) | **Unified Linux Smart Speaker Gateway**: Feature-gated Rust gateway for **Echo Dot 2 (`board-dot2`)** and **Xiaomi LX06 (`board-lx06`, 256 MB on-speaker / 128 MB thin)** with Issue #13 music-playback wake & exit hardening, STFT-ERB RES full-duplex S2S, sidecar VAD block alignment, media-only duck (`media_duck_db`), and the LX06 360° ring wake fix (`--kws-gain`). | `AGPL-3.0` |
| **[yes999zc/home-mate-gateway-esp32](https://github.com/yes999zc/home-mate-gateway-esp32)** *(NEW ESP32-S3 Gateway)* | [`v0.1.1`](https://github.com/yes999zc/home-mate-gateway-esp32/releases/tag/v0.1.1) | **Clean ESP-IDF 6.1 Multi-Board Gateway**: Connects **CHD 3.5" Paper-and-Ink Desktop Terminal** (Full-Duplex S2S + hardware-ref ES7210 AEC + 0°/180° rotation + `DisplayImage`), **Xingzhi Cube 1.54"** (240×240 + `DisplayImage`), and **Headless ESP32-S3** (zero LVGL) natively to `hm-core v0.6.0+` over UDP `:8933` & TCP `:8932`. | `AGPL-3.0` (`Apache-2.0` Protocol Codec) |
| **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android)** *(Universal Android Gateway)* | [`v2.6.0`](https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.6.0) | **One adaptive zero-dependency APK** (Android 5–16) for smart displays, 4-inch 86 wall panels (1:1), tablets, phones & spare phones — with offline KWS, Full-Duplex S2S echo gate, GitHub Releases auto-update, the **Xiao Rui (小瑞) Pixel Desktop Pet** (voice orb ↔ pixel mascot, StandBy mode & floating edge-peek overlay), native **Phicomm R1 support (`device/r1/`)**, and the `v2.6.0` voice front-end: per-class keyword handling, the retreat self-hear guard, Silero VAD with the `gateway_vad` capability, hardware AEC measurement tooling, honest Core `audio_eq` application, and a stable provisioned device id (`provision_r1.py --device-id`) for the Phicomm R1. | `AGPL-3.0` |

<p align="center">
  <img src="docs/assets/xiaorui-showcase.png" alt="Xiao Rui (小瑞) 48x48 Pixel Desktop Pet — Android v2.5.0 (8 States)" width="82%" />
  <br />
  <em>Official <strong>Xiao Rui (小瑞)</strong> 48×48 Pixel Desktop Pet released in <a href="https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.5.0">Android Gateway v2.5.0</a> (Voice Stage, OLED StandBy &amp; Floating Edge-Peek Overlay).</em>
</p>

> **Migration Note**: Legacy single-board repositories (`home-mate-gateway-dot2` and `home-mate-gateway-lx06`) have been unified into **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**. All new Linux speaker deployments and AI agent scripts should target `home-mate-gateway-linux`.

Every supported device class — **Amazon Echo Dot 2**, **Xiaomi LX06 (256 MB / 128 MB)**, **ESP32-S3 (CHD 3.5" / CubeBox 1.54" / Headless)**, **Android (smart displays / 86 wall panels / tablets / phones)**, **Phicomm R1 (standalone all-in-one)**, and **spare-phone / tablet standalone nodes** — has a dedicated install track; the **Quick Matrix** in the next section doubles as the complete per-device support list.

---

## Quickstart by Device

- **NAS / Docker Hub**: see [NAS / Server Full Docker Hub](#nas--server-full-docker-hub-esp32-s3-128-mb-lx06--android-clients) below.
- **Phicomm R1 / Spare Android (Zero NAS)**: see [Track F](#track-f-phicomm-r1--android-standalone-core-companionandroid-core--zero-nas-all-in-one-node) below.
- **Xiaomi LX06 & Echo Dot 2**: see `home-mate-gateway-linux` README.
- **Android Phone / Tablet / 86 Panel**: see `home-mate-gateway-android` README.
- **ESP32-S3 Displays & Headless**: see `home-mate-gateway-esp32` README.

---

##  NAS / Docker Full Core (Multi-Gateway Hub for ESP32-S3, 128 MB LX06 & Android)

Deploy **Full `hm-core v0.6.0`** (with **pre-bundled Silero VAD v4** + Vue 3 Console + `DisplayImage` push UI + honest per-device audio EQ) on Synology, fnOS, UGREEN, Unraid, Raspberry Pi, Linux, or macOS. With `HM_GATEWAY_ALLOW_LAN=1`, it hosts multiple ESP32-S3 terminals, Android terminals, and 128 MB LX06 thin gateways concurrently while keeping every device's sessions, audio streams, and KWS thresholds strictly isolated.

```bash
# On Linux NAS/servers, create ./data writable by container UID 1000:1001
# and use --network host so UDP :8933 discovery & real LAN IPs work natively:
mkdir -p ./data && sudo chown -R 1000:1001 ./data
docker run -d \
  --name home-mate-core \
  --restart unless-stopped \
  --network host \
  -e TZ=UTC \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$(pwd)/data:/data" \
  ghcr.io/yes999zc/home-mate:latest
```
*(On macOS Docker Desktop, replace `--network host` with `-p 8930:8930 -p 8932:8932 -p 8933:8933/udp`. Or download `docker-compose.yml` and run `docker compose up -d` — it pulls `ghcr.io/yes999zc/home-mate:latest` directly with zero compiling! Always pair a household admin token immediately on first login at `http://<NAS_IP>:8930`.)*

#### Let an AI Coding Agent Deploy NAS Docker Full Core + Master Brain
```text
Help me deploy Home Mate Full Docker `hm-core` on my LAN NAS/server at 192.168.1.10 from https://github.com/yes999zc/home-mate:
1. Start the standard FULL `hm-core` image (NEVER `--slim`) with `HM_GATEWAY_ALLOW_LAN=1`, persistent volume `./data:/data`, and ports 8930/tcp (Web Console), 8932/tcp (Northbound v2 Gateways), and 8933/udp (LAN Auto-Discovery).
2. Verify `http://192.168.1.10:8930/` returns HTTP 200 and `/api/v0/status` reports healthy vault & DB.
3. Immediately pair a household admin Bearer token via `/api/v0/auth/provision` (save to `~/.home-mate/nas.token`, chmod 600) so the NAS is never left unauthenticated on LAN; guide me on configuring LLM/ASR/TTS, optional Master Family Agent (`master_brain`), and optional `lan_gateway_exempt` for trusted LAN devices.
4. Safety: never expose the Core to the public internet, never commit real tokens or IPs to Git, and never reuse one speaker's acoustic calibration on another unit.
```

---

---

## Track F: Phicomm R1 / Android Standalone Core (`companion/android-core/`) — Zero-NAS All-in-One Node

No NAS, no Docker, no speaker unlocking: the **Standalone Companion Core** APK packages a slim Android NDK build of `hm-core` (`libhmcore.so`) plus the Web Console static assets, turning an unrooted **Phicomm R1 smart speaker, spare Android phone, tablet, or 4-inch 86 wall panel** into a self-contained all-in-one Home Mate node — `hm-core` + the Android gateway talking over loopback `127.0.0.1:8932`, Web Console on `:8930` (see [`docs/android-standalone-core.md`](docs/android-standalone-core.md) / [中文文档](docs/android-standalone-core.zh-CN.md)):

1. **Choose Your Companion APK** (built from this repo via `./tools/build_android_core_apk.sh`):
   - **`universal` (armeabi-v7a + arm64-v8a)** — dual-ABI build for any spare Android device.
   - **`armeabi-v7a`** — compact build sized for the 32-bit Phicomm R1 (RK3229, 512 MB RAM); the bundled `phicomm-r1.env` profile auto-applies real low-RAM tuning (small SQLite cache/no mmap, 2 Tokio workers), auto-detected via `HM_PROFILE` and visible in `/api/v0/status`.
2. **1-Second ADB + Pure-HTTP `BootInstaller` One-Click Provisioning (Recommended)**: double-click `tools/install_r1_macos.command` (macOS) / `tools/install_r1_windows.bat` (Windows) in **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android)**, or run `tools/provision_r1.py`:
   - **1 second of ADB, zero large `adb push`**: pushes a ~25 KB `hm-dl.dex` bootstrapper, disconnects ADB immediately on HTTP `phase=hello`, and performs resumable LAN HTTP APK download, SHA-256 verification, detached on-device `pm install -r`, launch, and verification with zero further ADB traffic.
   - **Future upgrades over Web-OTA (zero ADB)**: upload new gateway APKs directly from `http://<R1_IP>:8930/` for autonomous download, verification, self-install, and reboot recovery (`OtaUpgradeManager` includes loopback `adbd` self-heal retry).
   - **Stable device id & loopback lock**: `--device-id r1-study` persists across reinstalls; the companion defaults to `HM_GATEWAY_BIND=127.0.0.1:8932`, `HM_GATEWAY_ALLOW_LAN=0`, and `HM_GATEWAY_LOCK_LOOPBACK=1` (opt out explicitly via **Allow LAN gateways** in the console).
3. **Configure & Boot Auto-Start**: open `http://<R1_IP>:8930/` to configure ASR / LLM / TTS; `CoreHostService` + `CoreBootReceiver` supervise `libhmcore.so` automatically on reboot, and `rustls` + `webpki-roots` keep modern TLS working on Android 5.1.

#### Let an AI Coding Agent Deploy the R1 Standalone Companion
```text
Help me deploy the Home Mate Standalone Companion Core onto my Phicomm R1 speaker:
[Replace the example values below with your own]
- R1 LAN IP: 192.168.1.60 (stock firmware, NOT rooted, ADB over Wi-Fi enabled in R1 settings)
- adb: must be on PATH (`adb version` works); computer and R1 on the same LAN
- APK files: core companion APK (companion/android-core, armeabi-v7a, built via `./tools/build_android_core_apk.sh --abi armeabi-v7a`) + Android gateway APK (`home-mate-gateway-android` Release v2.6.0 `universal`)
- Desired device id & room: r1-study / "Study"
- Mode: standalone all-in-one — gateway paired to the on-device Core over loopback 127.0.0.1:8932

Follow this exact end-to-end checklist safely:
1. Preflight: verify both local APKs against `SHA256SUMS.txt`. NEVER flash, unlock, or root the speaker, and NEVER run foreground `adb install -r` or large `adb push` against stock R1 `adbd` (single-threaded `adbd` stalls or kills child processes on disconnect).
2. Provision with the shipped 1-sec ADB + pure-HTTP BootInstaller: run `python3 ../home-mate-gateway-android/tools/provision_r1.py --ip 192.168.1.60 --device-id r1-study --core-host 127.0.0.1 --room "Study" --core-apk <CORE_APK> --apk <GATEWAY_APK>` (or guide me to double-click `tools/install_r1_macos.command` / `tools/install_r1_windows.bat`). The installer disconnects ADB immediately after `hm-dl.dex` HTTP hello and completes transfer, SHA-256 verification, detached install, and startup checks over pure LAN HTTP; add `--uninstall-on-sig-mismatch` if replacing an older differently-signed build.
3. Verify status & clean ADB state: confirm exit code 0 and `adb devices` has no lingering R1 session (so Web-OTA is never blocked); check `curl http://192.168.1.60:8930/api/v0/status` reports `"profile":"phicomm-r1"`, gateway connected on `127.0.0.1:8932`, and device id `r1-study`.
4. Guide me through first-time config at `http://192.168.1.60:8930` (ASR/LLM/TTS, optional S2S full-duplex, Home Assistant), pair a household admin token (saved outside Git, chmod 600), and note that future gateway upgrades run over Web-OTA from the console with zero ADB.
5. Safety rules: never disable `HM_GATEWAY_LOCK_LOOPBACK=1` or enable Allow-LAN gateways unless I explicitly ask; never commit real IPs, tokens, or keystores to Git; never copy acoustic calibration between different R1 units.
```

---

---

## First-Time Console Setup: LLM, ASR, TTS, S2S Full-Duplex & Wake Word

After your speaker or NAS Core is online at `http://<CORE_IP>:8930`, open **Services** (`http://<CORE_IP>:8930/services`) and configure the LLM / ASR / TTS services so voice wake-up and replies work (especially on **128 MB LX06 `--thin` / `--standalone-asr`**, which rely on **VAD → ASR → wake word matching** because local `hm-kws` is skipped). A fourth optional card configures the **S2S realtime model** for on-demand full-duplex voice chat:

| Service Card | Accepted `provider` Values | `base_url` Rule (Avoiding HTTP 404) | Copy-Paste Example |
| :--- | :--- | :--- | :--- |
| **Speech Recognition (`ASR`)** | **`openai-asr`** (any OpenAI-compatible `/v1/audio/transcriptions` endpoint) or `mock` | **Must end with `/v1`** — `/audio/transcriptions` is appended automatically (do NOT omit `/v1` or append `/audio/transcriptions`) | `provider`: `openai-asr`<br/>`base_url`: `https://api.siliconflow.cn/v1` *(or `https://api.openai.com/v1` / `https://api.groq.com/openai/v1` / local `http://<IP>:<PORT>/v1`)*<br/>`model`: `FunAudioLLM/SenseVoiceSmall` *(or `whisper-1` / `whisper-large-v3-turbo`)* |
| **Speech Synthesis (`TTS`)** | **`volc`** (Volcano Engine / Doubao `seed-tts-2.0`)<br/>**`omni`** (any OpenAI-compatible `/v1/audio/speech` returning WAV; alias `openai_compat`)<br/>or `mock` | - `volc`: leave `base_url` & `model` **blank** for official defaults (`seed-tts-2.0`)<br/>- `omni`: **must end with `/v1`** (`/audio/speech` is appended automatically) | **Volcano**: `provider`: `volc`, `voice`: `zh_female_xiaohe_uranus_bigtts`, `api_key`: Volcano `X-Api-Key`<br/>**OpenAI-compat**: `provider`: `omni`, `base_url`: `https://api.openai.com/v1` *(or `https://api.siliconflow.cn/v1`)*, `model`: `tts-1` *(or `FunAudioLLM/CosyVoice2-0.5B`)*, `voice`: `alloy` |
| **Conversation Model (`LLM`)** | Any OpenAI-compatible label (e.g. `deepseek`, `openai`, `siliconflow`, `ollama`) | Root API URL (usually ending with `/v1`); do NOT append `/chat/completions` | `provider`: `deepseek`, `base_url`: `https://api.deepseek.com/v1`, `model`: `deepseek-chat` |
| **Full-Duplex Realtime Voice Chat (`S2S`, optional)** | **Volcengine Doubao Realtime Voice 3.0 (`1.2.6.1`)** or any **OpenAI-Realtime-compatible** realtime endpoint | Fill the S2S card fields (`provider` / `base_url` / `model` / `api_key` as applicable): Volcengine Doubao Realtime works with the official realtime endpoint defaults; OpenAI-Realtime-compatible servers take your own `base_url` + `api_key` | Enter the mode by saying **"开启聊天模式" / "开启全双工"** (or toggle duplex in the Web Console / Android app); inspect the live mode via `system.duplex_reading` and exit with **"退下吧"** — everyday voice remains **half-duplex by default** |

> **Default Wake Word & Verification**:
> 1. Click **Save** → **Test connection** on each configured card until it returns a green `✓`.
> 2. Open **Interaction** (`http://<CORE_IP>:8930/interaction`) to view or customize your wake word (default is **`你好小瑞`**; e.g. change to `Hey Mate` or `你好高达`).
> 3. Confirm your speaker gateway shows **Online** on **Status / Devices**, then speak your wake word!

---

## Acknowledgments

Home Mate stands on the shoulders of many open-source projects and hardware communities. Full license details live in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

- **On-Speaker & Gateway Pipeline**: [idootop/open-xiaoai](https://github.com/idootop/open-xiaoai) & [@coderzc/open-xiaoai](https://github.com/coderzc/open-xiaoai) (MIT), [k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0), [Microsoft ONNX Runtime](https://onnxruntime.ai/) (MIT), [snakers4/silero-vad](https://github.com/snakers4/silero-vad) (MIT), [xiph/speexdsp](https://github.com/xiph/speexdsp) (BSD-3-Clause), [pdeljanov/Symphonia](https://github.com/pdeljanov/Symphonia) (MPL-2.0), Tokio, Axum, Rusqlite, RustCrypto, Vue 3, and Lucide.
- **Community Contributors**: Special thanks to **[@jiantongzh](https://github.com/jiantongzh)** for hardware-validating the 128 MB LX06 batch and inspiring Thin Gateway mode.
- **Architectural Lineage**: [yes999zc/rui](https://github.com/yes999zc/rui), [wilbowes/EchoMuse](https://github.com/wilbowes/EchoMuse), [Rhasspy](https://github.com/rhasspy/rhasspy) / [Wyoming](https://github.com/rhasspy/wyoming), [Home Assistant](https://github.com/home-assistant/core), and [Navidrome](https://github.com/navidrome/navidrome).

---

## License & Contact

- **Open-Source License**: Licensed under **[GNU AGPL v3.0 (`AGPL-3.0-only`)](LICENSE)**. The Northbound v2 protocol specification (`crates/hm-core/src/gateway/`) is additionally licensed under **[Apache-2.0](LICENSE-PROTOCOL-APACHE-2.0)** (see [`LICENSING.md`](LICENSING.md)).
- **Official Website**: **[https://harness.fan](https://harness.fan)**
- **Contact (Custom Speaker R&D / Commercial OEM Licensing)**: **`zhangcong1985@gmail.com`** / **`yes999zc@163.com`**
