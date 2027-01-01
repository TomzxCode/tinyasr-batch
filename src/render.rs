use serde::Serialize;
use tinyasr::Word;

use crate::config::Formats;

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: f32,
    pub end: f32,
    pub text: String,
}

pub struct Rendered {
    pub text: Option<String>,
    pub srt: Option<String>,
    pub vtt: Option<String>,
    pub jsonl: Option<String>,
    pub markdown: Option<String>,
}

pub fn render_all(words: &[Word], formats: &Formats, max_chars: usize, max_secs: f32) -> Rendered {
    let cues = if formats.srt || formats.vtt {
        Some(build_cues(words, max_chars, max_secs))
    } else {
        None
    };
    Rendered {
        text: formats.text.then(|| render_text(words)),
        srt: formats
            .srt
            .then(|| render_srt(cues.as_deref().unwrap_or(&[]))),
        vtt: formats
            .vtt
            .then(|| render_vtt(cues.as_deref().unwrap_or(&[]))),
        jsonl: formats.jsonl.then(|| render_jsonl(words)),
        markdown: formats.markdown.then(|| render_markdown(words)),
    }
}

fn is_break(w: &Word) -> bool {
    w.text.contains('\n') && w.text.trim().is_empty()
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .ends_with(['.', '!', '?', '…', '。', '！', '？'])
}

fn append_word(buf: &mut String, w: &Word) {
    if !buf.is_empty() && !w.join && !buf.ends_with('\n') {
        buf.push(' ');
    }
    buf.push_str(&w.text);
}

pub fn render_text(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        if is_break(w) {
            while out.ends_with(' ') {
                out.pop();
            }
            if out.is_empty() {
                continue;
            }
            if w.text.matches('\n').count() >= 2 {
                if !out.ends_with("\n\n") {
                    if out.ends_with('\n') {
                        out.push('\n');
                    } else {
                        out.push_str("\n\n");
                    }
                }
            } else if !out.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        if w.text.trim().is_empty() {
            continue;
        }
        append_word(&mut out, w);
    }
    while out.ends_with([' ', '\n']) {
        out.pop();
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn joined_chars(words: &[&Word]) -> usize {
    let mut text = String::new();
    for w in words {
        append_word(&mut text, w);
    }
    text.chars().count()
}

fn wrap_text(words: &[&Word], max_chars: usize) -> String {
    // Attach punctuation that joins without a space to the token before it, so a line
    // never breaks between a word and its comma or period.
    let mut units: Vec<(String, bool)> = Vec::new();
    for w in words {
        let attaches = w.join
            && !w.text.is_empty()
            && w.text
                .chars()
                .all(|c| !c.is_alphanumeric() && !c.is_whitespace());
        if attaches && let Some(last) = units.last_mut() {
            last.0.push_str(&w.text);
            continue;
        }
        units.push((w.text.clone(), w.join));
    }
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for (text, no_space) in units {
        let extra = text.chars().count() + if line.is_empty() || no_space { 0 } else { 1 };
        if !line.is_empty() && line.chars().count() + extra > max_chars {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() && !no_space {
            line.push(' ');
        }
        line.push_str(&text);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines.join("\n")
}

fn flush_cue(cur: &mut Vec<&Word>, cues: &mut Vec<Cue>, max_chars: usize) {
    if cur.is_empty() {
        return;
    }
    let start = cur.first().map(|w| w.start).unwrap_or(0.0).max(0.0);
    let mut end = cur.last().map(|w| w.end).unwrap_or(start).max(start);
    if end - start < 0.05 {
        end = start + 0.05;
    }
    cues.push(Cue {
        start,
        end,
        text: wrap_text(cur, max_chars),
    });
    cur.clear();
}

pub fn build_cues(words: &[Word], max_chars: usize, max_secs: f32) -> Vec<Cue> {
    let max_chars = max_chars.max(10);
    let max_total = max_chars * 2;
    let max_secs = max_secs.max(1.0);
    let mut cues = Vec::new();
    let mut cur: Vec<&Word> = Vec::new();
    for w in words {
        if is_break(w) {
            flush_cue(&mut cur, &mut cues, max_chars);
            continue;
        }
        if w.text.trim().is_empty() {
            continue;
        }
        if !cur.is_empty() {
            let start = cur.first().map(|c| c.start).unwrap_or(0.0);
            let prev_end = cur.last().map(|c| c.end).unwrap_or(start);
            let cur_chars = joined_chars(&cur);
            let extra = w.text.chars().count() + if w.join { 0 } else { 1 };
            let last_text = cur.last().map(|c| c.text.as_str()).unwrap_or("");
            let sentence_break = ends_sentence(last_text) && cur_chars >= (max_chars / 2).max(12);
            let long_gap = w.start - prev_end > 1.5;
            if cur_chars + extra > max_total
                || w.start - start > max_secs
                || sentence_break
                || long_gap
            {
                flush_cue(&mut cur, &mut cues, max_chars);
            }
        }
        cur.push(w);
    }
    flush_cue(&mut cur, &mut cues, max_chars);
    cues
}

pub fn format_ts(secs: f32, sep: char) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}{sep}{ms:03}")
}

pub fn format_clock(secs: f32) -> String {
    let total = secs.max(0.0).floor() as u64;
    format!(
        "{}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

pub fn render_srt(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (i, cue) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            format_ts(cue.start, ','),
            format_ts(cue.end, ','),
            cue.text
        ));
    }
    out
}

pub fn render_vtt(cues: &[Cue]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for cue in cues {
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_ts(cue.start, '.'),
            format_ts(cue.end, '.'),
            cue.text
        ));
    }
    out
}

