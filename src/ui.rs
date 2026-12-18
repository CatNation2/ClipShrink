//! The ImGui window, the file queue and application state.

use crate::ffmpeg::{self, Job, MediaInfo, Msg, MIB, THUMB_H, THUMB_W};
use crate::theme;
use glow::HasContext;
use imgui::{Condition, Image, ProgressBar, TextureId, Ui, WindowFlags};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

const CODECS: [&str; 2] = ["H.264 (plays everywhere)", "H.265 (better quality, slower)"];
const PRESETS: [&str; 3] = ["fast", "medium", "slow"];
const AUDIO: [(&str, u32); 5] = [("128 kbit/s", 128), ("96 kbit/s", 96), ("64 kbit/s", 64), ("192 kbit/s", 192), ("No audio", 0)];
const SIZES: [(&str, Option<u32>); 5] = [("Auto", None), ("Original", None), ("1080p", Some(1080)), ("720p", Some(720)), ("480p", Some(480))];
const SIZE_PRESETS: [&str; 9] = [
    "Custom",
    "Discord (Free) - 20 MB",
    "Discord Nitro Basic - 50 MB",
    "Discord Nitro - 1024 MB",
    "Gmail - 25 MB",
    "Outlook - 25 MB",
    "WhatsApp - 2048 MB",
    "Telegram - 2048 MB",
    "Slack - 1024 MB",
];

const SIZE_VALUES: [f32; 9] = [
    0.0,
    20.0,
    50.0,
    1024.0,
    25.0,
    25.0,
    2048.0,
    2048.0,
    1024.0,
];

enum State {
    Loading,
    Ready,
    Queued,
    Running,
    Done,
    /// Already under the target, so no file was made.
    Skipped,
    Failed(String),
}

struct Item {
    id: u64,
    input: PathBuf,
    /// Temporary compressed file, kept until the user saves or copies it.
    output: PathBuf,
    info: Option<MediaInfo>,
    /// Pixels waiting to be uploaded to the GPU.
    pixels: Option<Vec<u8>>,
    texture: Option<glow::Texture>,
    state: State,
    progress: f32,
    status: String,
}

type Loaded = (u64, Result<(MediaInfo, Option<Vec<u8>>), String>);

struct Running {
    id: u64,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct App {
    items: Vec<Item>,
    next_id: u64,
    /// Files are probed and thumbnailed on one background thread.
    to_load: Sender<(u64, PathBuf)>,
    loaded: Receiver<Loaded>,
    stale_textures: Vec<glow::Texture>,
    target_mb: f32,
    target_preset: usize,
    codec: usize,
    preset: usize,
    audio: usize,
    resolution: usize,
    running: Option<Running>,
    notice: String,
}

impl Default for App {
    fn default() -> Self {
        let (to_load, requests) = channel::<(u64, PathBuf)>();
        let (results, loaded) = channel::<Loaded>();
        std::thread::spawn(move || {
            for (id, path) in requests {
                let result = ffmpeg::probe(&path)
                    .map(|info| {
                        let pixels = ffmpeg::thumbnail(&path, info.duration).ok();
                        (info, pixels)
                    })
                    .map_err(|e| format!("{e:#}"));
                if results.send((id, result)).is_err() {
                    break;
                }
            }
        });
        Self {
            items: Vec::new(),
            next_id: 0,
            to_load,
            loaded,
            stale_textures: Vec::new(),
            target_mb: 20.0,
            target_preset: 0,
            codec: 0,
            preset: 1,
            audio: 0,
            resolution: 0,
            running: None,
            notice: String::new(),
        }
    }
}

impl App {
    /// Add a file to the list. Folders and duplicates are ignored.
    pub fn add(&mut self, path: PathBuf) {
        if !path.is_file() || self.items.iter().any(|i| same_file(&i.input, &path)) {
            return;
        }
        self.next_id += 1;
        let output = Self::temp_output(self.next_id);
        let _ = self.to_load.send((self.next_id, path.clone()));
        self.items.push(Item {
            id: self.next_id,
            input: path,
            output,
            info: None,
            pixels: None,
            texture: None,
            state: State::Loading,
            progress: 0.0,
            status: "Reading...".into(),
        });
    }

    /// A unique temporary output path. The file is only copied to a user-selected
    /// destination when Save as is pressed.
    fn temp_output(id: u64) -> PathBuf {
        let dir = std::env::temp_dir().join("vidshrink");
        let _ = std::fs::create_dir_all(&dir);
        dir.join(format!("vidshrink-{}-{id}.mp4", std::process::id()))
    }

