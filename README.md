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
  <img src="https://img.shields.io/badge/Core-Pure_Rust_%2B_Vue_3-175536?style=flat-square" alt="Pure Rust + Vue 3" />
  <img src="https://img.shields.io/badge/Gateways-Linux_(Dot2%2FLX06)_%7C_ESP32--S3_(3.5%22%2FCube%2FHeadless)_%7C_Android_(Pet%2FPanel%2FDisplay)-364239?style=flat-square" alt="Supported Gateways" />
</p>

---

## 1. Project Overview

**Home Mate (小瑞)** is the pure-Rust successor to [rui (小瑞)](https://github.com/yes999zc/rui), built around a three-layer sovereign household voice architecture:

- **Sovereign Edge Brain (`hm-core`)**: Runs **100% on-speaker** inside ARM64 smart speakers (Echo Dot 2, 256 MB Xiaomi LX06) or unrooted Phicomm R1 / spare Android devices (`companion/android-core/`), and also runs as a **multi-room Docker hub** on a NAS or home server (`linux/amd64` + `linux/arm64`).
- **Multi-Gateway Isolation (`Northbound Protocol v2`)**: A single `hm-core` concurrently manages heterogeneous Linux, ESP32-S3, and Android endpoints with isolated sessions, per-hardware-family wake-word sensitivity, per-device audio EQ, and multi-room wake arbitration.
- **Household Master Brain Delegation (`Master Brain`)**: Fast everyday turns (wake, Q&A, music, stories, reminders, closed-loop Home Assistant control) stay at the edge; long-horizon research, briefings, and fleet checks delegate asynchronously to an optional Household Master Agent without blocking voice turns.

> [!IMPORTANT]
> **Hardware Research Disclaimer & Custom Speaker Roadmap**
> 1. **For Research & Personal Experimentation Only**: Adaptation of third-party commercial speakers (**Xiaomi AI Speaker Pro `LX06`**, **Amazon Echo Dot 2 `RS03QR`**, and **Phicomm `R1`**) in this project is provided **strictly for edge-AI architectural research, acoustic arbitration validation, and personal non-commercial experimentation**. All trademarks belong to their respective owners. This project is not affiliated with Xiaomi, Amazon, or Phicomm and **does not sell modified third-party brand-name speakers**.
> 2. **First-Party Custom Speaker Under Active Development**: We are actively engineering a **dedicated custom Home Mate (小瑞) smart speaker hardware platform** featuring an open far-field microphone array, tuned acoustic enclosure, and native sovereign Rust firmware out of the box—requiring zero third-party unlock steps.

---

## 2. Supported Devices

<p align="center">
  <img src="docs/assets/architecture-v3-en-light.webp" alt="Home Mate Edge Brain, Multi-Gateway Isolation & Master Family Agent Architecture" width="100%" />
</p>

| Device / Form Factor | Deployment Mode | NAS Required? | Repository |
| :--- | :--- | :--- | :--- |
| **NAS / Linux / macOS Server** | Full Docker Hub (`hm-core` + Silero VAD + Web Console `:8930`) | Self-hosted Hub | [home-mate](https://github.com/yes999zc/home-mate/releases/latest) |
| **Phicomm R1 / Spare Android** | Standalone All-in-One (`companion/android-core` + Android Gateway on loopback) | **No** (Zero NAS) | [home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |
| **Xiaomi AI Speaker Pro (LX06)** | **256 MB**: On-speaker dual-wake standalone<br/>**128 MB**: Experimental `--thin` gateway | 256 MB: **No**<br/>128 MB: **Yes** | [home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |
| **Amazon Echo Dot 2 (RS03QR)** | On-speaker 512 MB standalone (`emOS` + 7-mic HW-ref AEC + A/B OTA) | **No** | [home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |
| **ESP32-S3 Displays & Headless** | CHD 3.5" Paper-and-Ink / CubeBox 1.54" / Headless (`ESP-IDF 6.1`) | **Yes** | [home-mate-gateway-esp32](https://github.com/yes999zc/home-mate-gateway-esp32/releases/latest) |
| **Android Phone / Tablet / 86 Wall Panel / Smart Display** | Adaptive zero-dependency APK (Android 5–16) with Pixel Pet & offline KWS | **Yes** *(or standalone via 3.2)* | [home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |

> Legacy single-board repos (`home-mate-gateway-dot2` and `home-mate-gateway-lx06`) have been unified into **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**.

---

## 3. Installation by Device (Manual + AI Assistant Setup)

Every supported device below includes prerequisites, quickstart commands, and a collapsible copy-paste guide for AI coding assistants.

### 3.1 NAS / Server Full Docker Hub

One container command starts multi-arch hm-core for ESP32-S3, Android clients, 128 MB LX06 thin nodes, and whole-home wake arbitration.

- Synology / Unraid / Linux / macOS with Docker or OrbStack.
- Expose 8930/tcp (Console), 8932/tcp (Northbound v2), and 8933/udp (LAN Discovery).

```bash
docker run -d --name hm-core --restart unless-stopped \
  --network host \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$PWD/data:/data" \
  ghcr.io/yes999zc/home-mate:latest
```

<details>
<summary><strong>AI Coding Assistant Guide — NAS / Server Full Docker Hub</strong></summary>

```text
Help me deploy the standard FULL Docker hm-core (v0.6.1) from yes999zc/home-mate on my LAN NAS/server (<NAS_IP>):
1. Use ghcr.io/yes999zc/home-mate:latest (NEVER --slim), set HM_GATEWAY_ALLOW_LAN=1, mount ./data:/data, and expose 8930/tcp, 8932/tcp, and 8933/udp.
2. Verify <NAS_IP>:8930/ returns HTTP 200 and /api/v0/status is healthy.
3. Call /api/v0/auth/provision to save the household admin token safely outside Git, then guide me through LLM/ASR/TTS and optional Master Brain setup.
```

</details>

### 3.2 Phicomm R1 — Standalone All-in-One

Runs companion/android-core + Android gateway on-device over loopback; zero NAS/Docker, future upgrades over Web-OTA.

- Stock unrooted Phicomm R1 with ADB over Wi-Fi enabled on the same LAN.
- Core companion APK (armeabi-v7a) + Android Gateway v2.6.1 universal APK.
- Never run foreground adb install -r or large adb push against stock R1 adbd — use provision_r1.py pure-HTTP BootInstaller.

```bash
# 1. Build the compact armeabi-v7a companion Core APK
./tools/build_android_core_apk.sh --abi armeabi-v7a

# 2. Provision via 1-sec ADB + pure-HTTP BootInstaller (or double-click tools/install_r1_macos.command)
python3 ../home-mate-gateway-android/tools/provision_r1.py \
  --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "Study" \
  --core-apk build/android-core/apk/HomeMate-Core-v*-android-armeabi-v7a.apk \
  --apk HomeMate-Gateway-v2.6.1-universal.apk
```

<details>
<summary><strong>AI Coding Assistant Guide — Phicomm R1 — Standalone All-in-One</strong></summary>

```text
Help me deploy the Home Mate Standalone Companion Core onto my Phicomm R1 speaker (<R1_IP>, stock unrooted firmware with ADB over Wi-Fi enabled):
1. Build the companion APK from yes999zc/home-mate (./tools/build_android_core_apk.sh --abi armeabi-v7a) and get the universal APK from yes999zc/home-mate-gateway-android Release v2.6.1; verify SHA256SUMS.txt.
2. Provision with the shipped 1-sec ADB + pure-HTTP BootInstaller: clone yes999zc/home-mate-gateway-android as a sibling repo, then run python3 ../home-mate-gateway-android/tools/provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "Study" --core-apk <CORE_APK> --apk <GATEWAY_APK> (or guide me to double-click tools/install_r1_macos.command / tools/install_r1_windows.bat). ADB disconnects immediately after hm-dl.dex hello; never run foreground adb install -r on stock R1.
3. Confirm exit 0 and adb devices is empty; verify <R1_IP>:8930/api/v0/status reports profile phicomm-r1, gateway on 127.0.0.1:8932, and device id r1-study.
4. Guide me through ASR/LLM/TTS setup at <R1_IP>:8930 and note future upgrades run over Web-OTA with zero ADB. Never disable the loopback gateway lock or commit real tokens.
```

</details>

### 3.3 Spare Android Phone / Tablet / 86 Wall Panel (No-NAS All-in-One)

companion/android-core (libhmcore.so) and the gateway APK on one device: hm-core on 127.0.0.1:8932, console on :8930 — no NAS, no Docker, unrooted.

- A spare Android device (Android 5–16, unrooted, arm64 or armv7).
- A computer to build the companion APK (Rust + Android SDK/NDK); the companion APK has no published prebuilt — build it from source as in prompt step 2.

```bash
# Gateway APK: download from GitHub Release v2.6.1 and verify SHA-256
shasum -a 256 -c --ignore-missing SHA256SUMS.txt

# Companion Core APK: build from yes999zc/home-mate (local dev signing; export HM_ANDROID_KEYSTORE* env vars before using --release)
git clone https://github.com/yes999zc/home-mate && cd home-mate
./tools/build_android_core_apk.sh --abi universal
# Output: build/android-core/apk/HomeMate-Core-v*-android-universal.apk + SHA256SUMS.txt
```

<details>
<summary><strong>AI Coding Assistant Guide — Spare Android Phone / Tablet / 86 Wall Panel (No-NAS All-in-One)</strong></summary>

```text
Help me turn my spare Android device (Android 5-16, unrooted) into a No-NAS Home Mate all-in-one node:
1. Download the gateway APK from yes999zc/home-mate-gateway-android Release v2.6.1 (HomeMate-Gateway-v2.6.1-full-arm64.apk for arm64 devices, universal.apk for 32-bit or unsure) and verify SHA256SUMS.txt.
2. Companion core APK (HomeMate-Core-*-android-*.apk with libhmcore.so): git clone https://github.com/yes999zc/home-mate and run ./tools/build_android_core_apk.sh --abi universal for a local dev-signed build (add --release only after exporting HM_ANDROID_KEYSTORE / HM_ANDROID_KEY_ALIAS / HM_ANDROID_KEYSTORE_PASS / HM_ANDROID_KEY_PASS; debug certs are refused).
3. Install BOTH APKs on the device (allow unknown sources); the companion auto-detects the generic-android profile (HM_PROFILE), hm-core binds 127.0.0.1:8932 and the console serves :8930, loopback-locked by default.
4. Open the gateway app and set the core address to 127.0.0.1:8932; browse http://<DEVICE_IP>:8930 to configure LLM / ASR / TTS and the wake word.
5. Verify /api/v0/status health and test the wake word live. Never commit real tokens / IPs / signing keys to Git.
```

</details>

### 3.4 Xiaomi AI Speaker Pro (LX06)

Zero bytes touched on stock SquashFS; 256 MB batch runs standalone dual-wake, 128 MB batch uses experimental --thin mode with NAS Core.

- Black cylinder LX06 with port-22 Root SSH unlocked via idootop/open-xiaoai.
- Check MemTotal: >= 180,000 kB runs 256 MB standalone dual-wake; < 180,000 kB (128 MB) is experimental and recommends --thin + NAS Core.

```bash
# 256 MB standalone dual-wake (pack + install)
./tools/pack_lx06_bundle.sh
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url <HOST_URL>/hm-kws-lx06.tar.xz

# 128 MB thin gateway connected to NAS Core (experimental)
./tools/pack_lx06_bundle.sh --thin
./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932
```

<details>
<summary><strong>AI Coding Assistant Guide — Xiaomi AI Speaker Pro (LX06)</strong></summary>

```text
Help me deploy Home Mate onto my Xiaomi AI Speaker Pro (LX06, IP <LX06_IP>, LAN NAS <NAS_IP>):
1. NEVER modify stock read-only SquashFS partitions; use Scheme A (/data/hm + /data/init.sh) only.
2. Clone yes999zc/home-mate-gateway-linux (and sibling yes999zc/home-mate if compiling).
3. Inspect MemTotal in /proc/meminfo and /data free space:
   - MemTotal >= 180000 kB (256 MB): run ./tools/pack_lx06_bundle.sh and ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url http://<PC_IP>:18089/hm-kws-lx06.tar.xz; verify hm-core, hm-gateway, hm-kws and :8930 HTTP 200.
   - MemTotal < 180000 kB (128 MB experimental): run Full Docker Core on NAS, pack the thin gateway with ./tools/pack_lx06_bundle.sh --thin, then install with ./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932 (optional --core-token) and verify hm-gateway + hm-kws connect to the NAS Console.
```

</details>

### 3.5 Xiaomi AI Speaker Pro (LX06) · No NAS

256 MB batch runs full standalone dual-wake; 128 MB batch can only try experimental --standalone-asr (~51 MiB free RAM, expect lag).

- Black cylinder LX06 with port-22 Root SSH unlocked via idootop/open-xiaoai.
- Check MemTotal: >= 180,000 kB (256 MB) is the smooth path; < 180,000 kB (128 MB) with no NAS leaves only experimental --standalone-asr.

```bash
# 256 MB standalone dual-wake (no NAS required)
./tools/pack_lx06_bundle.sh
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url <HOST_URL>/hm-kws-lx06.tar.xz

# 128 MB no-NAS experimental mode (pack first, then install)
./tools/pack_lx06_bundle.sh
./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP>
```

<details>
<summary><strong>AI Coding Assistant Guide — Xiaomi AI Speaker Pro (LX06) · No NAS</strong></summary>

```text
Help me deploy Home Mate onto my Xiaomi AI Speaker Pro (LX06, IP <LX06_IP>, no always-on NAS at home):
1. NEVER modify stock read-only SquashFS partitions; use Scheme A (/data/hm + /data/init.sh) only.
2. Clone yes999zc/home-mate-gateway-linux.
3. Inspect MemTotal in /proc/meminfo and /data free space:
   - MemTotal >= 180000 kB (256 MB): run ./tools/pack_lx06_bundle.sh and ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url http://<PC_IP>:18089/hm-kws-lx06.tar.xz; verify hm-core, hm-gateway, hm-kws and :8930 HTTP 200.
   - MemTotal < 180000 kB (128 MB experimental): pack with ./tools/pack_lx06_bundle.sh first, then run ./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP> (pure-ASR standalone, ~51 MiB free RAM, high load and lag, trial only; confirm /tmp usage < 45% and HM_VOICE_EVENTS=0). For the full experience prepare a NAS or pick another device track.
4. Verify with a live wake-word test (256 MB dual-wake / 128 MB pure-ASR wake). Never commit real tokens or IPs to Git.
```

</details>

### 3.6 Amazon Echo Dot 2 (2nd Gen)

firebreak unlock + emOS base; full hm-core + 7-mic HW-ref AEC + STFT-ERB Full-Duplex S2S running 100% on-speaker.

- Echo Dot 2 (RS03QR / AEOBC) + Micro-USB data cable.
- Do not update a stock unit in the Alexa app first; unlock Bootrom via yes999zc/firebreak and back up stock p10.

```bash
# 1. Unlock Bootrom (stock locked units only)
uvx firebreak@latest

# 2. Build and dry-run provision onto emOS
./tools/build_core.sh
./tools/hm-provision.sh --device-id dot2-living \
  --seed <SEED_TAR_GZ> --release <RELEASE_TAR> \
  --serial /dev/cu.usbmodem* --ip <DOT2_IP> --dry-run
```

<details>
<summary><strong>AI Coding Assistant Guide — Amazon Echo Dot 2 (2nd Gen)</strong></summary>

```text
Help me deploy Home Mate onto my Amazon Echo Dot 2 (RS03QR / AEOBC, node id dot2-living):
1. Preflight (never flash p10 without confirmation): unlock via yes999zc/firebreak and save stock p10 backup; flash emOS via wilbowes/EchoMuse and join Wi-Fi.
2. Clone yes999zc/home-mate and yes999zc/home-mate-gateway-linux as sibling directories.
3. Generate an Ed25519 signing key outside Git, then build hm-core, hm-gateway (board-dot2), and hm-release.
4. Run ./tools/hm-provision.sh --device-id dot2-living --seed <SEED_TAR_GZ> --release <RELEASE_TAR> --serial /dev/cu.usbmodem* --dry-run first, then activate A/B slots and verify :8930 health, the multi-device arbitration baseline and the STFT-ERB full-duplex channel.
```

</details>

### 3.7 ESP32-S3 Smart Display & Headless Terminal

3 boards in 1 repo (CHD 3.5" paper-and-ink / CubeBox 1.54" / Headless) with HW-ref AEC Full-Duplex S2S & DisplayImage screen-cast.

- Full Docker Core v0.6.1+ running on LAN (HM_GATEWAY_ALLOW_LAN=1, :8932 TCP + :8933 UDP open; with no NAS, a standalone Android Core node with Allow-LAN enabled also works).
- USB-C data cable; never erase 0x9000 NVS or 0x800000 assets partition when flashing.

```bash
# Download the matching board release package and flash (preserves NVS and assets)
esptool.py --chip esp32s3 -p /dev/cu.usbmodem* write_flash @flash_args
```

<details>
<summary><strong>AI Coding Assistant Guide — ESP32-S3 Smart Display & Headless Terminal</strong></summary>

```text
Help me flash my ESP32-S3 board (CHD 3.5" / CubeBox 1.54" / Headless) from yes999zc/home-mate-gateway-esp32 (v0.1.1) and pair with Home Mate Core v0.6.1 at <NAS_IP>:
1. Verify <NAS_IP>:8930/api/v0/status reports hm-core v0.6.1+ with HM_GATEWAY_ALLOW_LAN=1.
2. Download the matching board firmware from Release v0.1.1 and verify SHA256SUMS.txt (or build locally with ESP-IDF 6.1).
3. Flash with esptool.py --chip esp32s3 -p <PORT> write_flash @flash_args (never erase 0x9000 NVS or 0x800000 assets), verify reconnect on :8932, and test DisplayImage.
```

</details>

### 3.8 Android Phone / Tablet / 86 Wall Panel (with NAS Core)

Install signed v2.6.1 APK, auto-discover LAN Core over UDP :8933, with offline KWS, gateway Silero VAD & Xiao Rui Pixel Pet.

- Full Docker Core v0.6.1+ running on LAN (HM_GATEWAY_ALLOW_LAN=1).
- Pick full-arm64 for 64-bit phones/tablets, universal for 32-bit 86 wall panels/older devices, or slim for remote-only control.

```bash
# Download the matching APK from GitHub Release v2.6.1 and verify SHA-256
shasum -a 256 -c --ignore-missing SHA256SUMS.txt
```

<details>
<summary><strong>AI Coding Assistant Guide — Android Phone / Tablet / 86 Wall Panel (with NAS Core)</strong></summary>

```text
Help me connect Home Mate Android Gateway v2.6.1 (yes999zc/home-mate-gateway-android) to my LAN Home Mate Core at <NAS_IP>:
1. Check <NAS_IP>:8930/api/v0/status to verify Core is online with HM_GATEWAY_ALLOW_LAN=1 and UDP :8933 discovery.
2. Pick the right Release v2.6.1 APK (full-arm64, universal, or slim) and verify SHA256SUMS.txt.
3. Walk me through pairing the Bearer token (or lan_gateway_exempt) and confirm the device is online in /api/v0/mode with its isolated 0.22 / 3.00 KWS baseline.
```

</details>

### 3.9 First-Time Console Setup: LLM, ASR, TTS, S2S Full-Duplex & Wake Word

After your speaker or NAS Core is online at `http://<CORE_IP>:8930`, open **Services** (`http://<CORE_IP>:8930/services`) and configure the LLM / ASR / TTS services so voice wake-up and replies work (especially on **128 MB LX06 `--thin` / `--standalone-asr`**, which rely on **VAD → ASR → wake word matching** because local `hm-kws` is skipped). A fourth optional card configures the **S2S realtime model** for on-demand full-duplex voice chat:

| Service Card | Accepted `provider` Values | `base_url` Rule (Avoiding HTTP 404) | Copy-Paste Example |
| :--- | :--- | :--- | :--- |
| **Speech Recognition (`ASR`)** | **`openai-asr`** (any OpenAI-compatible `/v1/audio/transcriptions` endpoint) or `mock` | **Must end with `/v1`** — `/audio/transcriptions` is appended automatically (do NOT omit `/v1` or append `/audio/transcriptions`) | `provider`: `openai-asr`<br/>`base_url`: `https://api.siliconflow.cn/v1` *(or `https://api.openai.com/v1` / `https://api.groq.com/openai/v1` / local `http://<IP>:<PORT>/v1`)*<br/>`model`: `FunAudioLLM/SenseVoiceSmall` *(or `whisper-1` / `whisper-large-v3-turbo`)* |
| **Speech Synthesis (`TTS`)** | **`volc`** (Volcano Engine / Doubao `seed-tts-2.0`)<br/>**`omni`** (any OpenAI-compatible `/v1/audio/speech` returning WAV; alias `openai_compat`)<br/>or `mock` | - `volc`: leave `base_url` & `model` **blank** for official defaults (`seed-tts-2.0`)<br/>- `omni`: **must end with `/v1`** (`/audio/speech` is appended automatically) | **Volcano**: `provider`: `volc`, `voice`: `zh_female_xiaohe_uranus_bigtts`, `api_key`: Volcano `X-Api-Key`<br/>**OpenAI-compat**: `provider`: `omni`, `base_url`: `https://api.openai.com/v1` *(or `https://api.siliconflow.cn/v1`)*, `model`: `tts-1` *(or `FunAudioLLM/CosyVoice2-0.5B`)*, `voice`: `alloy` / `FunAudioLLM/CosyVoice2-0.5B:alex` |
| **Conversation Model (`LLM`)** | Any OpenAI-compatible label (e.g. `deepseek`, `openai`, `siliconflow`, `ollama`) | Root API URL (usually ending with `/v1`); do NOT append `/chat/completions` | `provider`: `deepseek`, `base_url`: `https://api.deepseek.com/v1`, `model`: `deepseek-chat` |
| **Full-Duplex Realtime Voice Chat (`S2S`, optional)** | **Volcengine Doubao Realtime Voice 3.0 (`1.2.6.1`)** or any **OpenAI-Realtime-compatible** realtime endpoint | Fill the S2S card fields (`provider` / `base_url` / `model` / `api_key` as applicable): Volcengine Doubao Realtime works with the official realtime endpoint defaults; OpenAI-Realtime-compatible servers take your own `base_url` + `api_key` | Enter the mode by saying **"开启聊天模式" / "开启全双工"** (or toggle duplex in the Web Console / Android app); inspect the live mode via `system.duplex_reading` and exit with **"退下吧"** — everyday voice remains **half-duplex by default** |

> **Default Wake Word & Verification**:
> 1. Click **Save** → **Test connection** on each configured card until it returns a green `✓`.
> 2. Open **Interaction** (`http://<CORE_IP>:8930/interaction`) to view or customize your wake word (default is **`你好小瑞`**; e.g. change to `Hey Mate` or `你好高达`).
> 3. Confirm your speaker gateway shows **Online** on **Status / Devices**, then speak your wake word!

---

## 4. Features

- **Edge Voice Pipeline & Strict Multi-Gateway Isolation**: Per-device conversation history and retreat archiving (`退下`), per-hardware-family KWS thresholds with zero cross-family clobbering, oneshot `wake_dur_ms` command slicing, keyword classes (wake / shortcut / retreat) with playback self-hear veto, media-only ducking, and multi-room wake arbitration.
- **Half-Duplex Default + On-Demand Full-Duplex S2S**: Low-cost, deterministic half-duplex turns for everyday commands, with instant voice-triggered switching into realtime full-duplex conversation (backed by HW-ref AEC / STFT-ERB echo suppression on supported hardware).
- **Household Master Brain & Closed-Loop Smart Home**: Native Home Assistant control with mandatory post-action readback, plus asynchronous `brain.delegate / status / steer / cancel` delegation to an external Master Agent (Hermes / OpenAI-compatible) for deep research, briefings, and fleet diagnostics (`skills/home-mate-fleet`).
- **Web Console, Per-Device Audio EQ & Visual Terminals**: Built-in Vue 3 Console (`:8930`), honest per-device audio EQ with config history, `DisplayImage` screen-cast for ESP32-S3 displays, and the **Xiao Rui (小瑞) 48×48 Pixel Desktop Pet** on Android (voice stage, OLED StandBy, and floating edge-peek overlay).
- **Local Security Boundaries & Zero-Friction OTA**: Household Bearer Token auth, loopback gateway lock by default on standalone Android/R1 nodes, opt-in LAN exemption (`lan_gateway_exempt`), Ed25519-signed A/B OTA on Linux speakers, and zero-ADB Web-OTA on Phicomm R1.

<p align="center">
  <img src="docs/assets/xiaorui-showcase.png" alt="Xiao Rui (小瑞) 48x48 Pixel Desktop Pet (8 States)" width="82%" />
  <br />
  <em><strong>Xiao Rui (小瑞)</strong> 48×48 Pixel Desktop Pet in the Android Gateway (Voice Stage, OLED StandBy &amp; Floating Edge-Peek Overlay).</em>
</p>

---

## 5. Acknowledgments

Home Mate stands on the shoulders of many open-source projects and hardware communities. Full license details live in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

- **On-Speaker & Gateway Pipeline**: [idootop/open-xiaoai](https://github.com/idootop/open-xiaoai) & [@coderzc/open-xiaoai](https://github.com/coderzc/open-xiaoai) (MIT), [k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0), [Microsoft ONNX Runtime](https://onnxruntime.ai/) (MIT), [snakers4/silero-vad](https://github.com/snakers4/silero-vad) (MIT), [xiph/speexdsp](https://github.com/xiph/speexdsp) (BSD-3-Clause), [pdeljanov/Symphonia](https://github.com/pdeljanov/Symphonia) (MPL-2.0), Tokio, Axum, Rusqlite, RustCrypto, Vue 3, and Lucide.
- **Community Contributors**: Special thanks to **[@jiantongzh](https://github.com/jiantongzh)** for hardware-validating the 128 MB LX06 batch and inspiring Thin Gateway mode.
- **Architectural Lineage**: [yes999zc/rui](https://github.com/yes999zc/rui), [wilbowes/EchoMuse](https://github.com/wilbowes/EchoMuse), [Rhasspy](https://github.com/rhasspy/rhasspy) / [Wyoming](https://github.com/rhasspy/wyoming), [Home Assistant](https://github.com/home-assistant/core), and [Navidrome](https://github.com/navidrome/navidrome).

---

## 6. License & Contact

- **Open-Source License**: Licensed under **[GNU AGPL v3.0 (`AGPL-3.0-only`)](LICENSE)**. The Northbound v2 protocol specification (`crates/hm-core/src/gateway/`) is additionally licensed under **[Apache-2.0](LICENSE-PROTOCOL-APACHE-2.0)** (see [`LICENSING.md`](LICENSING.md)).
- **Official Website**: **[https://harness.fan](https://harness.fan)**
- **Contact (Custom Speaker R&D / Commercial OEM Licensing)**: **`zhangcong1985@gmail.com`** / **`yes999zc@163.com`**
