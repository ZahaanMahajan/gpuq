use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq)]
pub struct WavMetadata {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub duration_secs: f64,
}

/// Parses RIFF/WAVE header chunks (`fmt ` and `data`) to extract audio rate and duration.
pub fn parse_wav_metadata(bytes: &[u8]) -> Option<WavMetadata> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut sample_rate = None;
    let mut channels = None;
    let mut bits_per_sample = None;
    let mut byte_rate = None;
    let mut data_size = None;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_len = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(chunk_len);

        if chunk_id == b"fmt " && payload_start + 16 <= bytes.len() {
            channels = Some(u16::from_le_bytes(
                bytes[payload_start + 2..payload_start + 4]
                    .try_into()
                    .ok()?,
            ));
            sample_rate = Some(u32::from_le_bytes(
                bytes[payload_start + 4..payload_start + 8]
                    .try_into()
                    .ok()?,
            ));
            byte_rate = Some(u32::from_le_bytes(
                bytes[payload_start + 8..payload_start + 12]
                    .try_into()
                    .ok()?,
            ));
            bits_per_sample = Some(u16::from_le_bytes(
                bytes[payload_start + 14..payload_start + 16]
                    .try_into()
                    .ok()?,
            ));
        } else if chunk_id == b"data" {
            data_size = Some(chunk_len as u64);
        }

        // RIFF chunks are padded to even byte boundaries.
        let padded = chunk_len + (chunk_len & 1);
        offset = payload_start.saturating_add(padded);
        if payload_end > bytes.len() {
            break;
        }
    }

    let rate = sample_rate?;
    let ch = channels?;
    let bps = bits_per_sample?;
    let br = byte_rate.filter(|&v| v > 0)?;
    let ds = data_size?;
    Some(WavMetadata {
        sample_rate: rate,
        channels: ch,
        bits_per_sample: bps,
        duration_secs: ds as f64 / f64::from(br),
    })
}

#[derive(Debug, Default)]
pub struct AudioPlayer {
    child: Option<Child>,
    backend: Option<&'static str>,
    path: Option<PathBuf>,
    paused: bool,
    started_at: Option<Instant>,
    accumulated: Duration,
    duration_secs: Option<f64>,
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AudioPlayer {
    pub fn is_active(&self) -> bool {
        self.child.is_some()
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn backend(&self) -> Option<&'static str> {
        self.backend
    }

    pub fn duration_secs(&self) -> Option<f64> {
        self.duration_secs
    }

    pub fn elapsed(&self) -> Duration {
        match (self.paused, self.started_at) {
            (false, Some(start)) => self.accumulated + start.elapsed(),
            _ => self.accumulated,
        }
    }

    pub fn poll_finished(&mut self) -> bool {
        let Some(ref mut child) = self.child else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                self.child = None;
                self.paused = false;
                self.started_at = None;
                self.accumulated = Duration::ZERO;
                true
            }
            Ok(None) => false,
        }
    }

    pub fn play(
        &mut self,
        path: &Path,
        duration_secs: Option<f64>,
    ) -> Result<&'static str, String> {
        self.stop();
        let (bin, args) = find_audio_player(path).ok_or_else(|| {
            "no audio player found (install mpv, ffplay, pw-play, paplay, or aplay)".to_string()
        })?;
        let child = Command::new(bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed to start {bin}: {e}"))?;
        self.child = Some(child);
        self.backend = Some(bin);
        self.path = Some(path.to_path_buf());
        self.paused = false;
        self.started_at = Some(Instant::now());
        self.accumulated = Duration::ZERO;
        self.duration_secs = duration_secs;
        Ok(bin)
    }

    pub fn toggle_pause(&mut self) -> Result<bool, String> {
        let Some(ref child) = self.child else {
            return Err("nothing is playing".into());
        };
        let pid = child.id().to_string();
        let sig = if self.paused { "-CONT" } else { "-STOP" };
        let status = Command::new("kill")
            .args([sig, &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("pause/resume failed: {e}"))?;
        if !status.success() {
            return Err("pause/resume failed for audio process".into());
        }
        if self.paused {
            self.started_at = Some(Instant::now());
            self.paused = false;
        } else {
            if let Some(start) = self.started_at.take() {
                self.accumulated += start.elapsed();
            }
            self.paused = true;
        }
        Ok(self.paused)
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if self.paused {
                let _ = Command::new("kill")
                    .args(["-CONT", &child.id().to_string()])
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.paused = false;
        self.started_at = None;
        self.accumulated = Duration::ZERO;
        self.backend = None;
    }
}

fn find_audio_player(path: &Path) -> Option<(&'static str, Vec<String>)> {
    let p = path.display().to_string();
    let candidates: &[(&str, &[&str])] = &[
        ("mpv", &["--no-video", "--really-quiet"]),
        ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
        ("pw-play", &[]),
        ("paplay", &[]),
        ("aplay", &["-q"]),
    ];
    for (bin, flags) in candidates {
        if command_exists(bin) {
            let mut args: Vec<String> = flags.iter().map(|s| (*s).to_string()).collect();
            args.push(p);
            return Some((bin, args));
        }
    }
    None
}

fn command_exists(bin: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(bin).is_file())
}

pub fn open_externally(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(not(target_os = "macos"))]
    let cmd = "xdg-open";

    Command::new(cmd)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to launch {cmd}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav(sample_rate: u32, channels: u16, bits: u16, data_bytes: u32) -> Vec<u8> {
        let byte_rate = sample_rate * u32::from(channels) * u32::from(bits / 8);
        let block_align = channels * (bits / 8);
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        buf.resize(buf.len() + data_bytes as usize, 0);
        buf
    }

    #[test]
    fn parses_wav_headers_for_mono_and_stereo() {
        let mono = build_wav(24_000, 1, 16, 48_000 * 3); // 3.0s
        let meta = parse_wav_metadata(&mono).unwrap();
        assert_eq!(meta.sample_rate, 24_000);
        assert_eq!(meta.channels, 1);
        assert_eq!(meta.bits_per_sample, 16);
        assert!((meta.duration_secs - 3.0).abs() < 1e-6);

        let stereo = build_wav(32_000, 2, 16, 128_000 * 5); // 5.0s
        let meta2 = parse_wav_metadata(&stereo).unwrap();
        assert_eq!(meta2.channels, 2);
        assert!((meta2.duration_secs - 5.0).abs() < 1e-6);

        assert_eq!(parse_wav_metadata(b"not a wav"), None);
    }
}