    /// Call once per frame, before drawing.
    pub fn update(&mut self, gl: &glow::Context) {
        while let Ok((id, result)) = self.loaded.try_recv() {
            // The item may have been removed while it was loading.
            let Some(item) = self.items.iter_mut().find(|i| i.id == id) else { continue };
            match result {
                Ok((info, pixels)) => {
                    item.info = Some(info);
                    item.pixels = pixels;
                    item.state = State::Ready;
                    item.status = "Ready".into();
                }
                Err(e) => {
                    item.status = e.clone();
                    item.state = State::Failed(e);
                }
            }
        }
        for item in &mut self.items {
            if let Some(pixels) = item.pixels.take() {
                item.texture = upload(gl, &pixels);
            }
        }
        for texture in self.stale_textures.drain(..) {
            unsafe { gl.delete_texture(texture) };
        }
        self.poll();
    }

    /// Stop ffmpeg and wait for cleanup; used when the window closes.
    pub fn shutdown(&mut self) {
        if let Some(r) = self.running.take() {
            r.cancel.store(true, Ordering::Relaxed);
            let _ = r.thread.join();
        }
    }

    fn poll(&mut self) {
        let Some(running) = &self.running else { return };
        let Some(index) = self.items.iter().position(|i| i.id == running.id) else { return };
        let item = &mut self.items[index];
        let mut finished = false;
        let mut cancelled = false;
        while let Ok(msg) = running.rx.try_recv() {
            match msg {
                Msg::Status(s) => item.status = s,
                Msg::Progress(p) => item.progress = p,
                Msg::Done(size) => {
                    item.progress = 1.0;
                    item.status = format!("Done: {:.2} MB", size as f64 / MIB);
                    item.state = State::Done;
                    finished = true;
                }
                Msg::Cancelled => {
                    item.progress = 0.0;
                    item.status = "Cancelled".into();
                    item.state = State::Ready;
                    finished = true;
                    cancelled = true;
                }
                Msg::Failed(e) => {
                    item.status = e.clone();
                    item.state = State::Failed(e);
                    finished = true;
                }
            }
        }
        if !finished {
            return;
        }
        self.running = None;
        if cancelled {
            for item in &mut self.items {
                if matches!(item.state, State::Queued) {
                    item.state = State::Ready;
                    item.status = "Ready".into();
                }
            }
        } else {
            self.start_next();
        }
    }

    /// Queue one selected file for compression.
    fn compress_one(&mut self, index: usize) {
        if let Some(item) = self.items.get_mut(index) {
            if item.info.is_some() && matches!(item.state, State::Ready | State::Failed(_)) {
                item.state = State::Queued;
                item.status = "Waiting".into();
                item.progress = 0.0;
            }
        }
        self.start_next();
    }

    /// Queue every file that is loaded and not yet finished.
    fn compress_all(&mut self) {
        for item in &mut self.items {
            if item.info.is_some() && matches!(item.state, State::Ready | State::Failed(_)) {
                item.state = State::Queued;
                item.status = "Waiting".into();
                item.progress = 0.0;
            }
        }
        self.start_next();
    }

    fn start_next(&mut self) {
        // Only one ffmpeg job may own `self.running` at a time. Individual
        // Compress buttons can queue work while another file is processing.
        if self.running.is_some() {
            return;
        }
        let Some(index) = self.items.iter().position(|i| matches!(i.state, State::Queued)) else {
            return;
        };
        let target_bytes = (self.target_mb as f64 * MIB) as u64;
        let h265 = self.codec == 1;
        // Redo may be writing to the same temporary path as the previous result.
        let _ = std::fs::remove_file(&self.items[index].output);
        let item = &mut self.items[index];
        let Some(info) = item.info.clone() else { return };
        // Encoding to a target above the source size would only inflate it.
        if info.size <= target_bytes {
            item.state = State::Skipped;
            item.progress = 1.0;
            item.status = "Already under the target size. No new file was made.".into();
            self.start_next();
            return;
        }
        let audio_kbps = if info.has_audio { AUDIO[self.audio].1 } else { 0 };
        let max_side = if self.resolution == 0 {
            let kbps = ffmpeg::video_kbps(target_bytes, info.duration, audio_kbps);
            ffmpeg::auto_side(&info, kbps, h265)
        } else {
            SIZES[self.resolution].1
        };
        let job = Job {
            input: item.input.clone(),
            output: item.output.clone(),
            info,
            target_bytes,
            h265,
            preset: PRESETS[self.preset],
            audio_kbps,
            max_side,
        };
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let thread = std::thread::spawn(move || ffmpeg::compress(job, tx, flag));
        item.state = State::Running;
        self.running = Some(Running { id: item.id, rx, cancel, thread });
    }

