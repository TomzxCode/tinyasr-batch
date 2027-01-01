# tinyasr-batch

A Rust CLI that points at a local directory, serves a small web UI, and transcribes the selected audio and video files with [TinyASR](https://github.com/dkaraush/tinyasr).

![TinyASR Batch workbench](docs/screenshots/main.png)

The queue shows every job's status, progress, last decoded words, and completion speed:

![TinyASR Batch queue](docs/screenshots/queue.png)

## What it does

- Scans a directory recursively for media files and lets you pick which ones to queue.
- Marks files as **Processed** when every enabled output file already exists for them.
- Shows a live queue of queued, running, finished, and failed jobs with progress, the last 10 decoded words, and completion time with a realtime speed multiplier.
- Lets you remove queued files and cancel a file that is currently being processed.
- Lets you configure output formats and transcription settings in the UI.
- Downloads missing TinyASR models from Hugging Face on first run.

## Build and run

```bash
cargo build --release
./target/release/tinyasr-batch /path/to/media --language en
```

Then open `http://127.0.0.1:8787`.

Models are stored in `~/.local/share/tinyasr-batch/models` by default (override with `--models-dir`). Missing files (`silero_vad.onnx`, the selected language pack, `tinypar.tpar`, `tinylid.bin`) are downloaded and decompressed automatically. Pass `--no-download` to disable downloads.

Requires `ffmpeg` and `ffprobe` on `PATH` for decoding and duration probing.

## CLI options

| Option | Description |
| --- | --- |
| `DIR` | Directory to scan (default `.`) |
| `--port <PORT>` | Web UI port, bound to `127.0.0.1` (default `8787`) |
| `--language <CODE>` | Language code (`en`, `fr`, `zh`, ...) or `auto` for TinyLID detection |
| `--pack <NAME>` | Force a model pack (for example `en-ru-uk`, `fr-de`, `zh`) |
| `--models-dir <DIR>` | Model cache directory |
| `--workers <N>` | Files transcribed in parallel (default: available CPU threads) |
| `--threads <N>` | Threads TinyASR uses inside one file transcription (default 1) |
| `--beam <N>` | Default decoding beam width (default 4) |
| `--output-dir <DIR>` | Default output directory (empty writes beside each source) |
| `--no-download` | Fail instead of downloading missing models |

The languages available in the UI come from the loaded model pack. For example, `--language en` downloads `en-ru-uk`, exposing English, Russian, and Ukrainian, plus `auto` detection restricted to those languages. Use `--language fr` or `--pack fr-de` for another pack.

## Outputs

Each job writes the formats enabled in the UI:

- Plain text (`.txt`)
- Subtitles (`.srt`)
- WebVTT (`.vtt`)
- Word timestamps (`.jsonl`, one `{text,start,end,join}` object per word)
- Timestamped Markdown (`.md`, one timestamped block per paragraph)

When the output folder is empty, files are written beside their source. A relative output folder resolves inside the scanned directory and mirrors its subfolders. Subtitle line width and cue duration are configurable.

For a single long file, set `workers` to 1 and raise `threads` to the number of CPU cores you want TinyASR to use (or pass `--workers 1 --threads 4`). For many files, keep `threads` at 1 and let `workers` process files in parallel. Beam 1 is the fastest decoding mode. Always run a release build (`cargo build --release` or a released binary); debug builds are much slower.

## How it works

- `src/server.rs` serves the UI and API with Axum, schedules jobs, and runs each job in a blocking worker.
- Audio is streamed from `ffmpeg` as 16 kHz mono `f32` chunks into `tinyasr::Transcription`, which uses a sliding window so multi-hour files need only a few MiB of audio memory.
- Jobs write outputs after transcription completes; removing a running job sets its cancel flag, which stops the ffmpeg process and discards the partial transcript.
- `vendor/tinyasr` contains the upstream TinyASR library source (Apache-2.0) so the build does not clone the repository's large model files.
