# AnlandVNC

Headless [Anland](https://github.com/SuperTurtleDev/anland) consumer → VNC bridge for
[Droidspaces](https://github.com/ravindu644/Droidspaces-OSS). Single root ELF, no APK, no JNI.
One binary acts as both **ctl** and **daemon**; the VNC server runs on the daemon's own async
tokio tasks (no child processes).

## What it does

Connects to a running Droidspaces container's Anland broker socket, speaks the Anland consumer
protocol (handshake + dmabuf + eventfd + fence), pulls rendered frames, and pushes them into a VNC
server so any VNC client can view the container's display.

- Discovers containers by scanning `/data/local/Droidspaces/Pids/`.
- Socket path from `Pids/<name>.asock`; liveness via `<name>.pid` (pid + starttime) and `<name>.apid`.
- Config: `/data/local/anlandvnc/<name>.cfg` (`k=v`), plus `enable.list` (one container per line).
- Optional DMA-BUF → EGLImage → GL texture import (zero-copy into the GPU) and an AMediaCodec
  hardware-encoding path (skeleton).

## Build

```sh
# Android (termux / ndk), aarch64
rustup target add aarch64-linux-android
cargo build --release --target aarch64-linux-android
```

Or use `build.sh`. Produces a single `anlandvnc` binary.

## Usage

```sh
# daemon (invoked by Magisk service.sh)
anlandvnc --daemon --config_dir=/data/local/anlandvnc

# control
anlandvnc enable  <container>   # add to enable.list + start VNC if eligible
anlandvnc disable <container>   # stop VNC + remove from enable.list
anlandvnc start   <container>   # start VNC (only if container running & anland on)
anlandvnc stop    <container>
anlandvnc restart <container>
anlandvnc reload  [container]   # reload config / re-align enable.list
anlandvnc list
```

ctl talks to the daemon over `/data/tmp/anlandvnc.sock`.

## Config (`<name>.cfg`)

```
VncPort=5900,12345
VncHost=127.0.0.1,192.168.124.99
VncPassword=1234567890      # VncAuth must be <=8 bytes
VncUsername=myname          # only for VeNCrypt
VncAuthType=None            # None | VncAuth | VeNCrypt
VncColorDepth=24
VncBitsPerPixel=32
VncMaxFrameRate=120
```

## Auth & TLS — zero OpenSSL

- `None` / `VncAuth`: handled by rustvncserver (VncAuth password truncated to 8 bytes per RFB).
- `VeNCrypt`: implemented in pure Rust with **rustls + rcgen** (self-signed ECDSA cert, generated
  once and reused). No OpenSSL anywhere in the tree. Note: rustvncserver does not allow injecting
  an already-handshaked stream, so VeNCrypt uses a self-contained RFB session
  (`vencrypt_session.rs`, Raw encoding) sufficient for TigerVNC / RealVNC to connect, authenticate
  and view. The `X509*` VeNCrypt sub-types (public trust chain) are not implemented; `TLSNone /
  TLSVnc / TLSPlain` (self-signed) are.

## Zero-copy notes

- DMA-BUF fd → `eglCreateImageKHR` (`EGL_LINUX_DMA_BUF_EXT`) → GL texture: zero-copy import.
- Texture → MediaCodec `InputSurface` → `eglSwapBuffers`: zero-copy GPU path to the encoder.
- An fd **cannot** be fed directly to AMediaCodec; it must go through InputSurface / AHardwareBuffer.
- VNC needs CPU pixels, so at least one `glReadPixels` readback is unavoidable on the VNC path;
  zero-copy applies to the EGL/encoder path only.

## Magisk module

`module/` contains `module.prop`, `service.sh`, `post-fs-data.sh`. Install to
`/data/adb/modules/anlandvnc/`, place the `anlandvnc` binary at
`module/system/bin/anlandvnc`.

## Status

Reference-grade, **not compile-verified** in this environment. Written against AOSP NDK, Khronos
EGL and docs.rs APIs. Expect a few fixups on first `cargo build` (nix cmsg helpers, rustvncserver
event enum fields, `eglCreateWindowSurface` config selection, encoder window-surface wiring).
Licensed GPL-3.0.
