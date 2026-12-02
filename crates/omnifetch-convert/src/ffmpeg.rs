use std::path::{Path, PathBuf};
use std::process::Stdio;

use omnifetch_core::{EngineEvent, OmniError, TaskId};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Managed FFmpeg CLI sidecar for container muxing, remuxing, and audio/video transcoding.
#[derive(Debug, Clone)]
pub struct FfmpegSidecar {
    executable: PathBuf,
}

impl FfmpegSidecar {
    /// Resolves `ffmpeg` from an explicit path, adjacent `bin/`, `PATH`, or standard OS locations.
    pub fn discover(explicit_path: Option<&Path>) -> Result<Self, OmniError> {
        if let Some(path) = explicit_path
            && path.is_file()
        {
            return Ok(Self {
                executable: path.to_path_buf(),
            });
        }

        let bin_name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };

        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let sidecar = dir.join("bin").join(bin_name);
            if sidecar.is_file() {
                return Ok(Self {
                    executable: sidecar,
                });
            }
        }

        if let Some(found) = find_in_path(bin_name) {
            return Ok(Self { executable: found });
        }

        #[cfg(target_os = "macos")]
        {
            for candidate in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Ok(Self { executable: path });
                }
            }
        }

        Err(OmniError::MissingSidecar {
            tool: "ffmpeg".into(),
            install_hint: if cfg!(target_os = "macos") {
                "Install with `brew install ffmpeg` or place `ffmpeg` in `bin/`".into()
            } else {
                "Install FFmpeg and add to PATH or place `ffmpeg.exe` in `bin/`".into()
            },
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// Concatenates segment files listed in `concat_list_path` into `output_path` without re-encoding.
    pub async fn remux_concat(
        &self,
        task_id: TaskId,
        concat_list_path: &Path,
        output_path: &Path,
        faststart: bool,
        events: &flume::Sender<EngineEvent>,
    ) -> Result<PathBuf, OmniError> {
        let mut args = vec![
            "-y".to_string(),
            "-f".to_string(),
            "concat".to_string(),
            "-safe".to_string(),
            "0".to_string(),
            "-i".to_string(),
            concat_list_path.to_string_lossy().into_owned(),
            "-c".to_string(),
            "copy".to_string(),
        ];
        if faststart {
            args.extend(["-movflags".into(), "+faststart".into()]);
        }
        args.push(output_path.to_string_lossy().into_owned());

        self.run_with_progress(task_id, "remux_concat", &args, events)
            .await?;
        Ok(output_path.to_path_buf())
    }

    /// Muxes separate video and audio files into a single container (`-c copy`).
    pub async fn mux_video_audio(
        &self,
        task_id: TaskId,
        video_path: &Path,
        audio_path: &Path,
        output_path: &Path,
        faststart: bool,
        events: &flume::Sender<EngineEvent>,
    ) -> Result<PathBuf, OmniError> {
        let mut args = vec![
            "-y".to_string(),
            "-i".to_string(),
            video_path.to_string_lossy().into_owned(),
            "-i".to_string(),
            audio_path.to_string_lossy().into_owned(),
            "-c".to_string(),
            "copy".to_string(),
        ];
        if faststart {
            args.extend(["-movflags".into(), "+faststart".into()]);
        }
        args.push(output_path.to_string_lossy().into_owned());

        self.run_with_progress(task_id, "mux_streams", &args, events)
            .await?;
        Ok(output_path.to_path_buf())
    }

    /// Extracts audio from a video file into `format` (`mp3`, `m4a`, `opus`, `flac`, `wav`).
    pub async fn extract_audio(
        &self,
        task_id: TaskId,
        input_path: &Path,
        format: &str,
        bitrate_kbps: Option<u32>,
        events: &flume::Sender<EngineEvent>,
    ) -> Result<PathBuf, OmniError> {
        let ext = format.trim().trim_start_matches('.').to_ascii_lowercase();
        let output_path = input_path.with_extension(&ext);

        let mut args = vec![
            "-y".to_string(),
            "-i".to_string(),
            input_path.to_string_lossy().into_owned(),
            "-vn".to_string(),
        ];

        match ext.as_str() {
            "mp3" => args.extend(["-c:a".into(), "libmp3lame".into()]),
            "m4a" => args.extend(["-c:a".into(), "aac".into()]),
            "opus" => args.extend(["-c:a".into(), "libopus".into()]),
            "flac" => args.extend(["-c:a".into(), "flac".into()]),
            "wav" => args.extend(["-c:a".into(), "pcm_s16le".into()]),
            _ => {}
        }
        if let Some(kbps) = bitrate_kbps
            && !matches!(ext.as_str(), "flac" | "wav")
        {
            args.extend(["-b:a".into(), format!("{kbps}k")]);
        }
        args.push(output_path.to_string_lossy().into_owned());

        self.run_with_progress(task_id, "extract_audio", &args, events)
            .await?;
        Ok(output_path)
    }

    async fn run_with_progress(
        &self,
        task_id: TaskId,
        step_name: &str,
        args: &[String],
        events: &flume::Sender<EngineEvent>,
    ) -> Result<(), OmniError> {
        let mut cmd = Command::new(&self.executable);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-progress",
            "pipe:1",
            "-nostats",
        ])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        let mut child = cmd.spawn()?;
        if let Some(stdout) = child.stdout.take() {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim() == "progress=end" {
                    let _ = events.send(EngineEvent::PostProcessProgress {
                        task_id,
                        step_name: step_name.to_string(),
                        percent: 100.0,
                    });
                }
            }
        }

        let output = child.wait_with_output().await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(OmniError::Storage(format!(
                "ffmpeg ({step_name}) failed: {}",
                stderr.trim()
            )));
        }
        Ok(())
    }
}

fn find_in_path(binary_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