#[derive(Serialize)]
struct WordLine<'a> {
    text: &'a str,
    start: f32,
    end: f32,
    join: bool,
}

pub fn tail(words: &[Word], max_words: usize) -> String {
    if max_words == 0 {
        return String::new();
    }
    let mut selected: Vec<&Word> = Vec::with_capacity(max_words);
    for w in words.iter().rev() {
        if is_break(w) || w.text.trim().is_empty() {
            continue;
        }
        selected.push(w);
        if selected.len() == max_words {
            break;
        }
    }
    selected.reverse();
    let mut out = String::new();
    for w in selected {
        append_word(&mut out, w);
    }
    out
}

pub fn render_jsonl(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        if is_break(w) {
            continue;
        }
        let line = WordLine {
            text: &w.text,
            start: w.start,
            end: w.end,
            join: w.join,
        };
        if let Ok(s) = serde_json::to_string(&line) {
            out.push_str(&s);
            out.push('\n');
        }
    }
    out
}

pub fn render_markdown(words: &[Word]) -> String {
    let mut paragraphs: Vec<Vec<&Word>> = Vec::new();
    let mut cur: Vec<&Word> = Vec::new();
    for w in words {
        if is_break(w) {
            if !cur.is_empty() {
                paragraphs.push(std::mem::take(&mut cur));
            }
        } else if !w.text.trim().is_empty() {
            cur.push(w);
        }
    }
    if !cur.is_empty() {
        paragraphs.push(cur);
    }
    let mut out = String::new();
    for para in paragraphs {
        let start = para.first().map(|w| w.start).unwrap_or(0.0);
        let mut text = String::new();
        for w in &para {
            append_word(&mut text, w);
        }
        out.push_str(&format!(
            "**[{}]** {}\n\n",
            format_clock(start),
            text.trim()
        ));
    }
    while out.ends_with(['\n', ' ']) {
        out.pop();
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, start: f32, end: f32, join: bool) -> Word {
        Word {
            text: text.to_string(),
            start,
            end,
            join,
        }
    }

    fn sample_words() -> Vec<Word> {
        vec![
            w("Hello", 0.0, 0.4, false),
            w(",", 0.4, 0.45, true),
            w("world", 0.5, 1.0, false),
            w(".", 1.0, 1.05, true),
            w("\n\n", 1.05, 1.05, true),
            w("Next", 2.0, 2.5, false),
            w("sentence", 2.6, 3.1, false),
            w(".", 3.1, 3.15, true),
        ]
    }

    #[test]
    fn text_keeps_punctuation_and_paragraphs() {
        assert_eq!(
            render_text(&sample_words()),
            "Hello, world.\n\nNext sentence.\n"
        );
    }

    #[test]
    fn markdown_has_paragraph_timestamps() {
        let md = render_markdown(&sample_words());
        assert_eq!(
            md,
            "**[0:00:00]** Hello, world.\n\n**[0:00:02]** Next sentence.\n"
        );
    }

    #[test]
    fn jsonl_skips_breaks_and_keeps_join() {
        let jsonl = render_jsonl(&sample_words());
        let lines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(lines.len(), 7);
        assert!(lines[1].contains("\"text\":\",\""));
        assert!(lines[1].contains("\"join\":true"));
        assert!(!jsonl.contains("\\n"));
    }

    #[test]
    fn srt_cues_split_at_paragraph_and_wrap() {
        let cues = build_cues(&sample_words(), 12, 7.0);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello,\nworld.");
        assert_eq!(cues[1].text, "Next\nsentence.");
        let srt = render_srt(&cues);
        assert!(srt.starts_with("1\n00:00:00,000 --> 00:00:01,050\nHello,\nworld.\n\n2\n"));
        let vtt = render_vtt(&cues);
        assert!(vtt.starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:01.050\n"));
        let wide = build_cues(&sample_words(), 42, 7.0);
        assert_eq!(wide[0].text, "Hello, world.");
    }

    #[test]
    fn cues_break_at_sentence_ends() {
        let words = vec![
            w("And", 0.0, 0.2, false),
            w("so", 0.2, 0.4, false),
            w("my", 0.4, 0.6, false),
            w("fellow", 0.6, 0.9, false),
            w("Americans.", 0.9, 1.4, false),
            w("Ask", 1.5, 1.7, false),
            w("what", 1.7, 1.9, false),
            w("you", 1.9, 2.1, false),
            w("can", 2.1, 2.3, false),
            w("do.", 2.3, 2.6, false),
        ];
        let cues = build_cues(&words, 42, 7.0);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "And so my fellow Americans.");
        assert_eq!(cues[1].text, "Ask what you can do.");
    }

    #[test]
    fn cues_respect_duration_limit_and_long_gaps() {
        let words = vec![
            w("One", 0.0, 0.5, false),
            w("two", 1.0, 1.5, false),
            w("three", 8.0, 8.5, false),
        ];
        let cues = build_cues(&words, 42, 7.0);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "One two");
        assert_eq!(cues[1].text, "three");
    }

    #[test]
    fn tail_returns_last_words_with_punctuation() {
        let words = vec![
            w("one", 0.0, 1.0, false),
            w("two", 1.0, 2.0, false),
            w(",", 2.0, 2.0, true),
            w("three", 2.0, 3.0, false),
            w("four", 3.0, 4.0, false),
            w("five", 4.0, 5.0, false),
            w("six", 5.0, 6.0, false),
            w("seven", 6.0, 7.0, false),
            w("eight", 7.0, 8.0, false),
            w("nine", 8.0, 9.0, false),
            w("ten", 9.0, 10.0, false),
            w("\n", 10.0, 10.0, true),
            w("eleven", 10.0, 11.0, false),
            w("twelve", 11.0, 12.0, false),
        ];
        assert_eq!(
            tail(&words, 10),
            "three four five six seven eight nine ten eleven twelve"
        );
        assert_eq!(tail(&words, 2), "eleven twelve");
        assert_eq!(tail(&[], 10), "");
    }

    #[test]
    fn timestamp_formats_hours() {
        assert_eq!(format_ts(3661.234, ','), "01:01:01,234");
        assert_eq!(format_ts(0.0, '.'), "00:00:00.000");
        assert_eq!(format_clock(3661.9), "1:01:01");
    }
}
