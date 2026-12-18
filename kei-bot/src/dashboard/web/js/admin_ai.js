// --- Presence ---
const ACTIVITY_LABELS = { "0": "Playing", "2": "Listening to", "3": "Watching", "4": "Custom Status", "5": "Competing in" };
const ONLINE_COLORS = { online: "#2ecc71", idle: "#f1c40f", dnd: "#e74c3c", invisible: "#8b949e" };
let presenceInitialized = false;
function updatePresencePreview() {
  const online = document.getElementById("presenceOnline").value;
  const t = document.getElementById("presenceType").value;
  const txt = document.getElementById("presenceText").value.trim();
  document.getElementById("presencePreviewLabel").textContent = ACTIVITY_LABELS[t] || "Listening to";
  document.getElementById("presencePreviewText").textContent = txt || "(kosong)";
  document.getElementById("presenceDot").style.background = ONLINE_COLORS[online] || "#2ecc71";
}
function savePresence() {
  sendAction("presence", {
    online_status: document.getElementById("presenceOnline").value,
    activity_type: parseInt(document.getElementById("presenceType").value, 10),
    activity_text: document.getElementById("presenceText").value.trim()
  });
}

// --- AI Chat Config ---
let aiConfigInitialized = false;
let lastAiSignature = "";
function saveAiConfig() {
  sendAction("ai_config", {
    model: document.getElementById("aiModelInput").value.trim(),
    channel_id: document.getElementById("aiChannelInput").value.trim(),
    token_limit: document.getElementById("aiTokenLimitInput").value.trim(),
    system_prompt: document.getElementById("aiPromptInput").value.trim()
  });
}

