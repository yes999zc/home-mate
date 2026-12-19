# Third-Party Licenses & Notices

Home Mate (小瑞) incorporates or interoperates with the following open-source software components and model assets. We gratefully acknowledge their authors and maintainers.

## 1. Rust Crates & Runtime Libraries

| Component | Version | License | Usage & Notes |
| :--- | :--- | :--- | :--- |
| `tokio` / `axum` / `tower` / `hyper` | 1.x / 0.8.x / 0.5.x / 1.x | `MIT` | Async runtime and HTTP/WebSocket management plane |
| `tracing-appender` | `0.2.5` | `MIT` | Non-blocking lossy stdout tracing writer |
| `crossbeam-channel` / `crossbeam-utils` | `0.5.17` / `0.8.23` | `MIT OR Apache-2.0` | Bounded non-blocking log channel (transitive via `tracing-appender`) |
| `serde` / `serde_json` | 1.0.x | `MIT OR Apache-2.0` | JSON / LDJSON wire serialization |
| `rusqlite` / `libsqlite3-sys` (bundled SQLite) | `0.43.0` / `0.40.0` | `MIT` / `Public Domain` | Embedded SQLite state persistence |
| `symphonia` (`symphonia`, `symphonia-core`, `symphonia-bundle-flac`, `symphonia-bundle-mp3`, `symphonia-codec-aac`, `symphonia-codec-pcm`, `symphonia-format-isomp4`, `symphonia-format-riff`, `symphonia-metadata`, `symphonia-utils-xiph`) | `0.5.5` | `MPL-2.0` | Unmodified audio stream decoding library; source code available upstream at https://github.com/pdeljanov/Symphonia (MPL-2.0 §3.2(a) notice) |
| `tokio-tungstenite` / `tungstenite` | 0.30.0 | `MIT` / `MIT OR Apache-2.0` | Home Assistant WebSocket client and gateway transport |
| `rustls` / `tokio-rustls` / `hyper-rustls` | `0.23.46` / `0.26.x` / `0.27.10` | `Apache-2.0 OR ISC OR MIT` | Pure-Rust TLS implementation |
| `rustls-webpki` | `0.103.16` | `ISC` | TLS X.509 certificate verification (Copyright 2015 Brian Smith) |
| `untrusted` | `0.9.0` | `ISC` | Safe zero-copy parser primitives for `ring` and `rustls-webpki` (Copyright 2015-2016 Brian Smith) |
| `ring` | `0.17.14` | `Apache-2.0 AND ISC` | Cryptographic primitives for TLS (`rustls` backend) |
| `webpki-roots` | `0.26.11` / `1.0.11` | `CDLA-Permissive-2.0` | Mozilla root CA certificates for pure-Rust TLS |
| `chacha20poly1305` / `aead` / `zeroize` | `0.10.1` & `0.11.0` / `0.5.2` & `0.6.1` / `1.9.1` | `Apache-2.0 OR MIT` | Vault AEAD secret sealing (`enc:v1:`) and Sendspin Noise transport (`snow`) |
| `open-cast-rx` (`sendspin` feature only) | `0.1.0` (`e2b1c7f`) | `Apache-2.0 OR MIT` | Clean-room pure-Rust Sendspin v1 audio receiver library (`https://github.com/yes999zc/open-cast-rx`) |
| `snow` | `0.10.3` | `Apache-2.0 OR MIT` | Pure-Rust Noise `KKpsk2` protocol handshake & cipher (`open-cast-rx` `sendspin` feature) |
| `ed25519-dalek` | `2.2.0` | `BSD-3-Clause` | Release manifest signature verification (`hm-release`); Copyright (c) 2017-2019 isis agora lovecruft |
| `curve25519-dalek` | `4.1.3` (`hm-release`) & `5.1.0` (`hm-core`) | `BSD-3-Clause` | Elliptic-curve arithmetic for `ed25519-dalek` (`hm-release`) and `snow` Sendspin Noise DH (`hm-core`); Copyright (c) 2016-2021 isis agora lovecruft, Henry de Valence; derivative portions Copyright (c) 2012 The Go Authors |
| `subtle` | `2.6.1` | `BSD-3-Clause` | Constant-time cryptographic equality/selection (`chacha20poly1305`, `rustls`, `ed25519-dalek`, `curve25519-dalek`); Copyright (c) 2016-2017 Isis Agora Lovecruft, Henry de Valence; Copyright (c) 2016-2024 Isis Agora Lovecruft |
| `encoding_rs` | `0.8.44` | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | Character encoding conversion (transitive via `multer`/`axum` and `symphonia`); Copyright © WHATWG (Apple, Google, Mozilla, Microsoft) |
| `matchit` | `0.8.4` | `MIT AND BSD-3-Clause` | HTTP radix router (transitive via `axum`; incorporates `httprouter` Copyright (c) 2013 Julien Schmidt) |
| `foldhash` | `0.2.0` | `Zlib` | Fast non-cryptographic hash (transitive via `hashbrown`/`hashlink`/`rusqlite`); Copyright (c) 2024 Orson Peters |
| `zlib-rs` | `0.6.8` | `Zlib` | Pure-Rust zlib implementation (optional dependency of `flate2` in `Cargo.lock` via `tract-nnef`); Copyright (C) 2024 Trifecta Tech Foundation |
| `sha2` / `md-5` / `tar` / `reqwest` | 0.10.x & 0.11.x / 0.10.x / 0.4.x / 0.12.x | `MIT OR Apache-2.0` | Artifact digest verification, Sendspin Noise SHA-256, and HTTP tool client |
| `pinyin` | `0.11.0` | `MIT` | Mandarin Pinyin conversion for wake-word matching |
| `icu_collections` / `icu_locale_core` / `icu_normalizer` / `icu_normalizer_data` / `icu_properties` / `icu_properties_data` / `icu_provider` | `2.4.0` | `Unicode-3.0` | Unicode normalization and IDNA/URL processing (`url` / `idna` transitive crates) |
| `litemap` / `potential_utf` / `tinystr` / `writeable` / `yoke` / `yoke-derive` / `zerofrom` / `zerofrom-derive` / `zerotrie` / `zerovec` / `zerovec-derive` | `0.8.3` / `0.1.6` / `0.8.5` / `0.6.4` / `0.8.4` / `0.8.4` / `0.1.8` / `0.1.8` / `0.2.5` / `0.11.9` / `0.11.7` | `Unicode-3.0` | ICU4X zero-copy data structures and Unicode helper crates (transitive via `idna_adapter`/`icu_*`) |
| `unicode-ident` / `unicode-normalization` | `1.0.27` / `0.1.26` | `(MIT OR Apache-2.0) AND Unicode-3.0` | Unicode identifier and normalization tables |
| `tract-onnx` (optional `silero-vad` feature) | `0.21.19` | `MIT OR Apache-2.0` | Optional in-process Silero VAD inference on fat builds (excluded in `--slim` builds) |
| `ar_archive_writer` (build-time only under `silero-vad`) | `0.5.5` | `Apache-2.0 WITH LLVM-exception` | Build-time transitive dependency via `tract-linalg` -> `liquid` -> `pest` -> `psm` (not linked into runtime binaries) |

