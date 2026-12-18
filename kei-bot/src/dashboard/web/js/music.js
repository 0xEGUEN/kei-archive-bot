// --- Voice Channel & Play ---
function onSelectChannel() {
  const val = document.getElementById("channelSelect").value;
  if (val) document.getElementById("channelInput").value = val;
}

function switchChannel() {
  const sel = document.getElementById("channelSelect");
  const val = document.getElementById("channelInput").value.trim();
  if (!/^\d+$/.test(val)) {
    setToast("Voice Channel ID harus berupa angka.", "err");
    return;
  }
  const selectedOpt = sel.options[sel.selectedIndex];
  const guildId = selectedOpt && selectedOpt.value === val ? selectedOpt.dataset.guildId : undefined;
  sendAction("channel", guildId ? { guild_id: guildId, channel_id: val } : { channel_id: val });
}

async function playMusic() {
  const input = document.getElementById("musicInput");
  const query = input.value.trim();
  if (!query) {
    setToast("Masukkan judul lagu atau link YouTube / Spotify.", "err");
    return;
  }
  if (await sendAction("play", { query })) {
    input.value = "";
  }
}

// --- Seek Bar & Mini-Player Live Tick ---
const seekSlider = document.getElementById("seekSlider");
let isSeeking = false;
let liveTrack = { active: false, paused: false, posMs: 0, durSecs: 0, syncedAt: 0, title: "" };

function updateMiniPlayerVisibility() {
  const bar = document.getElementById("miniPlayer");
  bar.classList.toggle("hidden", currentPage === "player" || !liveTrack.active);
}

seekSlider.addEventListener("input", () => {
  isSeeking = true;
  document.getElementById("posLabel").textContent = fmtTime(Number(seekSlider.value));
});
seekSlider.addEventListener("change", () => {
  const targetSecs = Number(seekSlider.value);
  isSeeking = false;
  liveTrack.posMs = targetSecs * 1000;
  liveTrack.syncedAt = Date.now();
  sendAction("music_seek", { position_ms: targetSecs * 1000 });
});
["pointerup", "mouseup", "touchend", "blur"].forEach(ev => {
  seekSlider.addEventListener(ev, () => { isSeeking = false; });
});

setInterval(() => {
  if (!liveTrack.active || liveTrack.paused || isSeeking) return;
  const elapsed = Date.now() - liveTrack.syncedAt;
  const curSecs = Math.floor((liveTrack.posMs + elapsed) / 1000);
  if (liveTrack.durSecs > 0) {
    const clamped = Math.min(curSecs, liveTrack.durSecs);
    seekSlider.value = clamped;
    document.getElementById("posLabel").textContent = fmtTime(clamped);
    document.getElementById("miniSub").textContent = fmtTime(clamped) + " / " + fmtTime(liveTrack.durSecs);
  } else {
    document.getElementById("posLabel").textContent = fmtTime(curSecs);
    document.getElementById("miniSub").textContent = fmtTime(curSecs) + " / LIVE";
  }
}, 500);

// --- Volume Slider ---
const volumeSlider = document.getElementById("volumeSlider");
let isDraggingVolume = false;
volumeSlider.addEventListener("input", () => {
  isDraggingVolume = true;
  document.getElementById("volumeValue").textContent = volumeSlider.value + "%";
});
volumeSlider.addEventListener("change", () => {
  isDraggingVolume = false;
  sendAction("music_volume", { volume: parseInt(volumeSlider.value, 10) });
});
["pointerup", "mouseup", "touchend", "blur"].forEach(ev => {
  volumeSlider.addEventListener(ev, () => { isDraggingVolume = false; });
});
function setVolumeQuick(val) {
  volumeSlider.value = val;
  document.getElementById("volumeValue").textContent = val + "%";
  sendAction("music_volume", { volume: val });
}

// --- Audio Filter ---
function setFilter(preset) { sendAction("music_filter", { filter: preset }); }

// --- Playlists ---
async function savePlaylist() {
  const inp = document.getElementById("playlistNameInput");
  const name = inp.value.trim();
  if (!name) {
    setToast("Masukkan nama playlist terlebih dahulu.", "err");
    return;
  }
  if (await sendAction("playlist_save", { name })) {
    inp.value = "";
  }
}

// --- Sleep Timer ---
function setQuickTimer(minutes) {
  sendAction("timer_set", { minutes, timer_action: document.getElementById("timerAction").value });
}
function setCustomTimer() {
  const minutes = parseInt(document.getElementById("timerMinutes").value, 10);
  if (!minutes || minutes < 1 || minutes > 480) {
    setToast("Durasi timer harus antara 1 sampai 480 menit.", "err");
    return;
  }
  sendAction("timer_set", { minutes, timer_action: document.getElementById("timerAction").value });
}

// --- Lavalink Nodes ---
function toggleCustomNodeForm() { document.getElementById("customNodeBox").classList.toggle("hidden"); }
function switchSelectedNode() {
  const node = document.getElementById("nodeSelect").value;
  if (!node) { setToast("Pilih node Lavalink dulu atau klik Auto.", "err"); return; }
  sendAction("node_switch", { node });
}
function addCustomNode() {
  const name = document.getElementById("nodeName").value.trim();
  const host = document.getElementById("nodeHost").value.trim();
  const port = parseInt(document.getElementById("nodePort").value, 10);
  const password = document.getElementById("nodePass").value.trim();
  const secure = document.getElementById("nodeSecure").checked;
  if (!host || !port || !password) {
    setToast("Isi Host, Port, dan Password node Lavalink.", "err");
    return;
  }
  sendAction("node_add", { name, host, port, password, secure });
}
