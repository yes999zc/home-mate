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
     - **Previous `v0.5.1` Ecosystem Release — Multi-Room Arbitration Hardening, 4-Repo Security Audit & Official Android Xiao Rui Desktop Pet (`v2.5.0`)**:
       - **Multi-Room Wake Sovereignty Hardening (`v0.5.1`)**: Idle KWS-only peers (`proactive_asr_wake = false`) no longer emit passive presence claims or veto active room wakes into dual silence (including mixed-version fleets); passive & mic-level peak trackers no longer ratchet timestamps forward or drop sticky clipping flags; heterogeneous hardware profiles (`Dot2` + `LX06`) apply per-profile dominance pruning; loudness margins compare against the actual runner-up; and `tools/calibrate_mic_offset.py` uses raw pre-offset `keyword_source` levels with time-window & bleed-spread guards.
       - **Capability-Gated `DisplayImage` / `DismissImage` + Console Push UI**: Push validated PNG / Baseline JPEG (`SOF0`) frames (`POST/DELETE /api/v0/devices/{id}/display/image` & Web Console preview card) directly to ESP32-S3 displays (480×320 paper-and-ink 3.5" box & 240×240 CubeBox) with strict decompression-bomb, dimension, and multi-device isolation guards.
       - **Music-Playback Wake & Retreat Hardening (Issue #13)**: Paired with Linux Gateway `v0.2.1` (dual-output STFT-ERB RES active during half-duplex music playback, LX06 high-band consonant preservation, silent-ref watchdog, and media-only local exit) + refined media cue overlap in `hm-core v0.5.1`.
       - **On-Demand Full-Duplex S2S Realtime Chat + Cerebellum Bridge**: Everyday voice defaults to stable half-duplex (`hm-core` + local KWS + Master Brain). Say **"开启聊天模式" / "开启全双工"** (or toggle in the Web Console / Android app) to enter **Full-Duplex Realtime Voice Chat** (Volcengine Doubao Realtime Voice 3.0 `1.2.6.1` or OpenAI-Realtime-compatible local servers) with **continuous STFT-ERB RES uplink (60–71 dB total ERLE, `-74..-78.5 dBFS` residual echo, 240 ms bounded upstream FIFO)** verified across Echo Dot 2, Xiaomi LX06 256 MB, ESP32-S3 CHD 3.5", and Android — plus single-tool cerebellum bridging (`dispatch_home_command`), live mode inspection (`system.duplex_reading`), and instant KWS retreat (`退下吧`).
     - **Upcoming `v0.6.0` Ecosystem Release (release pending — prebuilt artifacts ship with the upcoming `v0.6.0` / `v2.6.0` releases; everything below already builds from source in this repo) — Phicomm R1 Voice Front-End & Standalone Companion Core**:
       - **Phicomm R1 support in the Android Gateway (`device/r1/`, ships with the upcoming `v2.6.0` release)**: per-class keyword handling (Core-deployed shortcut words forward without opening a wake window), the retreat self-hear guard, block-aligned gateway Silero VAD (`gateway_vad` capability), honest Core `audio_eq` application, hardware AEC measurement tooling, and a stable provisioned device id (`provision_r1.py --device-id`).
       - **NEW Standalone Companion Core (`companion/android-core/`, AGPL-3.0-only)**: one companion APK (`libhmcore.so` + Web Console assets) turns an unrooted **Phicomm R1 speaker, spare Android phone, tablet, or 4-inch 86 wall panel** into a self-contained all-in-one Home Mate node — `hm-core` + the Android gateway talking over loopback `127.0.0.1:8932`, Web Console on `:8930`, with **zero NAS or Docker required** (see **Track F** and [`docs/android-standalone-core.md`](docs/android-standalone-core.md)).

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

## How to Choose Firmware & Deployment Scheme for Your Device (选择固件/方案)

### Zero-to-Talking Device Decision Map (Start Here!)

Not sure which track, prerequisite, or AI prompt to use? Follow your device branch from top to bottom:

```mermaid
flowchart TD
    Root["Step 0: Which Hardware Do You Have?"]

    Root --> Dot2["1. Amazon Echo Dot 2 (RS03QR / AEOBC)<br/>100% On-Speaker · No NAS Needed"]
    Root --> LX06["2. Xiaomi AI Speaker Pro (LX06)<br/>Zero-Flash Scheme A · Adaptive by RAM"]
    Root --> ESP32["3. ESP32-S3 Terminal (CHD 3.5-inch / CubeBox 1.54-inch / Headless)<br/>NEW v0.1.1 · USB Flash · Native WakeNet9 &amp; DisplayImage"]
    Root --> Android["4. Android Series (Display / 86 Panel / Tablet / Phone / R1)<br/>Zero Hardware Flashing · 3-Min Setup · Xiao Rui Desktop Pet"]
    Root --> R1s["4b. Phicomm R1 / Spare Android — Standalone<br/>NEW companion/android-core · Zero NAS · All-in-One Node"]

    Dot2 --> D0["Prereq 1: Unlock Bootrom via yes999zc/firebreak (backup stock p10)"]
    D0 --> D1["Prereq 2: Flash upstream emOS from wilbowes/EchoMuse (emos/) + run em-wifi"]
    D1 --> D2["Build: core v0.6.0 + dot2 gateway v0.3.0 + your Ed25519 key -> hm-release pack + build_bootstrap.py"]
    D2 --> D3["Provision: ./tools/hm-provision.sh (--dry-run -> live) -> http://&lt;IP&gt;:8930<br/>👉 Use Track B &amp; Dot 2 AI Prompt"]

    LX06 --> L0["Prereq: Root SSH via open-xiaoai -> check MemTotal"]
    L0 -->|"≥ 180,000 kB (256 MB · Verified)"| L256["On-Speaker Dual-Wake (No NAS)<br/>👉 Track A1 &amp; LX06 AI Prompt"]
    L0 -->|"< 180,000 kB (128 MB · Experimental)"| L128{"Experimental — Have a LAN NAS?"}
    L128 -->|"Yes (Experimental --thin)"| LThin["Track C NAS Full Docker Core + v0.3.0 --thin (Experimental)<br/>👉 Track A2 &amp; LX06 AI Prompt"]
    L128 -->|"No (Not Recommended)"| LAsr["v0.2.1 --standalone-asr (Very Tight RAM · Experimental Only)<br/>👉 Track A3 (Consider ESP32-S3 / Android / 256 MB)"]

    ESP32 --> E1["Prereq: Track C Full Docker Core v0.6.0 on NAS/Mac/PC (or existing speaker Core)"]
    E1 --> E2["Flash v0.1.1 Firmware for CHD 3.5-inch / CubeBox 1.54-inch / Headless (USB)"]
    E2 --> E3["SoftAP Wi-Fi Setup -> UDP :8933 Auto-Discover -> Voice + DisplayImage<br/>👉 Track C (Docker) + Track E (ESP32-S3)"]

    Android --> A1["Prereq: Track C Full Docker Core v0.6.0 on NAS/Mac/PC (or existing speaker Core)"]
    A1 --> A2["Install Signed APK (v2.6.0+: full-arm64 / universal / slim)"]
    A2 --> A3["UDP :8933 Auto-Discover -> Pair Token -> Voice &amp; Xiao Rui Pet<br/>👉 Track C (Docker) + Track D (Android)"]

    R1s --> R1s0["Install Companion Core APK (companion/android-core, AGPL-3.0)<br/>hm-core + Android gateway on loopback :8932 + Web Console :8930"]
    R1s0 --> R1s1["Provision via tools/provision_r1.py (loopback 127.0.0.1) -> Configure ASR/LLM/TTS<br/>👉 Track F &amp; R1 Standalone AI Prompt"]
```

### Which Combination Should I Choose? (Quick Matrix)

| What Hardware You Have | Prerequisites | Recommended Topology | External NAS/Server Needed? | Jump To |
| :--- | :--- | :--- | :--- | :--- |
| **Amazon Echo Dot 2 (`RS03QR` / `AEOBC`)** | `firebreak` unlock (`p10` backup) + upstream **EchoMuse `emOS`** + `em-wifi` | On-speaker Full `hm-core v0.6.0` + `hm-gateway v0.3.0` + `hm-kws` (7-mic + 160ms AEC + 12-LED ring) | **No** (100% on-speaker) | [Track B (Dot 2)](#track-b-amazon-echo-dot-2-rs03qr--aeobc--from-stock-to-talking) |
| **Xiaomi LX06 (256 MB RAM · Verified)** | `open-xiaoai` Root SSH, `MemTotal ≥ 180,000 kB` | On-speaker `hm-core v0.6.0 --slim` + `hm-gateway v0.3.0` + `hm-kws` (Scheme A dual-wake + music-wake fix) | **No** (100% on-speaker) | [Track A (LX06)](#track-a-xiaomi-ai-speaker-pro-lx06--adaptive-256-mb--128-mb-deploy) |
| **Xiaomi LX06 (128 MB · Experimental w/ NAS)** | `open-xiaoai` Root SSH + LAN NAS Full Docker Core | Experimental **Thin Gateway** (`v0.3.0 --thin`) → **Full Docker `hm-core`** *(not yet hardware-verified by maintainer; lower expectations)* | **Yes** | [Track A](#track-a-xiaomi-ai-speaker-pro-lx06--adaptive-256-mb--128-mb-deploy) + [Track C](#track-c-nas--docker-full-core-multi-gateway-hub-for-esp32-s3-128-mb-lx06--android) |
| **Xiaomi LX06 (128 MB · No-NAS · Not Recommended)** | `open-xiaoai` Root SSH, `/data ≥ 5.5 MiB` | Experimental **Standalone Pure-ASR** (`--standalone-asr`): RAM is extremely tight (~51 MiB free after stock XiaoAi) — prone to high load & poor wake | **No** *(not recommended for daily use)* | [Track A (LX06)](#track-a-xiaomi-ai-speaker-pro-lx06--adaptive-256-mb--128-mb-deploy) |
| **ESP32-S3 (CHD 3.5" / CubeBox 1.54" / Headless)** | USB-C cable + ESP-IDF 6.1 *(or prebuilt `v0.1.1` flash binaries)* | **Full Docker `hm-core v0.6.0`** + **ESP32-S3 Gateway `v0.1.1`** (Full-Duplex S2S on CHD 3.5" + `DisplayImage`) | **Yes** *(or existing speaker Core)* | [Track C](#track-c-nas--docker-full-core-multi-gateway-hub-for-esp32-s3-128-mb-lx06--android) + [Track E](#track-e-esp32-s3-smart-display--voice-terminal-chd-35--cubebox--headless) |
| **Android Display / 86 Panel / Tablet / Phone / R1** | Android 5–16 (Zero hardware flashing!) | **Full Docker `hm-core v0.6.0`** on NAS/PC + **Android Universal APK** (`v2.6.0`: Xiao Rui Desktop Pet + R1 per-class keywords, Silero VAD `gateway_vad`, AEC tooling & the stable provisioned R1 device id) | **Yes** *(or Manage-Only on speaker Core)* | [Track C](#track-c-nas--docker-full-core-multi-gateway-hub-for-esp32-s3-128-mb-lx06--android) + [Track D](#track-d-android-universal-terminal-smart-displays-86-panels-tablets--old-phones) |
| **Phicomm R1 (Standalone · Zero NAS)** | Stock R1 with ADB over Wi-Fi + the companion APK | **All-in-One Node**: `companion/android-core` APK — `libhmcore.so` (`hm-core`) + Android gateway on loopback `:8932` + Web Console `:8930`, `phicomm-r1` low-RAM profile auto-detected | **No** (100% on-device) | [Track F (R1 / Android Standalone)](#track-f-phicomm-r1--android-standalone-core-companionandroid-core--zero-nas-all-in-one-node) |
| **Spare Android Phone / Tablet / 86 Panel (Standalone · Zero NAS)** | Android 5.1+ and the companion APK | **All-in-One Node**: the same `companion/android-core` APK (`generic-android` profile) | **No** (100% on-device) | [Track F](#track-f-phicomm-r1--android-standalone-core-companionandroid-core--zero-nas-all-in-one-node) |

> [!WARNING]
> **Honest Expectation Notice for 128 MB Xiaomi LX06 (`MemTotal < 180,000 kB`)**:
> The maintainer only owns and hardware-tests the **256 MB LX06 batch**; all **128 MB modes are currently Experimental and unverified on physical 128 MB hardware**. Stock XiaoAi already leaves only ~51 MiB of free RAM on 128 MB units, and community testers have reported **severe lag, high CPU load, memory pressure, and degraded wake reliability (including stock "XiaoAi" wake)** when running alongside native XiaoAi.
> - **Not recommended without a NAS (`--standalone-asr`)**: Unpacking `hm-core` (~13.6 MiB) into RAM-backed `/tmp` plus runtime memory leaves almost zero page cache, easily causing flash thrashing and stutter.
> - **With a NAS (`--thin`)**: RAM footprint is much smaller, but the current gateway still shares the mic with stock XiaoAi while running continuous capture/AEC without on-device KWS, so responsiveness and stability are still noticeably below 256 MB.
> - **Our honest recommendation**: For a smooth LX06 dual-wake experience, use the **256 MB batch**; if you only have a 128 MB unit and want hassle-free daily use, a **repurposed Android phone/tablet/86 panel + NAS Docker Core** delivers a far better experience (and you can always restore a 128 MB LX06 to 100% stock with `rm -rf /data/hm /data/init.sh && reboot`).

---

## Xiaomi AI Speaker Pro (`LX06`) Highlights (Adaptive 256 MB / 128 MB)

Deployed via **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**, Home Mate automatically inspects `MemTotal` in `/proc/meminfo` and adapts to both Xiaomi factory batches:

1. **Verified 256 MB On-Speaker vs. Experimental 128 MB Modes**:
   - **256 MB batch (`MemTotal >= 180,000 kB`, Hardware-Verified Primary Target)**: Unpacks the `<= 6.0 MiB` Scheme A archive (`/data/hm/hm-bundle.tar.xz`) into `120.9 MiB` `/tmp` RAM tmpfs on boot — `hm-core --slim`, Vue 3 Console (`:8930`), `hm-gateway`, and `hm-kws` (with hardware-calibrated `0.20 / 2.50` KWS sensitivity) run **100% on-speaker**.
   - **128 MB batch (`MemTotal < 180,000 kB`, ~59 MB `/tmp` — Experimental / Lower Expectations)**:
     - **With NAS (Experimental — `--thin`)**: Auto-enters **Thin Gateway mode** (`hm-lx06-thin.tar.xz`, ~607 KB compressed), dialing your **NAS / server Full Docker `hm-core`** over private LAN `:8932` or SSH reverse tunnel. Lacks on-device KWS and has not yet been stress-tested on physical 128 MB hardware; high CPU load or wake contention with stock XiaoAi may occur.
     - **Without NAS (Experimental / Not Recommended — `--standalone-asr`)**: Skips local `hm-kws` and runs `hm-core --slim` (`HM_VOICE_EVENTS=0`) + `hm-gateway` on the speaker using energy VAD + cloud ASR wake. Because `/tmp` is RAM-backed and stock XiaoAi leaves only ~51 MiB available, real-world units frequently hit memory pressure, high load, and poor wake reliability — kept only for experimentation, not daily use.
2. **Zero Damage to Stock Firmware (Dual-System Coexistence)**:
   - **0 bytes modified in stock SquashFS**: Factory read-only `mtd4 (system0)` and `mtd5 (system1)` partitions remain **100% untouched** (zero brick risk).
   - **1-Line Factory Restore**: Run `rm -rf /data/hm /data/init.sh && reboot` over SSH to return to 100% stock state.
3. **Instant System Switching by Wake Word (256 MB Dual-Wake)**:
   - Say **"XiaoAi TongXue" (小爱同学)** → Answered natively by stock Xiaomi XiaoAi.
   - Say **your custom wake word (e.g. "NiHao GaoDa" / "NiHao XiaoZhi")** → Answered by **Home Mate**.
   - Say **"QieHuan XiaoAi" (切换小爱)** *(or long-press Play/Pause 1.5 s)* → Immediately yields or toggles pinned stock XiaoAi mode.

---

## Live Interface Gallery: Android Universal App & Web Console

### Android Universal Client & Voice Gateway (`v2.3.10+` · 4:3 & 1:1 Adaptive Layouts)

One APK adapts cleanly across phones, repurposed spare phones, 4-inch 86 wall control panels (`1:1`), and smart displays / tablets (`4:3`) — featuring offline Sherpa-ONNX JNI KWS, mid-playback PBFDAF AEC barge-in, unified conversation history with one-tap clear, whole-house multi-room controls, battery exemption management, and GitHub Releases auto-updates:

<table>
  <tr>
    <td width="50%">
      <img src="docs/assets/android-en-voice-history-4x3.png" alt="Android Voice Orb & Unified History Sheet (4:3)" />
      <p align="center"><strong>1. Voice Companion &amp; Unified History Clear (Phone · 4:3)</strong><br>3D nebula orb, bottom live transcript synced with top-right history sheet &amp; one-tap Clear (current + archived)</p>
    </td>
    <td width="50%">
      <img src="docs/assets/android-en-rooms-settings-4x3.png" alt="Android Whole-House Rooms & Settings (4:3)" />
      <p align="center"><strong>2. Whole-House Control &amp; Settings (Phone · 4:3)</strong><br>Multi-room Core switching, Kiosk 86-panel launcher, battery keep-alive &amp; GitHub Releases auto-update</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/assets/android-en-display-4x3.png" alt="Android Smart Display & Tablet Layout (4:3)" />
      <p align="center"><strong>3. Smart Display / Tablet Adaptive Layout (Native 4:3)</strong><br>Automatic left navigation rail for landscape smart displays, bedside stands &amp; tablets</p>
    </td>
    <td width="50%">
      <img src="docs/assets/android-en-panel86-1x1.png" alt="Android 4-Inch 86 Wall Control Panel Layout (1:1)" />
      <p align="center"><strong>4. 4-Inch 86 Wall Control Panel Layout (Native 1:1)</strong><br>Compact square UI with optional Kiosk Home Launcher mode for wall-mounted Android panels</p>
    </td>
  </tr>
</table>

### Built-In Web Console (`:8930` · Light Theme Default)

Every Core (on-speaker or NAS Docker) serves the responsive Vue 3 Web Console directly at `http://<CORE_IP>:8930`:

<table>
  <tr>
    <td width="50%">
      <img src="docs/assets/lx06-en-status-light.png" alt="Status Overview (/status)" />
      <p align="center"><strong>1. Status Overview (<code>/status</code>)</strong><br>Readiness checks, gateway connection generation, microphone capture state &amp; active program</p>
    </td>
    <td width="50%">
      <img src="docs/assets/lx06-en-interaction-light.png" alt="Wake Word & Interaction (/interaction)" />
      <p align="center"><strong>2. Wake Words &amp; Follow-up (<code>/interaction</code>)</strong><br>Custom wake phrases, per-family sensitivity, 9s follow-up window &amp; local exit words</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/assets/lx06-en-devices-light.png" alt="Hardware & Audio Gate (/devices)" />
      <p align="center"><strong>3. Hardware &amp; Audio Gate (<code>/devices</code>)</strong><br>Firmware status, room assignment, Silero VAD dBFS gates &amp; post-playback blind window</p>
    </td>
    <td width="50%">
      <img src="docs/assets/lx06-en-eq-vad-light.png" alt="Custom 3-Band EQ (/devices)" />
      <p align="center"><strong>4. Speaker Voicing EQ (<code>/devices</code>)</strong><br>Dedicated 3-band custom woofer curve for Xiaomi LX06 and 10-band EchoMuse curve for Echo Dot 2</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/assets/console-en-services-light.png" alt="AI Brain Services (/services)" />
      <p align="center"><strong>5. LLM, ASR, TTS &amp; Master Brain (<code>/services</code>)</strong><br>Primary/fallback LLMs (DeepSeek / GLM / OpenAI), Qwen3-ASR, Volcengine TTS &amp; Master Family Agent config</p>
    </td>
    <td width="50%">
      <img src="docs/assets/console-en-ha-readback-light.png" alt="Home Assistant Readback (/tools)" />
      <p align="center"><strong>6. Home Assistant Closed-Loop Readback (<code>/tools</code>)</strong><br>Auto-discovered Assist entities with mandatory post-action state readback verification</p>
    </td>
  </tr>
</table>

---

## Per-Device Install Guides & AI Coding Agent Prompts (Tracks A–F)

### Track A: Xiaomi AI Speaker Pro (`LX06`) — Adaptive 256 MB / 128 MB Deploy

#### Prerequisites
1. **Model & Memory Check**: Black cylinder **Xiaomi AI Speaker Pro (`LX06`, A113X `aarch64`)**. Always run `grep ^MemTotal /proc/meminfo` over SSH first to identify **256 MB (`>= 180,000 kB`)** vs. **128 MB (`< 180,000 kB`)**.
2. **Root SSH Unlocked**: Enable root SSH (port 22) via [idootop/open-xiaoai](https://github.com/idootop/open-xiaoai).
3. **If 128 MB Batch**: With a NAS/server, deploy **Track C (Full Docker `hm-core`)** first and use `--thin`; without a NAS, use `--standalone-asr` directly (`v0.2.1` Releases include zero-compile prebuilt archives for both).

#### Manual Commands (`v0.2.1` ships zero-compile prebuilt Release assets with Issue #13 music-wake fixes)
```bash
git clone https://github.com/yes999zc/home-mate-gateway-linux.git
cd home-mate-gateway-linux

# Option A1 — 256 MB LX06 (100% on-speaker dual-wake):
./tools/pack_lx06_bundle.sh
python3 -m http.server 18089 --directory build/lx06 &
./deploy/lx06/install-lx06.sh --device-ip 192.168.1.50 --kws-url http://192.168.1.10:18089/hm-kws-lx06.tar.xz

# Option A2 — 128 MB LX06 + NAS (Recommended; zero-compile prebuilt Thin Gateway -> NAS Full Docker Core):
mkdir -p build/lx06 && for f in hm-lx06-thin.tar.xz hm-lx06-thin.sha256 init.sh unxz SHA256SUMS.txt; do
  curl -fL "https://github.com/yes999zc/home-mate-gateway-linux/releases/download/v0.2.1/$f" -o "build/lx06/$f"
done && chmod +x build/lx06/init.sh build/lx06/unxz
./deploy/lx06/install-lx06.sh --thin --device-ip 192.168.1.50 --core-addr 192.168.1.10:8932 --device-id lx06-living --core-token "<TOKEN>"

# Option A3 — 128 MB LX06 without NAS (Standalone Pure-ASR trial; zero-compile main bundle, no local KWS):
mkdir -p build/lx06 && for f in hm-bundle.tar.xz hm-bundle.sha256 init.sh unxz SHA256SUMS.txt; do
  curl -fL "https://github.com/yes999zc/home-mate-gateway-linux/releases/download/v0.2.1/$f" -o "build/lx06/$f"
done && chmod +x build/lx06/init.sh build/lx06/unxz
./deploy/lx06/install-lx06.sh --standalone-asr --device-ip 192.168.1.50 --device-id lx06-standalone
```

#### Let an AI Coding Agent Deploy LX06 (Auto-Detects 256 MB vs Dual 128 MB Modes)
Copy and paste into **Claude Code, Cursor, Codex, or Antigravity** *(replace the example IPs `192.168.1.50` and `192.168.1.10` with your real LAN IPs; note "no NAS" if you want 128 MB standalone pure-ASR)*:
```text
Help me deploy Home Mate (XiaoRui) onto my Xiaomi AI Speaker Pro (LX06, root SSH enabled via open-xiaoai):
[Replace the example IPs below with your real LAN IPs]
- LX06 Speaker SSH: root@192.168.1.50
- LAN NAS / Host IP: 192.168.1.10 (if I don't have a NAS, use 128 MB Standalone Pure-ASR mode)

Follow these strict rules:
1. NEVER modify stock SquashFS partitions (mtd4 / mtd5). Use only non-invasive Storage Scheme A under /data/hm and /data/init.sh.
2. Clone https://github.com/yes999zc/home-mate-gateway-linux.git (and https://github.com/yes999zc/home-mate.git side-by-side if building 256 MB from source or deploying NAS Docker).
3. SSH into root@<SPEAKER_IP> and inspect `uname -m`, `grep ^MemTotal /proc/meminfo`, and `df -k /data /tmp`:
   - If MemTotal >= 180000 kB (256 MB batch -> On-Speaker Dual-Wake):
     a) Verify /data has >= 6000 KB free, pack with `./tools/pack_lx06_bundle.sh`, and serve `build/lx06/` on <HOST_IP>:18089 (confirm HTTP 200 on `hm-kws-lx06.tar.xz`).
     b) Run `./deploy/lx06/install-lx06.sh --device-ip <SPEAKER_IP> --kws-url http://<HOST_IP>:18089/hm-kws-lx06.tar.xz`.
     c) Verify `hm-core`, `hm-gateway`, and `hm-kws` are running, `http://<SPEAKER_IP>:8930` loads HTTP 200, and `/api/v0/mode` shows LX06 KWS `0.20 / 2.50`.
   - If MemTotal < 180000 kB (128 MB batch — download prebuilt Release `v0.0.54+` assets into `build/lx06/` and verify `SHA256SUMS.txt` without Rust compilation):
     * [Preferred w/ NAS -> Thin Gateway]:
       a) Deploy standard **Full Docker `hm-core`** (NOT `--slim`, `HM_GATEWAY_ALLOW_LAN=1`) from `yes999zc/home-mate` on <HOST_IP> (`docker compose up -d`) and pair an admin token.
       b) Download `hm-lx06-thin.tar.xz`, `hm-lx06-thin.sha256`, `init.sh`, and `unxz`, then run `./deploy/lx06/install-lx06.sh --thin --device-ip <SPEAKER_IP> --core-addr <HOST_IP>:8932 --core-token "<TOKEN>"`.
       c) Verify ONLY `hm-gateway` runs on the speaker and it appears online at `http://<HOST_IP>:8930`.
     * [No-NAS Trial -> Standalone Pure-ASR]:
       a) Confirm `/data` has >= 5500 KB free; download `hm-bundle.tar.xz`, `hm-bundle.sha256`, `init.sh`, and `unxz`.
       b) Run `./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <SPEAKER_IP>`.
       c) Verify ONLY `hm-core` (`HM_VOICE_EVENTS=0`) and `hm-gateway` (no `hm-kws`) run, `/tmp` stays < 45%, and `http://<SPEAKER_IP>:8930` returns HTTP 200.
     * [Optional DIY (Say "XiaoAi TongXue" to Interrupt Playback in 128 MB Non-KWS Mode)]: Upstream keeps stock `pns` paused during Home Mate playback for 256 MB dual-wake stability. If I want to interrupt playback by waking stock XiaoAi in non-KWS mode, customize `crates/gateway/src/firmware/lx06_vendor.rs` (`wants_pns` under `!local_kws_enabled` + `instruction.log` native-wake playback stop) locally and rebuild via `./tools/build_firmware_lx06.sh`.
4. Never commit real IPs or tokens to Git. Pair a household admin token and save it to `~/.home-mate/` (chmod 600).
```

---

### Track B: Amazon Echo Dot 2 (`RS03QR` / `AEOBC`) — From Stock to Talking

#### Step-by-Step Prerequisites (Where `emOS` Comes From)
Home Mate runs **100% on-device** on top of **`emOS`** — a minimal Linux userspace originally created by the upstream **[`wilbowes/EchoMuse`](https://github.com/wilbowes/EchoMuse)** project that keeps your Dot 2's stock MediaTek 3.18 kernel and 7-mic/3.5mm audio hardware while removing Amazon's FireOS/Android userspace completely.

1. **Step 0 — Unlock Bootrom via `firebreak` (`amonet`)**:
   - **Do NOT update a brand-new/stock Dot 2 via the Alexa App before unlocking.**
   - Connect your 2nd-Gen Echo Dot (`RS03QR` / `AEOBC`) over Micro-USB and unlock it using **[`yes999zc/firebreak`](https://github.com/yes999zc/firebreak)** (`uvx firebreak@latest`). **Save your stock `p10` partition backup safely.**
2. **Step 1 — Flash Upstream `emOS` from `wilbowes/EchoMuse`**:
   - Clone **[`wilbowes/EchoMuse`](https://github.com/wilbowes/EchoMuse)** and follow its root **[`SETUP.md`](https://github.com/wilbowes/EchoMuse/blob/main/SETUP.md)** and **[`emos/`](https://github.com/wilbowes/EchoMuse/tree/main/emos)** wizard (`emos-v0.10+`) to build and flash `emOS` around **your own speaker's kernel/DTB**. *(We intentionally delegate `emOS` flashing to upstream EchoMuse — `emOS` is not a one-way door; `/init recovery` returns to TWRP anytime.)*
3. **Step 2 — Connect Wi-Fi Over USB Serial**:
   - Plug the Dot 2 into your Mac/Linux host via Micro-USB, open the USB serial console (`/dev/cu.usbmodem*` on macOS or `/dev/ttyACM*` on Linux), verify `cat /etc/os-release` reports `ID=emos`, and run **`em-wifi`** to join your home Wi-Fi and obtain a LAN IP.

#### Step 3 — Build, Self-Sign & Generate Bootstrap Seed (First-Time Setup)
> **Host Toolchain Prerequisites (macOS or Linux)**: Rust (`rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf` + `rustup component add llvm-tools` / `rust-lld`), `zig` + `cargo-zigbuild`, Node.js 20+, Python 3 + `pyserial`, and the Sherpa-ONNX aarch64 KWS sidecar bundle at `~/.home-mate/kws-build/bundle` (assembled via `home-mate-gateway-linux/kws/build.sh` + `kws/assemble.sh`).

Clone both repositories side by side (`hm-provision.sh` and `build_bootstrap.py` automatically find `../home-mate-gateway-linux`):
```bash
git clone https://github.com/yes999zc/home-mate.git
git clone https://github.com/yes999zc/home-mate-gateway-linux.git
cd home-mate

# 1. Generate YOUR OWN Ed25519 signing keypair (outside Git) and embed your pubkey into hm-release:
cargo build -p hm-release
./target/debug/hm-release keygen --out ~/.home-mate/signing/release-signing-key.hex
./target/debug/hm-release pubkey --key ~/.home-mate/signing/release-signing-key.hex > deploy/release/release-pubkey.hex
./tools/build_release.sh             # aarch64 static hm-release carrying YOUR pubkey
cargo build -p hm-release            # refresh host verifier with YOUR pubkey

# 2. Build full hm-core (aarch64), Vue 3 console, and Dot 2 gateway (armv7 — NEVER raw cargo zigbuild!):
./tools/build_core.sh
(cd web && npm install && npm run build)
(cd ../home-mate-gateway-linux && ./tools/build_firmware.sh)

# 3. Assemble & sign home-mate-release.tar (see deploy/release/README.md for exact layout):
VER=$(date +%Y.%m.%d)-1
REL="build/release-$VER"
mkdir -p "$REL/components/model"
cp target/aarch64-unknown-linux-musl/release/hm-core "$REL/components/core-aarch64"
cp ../home-mate-gateway-linux/target/armv7-unknown-linux-musleabihf/release/home-mate-device-gateway "$REL/components/firmware-armv7"
cp -a web/dist "$REL/components/web"
# Download the audited Silero VAD v4 16 kHz ONNX (643,854 B, SHA-256 verified by hm-release pack):
curl -fL https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx \
  -o "$REL/components/model/silero_vad.onnx"
./target/debug/hm-release pack --dir "$REL" --out "build/release/home-mate-release-$VER" \
  --serial 1 --version "$VER" --key ~/.home-mate/signing/release-signing-key.hex \
  --model AEOBC --profile dot2d-emos --firmware-min 0.0.44 --firmware-max 0.9.99

# 4. Build the per-device bootstrap seed (requires Sherpa-ONNX KWS bundle at ~/.home-mate/kws-build/bundle;
#    pass --allow-empty-wake-acks for your household's very first Dot 2 before TTS is configured):
python3 tools/build_bootstrap.py \
  --device-id dot2-living \
  --release "build/release/home-mate-release-$VER.tar" \
  --allow-empty-wake-acks
```

#### Step 4 — Provision Over USB Serial (`tools/hm-provision.sh`)
```bash
# 1. Read-only dry-run preflight (touches zero bytes on the speaker):
./tools/hm-provision.sh --device-id dot2-living \
  --seed "build/bootstrap/home-mate-bootstrap-dot2-living-$VER.tar.gz" \
  --release "build/release/home-mate-release-$VER.tar" \
  --serial /dev/cu.usbmodem8401 --ip 192.168.1.73 \
  --wake-word "Hey Mate" --dry-run

# 2. Remove --dry-run to install, activate (health self-checks), pair token & optionally clone config:
./tools/hm-provision.sh --device-id dot2-living \
  --seed "build/bootstrap/home-mate-bootstrap-dot2-living-$VER.tar.gz" \
  --release "build/release/home-mate-release-$VER.tar" \
  --serial /dev/cu.usbmodem8401 --ip 192.168.1.73 \
  --wake-word "Hey Mate"
```
*(Open `http://<DOT2_IP>:8930` to configure your LLM / ASR / TTS & Home Assistant — `hm-core` will auto-synthesize wake acks once TTS is saved. Never copy per-unit acoustic calibration across different Dot 2 units.)*

#### Let an AI Coding Agent Set Up Echo Dot 2 End-to-End (From Stock or emOS)
Copy and paste into **Claude Code, Cursor, Codex, or Antigravity** *(replace the example values below with your real serial port, LAN IP, and preferred wake word)*:
```text
Help me deploy Home Mate onto my Amazon Echo Dot 2nd Gen (RS03QR / AEOBC):
[Replace the example values below with your own]
- Current speaker state: <stock / already unlocked via firebreak / already running emOS on Wi-Fi>
- USB Serial Port: /dev/cu.usbmodem8401   (or auto-detect via `ls /dev/cu.usbmodem* /dev/ttyACM*`)
- Speaker LAN IP:  192.168.1.73           (after running `em-wifi` on emOS)
- Desired Node ID & Wake Word: dot2-living / "Hey Mate" (customize to English or Chinese)
- (Optional) Existing Reference Speaker IP: none

Follow this exact end-to-end checklist safely:
1. Prerequisites (guide me interactively; NEVER auto-flash p10 without my explicit confirmation):
   - If still stock: guide me through unlocking Bootrom with `yes999zc/firebreak` (`uvx firebreak@latest`) and saving my stock `p10` backup.
   - If not yet on emOS: guide me to clone upstream `https://github.com/wilbowes/EchoMuse` and flash `emOS` (`emos/` directory, `emos-v0.10+`) around my own kernel/DTB, then run `em-wifi` over USB serial until `cat /etc/os-release` shows `ID=emos` and `wlan0` has an IP.
2. Clone `https://github.com/yes999zc/home-mate.git` and `https://github.com/yes999zc/home-mate-gateway-linux.git` side by side (`hm-provision.sh` and `build_bootstrap.py` auto-detect `../home-mate-gateway-linux`).
3. Build & Self-Sign (check `deploy/release/README.md`):
   - Generate my own Ed25519 key at `~/.home-mate/signing/release-signing-key.hex` (chmod 600, outside Git), write its pubkey into `deploy/release/release-pubkey.hex`, and rebuild `hm-release` (`./tools/build_release.sh` + `cargo build -p hm-release`).
   - Build full `hm-core` (`./tools/build_core.sh`), `web/dist`, and Dot 2 gateway (`./tools/build_firmware.sh` in `home-mate-gateway-linux` — NEVER raw `cargo zigbuild`!).
   - Pack & sign `home-mate-release.tar` via `hm-release pack`, then build the per-node seed via `python3 tools/build_bootstrap.py --device-id dot2-living --release <tar> --allow-empty-wake-acks` (after preparing the Sherpa-ONNX KWS bundle at `~/.home-mate/kws-build/bundle`).
4. Provision safely:
   - Run `./tools/hm-provision.sh ... --dry-run` first and show me the preflight output (`ID=emos`, `/data/emos/sockets`, IP).
   - After I confirm, run without `--dry-run`, verify health checks, save the token to `~/.home-mate/dot2-living.token` (chmod 600), and verify `http://<SPEAKER_IP>:8930` loads HTTP 200.
5. Never commit real IPs, tokens, or signing keys to Git, and never copy acoustic calibration parameters from another Dot 2 unit.
```

---

### Track C: NAS / Docker Full Core (Multi-Gateway Hub for ESP32-S3, 128 MB LX06 & Android)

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

### Track D: Android Universal Terminal (Smart Displays, 86 Panels, Tablets & Old Phones)

Turn any Android 5–16 device (smart display, 4-inch 86 wall panel, tablet, primary phone, or spare old phone) into a Home Mate far-field voice terminal & whole-house controller in 3 minutes with **zero hardware unlocking**:

1. **Choose Your APK** from **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android/releases)** (`v2.6.0`):
   - **`full-arm64` (~15 MB)** — Recommended for modern 64-bit phones/tablets (offline KWS included, smallest full package).
   - **`universal` (~23 MB)** — Includes both `arm64-v8a` + `armeabi-v7a` offline KWS (best for 32-bit 86 wall panels, older tablets, the Phicomm R1, or if unsure).
   - **`slim` (~365 KB)** — Ultra-lightweight pure-Java client without offline KWS (for pure remote control / tap-to-talk / text chat).
2. **Connect**: Tap **Scan LAN** (discovers Cores over UDP `:8933`) or add `http://<CORE_IP>:8930` manually, enter your household token (or enable `lan_gateway_exempt` on your Core), and start talking!
3. **Auto-Updates**: Checks **GitHub Releases** by default with ABI-aware APK selection (and also supports custom LAN `version.json` mirrors).

> **No NAS? No Docker?** Use the **Standalone Companion Core** instead — the `companion/android-core/` APK runs `hm-core` on the device itself (Phicomm R1, spare phone, tablet, or 86 panel). See **[Track F](#track-f-phicomm-r1--android-standalone-core-companionandroid-core--zero-nas-all-in-one-node)** and [`docs/android-standalone-core.md`](docs/android-standalone-core.md).

#### Let an AI Coding Agent Set Up or Build the Android Gateway
```text
Help me connect (or build from source) the Home Mate Android Universal Gateway (`https://github.com/yes999zc/home-mate-gateway-android`) against my Home Mate Core at 192.168.1.10:
1. Verify `http://192.168.1.10:8930/api/v0/auth` is reachable, `HM_GATEWAY_ALLOW_LAN=1` is enabled on `:8932`, and UDP `:8933` is open for auto-discovery.
2. Recommend the right APK variant (`full-arm64` for 64-bit phones, `universal` for 32-bit 86 wall panels / older devices, `slim` for lightweight control-only).
3. If building locally from source, run `./tools/test_jvm.sh` and `./tools/build_apk.sh` (using a dedicated release keystore for public distribution, never debug credentials).
4. After install, verify: the app discovers/connects to `http://192.168.1.10:8930` (Devices page shows this Core online), a spoken wake phrase triggers a reply, and one Home Assistant command completes with post-action state readback. Never commit real tokens or IPs to Git.
```

---

### Track E: ESP32-S3 Smart Display & Voice Terminal (CHD 3.5" / CubeBox / Headless)

Connect standalone **ESP-IDF 6.1** ESP32-S3 hardware natively to `hm-core v0.6.0+` over Northbound v2 via **[yes999zc/home-mate-gateway-esp32](https://github.com/yes999zc/home-mate-gateway-esp32)** (`v0.1.1`):

1. **Choose Your Board Profile** (prebuilt firmware & `SHA256SUMS.txt` on **[Releases](https://github.com/yes999zc/home-mate-gateway-esp32/releases/tag/v0.1.1)**):
   - **`chd-esp32s3-box-lcd35`** — 3.5" 480×320 Paper-and-Ink Desktop Terminal, hardware-referenced ES7210 AEC, **Full-Duplex S2S**, WakeNet9, 0°/180° auto-rotation, and `DisplayImage` screen-cast.
   - **`xingzhi-cube-1.54tft`** — 1.54" 240×240 CubeBox companion display with `DisplayImage` and half-duplex voice.
   - **`esp32s3-headless`** — Zero-LVGL headless ESP32-S3 voice node with Kconfig I2S pins & status LED.
2. **Build or Flash**:
   ```bash
   git clone https://github.com/yes999zc/home-mate-gateway-esp32.git
   cd home-mate-gateway-esp32
   # Build CHD 3.5" landscape full-duplex terminal (requires ESP-IDF 6.1):
   idf.py -B build-chd -DSDKCONFIG=build-chd/sdkconfig \
     -DSDKCONFIG_DEFAULTS="sdkconfig.defaults;boards/chd-esp32s3-box-lcd35.defaults" \
     set-target esp32s3 build
   # Flash application (preserving NVS @ 0x9000 and assets @ 0x800000):
   esptool.py --chip esp32s3 -p /dev/cu.usbmodem* write_flash @build-chd/flash_args
   ```
3. **Connect**: Configure Wi-Fi via SoftAP on first boot; the terminal auto-discovers your `hm-core v0.6.0+` via UDP `:8933` and connects to `:8932`. Push PNG/JPEG previews directly from the Web Console's **DisplayImage** card or `POST /api/v0/devices/{id}/display/image`.

#### Let an AI Coding Agent Flash & Pair an ESP32-S3 Terminal
```text
Help me flash and connect my ESP32-S3 board (CHD 3.5" LCD / Xingzhi Cube 1.54" / Headless) using https://github.com/yes999zc/home-mate-gateway-esp32 (`v0.1.1`) to my Home Mate Core `v0.6.0` at 192.168.1.10:
1. Verify `http://192.168.1.10:8930/api/v0/status` reports `hm-core v0.6.0+` with `HM_GATEWAY_ALLOW_LAN=1` (`:8932` & UDP `:8933`).
2. Download the matching board firmware bundle from `yes999zc/home-mate-gateway-esp32` Release `v0.1.1` (verify `SHA256SUMS.txt`) or build with ESP-IDF 6.1 using the board's `boards/*.defaults`.
3. Flash over USB without erasing `nvs` (`0x9000`) or `assets` (`0x800000`), verify serial boot & reconnection to `192.168.1.10:8932`, confirm volume cap <= 65 on CHD 3.5", and test `DisplayImage` push from the Web Console.
```

---

### Track F: Phicomm R1 / Android Standalone Core (`companion/android-core/`) — Zero-NAS All-in-One Node

No NAS, no Docker, no speaker unlocking: the **Standalone Companion Core** APK packages a slim Android NDK build of `hm-core` (`libhmcore.so`) plus the Web Console static assets, and turns an unrooted **Phicomm R1 smart speaker, spare Android phone, tablet, or 4-inch 86 wall panel** into a self-contained all-in-one Home Mate node — `hm-core` + the Android gateway talking over loopback `127.0.0.1:8932`, Web Console on `:8930` (see [`docs/android-standalone-core.md`](docs/android-standalone-core.md) / [中文文档](docs/android-standalone-core.zh-CN.md)):

1. **Choose Your Companion APK** (built from this repo via `./tools/build_android_core_apk.sh`):
   - **`universal` (armeabi-v7a + arm64-v8a)** — dual-ABI dev build for any spare Android device.
   - **`armeabi-v7a`** — compact build sized for the 32-bit Phicomm R1 (RK3229, 512 MB RAM); the bundled `phicomm-r1.env` profile auto-applies real low-RAM tuning (small SQLite cache/mmap, 2 Tokio workers), auto-detected via `HM_PROFILE` and visible in `/api/v0/status`.
2. **Install & Launch** on the R1 (stock R1 `adbd` blocks bare `pm install`, so invoke `pm` via `app_process` — exact commands in the doc), or install normally on any spare Android device.
3. **Pair the built-in Android gateway to loopback** (`provision_r1.py --core-host 127.0.0.1`): the companion defaults to `HM_GATEWAY_BIND=127.0.0.1:8932` with `HM_GATEWAY_ALLOW_LAN=0` + `HM_GATEWAY_LOCK_LOOPBACK=1`, so the gateway stays strictly loopback even after household token pairing (an explicit **Allow LAN gateways** toggle opts out).
4. **Configure**: open `http://<R1_IP>:8930/` and set ASR / LLM / TTS — the node wakes, talks, and controls Home Assistant entirely on its own.
5. **Boot auto-start**: a foreground `CoreHostService` + `CoreBootReceiver` supervise `libhmcore.so` from `nativeLibraryDir` with app-private storage; `rustls` + `webpki-roots` keep modern TLS working on Android 5.1's expired CA store.

#### Let an AI Coding Agent Deploy the R1 Standalone Companion
```text
Help me deploy the Home Mate Standalone Companion Core (https://github.com/yes999zc/home-mate, companion/android-core/) onto my Phicomm R1 speaker at 192.168.1.60 (ADB over Wi-Fi reachable, stock firmware, NOT rooted):
1. Build the companion APK from a clone of https://github.com/yes999zc/home-mate: `./tools/build_android_core_apk.sh --abi armeabi-v7a` (or --abi universal for a spare phone/tablet), and verify the emitted SHA256SUMS.txt.
2. Install the APK on the R1 (use the app_process `pm install` workaround from docs/android-standalone-core.md — stock adbd blocks bare pm install) and start homes.mymate.core/.CoreMainActivity.
3. Point the on-device Android gateway to loopback: python3 ../home-mate-gateway-android/tools/provision_r1.py --ip <R1_IP> --skip-install --skip-prep --no-verify --core-host 127.0.0.1 --room "Study".
4. Verify http://<R1_IP>:8930/ loads, /api/v0/status shows "profile":"phicomm-r1" and the gateway connected on 127.0.0.1:8932, then guide me through ASR/LLM/TTS setup.
5. Never disable the loopback gateway lock or ship real tokens/keystores; the companion stays a local all-in-one node unless I explicitly enable Allow LAN gateways.
```

---

## First-Time Console Setup: LLM, ASR, TTS & Wake Word

No NAS, no Docker, no speaker unlocking: the **Standalone Companion Core** APK packages a slim Android NDK build of `hm-core` (`libhmcore.so`) plus the Web Console static assets, and turns an unrooted **Phicomm R1 smart speaker, spare Android phone, tablet, or 4-inch 86 wall panel** into a self-contained all-in-one Home Mate node — `hm-core` + the Android gateway talking over loopback `127.0.0.1:8932`, Web Console on `:8930` (see [`docs/android-standalone-core.md`](docs/android-standalone-core.md) / [中文文档](docs/android-standalone-core.zh-CN.md)):

1. **Choose Your Companion APK** (prebuilt companion APKs ship with the upcoming `v0.6.0` release; the `./tools/build_android_core_apk.sh` build script lands with `v0.6.0`, while the `companion/android-core/` sources are already in this repo):
   - **`universal` (armeabi-v7a + arm64-v8a)** — dual-ABI dev build for any spare Android device.
   - **`armeabi-v7a`** — compact build sized for the 32-bit Phicomm R1 (RK3229, 512 MB RAM); the bundled `phicomm-r1.env` profile auto-applies real low-RAM tuning (small SQLite cache/mmap, 2 Tokio workers), auto-detected via `HM_PROFILE` and visible in `/api/v0/status`.
2. **Install & Launch** on the R1 (stock R1 `adbd` blocks bare `pm install`, so invoke `pm` via `app_process` — exact commands in the doc; first install goes over **ADB over Wi-Fi**), or install normally on any spare Android device.
3. **Pair the built-in Android gateway to loopback** (`provision_r1.py --core-host 127.0.0.1`, shipped by the gateway repo with the upcoming `v2.6.0` release): the companion defaults to `HM_GATEWAY_BIND=127.0.0.1:8932` with `HM_GATEWAY_ALLOW_LAN=0` + `HM_GATEWAY_LOCK_LOOPBACK=1`, so the gateway stays strictly loopback even after household token pairing (an explicit **Allow LAN gateways** toggle opts out).
4. **Configure**: open `http://<R1_IP>:8930/` and set ASR / LLM / TTS — the node wakes, talks, and controls Home Assistant entirely on its own.
5. **Boot auto-start**: a foreground `CoreHostService` + `CoreBootReceiver` supervise `libhmcore.so` from `nativeLibraryDir` with app-private storage; `rustls` + `webpki-roots` keep modern TLS working on Android 5.1's expired CA store.

#### R1 Normal Install Flow (End-to-End, `tools/provision_r1.py`)

The normal R1 install is one script: `tools/provision_r1.py` in **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android)** (ships with the upcoming `v2.6.0` release — until then, use the manual `app_process` commands in [`docs/android-standalone-core.md`](docs/android-standalone-core.md)). It installs **both** APKs — the standalone Core companion (`homes.mymate.core`) and the Android gateway (`homes.mymate.gateway`) — and pairs the gateway to the on-device Core:

1. **Prerequisites**:
   - A **stock, unrooted Phicomm R1** with **ADB over Wi-Fi enabled** (R1 Settings → network/developer options: enable ADB over network), on the same LAN as your computer.
   - A Mac/PC with `adb` (Android platform-tools) on `PATH` (`adb version` must work).
   - Both APK files available locally: the **Core companion** (`companion/android-core/`, `armeabi-v7a`) built with `./tools/build_android_core_apk.sh --abi armeabi-v7a` (sources are already in this repo; the build script and prebuilt APKs ship with the upcoming `v0.6.0` release) and the **Android gateway** (`universal`) built or downloaded from the gateway repo.
2. **Connect**: `adb connect <R1_IP>:5555` (the R1 ADB-over-Wi-Fi port), confirm with `adb devices -l`.
3. **Run the script**: `python3 tools/provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "Study"` (point it at your two APK files per the `v2.6.0` R1 guide). The script then performs, in order:
   - **Pre-install hygiene**: wipes stale Home Mate APKs from `/data/local/tmp`, force-stops `homes.mymate.core` and `homes.mymate.gateway`, and checks `/data` free space (`df`).
   - **APK pull over LAN HTTP — no big `adb push`**: serves your two APK files over LAN HTTP and pushes a small bundled **downloader DEX** to the R1, which pulls the APKs itself (stock R1 `adbd` chokes on large pushes).
   - **Detached install with result polling**: invokes `pm install` through `app_process` (stock R1 `adbd` blocks bare `pm install`) in the background and polls until the install result is reported. **Never re-issue `pm install` while another install is still in flight.**
   - **Boot auto-start**: `CoreBootReceiver` + the foreground `CoreHostService` bring the node up immediately and on every reboot.
   - **Version readback**: queries both packages (`homes.mymate.core` / `homes.mymate.gateway`) and verifies the installed versions match the APKs you supplied.
   - **Stable device id**: `--device-id r1-study` persists via the system settings store across reinstalls (no orphan `android-rk322x-box-*` device rows).
4. **Verify & configure**: open `http://<R1_IP>:8930/` — `/api/v0/status` should report `"profile":"phicomm-r1"` with the gateway connected on loopback `127.0.0.1:8932` — then configure ASR / LLM / TTS (and Home Assistant) exactly as in **First-Time Console Setup** below.

#### Let an AI Coding Agent Deploy the R1 Standalone Companion
```text
Help me deploy the Home Mate Standalone Companion Core onto my Phicomm R1 speaker:
[Replace the example values below with your own]
- R1 LAN IP: 192.168.1.60 (stock firmware, NOT rooted, ADB over Wi-Fi enabled in R1 settings)
- adb: must be on PATH (`adb version` works); computer and R1 on the same LAN
- APK files: core companion APK (companion/android-core, armeabi-v7a) + Android gateway APK (universal), built from source or downloaded from Releases (prebuilt APKs ship with the upcoming Core v0.6.0 / gateway v2.6.0 releases)
- Desired device id & room: r1-study / "Study"
- Mode: standalone all-in-one — gateway paired to the on-device Core over loopback 127.0.0.1:8932

Follow this exact end-to-end checklist safely:
1. Preflight: run `adb connect 192.168.1.60:5555`, confirm the device appears in `adb devices -l` (Phicomm R1 / RK3229), and check free storage with `adb -s 192.168.1.60:5555 shell df -k /data`. NEVER flash, unlock, or root the speaker — this flow only installs normal APKs.
2. Install & provision with the shipped script: run `python3 ../home-mate-gateway-android/tools/provision_r1.py --ip 192.168.1.60 --device-id r1-study --core-host 127.0.0.1 --room "Study"` (point it at my two APK files per the v2.6.0 R1 guide; provision_r1.py ships with the upcoming gateway v2.6.0 release — until then use the manual app_process steps in docs/android-standalone-core.md). Let the script do its pre-install hygiene (stale APK wipe, force-stop homes.mymate.core/.gateway, df /data check), pull the APKs over LAN HTTP via its bundled downloader DEX (no large adb push), and run the detached app_process `pm install` with result polling. NEVER re-issue `pm install` while another install is still in flight — always wait for the polled result first.
3. Verify install & auto-start: read back both package versions (`adb -s 192.168.1.60:5555 shell dumpsys package homes.mymate.core | grep versionName`, then the same for homes.mymate.gateway) and confirm they match the APKs I supplied; reboot the R1 once and confirm the node auto-starts (CoreBootReceiver) and `http://192.168.1.60:8930` returns HTTP 200 again.
4. Verify pairing & identity: `curl http://192.168.1.60:8930/api/v0/status` must report `"profile":"phicomm-r1"`, the gateway connected on 127.0.0.1:8932, and device id `r1-study` (the id must persist across reinstalls — never leave orphan `android-rk322x-box-*` rows).
5. Guide me through first-time config at `http://192.168.1.60:8930` (ASR/LLM/TTS, optional S2S full-duplex card, Home Assistant) and pair a household admin token (save it outside Git, chmod 600). Safety rules: never disable the loopback gateway lock (`HM_GATEWAY_LOCK_LOOPBACK=1`) or enable Allow-LAN gateways unless I explicitly ask; never commit real IPs, tokens, or keystores to Git; never copy acoustic calibration between different R1 units; never flash anything.
```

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