    pub fn draw(&mut self, ui: &Ui) {
        let flags = WindowFlags::NO_DECORATION | WindowFlags::NO_MOVE | WindowFlags::NO_SAVED_SETTINGS;
        ui.window("main")
            .position([0.0, 0.0], Condition::Always)
            .size(ui.io().display_size, Condition::Always)
            .flags(flags)
            .build(|| {
                // Room under the file list for the settings rows.
                let settings_height = ui.frame_height_with_spacing() * 6.0 + 8.0;
                self.actions(ui);
                ui.child_window("files")
                    .size([0.0, -settings_height])
                    .border(true)
                    .build(|| self.file_list(ui));
                ui.separator();
                self.settings(ui);
            });
    }

    fn settings(&mut self, ui: &Ui) {
        let locked = ui.begin_disabled(self.running.is_some());
        // Target file size input.
        ui.align_text_to_frame_padding();
        ui.text("Target size per file:");
        ui.same_line();
        ui.set_next_item_width(120.0);
        if ui
            .input_float("##TargetSize", &mut self.target_mb)
            .build() {
            self.target_preset = 0;
        }
        ui.same_line();
        ui.set_next_item_width(220.0);
        if ui.combo_simple_string(
            "##TargetPreset",
            &mut self.target_preset,
            &SIZE_PRESETS,
        ) {
            if self.target_preset != 0 {
                self.target_mb = SIZE_VALUES[self.target_preset];
            }
        }
        self.target_mb = self.target_mb.clamp(0.5, 100_000.0);
        ui.combo_simple_string("Codec", &mut self.codec, &CODECS);
        ui.combo_simple_string("Speed", &mut self.preset, &PRESETS);
        ui.combo_simple_string("Audio", &mut self.audio, &AUDIO.map(|a| a.0));
        ui.combo_simple_string("Resolution", &mut self.resolution, &SIZES.map(|s| s.0));
        locked.end();
    }

    fn actions(&mut self, ui: &Ui) {
        if ui.button("Add videos...") {
            let picked = rfd::FileDialog::new()
                .add_filter("Video", &["mp4", "mkv", "mov", "avi", "webm", "wmv", "m4v", "flv", "ts"])
                .add_filter("All files", &["*"])
                .pick_files();
            for path in picked.unwrap_or_default() {
                self.add(path);
            }
        }
        ui.same_line();
        if let Some(running) = &self.running {
            if ui.button("Cancel all") {
                running.cancel.store(true, Ordering::Relaxed);
            }
        } else {
            let pending = self
                .items
                .iter()
                .any(|i| i.info.is_some() && matches!(i.state, State::Ready | State::Failed(_)));
            let disabled = ui.begin_disabled(!pending);
            let primary = theme::primary_button(ui);
            if ui.button("Compress all") {
                self.compress_all();
            }
            drop(primary);
            disabled.end();
            ui.same_line();
            let disabled = ui.begin_disabled(self.items.is_empty());
            if ui.button("Clear list") {
                self.stale_textures.extend(self.items.drain(..).filter_map(|i| i.texture));
                self.notice.clear();
            }
            disabled.end();
        }
        if !self.notice.is_empty() {
            ui.text_wrapped(&self.notice);
        }
    }

