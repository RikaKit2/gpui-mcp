use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use image::ImageFormat;
use serde_json::Value;
use tempfile::Builder;

use super::{CaptureFailure, CaptureTarget, NativeFrame, validate_image_dimensions};

const SCREENSHOT_WAIT_DEADLINE: Duration = Duration::from_millis(600);
const SCREENSHOT_POLL_STEP: Duration = Duration::from_millis(20);

pub(super) fn is_available() -> bool {
    std::env::var_os("NIRI_SOCKET").is_some()
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn capture_frame(target: CaptureTarget) -> Result<NativeFrame, CaptureFailure> {
    let window = find_niri_window(target.process().get())?;
    let temp_file = Builder::new()
        .prefix("gpui-mcp-niri-")
        .suffix(".png")
        .tempfile()
        .map_err(|_| CaptureFailure::CaptureUnavailable)?;
    let path = temp_file.path().to_path_buf();

    let status = Command::new("niri")
        .args([
            "msg",
            "action",
            "screenshot-window",
            "--id",
            &window.id.to_string(),
            "--write-to-disk",
            "true",
            "--path",
        ])
        .arg(&path)
        .output()
        .map_err(|_| CaptureFailure::CaptureUnavailable)?;

    match status.status.success() {
        true => {}
        false => return Err(CaptureFailure::CaptureUnavailable),
    }

    let image = read_written_png(&path)?;
    validate_image_dimensions(&image)?;

    let (reported_w, reported_h) = match window.window_size {
        Some((w, h)) if w > 0 && h > 0 => (w, h),
        _ => (image.width(), image.height()),
    };
    let scale_factor = image.width() as f32 / reported_w as f32;

    Ok(NativeFrame {
        image,
        origin: (0, 0),
        scale_factor,
        reported_size: (reported_w, reported_h),
    })
}

struct NiriWindowInfo {
    id: u64,
    window_size: Option<(u32, u32)>,
}

fn find_niri_window(pid: u32) -> Result<NiriWindowInfo, CaptureFailure> {
    let output = Command::new("niri")
        .args(["msg", "-j", "windows"])
        .output()
        .map_err(|_| CaptureFailure::WindowEnumeration)?;

    match output.status.success() {
        true => {}
        false => return Err(CaptureFailure::WindowEnumeration),
    }

    let parsed: Value =
        serde_json::from_slice(&output.stdout).map_err(|_| CaptureFailure::WindowEnumeration)?;
    let windows = parsed.as_array().ok_or(CaptureFailure::WindowEnumeration)?;

    let target_pid = u64::from(pid);
    let mut best: Option<(bool, NiriWindowInfo)> = None;
    let mut pid_matches: usize = 0;

    for entry in windows {
        let entry_pid = entry.get("pid").and_then(Value::as_u64);
        match entry_pid {
            Some(value) if value == target_pid => {}
            _ => continue,
        }
        pid_matches += 1;
        let Some(id) = entry.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let is_focused = entry
            .get("is_focused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let window_size = parse_window_size(entry);
        let info = NiriWindowInfo { id, window_size };

        match (&best, is_focused) {
            (None, _) => best = Some((is_focused, info)),
            (Some((false, _)), true) => best = Some((true, info)),
            _ => {}
        }
    }

    match best {
        Some((_, info)) => Ok(info),
        None => Err(CaptureFailure::TargetNotFound {
            window_count: windows.len(),
            pid_matches,
            window_matches: 0,
        }),
    }
}

fn parse_window_size(entry: &Value) -> Option<(u32, u32)> {
    let size = entry.get("layout")?.get("window_size")?.as_array()?;
    let width = u32::try_from(size.first()?.as_u64()?).ok()?;
    let height = u32::try_from(size.get(1)?.as_u64()?).ok()?;
    Some((width, height))
}

fn read_written_png(path: &std::path::Path) -> Result<image::RgbaImage, CaptureFailure> {
    let deadline = Instant::now() + SCREENSHOT_WAIT_DEADLINE;
    loop {
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
            && let Ok(dynamic) = image::load_from_memory_with_format(&bytes, ImageFormat::Png)
        {
            return Ok(dynamic.into_rgba8());
        }
        match Instant::now() >= deadline {
            true => return Err(CaptureFailure::CaptureUnavailable),
            false => thread::sleep(SCREENSHOT_POLL_STEP),
        }
    }
}
