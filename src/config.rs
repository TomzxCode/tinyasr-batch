use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Formats {
    pub text: bool,
    pub srt: bool,
    pub vtt: bool,
    pub jsonl: bool,
    pub markdown: bool,
}

impl Default for Formats {
    fn default() -> Self {
        Self {
            text: true,
            srt: true,
            vtt: false,
            jsonl: false,
            markdown: false,
        }
    }
}

impl Formats {
    pub fn any(&self) -> bool {
        self.text || self.srt || self.vtt || self.jsonl || self.markdown
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub formats: Formats,
    /// Empty means write outputs beside the source file. Relative paths resolve under the scanned directory.
    pub output_dir: String,
    /// A language code of the loaded model, or "auto" to detect with TinyLID.
    pub language: String,
    pub beam: usize,
    pub workers: usize,
    /// Threads TinyASR uses inside one file transcription (1 disables internal threading).
    pub threads: usize,
    /// Maximum characters per subtitle line (cues wrap to two lines).
    pub cue_max_chars: usize,
    /// Maximum duration of one subtitle cue, in seconds.
    pub cue_max_secs: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            formats: Formats::default(),
            output_dir: String::new(),
            language: "en".to_string(),
            beam: 4,
            workers: 1,
            threads: 1,
            cue_max_chars: 42,
            cue_max_secs: 7.0,
        }
    }
}

impl Config {
    pub fn validate(&mut self, languages: &[String], lid_available: bool) -> Result<(), String> {
        if !self.formats.any() {
            return Err("Select at least one output format".to_string());
        }
        if self.language == "auto" {
            if !lid_available {
                return Err(
                    "Language detection is unavailable because the TinyLID model is missing"
                        .to_string(),
                );
            }
        } else if !languages
            .iter()
            .any(|l| l.eq_ignore_ascii_case(&self.language))
        {
            return Err(format!(
                "Language '{}' is not in the loaded model (available: {})",
                self.language,
                languages.join(", ")
            ));
        }
        if self.workers == 0 {
            return Err("Workers must be at least 1".to_string());
        }
        if self.threads == 0 {
            return Err("Threads must be at least 1".to_string());
        }
        self.beam = self.beam.clamp(1, 8);
        self.workers = self.workers.clamp(1, 64);
        self.threads = self.threads.clamp(1, 64);
        self.cue_max_chars = self.cue_max_chars.clamp(10, 120);
        self.cue_max_secs = self.cue_max_secs.clamp(1.0, 30.0);
        self.output_dir = self.output_dir.trim().to_string();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_clamps_threads_and_rejects_zero() {
        let langs = vec!["en".to_string()];
        let mut cfg = Config {
            threads: 0,
            ..Config::default()
        };
        assert!(cfg.validate(&langs, false).is_err());
        cfg.threads = 100;
        cfg.validate(&langs, false).unwrap();
        assert_eq!(cfg.threads, 64);
    }
}