## 2. Web Console Frontend Dependencies

| Component | Version | License | Usage |
| :--- | :--- | :--- | :--- |
| `vue` | 3.5.x | `MIT` | Reactive web console UI framework |
| `vue-router` | 4.6.4 | `MIT` | Single-page console routing |
| `lucide-vue-next` | 1.0.0 | `ISC` | Console UI vector icons |
| `entities` | `7.0.1` | `BSD-2-Clause` | HTML entity decoding (transitive Vue runtime dependency) |
| `source-map-js` | 1.x | `BSD-3-Clause` | Source-map support (transitive CSS/Vue toolchain dependency) |

## 3. On-Device Audio, Keyword Spotting & Neural VAD Assets

| Component | License | Source & Attribution |
| :--- | :--- | :--- |
| `sherpa-onnx` | `Apache-2.0` | Next-gen Kaldi Zipformer KWS & VAD C-ABI runtime (https://github.com/k2-fsa/sherpa-onnx) |
| `onnxruntime` | `MIT` | Microsoft ONNX Runtime shared library used by `hm-kws` (https://onnxruntime.ai/) |
| `silero_vad.onnx` (Silero VAD v4) | `MIT` | Copyright (c) Silero Team (https://github.com/snakers4/silero-vad). Loaded at runtime from disk |
| `speexdsp` | `BSD-3-Clause` | Acoustic Echo Cancellation (AEC) and preprocessing DSP primitives (https://github.com/xiph/speexdsp) |
| `open-xiaoai` (External prerequisite on LX06) | `MIT` | Used independently by end users to enable SSH on Xiaomi speakers (https://github.com/idootop/open-xiaoai) |
| `firebreak` / `amonet` (External prerequisite on Echo Dot 2) | `MIT` / `GPL` | Used independently by end users to unlock Echo Dot 2 Bootrom over USB (https://github.com/yes999zc/firebreak) |

## 4. Required Third-Party License & Disclaimer Texts

### 4.1 BSD-3-Clause Notices (`ed25519-dalek`, `curve25519-dalek`, `subtle`, `encoding_rs`, `matchit`)

Applies to:
- `ed25519-dalek` 2.2.0 — Copyright (c) 2017-2019 isis agora lovecruft. All rights reserved.
- `curve25519-dalek` 4.1.3 & 5.1.0 — Copyright (c) 2016-2021 isis agora lovecruft. All rights reserved. Copyright (c) 2016-2021 Henry de Valence. All rights reserved. Derivative portions originally from `github.com/agl/ed25519`: Copyright (c) 2012 The Go Authors. All rights reserved.
- `subtle` 2.6.1 — Copyright (c) 2016-2017 Isis Agora Lovecruft, Henry de Valence. All rights reserved. Copyright (c) 2016-2024 Isis Agora Lovecruft. All rights reserved.
- `encoding_rs` 0.8.44 (`LICENSE-WHATWG`) — Copyright © WHATWG (Apple, Google, Mozilla, Microsoft).
- `matchit` 0.8.4 (`LICENSE.httprouter`) — Copyright (c) 2013, Julien Schmidt. All rights reserved.

```text
Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### 4.2 ISC Notices (`rustls-webpki`, `untrusted`, `ring`)

Applies to:
- `rustls-webpki` 0.103.16 — Copyright 2015 Brian Smith.
- `untrusted` 0.9.0 — Copyright 2015-2016 Brian Smith.
- `ring` 0.17.14 — ISC-licensed portions (BoringSSL-derived and original files).

```text
Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHORS DISCLAIM ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

### 4.3 Zlib Notices (`foldhash`, `zlib-rs`)

Applies to:
- `foldhash` 0.2.0 — Copyright (c) 2024 Orson Peters.
- `zlib-rs` 0.6.8 — (C) 2024 Trifecta Tech Foundation.

```text
This software is provided 'as-is', without any express or implied warranty. In
no event will the authors be held liable for any damages arising from the use of
this software.

Permission is granted to anyone to use this software for any purpose, including
commercial applications, and to alter it and redistribute it freely, subject to
the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
   that you wrote the original software. If you use this software in a product,
   an acknowledgment in the product documentation would be appreciated but is
   not required.

2. Altered source versions must be plainly marked as such, and must not be
   misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```