    fn file_list(&mut self, ui: &Ui) {
        if self.items.is_empty() {
            let avail = ui.content_region_avail();
            let text = "Drop Video Files";
            let text_size = ui.calc_text_size(text);
            ui.set_cursor_pos([
                (avail[0] - text_size[0]) * 0.5,
                (avail[1] - text_size[1]) * 0.5,
            ]);
            ui.text_disabled(text);
            return;
        }
        let mut remove = None;
        let mut save_as = None;
        let mut compress = None;
        let mut copy_clipboard = None;
        let mut redo = None;
        let thumb = [THUMB_W as f32, THUMB_H as f32];

        for (index, item) in self.items.iter().enumerate() {
            let _id = ui.push_id_usize(item.id as usize);
            match item.texture {
                Some(t) => Image::new(TextureId::new(t.0.get() as usize), thumb).build(ui),
                None => ui.dummy(thumb),
            }
            ui.same_line();
            ui.group(|| {
                ui.text(item.input.file_name().unwrap_or_default().to_string_lossy());
                if let Some(info) = &item.info {
                    ui.text_disabled(format!(
                        "{}x{}, {:.1} s, {:.2} MB",
                        info.width,
                        info.height,
                        info.duration,
                        info.size as f64 / MIB
                    ));
                }
                match &item.state {
                    State::Running => {
                        ProgressBar::new(item.progress)
                            .overlay_text(format!("{:.0}%", item.progress * 100.0))
                            .build(ui);
                        ui.text_wrapped(&item.status);
                    }
                    State::Failed(e) => {
                        let _red = ui.push_style_color(imgui::StyleColor::Text, theme::ERROR);
                        ui.text_wrapped(e);
                    }
                    State::Done => {
                        let _green = ui.push_style_color(imgui::StyleColor::Text, theme::SUCCESS);
                        ui.text_wrapped(&item.status);
                    }
                    _ => ui.text_wrapped(&item.status),
                }

                let locked = ui.begin_disabled(matches!(item.state, State::Running | State::Queued));
                // Only a finished file can be saved somewhere else.
                if matches!(item.state, State::Done) {
                    if ui.button("Save as...") {
                        save_as = Some(index);
                    }
                    if ui.is_item_hovered() {
                        ui.tooltip_text(format!("Compressed file: {}", item.output.display()));
                    }
                    ui.same_line();
                }
                if matches!(item.state, State::Ready | State::Failed(_)) {
                    let _primary = theme::primary_button(ui);
                    if ui.button("Compress") {
                        compress = Some(index);
                    }
                }
                if matches!(item.state, State::Done) {
                    ui.same_line();
                    if ui.button("Copy to Clipboard") {
                        copy_clipboard = Some(index);
                    }
                }
                ui.same_line(); 
                if ui.button("Remove") {
                    remove = Some(index);
                }
                if matches!(item.state, State::Done | State::Skipped) {
                    ui.same_line();
                    if ui.button("Redo") {
                        redo = Some(index);
                    }
                }
                locked.end();
            });
            ui.separator();
        }

        if let Some(i) = redo {
            self.items[i].state = State::Ready;
            self.items[i].status = "Ready".into();
            self.items[i].progress = 0.0;
        }
        if let Some(i) = compress {
            self.compress_one(i);
        }
        if let Some(i) = save_as {
            self.save_copy(i);
        }
        if let Some(i) = copy_clipboard {
            self.copy_to_clipboard(i);
        }
        if let Some(i) = remove {
            self.stale_textures.extend(self.items.remove(i).texture);
        }
    }

    /// Put the completed video on the system clipboard as a file (CF_HDROP on Windows).
    fn copy_to_clipboard(&mut self, index: usize) {
        let source = self.items[index].output.clone();
        if !source.is_file() {
            self.notice = "The compressed file is missing.".into();
            return;
        }
        self.notice = copy_file_to_clipboard(&source)
            .unwrap_or_else(|e| format!("Could not copy to clipboard: {e}"));
    }

    /// Copy the finished file to a place the user picks.
    fn save_copy(&mut self, index: usize) {
        let source = self.items[index].output.clone();
        if !source.is_file() {
            self.notice = "The compressed file is missing.".into();
            return;
        }
        let mut dialog = rfd::FileDialog::new().add_filter("MP4 video", &["mp4"]);
        if let Some(dir) = source.parent() {
            dialog = dialog.set_directory(dir);
        }
        let suggested_name = format!(
            "{}_compressed.mp4",
            self.items[index].input.file_stem().unwrap_or_default().to_string_lossy()
        );
        dialog = dialog.set_file_name(suggested_name);
        let Some(mut dest) = dialog.save_file() else { return };
        dest.set_extension("mp4");
        if same_file(&source, &dest) {
            self.notice = "That is where the file is already saved.".into();
        } else if self.items.iter().any(|i| same_file(&i.input, &dest)) {
            self.notice = "That would overwrite one of the original videos in the list.".into();
        } else {
            self.notice = match std::fs::copy(&source, &dest) {
                Ok(_) => format!("Saved a copy to {}", dest.display()),
                Err(e) => format!("Could not save to {}: {e}", dest.display()),
            };
        }
    }
}

#[cfg(target_os = "windows")]
fn copy_file_to_clipboard(path: &Path) -> Result<String, String> {
    use clipboard_win::{formats, Clipboard, Setter};
    let path = path.to_str().ok_or_else(|| "The file path is not valid Unicode.".to_string())?;
    let _clipboard = Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
    formats::FileList.write_clipboard(&[path]).map_err(|e| e.to_string())?;
    
    Ok("Compressed video copied to clipboard. Paste it into File Explorer, a message, or another app that accepts files.".into())
}

#[cfg(not(target_os = "windows"))]
fn copy_file_to_clipboard(_path: &Path) -> Result<String, String> {
    Err("Copying video files to the clipboard is currently supported on Windows only.".into())
}

fn upload(gl: &glow::Context, pixels: &[u8]) -> Option<glow::Texture> {
    unsafe {
        let texture = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA as i32,
            THUMB_W as i32,
            THUMB_H as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            Some(pixels),
        );
        Some(texture)
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}