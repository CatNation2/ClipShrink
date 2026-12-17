# VidShrink

Compress a video to a target file size on Windows (Rust + Dear ImGui + FFmpeg).

## Build
1. Install Rust from https://rustup.rs (default MSVC toolchain).
2. Install "Desktop development with C++" from Visual Studio Build Tools
   (needed to compile Dear ImGui).
3. In this folder: `cargo build --release`

## FFmpeg
Get a Windows build (for example `winget install Gyan.FFmpeg`), then either keep it on
PATH or copy `ffmpeg.exe` and `ffprobe.exe` next to `target\release\vidshrink.exe`.
It needs libx264 and libx265 (a "GPL" build).

## Use
Drop or add one or more videos, set the target size per file, press Compress all.
Files are encoded one at a time. Files already under the target are skipped. Hover a row to see where it will be saved. MB means 1,048,576 bytes,
matching Windows Explorer. The app encodes in two passes and retries at a lower
bitrate if the result is over the target.

## Limits
Output is MP4 with the first video and first audio track; subtitles are dropped.
HDR video is converted to 8-bit without tone mapping, so colors may look washed out.