function renderAiStatus(ai) {
    const aiBadge = document.getElementById("aiStatusBadge");
    aiBadge.textContent = ai.status_label || "Belum dikonfigurasi";
    aiBadge.classList.toggle("live", ai.status_kind === "ready");
    document.getElementById("aiMemCount").textContent = String(ai.memory_messages ?? 0);
    const btnAiToggle = document.getElementById("btnAiToggle");
    btnAiToggle.disabled = !ai.has_api_key;
    btnAiToggle.textContent = !ai.has_api_key
      ? "🚧 Belum ada AI_API_KEY"
      : (ai.enabled ? "🟢 AI Chat: Aktif" : "⏸️ AI Chat: Dimatikan");
    btnAiToggle.className = "sm " + (ai.has_api_key && ai.enabled ? "success" : "");
    const btnDmToggle = document.getElementById("btnDmToggle");
    if (btnDmToggle) {
      const dmOn = ai.dm_enabled !== false;
      btnDmToggle.textContent = dmOn ? "💬 DM Bot: Aktif" : "💬 DM Bot: Dimatikan";
      btnDmToggle.className = "sm " + (dmOn ? "success" : "");
    }
    const btnAiVoiceToggle = document.getElementById("btnAiVoiceToggle");
    if (btnAiVoiceToggle) {
      const voiceOn = !!ai.voice_enabled;
      btnAiVoiceToggle.textContent = voiceOn ? "🚧 Voice AI (Dev): ON" : "🚧 Voice AI (Dev): OFF";
      btnAiVoiceToggle.className = "sm " + (voiceOn ? "success" : "");
    }
    const aiUsage = ai.usage || {};
    const usedTotal = Number(aiUsage.total_tokens || 0);
    const usedIn = Number(aiUsage.prompt_tokens || 0);
    const usedOut = Number(aiUsage.completion_tokens || 0);
    const reqCount = Number(aiUsage.request_count || 0);
    document.getElementById("aiUsedTokens").textContent = fmtNum(usedTotal);
    document.getElementById("aiUsedSplit").textContent = "In " + fmtNum(usedIn) + " • Out " + fmtNum(usedOut);
    document.getElementById("aiReqCount").textContent = fmtNum(reqCount);
    document.getElementById("aiUsageLast").textContent = aiUsage.last_total_tokens
      ? "Terakhir: " + fmtNum(aiUsage.last_total_tokens) + " tok" + (aiUsage.last_estimated ? " (~est)" : "") +
        " (In " + fmtNum(aiUsage.last_prompt_tokens) + " / Out " + fmtNum(aiUsage.last_completion_tokens) + ")"
      : "Belum ada request AI";

    const remEl = document.getElementById("aiRemainingTokens");
    const srcEl = document.getElementById("aiQuotaSource");
    const barEl = document.getElementById("aiUsageBarFill");
    const credEl = document.getElementById("aiLiveCredits");
    credEl.textContent = aiUsage.provider_credits_label
      ? aiUsage.provider_credits_label
      : (aiUsage.provider_reset_tokens ? "Reset: " + aiUsage.provider_reset_tokens : (ai.provider || "-"));

    if (aiUsage.token_limit) {
      const lim = Number(aiUsage.token_limit);
      const rem = Math.max(0, lim - usedTotal);
      const usedPct = Math.min(100, Math.max(0, (usedTotal / lim) * 100));
      const remPct = Math.max(0, 100 - usedPct);
      remEl.textContent = fmtNum(rem) + " (" + remPct.toFixed(1) + "%)";
      remEl.style.color = usedPct >= 90 ? "#e74c3c" : (usedPct >= 70 ? "#f1c40f" : "#2ecc71");
      srcEl.textContent = "Dari kuota " + fmtNum(lim) + " token";
      barEl.style.width = usedPct.toFixed(1) + "%";
      barEl.style.background = usedPct >= 90 ? "#e74c3c" : (usedPct >= 70 ? "#f1c40f" : "#2ecc71");
    } else if (aiUsage.provider_remaining_tokens != null) {
      const rem = Number(aiUsage.provider_remaining_tokens);
      const lim = aiUsage.provider_limit_tokens ? Number(aiUsage.provider_limit_tokens) : 0;
      if (lim > 0) {
        const usedPct = Math.min(100, Math.max(0, ((lim - rem) / lim) * 100));
        remEl.textContent = fmtNum(rem) + " / " + fmtNum(lim);
        remEl.style.color = usedPct >= 90 ? "#e74c3c" : (usedPct >= 70 ? "#f1c40f" : "#2ecc71");
        srcEl.textContent = "Kuota live dari header/API";
        barEl.style.width = usedPct.toFixed(1) + "%";
        barEl.style.background = usedPct >= 90 ? "#e74c3c" : (usedPct >= 70 ? "#f1c40f" : "#2ecc71");
      } else {
        remEl.textContent = fmtNum(rem);
        remEl.style.color = "#2ecc71";
        srcEl.textContent = "Sisa live dari API";
        barEl.style.width = "0%";
      }
    } else {
      remEl.textContent = "Belum diset";
      remEl.style.color = "var(--muted)";
      srcEl.textContent = "Isi Batas Kuota Token atau klik Cek Kuota";
      barEl.style.width = "0%";
    }

    const btnAiQuota = document.getElementById("btnAiCheckQuota");
    if (btnAiQuota) btnAiQuota.disabled = !ai.has_api_key;
    const aiSig = (ai.model || "") + "|" + (ai.channel_id || "") + "|" + (aiUsage.token_limit || "") + "|" + (ai.system_prompt || "");
    const focusId = document.activeElement ? document.activeElement.id : "";
    const editingAi = focusId === "aiModelInput" || focusId === "aiChannelInput" || focusId === "aiTokenLimitInput" || focusId === "aiPromptInput";
    if ((!aiConfigInitialized || aiSig !== lastAiSignature) && !editingAi) {
      aiConfigInitialized = true;
      lastAiSignature = aiSig;
      document.getElementById("aiModelInput").value = ai.model || "";
      document.getElementById("aiChannelInput").value = ai.channel_id || "";
      document.getElementById("aiTokenLimitInput").value = aiUsage.token_limit ? String(aiUsage.token_limit) : "";
      document.getElementById("aiPromptInput").value = ai.system_prompt || "";
    }
}

// --- Anti-Phishing Config ---
let apConfigInitialized = false;
let lastApSignature = "";
function saveAntiPhishConfig() {
  sendAction("antiphish_config", {
    action_mode: document.getElementById("apActionMode").value,
    timeout_secs: parseInt(document.getElementById("apTimeoutSecs").value, 10) || 3600,
    log_channel_id: document.getElementById("apLogChannelInput").value.trim(),
    whitelist_channels: document.getElementById("apWhitelistInput").value.trim()
  });
}

