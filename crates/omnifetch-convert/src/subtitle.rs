use std::path::{Path, PathBuf};

use omnifetch_core::OmniError;

/// Converts between `.vtt` (WebVTT) and `.srt` (SubRip) subtitle formats in pure Rust.
pub fn convert_subtitle(input_path: &Path, target_format: &str) -> Result<PathBuf, OmniError> {
    let raw = std::fs::read_to_string(input_path)?;
    let target = target_format
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();

    let converted = match target.as_str() {
        "srt" => vtt_to_srt(&raw),
        "vtt" => srt_to_vtt(&raw),
        other => {
            return Err(OmniError::InvalidInput {
                reason: format!("unsupported subtitle target format: {other}"),
            });
        }
    };

    let output_path = input_path.with_extension(&target);
    std::fs::write(&output_path, converted)?;
    Ok(output_path)
}

fn vtt_to_srt(vtt: &str) -> String {
    let mut out = String::new();
    let mut cue_index: u32 = 1;
    let mut lines = vtt.lines().peekable();

    // Skip WEBVTT header line and optional metadata block.
    if let Some(first) = lines.peek()
        && first.trim_start_matches('\u{feff}').starts_with("WEBVTT")
    {
        lines.next();
    }

    let mut current_block: Vec<String> = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current_block.is_empty() {
                append_srt_block(&mut out, &mut cue_index, &current_block);
                current_block.clear();
            }
        } else {
            current_block.push(trimmed.to_string());
        }
    }
    if !current_block.is_empty() {
        append_srt_block(&mut out, &mut cue_index, &current_block);
    }

    out
}

fn append_srt_block(out: &mut String, cue_index: &mut u32, block: &[String]) {
    let Some(ts_pos) = block.iter().position(|l| l.contains("-->")) else {
        return;
    };
    let timestamp_line = block[ts_pos].replace('.', ",");
    out.push_str(&format!("{}\n{}\n", *cue_index, timestamp_line));
    for text_line in &block[(ts_pos + 1)..] {
        out.push_str(text_line);
        out.push('\n');
    }
    out.push('\n');
    *cue_index += 1;
}

fn srt_to_vtt(srt: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for block in srt.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if let Some(ts_pos) = lines.iter().position(|l| l.contains("-->")) {
            let timestamp_line = lines[ts_pos].replace(',', ".");
            out.push_str(&timestamp_line);
            out.push('\n');
            for text_line in &lines[(ts_pos + 1)..] {
                out.push_str(text_line);
                out.push('\n');
            }
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::convert_subtitle;

    #[test]
    fn converts_vtt_to_srt_and_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vtt_path = dir.path().join("captions.vtt");
        std::fs::write(
            &vtt_path,
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.500\nHello OmniFetch\n",
        )
        .expect("write vtt");

        let srt_path = convert_subtitle(&vtt_path, "srt").expect("to srt");
        let srt_text = std::fs::read_to_string(&srt_path).expect("read srt");
        assert!(srt_text.contains("1\n00:00:01,000 --> 00:00:03,500\nHello OmniFetch"));

        let vtt_back = convert_subtitle(&srt_path, "vtt").expect("to vtt");
        let vtt_text = std::fs::read_to_string(&vtt_back).expect("read vtt");
        assert!(vtt_text.starts_with("WEBVTT"));
        assert!(vtt_text.contains("00:00:01.000 --> 00:00:03.500"));
    }
}
