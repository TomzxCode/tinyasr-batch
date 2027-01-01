use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;

pub const HF_BASE: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";

pub const PACKS: &[&str] = &[
    "am",
    "ar",
    "be",
    "bg-sr-hr-bs-sl-mk",
    "bn",
    "el",
    "en-es-it-pt",
    "en-fa",
    "en-km",
    "en-ru-uk",
    "fa",
    "fr-de",
    "gu-bn-pa-si-or-as",
    "he",
    "hi-mr-ur",
    "hu-fi-et",
    "id-ms",
    "ja",
    "ka-hy",
    "kk-ky",
    "ko",
    "ku",
    "lt-lv",
    "mn",
    "my",
    "nl-sv-no-da-is-af",
    "pl-cs-sk",
    "ro-sq",
    "ta-te-kn-ml",
    "tg",
    "th-lo",
    "tk",
    "tr-az",
    "tt-ba",
    "uz",
    "vi",
    "yue",
    "zh",
];

pub struct PreparedModels {
    pub pack: String,
    pub pack_path: PathBuf,
    pub vad_path: PathBuf,
    pub para_path: Option<PathBuf>,
    pub lid_path: Option<PathBuf>,
}

pub fn default_models_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("tinyasr-batch/models");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".local/share/tinyasr-batch/models");
        }
    }
    PathBuf::from("models")
}

/// Pick the language pack that contains `lang` (a code like "en", "fr", "zh", "uz-Cyrl").
pub fn pack_for_language(lang: &str) -> Option<&'static str> {
    let lang = lang
        .split(['-', '_'])
        .next()
        .unwrap_or(lang)
        .to_ascii_lowercase();
    if lang.is_empty() {
        return None;
    }
    if let Some(p) = PACKS.iter().find(|p| **p == lang) {
        return Some(p);
    }
    if lang == "en" {
        return Some("en-ru-uk");
    }
    PACKS
        .iter()
        .find(|p| p.split('-').any(|code| code.eq_ignore_ascii_case(&lang)))
        .copied()
}

pub fn ensure_models(models_dir: &Path, pack: &str, download: bool) -> Result<PreparedModels> {
    if !PACKS.contains(&pack) {
        bail!(
            "Unknown model pack '{}'. Known packs: {}",
            pack,
            PACKS.join(", ")
        );
    }
    let vad_path = ensure_model_file(models_dir, "silero_vad.onnx", download)?;
    let pack_path = ensure_model_file(models_dir, &format!("{pack}.tzf"), download)?;
    let para_path = match ensure_model_file(models_dir, "tinypar.tpar", download) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!(
                "Warning: paragraph model unavailable ({e}); paragraphs will not be inserted."
            );
            None
        }
    };
    let lid_path = match ensure_model_file(models_dir, "tinylid.bin", download) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!(
                "Warning: language identification model unavailable ({e}); auto language disabled."
            );
            None
        }
    };
    Ok(PreparedModels {
        pack: pack.to_string(),
        pack_path,
        vad_path,
        para_path,
        lid_path,
    })
}

fn ensure_model_file(models_dir: &Path, file_name: &str, download: bool) -> Result<PathBuf> {
    let dest = models_dir.join(file_name);
    if let Ok(meta) = fs::metadata(&dest) {
        if meta.is_file() && meta.len() > 0 {
            return Ok(dest);
        }
    }
    if !download {
        bail!(
            "missing {} at {} (run without --no-download to fetch it)",
            file_name,
            dest.display()
        );
    }
    fs::create_dir_all(models_dir)
        .with_context(|| format!("creating models directory {}", models_dir.display()))?;
    let remote = format!("{file_name}.gz");
    let url = format!("{HF_BASE}/{remote}");
    let gz_part = models_dir.join(format!("{file_name}.gz.part"));
    eprintln!("Downloading {remote} from Hugging Face...");
    download_to(&url, &gz_part)?;

    let out_part = models_dir.join(format!("{file_name}.part"));
    let decompress = || -> Result<()> {
        let gz = fs::File::open(&gz_part)?;
        let mut decoder = GzDecoder::new(gz);
        let mut out = fs::File::create(&out_part)?;
        std::io::copy(&mut decoder, &mut out)?;
        out.flush()?;
        Ok(())
    };
    if let Err(e) = decompress() {
        let _ = fs::remove_file(&gz_part);
        let _ = fs::remove_file(&out_part);
        return Err(e).with_context(|| format!("decompressing {remote}"));
    }
    let _ = fs::remove_file(&gz_part);
    fs::rename(&out_part, &dest).with_context(|| format!("installing {}", dest.display()))?;
    eprintln!("Saved {}", dest.display());
    Ok(dest)
}

fn download_to(url: &str, dest: &Path) -> Result<()> {
    let _ = fs::remove_file(dest);
    let curl = Command::new("curl")
        .arg("-fL")
        .arg("--retry")
        .arg("3")
        .arg("--silent")
        .arg("--show-error")
        .arg("-o")
        .arg(dest)
        .arg(url)
        .status();
    match curl {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => {
            let _ = fs::remove_file(dest);
            bail!("curl failed downloading {url} ({status})")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let status = Command::new("wget")
                .arg("-q")
                .arg("-O")
                .arg(dest)
                .arg(url)
                .status()
                .with_context(|| "neither curl nor wget is available to download models")?;
            if status.success() {
                Ok(())
            } else {
                let _ = fs::remove_file(dest);
                bail!("wget failed downloading {url} ({status})")
            }
        }
        Err(e) => Err(e).with_context(|| format!("running curl to download {url}")),
    }
}

#[allow(dead_code)]
pub fn model_file_names(pack: &str) -> Vec<String> {
    vec![
        "silero_vad.onnx".into(),
        format!("{pack}.tzf"),
        "tinypar.tpar".into(),
        "tinylid.bin".into(),
    ]
}
