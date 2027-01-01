const $ = (id) => document.getElementById(id);

let latestState = null;
let allFiles = [];
let selected = new Set();
let filterText = "";
const seenDoneIds = new Set();

function noteDoneJobs(state) {
  let foundNew = false;
  for (const job of state.queue || []) {
    if (job.status === "done" && !seenDoneIds.has(job.id)) {
      seenDoneIds.add(job.id);
      foundNew = true;
    }
  }
  return foundNew;
}

async function api(path, options) {
  const res = await fetch(path, options);
  const text = await res.text();
  let data = {};
  try {
    data = text ? JSON.parse(text) : {};
  } catch (_) {
    data = {};
  }
  if (!res.ok) {
    throw new Error(data.error || res.statusText || `HTTP ${res.status}`);
  }
  return data;
}

function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i += 1;
  }
  return `${value >= 10 || i === 0 ? Math.round(value) : value.toFixed(1)} ${units[i]}`;
}

function formatSecs(secs) {
  if (!Number.isFinite(secs) || secs < 0) return "0:00";
  const total = Math.floor(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}

function formatElapsed(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "0.0s";
  if (seconds < 0.05) return "<0.1s";
  if (seconds < 60) return `${seconds.toFixed(1)}s`;
  const total = Math.round(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}h ${m}m ${s}s`;
  return `${m}m ${s}s`;
}

function formatSpeed(multiplier) {
  if (!Number.isFinite(multiplier) || multiplier <= 0) return "";
  const value = multiplier >= 100 ? multiplier.toFixed(0) : multiplier.toFixed(1);
  return `${value.replace(/\.0$/, "")}x`;
}

function jobTimingText(job) {
  if (job.status !== "done" || !job.started_at || !job.finished_at) return "";
  const elapsed = (job.finished_at - job.started_at) / 1000;
  if (!Number.isFinite(elapsed) || elapsed < 0) return "";
  let text = `Took ${formatElapsed(elapsed)}`;
  if (job.duration_secs > 0 && elapsed > 0) {
    const speed = formatSpeed(job.duration_secs / elapsed);
    if (speed) text += ` · ${speed} realtime`;
  }
  return text;
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = text;
  return node;
}

function showConfigMessage(text, kind) {
  const msg = $("config-msg");
  msg.textContent = text || "";
  msg.className = "form-msg" + (kind ? " " + kind : "");
}

function renderHeader(state) {
  $("root-path").textContent = state.root;
  $("root-path").title = state.root;
  const badges = $("header-badges");
  badges.replaceChildren();
  badges.append(el("span", "badge", `Pack: ${state.model.pack}`));
  badges.append(el("span", "badge", `Languages: ${state.model.languages.join(", ")}`));
  badges.append(
    el("span", state.model.lid ? "badge ok" : "badge", state.model.lid ? "TinyLID ready" : "TinyLID unavailable")
  );
  badges.append(el("span", "badge", `Active: ${state.active_workers}/${state.config.workers}`));
}

function renderConfigForm(state) {
  const cfg = state.config;
  const langSelect = $("language");
  langSelect.replaceChildren();
  if (state.model.lid) {
    const auto = el("option", null, "Auto-detect (TinyLID)");
    auto.value = "auto";
    langSelect.append(auto);
  }
  for (const lang of state.model.languages) {
    const opt = el("option", null, lang);
    opt.value = lang;
    langSelect.append(opt);
  }
  langSelect.value = cfg.language;
  if (langSelect.value !== cfg.language) {
    langSelect.value = state.model.languages[0] || "en";
  }

  $("fmt-text").checked = !!cfg.formats.text;
  $("fmt-srt").checked = !!cfg.formats.srt;
  $("fmt-vtt").checked = !!cfg.formats.vtt;
  $("fmt-jsonl").checked = !!cfg.formats.jsonl;
  $("fmt-markdown").checked = !!cfg.formats.markdown;
  $("output-dir").value = cfg.output_dir || "";
  const beamSelect = $("beam");
  if (![...beamSelect.options].some((o) => o.value === String(cfg.beam))) {
    const extra = el("option", null, String(cfg.beam));
    extra.value = String(cfg.beam);
    beamSelect.append(extra);
  }
  beamSelect.value = String(cfg.beam);
  $("workers").value = String(cfg.workers);
  $("threads").value = String(cfg.threads ?? 1);
  $("cue-max-chars").value = String(cfg.cue_max_chars);
  $("cue-max-secs").value = String(cfg.cue_max_secs);
}

function readConfigForm() {
  return {
    formats: {
      text: $("fmt-text").checked,
      srt: $("fmt-srt").checked,
      vtt: $("fmt-vtt").checked,
      jsonl: $("fmt-jsonl").checked,
      markdown: $("fmt-markdown").checked,
    },
    output_dir: $("output-dir").value.trim(),
    language: $("language").value,
    beam: Number($("beam").value),
    workers: Number($("workers").value),
    threads: Number($("threads").value),
    cue_max_chars: Number($("cue-max-chars").value),
    cue_max_secs: Number($("cue-max-secs").value),
  };
}

function renderQueue(state) {
  latestState = state;
  const list = $("queue-list");
  const queue = state.queue || [];
  const counts = { queued: 0, running: 0, done: 0, error: 0 };
  for (const job of queue) counts[job.status] = (counts[job.status] || 0) + 1;

  const parts = [];
  if (counts.running) parts.push(`${counts.running} running`);
  if (counts.queued) parts.push(`${counts.queued} queued`);
  if (counts.done) parts.push(`${counts.done} done`);
  if (counts.error) parts.push(`${counts.error} failed`);
  $("queue-summary").textContent = parts.length ? parts.join(" · ") : "No files queued.";

  list.replaceChildren();
  if (queue.length === 0) {
    list.append(el("div", "empty", "Queue is empty. Select files on the right to start transcribing."));
    return;
  }

  for (const job of queue) {
    const card = el("div", `job ${job.status}`);

    const top = el("div", "job-top");
    const title = el("div", "job-title");
    const pill = el("span", `pill ${job.status}`, job.status);
    title.append(pill);
    title.append(el("span", "job-name", job.name));
    top.append(title);

    const removeBtn = el("button", "btn ghost small danger", job.status === "running" ? "Cancel & remove" : "Remove");
    removeBtn.type = "button";
    removeBtn.addEventListener("click", () => removeJob(job.id));
    top.append(removeBtn);
    card.append(top);

    const metaBits = [job.path];
    if (job.size) metaBits.push(formatBytes(job.size));
    if (job.language) metaBits.push(`lang: ${job.language}`);
    card.append(el("div", "job-path", metaBits.join(" · ")));

    if (job.status === "running") {
      const row = el("div", "progress-row");
      const bar = el("div", "progress");
      const fill = el("span");
      const known = job.duration_secs > 0;
      if (known) {
        fill.style.width = `${Math.max(0, Math.min(100, job.progress * 100)).toFixed(1)}%`;
      } else {
        bar.classList.add("indeterminate");
      }
      bar.append(fill);
      row.append(bar);
      let metaText = `${formatSecs(job.position_secs)}`;
      if (known) {
        metaText = `${Math.floor(job.progress * 100)}% · ${formatSecs(job.position_secs)} / ${formatSecs(job.duration_secs)}`;
      }
      row.append(el("span", "progress-meta", metaText));
      card.append(row);
      const tail = (job.tail || "").trim();
      if (tail) {
        const tailEl = el("div", "job-tail", `… ${tail}`);
        tailEl.title = "Most recently decoded words";
        card.append(tailEl);
      }
    } else if (job.status === "queued") {
      card.append(el("div", "job-path", "Waiting for a worker..."));
    } else if (job.status === "done") {
      const timing = jobTimingText(job);
      if (timing) card.append(el("div", "job-stats", timing));
      if (job.outputs && job.outputs.length) {
        const outs = el("div", "outputs");
        for (const out of job.outputs) outs.append(el("span", "output-chip", out));
        card.append(outs);
      } else {
        card.append(el("div", "job-path", "Finished (no output files written)"));
      }
    } else if (job.status === "error") {
      card.append(el("div", "job-error", job.error || "Transcription failed"));
    }

    list.append(card);
  }
}

async function refreshState() {
  try {
    const state = await api("/api/state");
    renderHeader(state);
    renderQueue(state);
    if (noteDoneJobs(state)) {
      await loadFiles(false);
    }
  } catch (err) {
    $("queue-summary").textContent = `Connection error: ${err.message}`;
  }
}

async function saveConfig() {
  showConfigMessage("Saving...", "");
  try {
    const cfg = await api("/api/config", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(readConfigForm()),
    });
    if (latestState) {
      latestState.config = cfg;
      renderHeader(latestState);
      renderConfigForm({ ...latestState, config: cfg });
      renderQueue(latestState);
    }
    await loadFiles(false);
    showConfigMessage("Settings saved.", "ok");
  } catch (err) {
    showConfigMessage(err.message, "err");
  }
}

async function removeJob(id) {
  try {
    const state = await api(`/api/queue/${id}`, { method: "DELETE" });
    renderHeader(state);
    renderQueue(state);
  } catch (err) {
    $("queue-summary").textContent = err.message;
  }
}

async function clearFinished() {
  try {
    const state = await api("/api/queue/clear", { method: "POST" });
    renderHeader(state);
    renderQueue(state);
  } catch (err) {
    $("queue-summary").textContent = err.message;
  }
}

function visibleFiles() {
  const needle = filterText.trim().toLowerCase();
  if (!needle) return allFiles;
  return allFiles.filter((f) => f.path.toLowerCase().includes(needle));
}

function updateSelectionUi() {
  const visible = visibleFiles();
  const selectedVisible = visible.filter((f) => selected.has(f.path)).length;
  const allSelected = visible.length > 0 && selectedVisible === visible.length;
  $("select-all").textContent = allSelected ? "Clear selection" : "Select all";
  const queueBtn = $("queue-selected");
  queueBtn.disabled = selected.size === 0;
  queueBtn.textContent = selected.size ? `Queue selected (${selected.size})` : "Queue selected";

  for (const row of document.querySelectorAll(".file-row")) {
    const checkbox = row.querySelector("input[type=checkbox]");
    const path = checkbox.dataset.path;
    const isSelected = selected.has(path);
    checkbox.checked = isSelected;
    row.classList.toggle("selected", isSelected);
  }
}

function renderFiles() {
  const list = $("files-list");
  list.replaceChildren();
  const visible = visibleFiles();

  const totalSelected = selected.size;
  const processedCount = allFiles.filter((f) => f.processed).length;
  $("files-summary").textContent = allFiles.length
    ? `${allFiles.length} media file${allFiles.length === 1 ? "" : "s"} found${processedCount ? ` · ${processedCount} processed` : ""}${totalSelected ? ` · ${totalSelected} selected` : ""}`
    : "No supported audio or video files found in this directory.";

  if (visible.length === 0) {
    list.append(el("div", "empty", allFiles.length ? "No files match this filter." : "No media files found."));
    updateSelectionUi();
    return;
  }

  for (const file of visible) {
    const row = el("label", "file-row");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.dataset.path = file.path;
    checkbox.checked = selected.has(file.path);
    checkbox.addEventListener("change", () => {
      if (checkbox.checked) selected.add(file.path);
      else selected.delete(file.path);
      renderFiles();
    });
    row.append(checkbox);

    const info = el("div", "file-info");
    const nameLine = el("div", "file-name");
    nameLine.append(el("span", null, file.name));
    if (file.processed) {
      nameLine.append(el("span", "pill done", "Processed"));
    }
    info.append(nameLine);
    if (file.path !== file.name) {
      info.append(el("div", "file-path", file.path));
    }
    row.append(info);
    row.append(el("span", "file-size", formatBytes(file.size)));
    if (selected.has(file.path)) row.classList.add("selected");
    if (file.processed) row.classList.add("processed");
    list.append(row);
  }
  updateSelectionUi();
}

async function loadFiles(refresh) {
  try {
    const data = await api(`/api/files${refresh ? "?refresh=1" : ""}`);
    allFiles = data.files || [];
    const present = new Set(allFiles.map((f) => f.path));
    for (const path of [...selected]) {
      if (!present.has(path)) selected.delete(path);
    }
    renderFiles();
  } catch (err) {
    $("files-summary").textContent = `Could not load files: ${err.message}`;
    $("files-list").replaceChildren(el("div", "empty", `Could not load files: ${err.message}`));
  }
}

async function queueSelected() {
  if (selected.size === 0) return;
  const paths = [...selected];
  try {
    const state = await api("/api/queue", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ paths }),
    });
    selected.clear();
    renderFiles();
    renderHeader(state);
    renderQueue(state);
  } catch (err) {
    $("queue-summary").textContent = err.message;
  }
}

async function init() {
  $("save-config").addEventListener("click", saveConfig);
  $("clear-finished").addEventListener("click", clearFinished);
  $("rescan").addEventListener("click", () => loadFiles(true));
  $("queue-selected").addEventListener("click", queueSelected);
  $("file-filter").addEventListener("input", (e) => {
    filterText = e.target.value || "";
    renderFiles();
  });
  $("select-all").addEventListener("click", () => {
    const visible = visibleFiles();
    const allSelected = visible.length > 0 && visible.every((f) => selected.has(f.path));
    if (allSelected) {
      for (const f of visible) selected.delete(f.path);
    } else {
      for (const f of visible) selected.add(f.path);
    }
    renderFiles();
  });

  try {
    const state = await api("/api/state");
    renderHeader(state);
    renderConfigForm(state);
    renderQueue(state);
    noteDoneJobs(state);
    await loadFiles(false);
  } catch (err) {
    $("root-path").textContent = `Could not reach server: ${err.message}`;
  }

  setInterval(refreshState, 800);
}

init();
