//! Everything that talks to ffmpeg/ffprobe. No GUI code in here.

use anyhow::{anyhow, bail, Context, Result};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MIB: f64 = 1024.0 * 1024.0;
const MIN_VIDEO_KBPS: f64 = 50.0;
const MAX_ATTEMPTS: u32 = 3;

#[derive(Clone)]
pub struct MediaInfo {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
    pub size: u64,
}

#[derive(Clone)]
pub struct Job {
    pub input: PathBuf,
    pub output: PathBuf,
    pub info: MediaInfo,
    pub target_bytes: u64,
    pub h265: bool,
    pub preset: &'static str,
    /// 0 removes the audio track.
    pub audio_kbps: u32,
    /// Limit for the shorter side of the picture. None keeps the source size.
    pub max_side: Option<u32>,
}

pub enum Msg {
    Status(String),
    Progress(f32),
    Done(u64),
    Cancelled,
    Failed(String),
}

/// Prefer a copy shipped next to our exe, otherwise search PATH.
fn tool(name: &str) -> PathBuf {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(&file)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(file))
}

fn command(name: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(tool(name));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.stdin(Stdio::null());
    cmd
}

pub fn probe(path: &Path) -> Result<MediaInfo> {
    let out = command("ffprobe")
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .context("Could not run ffprobe. Put ffmpeg.exe and ffprobe.exe next to this program or on PATH")?;
    if !out.status.success() {
        bail!("ffprobe: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let streams = json["streams"].as_array().context("No streams in file")?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
        .context("That file has no video stream")?;
    let duration: f64 = json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .filter(|d| *d > 0.0)
        .context("Could not read the video's duration")?;
    let fps = video["avg_frame_rate"]
        .as_str()
        .and_then(|s| s.split_once('/'))
        .and_then(|(n, d)| Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok()?))
        .filter(|f| f.is_finite() && *f > 0.0)
        .unwrap_or(30.0);
    Ok(MediaInfo {
        duration,
        width: video["width"].as_u64().unwrap_or(0) as u32,
        height: video["height"].as_u64().unwrap_or(0) as u32,
        fps,
        has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
        size: std::fs::metadata(path)?.len(),
    })
}

pub const THUMB_W: u32 = 160;
pub const THUMB_H: u32 = 90;

/// One frame as THUMB_W x THUMB_H RGBA pixels, letterboxed.
pub fn thumbnail(path: &Path, duration: f64) -> Result<Vec<u8>> {
    let filter = format!(
        "scale={THUMB_W}:{THUMB_H}:force_original_aspect_ratio=decrease,\
         pad={THUMB_W}:{THUMB_H}:(ow-iw)/2:(oh-ih)/2"
    );
    // A little way in avoids black intro frames; fall back to the first frame.
    for at in [duration * 0.1, 0.0] {
        let out = command("ffmpeg")
            .args(["-v", "error", "-ss", &format!("{at:.3}"), "-i"])
            .arg(path)
            .args(["-map", "0:V:0", "-frames:v", "1", "-vf", &filter])
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .output()?;
        if out.stdout.len() == (THUMB_W * THUMB_H * 4) as usize {
            return Ok(out.stdout);
        }
    }
    bail!("no thumbnail")
}

/// Video bitrate (kbit/s) that should fit the target, keeping 2% for MP4 overhead.
pub fn video_kbps(target_bytes: u64, duration: f64, audio_kbps: u32) -> f64 {
    target_bytes as f64 * 8.0 * 0.98 / duration / 1000.0 - audio_kbps as f64
}

/// Pick a resolution that gets enough bits per pixel to look reasonable.
pub fn auto_side(info: &MediaInfo, kbps: f64, h265: bool) -> Option<u32> {
    let short = info.width.min(info.height);
    if short == 0 {
        return None;
    }
    let aspect = info.width.max(info.height) as f64 / short as f64;
    let needed_bpp = if h265 { 0.035 } else { 0.06 };
    let fits = |side: u32| {
        let pixels = side as f64 * side as f64 * aspect;
        kbps * 1000.0 / (pixels * info.fps) >= needed_bpp
    };
    if fits(short) {
        return None;
    }
    [1440, 1080, 720, 480, 360]
        .into_iter()
        .filter(|s| *s < short)
        .find(|s| fits(*s))
        .or((short > 360).then_some(360))
}

fn scale_filter(max_side: Option<u32>) -> String {
    match max_side {
        // Limit the short side so portrait videos behave; never upscale.
        Some(s) => format!(
            "scale=w='if(gt(iw,ih),-2,trunc(min(iw,{s})/2)*2)':h='if(gt(iw,ih),trunc(min(ih,{s})/2)*2,-2)'"
        ),
        // Encoders need even dimensions.
        None => "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
    }
}

/// Temporary files, removed however the job ends.
struct Scratch {
    dir: PathBuf,
    partial: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_file(&self.partial);
    }
}

pub fn compress(job: Job, tx: Sender<Msg>, cancel: Arc<AtomicBool>) {
    let msg = match run(&job, &tx, &cancel) {
        Ok(Some(size)) => Msg::Done(size),
        Ok(None) => Msg::Cancelled,
        Err(e) => Msg::Failed(format!("{e:#}")),
    };
    let _ = tx.send(msg);
}

