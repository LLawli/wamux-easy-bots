//! Turning a received image or video into a WhatsApp sticker: a 512×512
//! WebP, still or animated, small enough for WhatsApp to take.
//!
//! The work is done by ffmpeg, a child process like a script: it is the one
//! tool that encodes both still and animated WebP from any image or video
//! WhatsApp delivers. Measured on a 1600×1200 photo: 12 to 29 KB still, in
//! about 100 ms; an animated sticker from 3 s of video, about 290 KB in
//! 740 ms.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::event::{Media, MediaKind};

/// WhatsApp's limits for a sticker file.
const STILL_LIMIT: usize = 100 * 1024;
const ANIMATED_LIMIT: usize = 500 * 1024;
/// How much of a video becomes an animated sticker.
const ANIMATED_SECONDS: &str = "6";
/// The largest media a sticker is made from: a longer video is cut anyway.
pub const MAX_INPUT: u64 = 64 * 1024 * 1024;
/// Quality steps tried in order until the file fits, and for an animated
/// sticker the frame rate with each.
const STILL_STEPS: &[u32] = &[80, 60, 40, 20];
const ANIMATED_STEPS: &[(u32, u32)] = &[(60, 15), (40, 15), (30, 10), (20, 8)];
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(60);
/// Fits the picture in 512×512 and fills the rest with transparency.
const FIT: &str = "scale=512:512:force_original_aspect_ratio=decrease,\
pad=512:512:(ow-iw)/2:(oh-ih)/2:color=0x00000000";

/// A sticker ready to send.
///
/// A sticker is a WebP file. WhatsApp's protocol (waproto 0.6) has no field
/// for sound on a sticker; when it does, the sound belongs here, next to the
/// picture, so the conversion and the send change in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker {
    pub webp: Vec<u8>,
    pub animated: bool,
}

/// How a media becomes a sticker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Already a sticker: sent again as it is.
    Keep {
        animated: bool,
    },
    Still,
    Animated,
}

/// What `media` can become, or why it cannot be a sticker.
pub fn plan(media: &Media) -> Result<Plan, String> {
    if media.file_length > MAX_INPUT {
        return Err(format!(
            "the {} is too large to become a sticker ({} MB, at most {} MB)",
            media.kind.name(),
            media.file_length / (1024 * 1024),
            MAX_INPUT / (1024 * 1024)
        ));
    }
    match media.kind {
        MediaKind::Sticker => Ok(Plan::Keep {
            animated: media.animated,
        }),
        MediaKind::Image => Ok(Plan::Still),
        MediaKind::Video => Ok(Plan::Animated),
        MediaKind::Document if media.mime == "image/gif" => Ok(Plan::Animated),
        MediaKind::Document if media.mime.starts_with("image/") => Ok(Plan::Still),
        MediaKind::Document if media.mime.starts_with("video/") => Ok(Plan::Animated),
        MediaKind::Document | MediaKind::Audio => Err(format!(
            "a {} ({}) cannot become a sticker: send an image or a video",
            media.kind.name(),
            if media.mime.is_empty() {
                "no type"
            } else {
                &media.mime
            }
        )),
    }
}

/// Makes a sticker of `bytes`, a downloaded media, following `plan`.
pub async fn make(bytes: Vec<u8>, plan: Plan) -> Result<Sticker, String> {
    match plan {
        Plan::Keep { animated } => Ok(Sticker {
            webp: bytes,
            animated,
        }),
        Plan::Still => encode(&bytes, false).await,
        Plan::Animated => encode(&bytes, true).await,
    }
}

async fn encode(bytes: &[u8], animated: bool) -> Result<Sticker, String> {
    let dir = WorkDir::new()?;
    let input = dir.path.join("in");
    tokio::fs::write(&input, bytes)
        .await
        .map_err(|e| format!("cannot write the media for ffmpeg: {e}"))?;
    let output = dir.path.join("out.webp");
    let limit = if animated {
        ANIMATED_LIMIT
    } else {
        STILL_LIMIT
    };
    let mut smallest = usize::MAX;
    for step in steps(animated) {
        let args = ffmpeg_args(&input, &output, animated, step);
        ffmpeg(&args).await?;
        let webp = tokio::fs::read(&output)
            .await
            .map_err(|e| format!("ffmpeg wrote no sticker: {e}"))?;
        // A green run with an empty file is still a failure.
        if webp.is_empty() {
            return Err("ffmpeg wrote an empty sticker".into());
        }
        if webp.len() <= limit {
            return Ok(Sticker { webp, animated });
        }
        smallest = smallest.min(webp.len());
    }
    Err(format!(
        "the sticker stays too large ({} KB, WhatsApp takes {} KB){}",
        smallest / 1024,
        limit / 1024,
        if animated {
            ": try a shorter video"
        } else {
            ""
        }
    ))
}

/// (quality, frames per second); a still sticker has no frame rate.
fn steps(animated: bool) -> Vec<(u32, u32)> {
    if animated {
        ANIMATED_STEPS.to_vec()
    } else {
        STILL_STEPS.iter().map(|q| (*q, 0)).collect()
    }
}

fn ffmpeg_args(
    input: &Path,
    output: &Path,
    animated: bool,
    (quality, fps): (u32, u32),
) -> Vec<String> {
    let mut args: Vec<String> = ["-v", "error", "-y", "-i"].map(str::to_owned).to_vec();
    args.push(input.display().to_string());
    if animated {
        args.extend([
            "-t".to_owned(),
            ANIMATED_SECONDS.to_owned(),
            "-vf".to_owned(),
            format!("fps={fps},{FIT},format=rgba"),
            "-c:v".to_owned(),
            "libwebp_anim".to_owned(),
            "-loop".to_owned(),
            "0".to_owned(),
            "-an".to_owned(),
        ]);
    } else {
        args.extend([
            "-vf".to_owned(),
            format!("{FIT},format=rgba"),
            "-frames:v".to_owned(),
            "1".to_owned(),
            "-c:v".to_owned(),
            "libwebp".to_owned(),
        ]);
    }
    args.extend([
        "-lossless".to_owned(),
        "0".to_owned(),
        "-q:v".to_owned(),
        quality.to_string(),
        "-f".to_owned(),
        "webp".to_owned(),
        output.display().to_string(),
    ]);
    args
}

async fn ffmpeg(args: &[String]) -> Result<(), String> {
    let mut command = tokio::process::Command::new("ffmpeg");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "`sticker` needs ffmpeg, and it is not installed".to_owned()
        } else {
            format!("cannot start ffmpeg: {e}")
        }
    })?;
    let out = tokio::time::timeout(FFMPEG_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| format!("ffmpeg took more than {} s", FFMPEG_TIMEOUT.as_secs()))?
        .map_err(|e| format!("ffmpeg stopped: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    Err(format!(
        "ffmpeg could not convert the media: {}",
        last.trim()
    ))
}

/// Whether ffmpeg can be started, for `check`.
pub fn ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// A directory of its own for one conversion, removed when done.
struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "wamux-easy-bots-sticker-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        Ok(Self { path })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
#[path = "sticker_tests.rs"]
mod tests;