function renderAntiPhishStatus(ap) {
  const badge = document.getElementById("apStatusBadge");
  if (!badge) return;
  const enabled = ap.enabled !== false;
  badge.textContent = enabled ? "🟢 Aktif" : "🔴 Nonaktif";
  badge.classList.toggle("live", enabled);

  document.getElementById("apBlockedTotal").textContent = (ap.blocked_total ?? 0) + " insiden";
  document.getElementById("apHashCount").textContent = (ap.hash_count ?? 0) + " pola";
  document.getElementById("apActionLabel").textContent = ap.action_label || "Timeout (1 jam)";

  const btnToggle = document.getElementById("btnApToggle");
  btnToggle.textContent = enabled ? "🛡️ Proteksi: ON" : "🛡️ Proteksi: OFF";
  btnToggle.className = "sm " + (enabled ? "success" : "danger");

  const aiOn = ap.ai_vision_enabled !== false;
  const btnAi = document.getElementById("btnApAiToggle");
  btnAi.textContent = !ap.has_ai_key
    ? "🤖 AI Vision: No Key"
    : (aiOn ? "🤖 AI Vision: ON" : "🤖 AI Vision: OFF");
  btnAi.className = "sm " + (ap.has_ai_key && aiOn ? "success" : "");

  const strict = !!ap.strict_scan;
  const btnStrict = document.getElementById("btnApStrictToggle");
  btnStrict.textContent = strict ? "🔍 Mode: Ketat" : "🔍 Mode: Hemat";
  btnStrict.className = "sm " + (strict ? "primary" : "");

  const dmOn = ap.dm_notify !== false;
  const btnDm = document.getElementById("btnApDmToggle");
  btnDm.textContent = dmOn ? "💬 DM Korban: ON" : "💬 DM Korban: OFF";
  btnDm.className = "sm " + (dmOn ? "success" : "");

  const btnClear = document.getElementById("btnApClearHashes");
  if (btnClear) btnClear.disabled = !(ap.hash_count > 0);

  const wlJoined = (ap.whitelist_channels || []).join(", ");
  const sig = (ap.action || "timeout") + "|" + (ap.timeout_secs || 3600) + "|" + (ap.log_channel_id || "") + "|" + wlJoined;
  const focusId = document.activeElement ? document.activeElement.id : "";
  const editingAp = focusId === "apActionMode" || focusId === "apTimeoutSecs" || focusId === "apLogChannelInput" || focusId === "apWhitelistInput";
  if ((!apConfigInitialized || sig !== lastApSignature) && !editingAp) {
    apConfigInitialized = true;
    lastApSignature = sig;
    document.getElementById("apActionMode").value = ap.action || "timeout";
    const tSel = document.getElementById("apTimeoutSecs");
    const tVal = String(ap.timeout_secs || 3600);
    if (![...tSel.options].some(o => o.value === tVal)) {
      const opt = document.createElement("option");
      opt.value = tVal;
      opt.textContent = "Custom (" + tVal + " detik)";
      tSel.appendChild(opt);
    }
    tSel.value = tVal;
    document.getElementById("apLogChannelInput").value = ap.log_channel_id || "";
    document.getElementById("apWhitelistInput").value = wlJoined;
  }
}

// --- Logs ---
let latestLogs = [];
let lastRenderedLogs = "";
let autoScrollLogs = true;
function toggleAutoScroll() {
  autoScrollLogs = !autoScrollLogs;
  document.getElementById("btnAutoScroll").textContent = "⬇️ Auto-Scroll: " + (autoScrollLogs ? "ON" : "OFF");
}
function renderLogs() {
  const q = document.getElementById("logFilterInput").value.trim().toLowerCase();
  const filtered = q ? latestLogs.filter(l => l.toLowerCase().includes(q)) : latestLogs;
  const text = filtered.join("\n") || "Tidak ada log yang cocok.";
  if (text === lastRenderedLogs) return;
  lastRenderedLogs = text;
  const logBox = document.getElementById("logBox");
  logBox.textContent = text;
  if (autoScrollLogs) logBox.scrollTop = logBox.scrollHeight;
}
async function copyLogs() {
  try {
    await navigator.clipboard.writeText(document.getElementById("logBox").textContent);
    setToast("Log berhasil disalin!", "ok");
  } catch (_) {
    setToast("Gagal menyalin log.", "err");
  }
}