fn run(job: &Job, tx: &Sender<Msg>, cancel: &AtomicBool) -> Result<Option<u64>> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let scratch = Scratch {
        dir: std::env::temp_dir().join(format!("vidshrink-{stamp}")),
        partial: job.output.with_extension(format!("{stamp}.part.mp4")),
    };
    std::fs::create_dir_all(&scratch.dir)?;

    let audio = if job.info.has_audio { job.audio_kbps } else { 0 };
    let mut kbps = video_kbps(job.target_bytes, job.info.duration, audio);

    for attempt in 1..=MAX_ATTEMPTS {
        if kbps < MIN_VIDEO_KBPS {
            bail!("Target is too small for a video this long. Raise the size, lower or remove audio, or trim the video.");
        }
        for pass in 1..=2 {
            let _ = tx.send(Msg::Status(format!(
                "Attempt {attempt}, pass {pass} of 2 at {kbps:.0} kbit/s"
            )));
            if !encode(job, &scratch, pass, kbps, audio, tx, cancel)? {
                return Ok(None);
            }
        }
        let size = std::fs::metadata(&scratch.partial)?.len();
        if size <= job.target_bytes {
            std::fs::rename(&scratch.partial, &job.output).context("Could not save the output file")?;
            return Ok(Some(size));
        }
        // Overshot: scale the video bitrate by the miss, plus a little margin.
        let over_kbits = (size - job.target_bytes) as f64 * 8.0 / 1000.0;
        kbps = (kbps - over_kbits / job.info.duration) * 0.97;
    }
    bail!("Could not get under the target size. Try a lower resolution or a slightly larger target.")
}

/// Run one pass. Returns Ok(false) if the user cancelled.
fn encode(
    job: &Job,
    scratch: &Scratch,
    pass: u32,
    kbps: f64,
    audio: u32,
    tx: &Sender<Msg>,
    cancel: &AtomicBool,
) -> Result<bool> {
    let mut args: Vec<OsString> = Vec::new();
    macro_rules! arg {
        ($($a:expr),+) => {{ $(args.push(OsString::from($a));)+ }};
    }

    arg!("-y", "-v", "error", "-nostats", "-progress", "pipe:1", "-i", &job.input);
    arg!("-map", "0:V:0", "-vf", scale_filter(job.max_side), "-pix_fmt", "yuv420p");
    arg!("-c:v", if job.h265 { "libx265" } else { "libx264" });
    arg!("-preset", job.preset, "-b:v", format!("{}", (kbps * 1000.0) as u64));

    // Stats files use relative names (we set the working directory) because
    // the ':' in a Windows drive letter would break -x265-params.
    if job.h265 {
        arg!("-x265-params", format!("pass={pass}:stats=x265.log:log-level=error"));
        arg!("-tag:v", "hvc1");
    } else {
        arg!("-pass", pass.to_string(), "-passlogfile", "x264");
    }

    if pass == 1 {
        arg!("-an", "-f", "null", "-");
    } else {
        if audio > 0 {
            arg!("-map", "0:a:0", "-c:a", "aac", "-b:a", format!("{audio}k"), "-ac", "2");
        } else {
            arg!("-an");
        }
        arg!("-movflags", "+faststart", &scratch.partial);
    }

    let mut child = command("ffmpeg")
        .args(&args)
        .current_dir(&scratch.dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start ffmpeg")?;

    // Drain stderr on its own thread so ffmpeg can never block on a full pipe.
    let mut stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
    let errors = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });

    let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
    for line in BufReader::new(stdout).lines() {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        let line = line?;
        if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
            let done = (us / 1e6 / job.info.duration).clamp(0.0, 1.0);
            let _ = tx.send(Msg::Progress(((pass - 1) as f64 + done) as f32 / 2.0));
        }
    }

    let status = child.wait()?;
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        let lines: Vec<&str> = errors.lines().collect();
        let tail = lines[lines.len().saturating_sub(8)..].join("\n");
        bail!("ffmpeg failed:\n{tail}");
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_under_target() {
        let dir = std::env::temp_dir().join("vidshrink test");
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.mp4");
        let ok = command("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=721x1281:rate=30"])
            .args(["-f", "lavfi", "-i", "sine", "-t", "6", "-c:v", "libx264", "-pix_fmt", "yuv444p"])
            .arg(&input)
            .status()
            .unwrap();
        assert!(ok.success());
        let info = probe(&input).unwrap();
        let pixels = thumbnail(&input, info.duration).unwrap();
        assert_eq!(pixels.len(), (THUMB_W * THUMB_H * 4) as usize);

        for h265 in [false, true] {
            let output = dir.join(format!("out {h265}.mp4"));
            let job = Job {
                input: input.clone(),
                output: output.clone(),
                info: info.clone(),
                target_bytes: MIB as u64,
                h265,
                preset: "fast",
                audio_kbps: 96,
                max_side: Some(480),
            };
            let (tx, _rx) = std::sync::mpsc::channel();
            let size = run(&job, &tx, &AtomicBool::new(false)).unwrap().unwrap();
            assert!(size <= MIB as u64);
            println!("h265={h265}: {size} bytes");
            assert_eq!(probe(&output).unwrap().width, 480);
        }
    }
}
