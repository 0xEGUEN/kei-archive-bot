// --- Live Status Polling & Rendering ---
let lastChannelSignature = "";
let lastNodeSignature = "";
let lastQueueSignature = "";
let lastPlaylistSignature = "";
let lastPresenceSignature = "";
let statusReqSeq = 0;
let latestAppliedSeq = 0;

async function refreshStatus() {
  const mySeq = ++statusReqSeq;
  try {
    const headers = {};
    if (savedPassword) headers["X-Dashboard-Password"] = savedPassword;
    const res = await fetch("/api/status", { headers });
    if (res.status === 429) {
      document.getElementById("authBar").className = "auth-bar visible";
      document.getElementById("statusText").textContent = "Rate limit (429) — tunggu 1 menit";
      document.getElementById("statusDot").className = "dot paused";
      return;
    }
    if (!res.ok) return;
    const s = await res.json();
    if (mySeq < latestAppliedSeq) return;
    latestAppliedSeq = mySeq;

    if (s.auth_required && s.authenticated === false) {
      if (savedPassword) {
        savedPassword = "";
        localStorage.removeItem("kei_web_pw");
        setToast("Password dashboard salah, silakan masukkan ulang.", "err");
      }
      document.getElementById("authBar").className = "auth-bar visible";
      document.getElementById("statusText").textContent = "Terkunci (WEB_PASSWORD)";
      document.getElementById("statusDot").className = "dot paused";
      return;
    }

    const bName = s.bot_username || "Kei Archive Bot";
    document.getElementById("botName").textContent = bName;
    document.getElementById("presenceBotName").textContent = bName;
    document.getElementById("guildInfo").textContent =
      (s.guild_count ? (s.guild_count + " Server") : "Standby") +
      (s.ping_ms ? (" • " + s.ping_ms + " ms") : "");

    const inviteBtn = document.getElementById("inviteBtn");
    const copyInviteBtn = document.getElementById("copyInviteBtn");
    if (s.invite_url) {
      currentInviteUrl = s.invite_url;
      inviteBtn.href = s.invite_url;
      inviteBtn.classList.remove("hidden");
      copyInviteBtn.classList.remove("hidden");
    } else {
      inviteBtn.classList.add("hidden");
      copyInviteBtn.classList.add("hidden");
    }

    const dot = document.getElementById("statusDot");
    dot.className = "dot " + s.status_kind;
    document.getElementById("statusText").textContent = s.status_label;

    const chLabel = !s.channel_id
      ? "Belum dipilih"
      : (s.channel_name ? ("🔊 " + s.channel_name) : s.channel_id);
    document.getElementById("channelDisplay").textContent = chLabel;

    const lv = s.lavalink || {};
    const lvPing = lv.ping_ms ? (" • " + lv.ping_ms + " ms") : "";
    document.getElementById("nodeDisplay").textContent =
      lv.active_node ? ("🛰️ " + lv.active_node + lvPing) : "Menghubungkan...";
    const badgeNode = document.getElementById("badgeNode");
    badgeNode.textContent = lv.active_node ? (lv.ping_ms ? (lv.ping_ms + "ms") : "OK") : "...";
    badgeNode.classList.toggle("live", !!lv.active_node);

    const vol = s.volume ?? 100;
    document.getElementById("audioDisplay").textContent =
      (s.self_mute ? "🔇 Muted" : "🎙️ Unmuted") + " • 🔊 " + vol + "%";
    document.getElementById("uptimeDisplay").textContent =
      s.uptime + (s.ping_ms ? (" • " + s.ping_ms + " ms") : "");

    if (!isDraggingVolume) {
      volumeSlider.value = vol;
      document.getElementById("volumeValue").textContent = vol + "%";
    }

    const activeFilter = s.audio_filter || "off";
    document.getElementById("filterBadge").textContent =
      "Filter: " + (activeFilter === "off" ? "Normal" : activeFilter);
    document.querySelectorAll("#filterPills button").forEach(btn => {
      btn.classList.toggle("active", btn.dataset.filter === activeFilter);
    });

    const btnJoin = document.getElementById("btnJoin");
    btnJoin.textContent = (s.paused || !s.has_target) ? "▶️ Join Voice" : "🔄 Reconnect";
    btnJoin.className = (s.paused || !s.has_target) ? "success" : "primary";
    btnJoin.disabled = !s.has_target;
    document.getElementById("btnLeave").disabled = s.paused || !s.has_target;
    document.getElementById("btnMute").textContent = s.self_mute ? "🎙️ Unmute" : "🔇 Mute";
    document.getElementById("btnDeaf").textContent = s.self_deaf ? "🔊 Undeafen" : "🎧 Deafen";

    const st = s.settings || {};
    const btnPub = document.getElementById("btnPublicControls");
    btnPub.textContent = st.public_controls ? "🔓 Public Controls: ON" : "🔒 Public Controls: Admin";
    btnPub.className = "sm " + (st.public_controls ? "success" : "");
    const btnAutoLeave = document.getElementById("btnAutoLeave");
    btnAutoLeave.textContent = st.auto_leave_empty ? "🚪 Mode: Auto-Leave Sepi" : "♾️ Mode: Always-On 24/7";
    btnAutoLeave.className = "sm " + (st.auto_leave_empty ? "primary" : "");

    document.getElementById("authBar").className = "auth-bar" + (s.auth_required ? " visible" : "");

    // Channels
    const channels = s.voice_channels || [];
    const sig = channels.map(c => c.guild_id + ":" + c.id + ":" + c.name).join("|") + "::" + (s.channel_id || "");
    if (sig !== lastChannelSignature) {
      lastChannelSignature = sig;
      const sel = document.getElementById("channelSelect");
      sel.innerHTML = '<option value="">-- Pilih Voice Channel (' + channels.length + ') --</option>';
      const multiGuild = new Set(channels.map(c => c.guild_id)).size > 1;
      for (const c of channels) {
        const opt = document.createElement("option");
        opt.value = c.id;
        opt.dataset.guildId = c.guild_id;
        opt.textContent = (c.kind === 13 ? "🎭 " : "🔊 ") + c.name + (multiGuild ? (" [" + c.guild_name + "]") : "");
        if (c.id === s.channel_id) opt.selected = true;
        sel.appendChild(opt);
      }
    }

    // Nodes
    const nodes = lv.nodes || [];
    document.getElementById("nodeSummary").textContent = lv.active_node
      ? ("Aktif: " + lv.active_node + lvPing + (lv.voice_connected ? " • Voice Terhubung" : " • Menunggu Voice"))
      : "Belum terhubung ke node Lavalink.";
    document.getElementById("btnClearCustomNodes").disabled = !(lv.custom_count > 0);
    const nodeSig = nodes.map(n => n.name + ":" + n.host + ":" + n.port).join("|") + "::" + (lv.active_node || "");
    if (nodeSig !== lastNodeSignature) {
      lastNodeSignature = nodeSig;
      const nsel = document.getElementById("nodeSelect");
      nsel.innerHTML = '<option value="">-- Pilih Node (' + nodes.length + ') --</option>';
      for (const n of nodes) {
        const opt = document.createElement("option");
        opt.value = n.name;
        opt.textContent = (n.is_custom ? "⭐ " : "") + n.name + " (" + n.host + ":" + n.port + (n.secure ? " SSL" : "") + ")";
        if (n.name === lv.active_node) opt.selected = true;
        nsel.appendChild(opt);
      }
    }

    // Now Playing
    const np = s.now_playing;
    const q = s.music_queue || [];
    document.getElementById("badgeQueue").textContent = q.length + (np ? 1 : 0);
    const titleEl = document.getElementById("nowPlayingTitle");
    const metaEl = document.getElementById("nowPlayingMeta");
    const thumbEl = document.getElementById("npThumb");

    if (np) {
      titleEl.innerHTML = "";
      const prefix = document.createTextNode(s.music_paused ? "⏸️ " : "🎶 ");
      titleEl.appendChild(prefix);
      const safeUrl = safeHttpUrl(np.url);
      if (safeUrl) {
        const link = document.createElement("a");
        link.href = safeUrl;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        link.textContent = np.title;
        titleEl.appendChild(link);
      } else {
        titleEl.appendChild(document.createTextNode(np.title || "Unknown"));
      }
      titleEl.style.color = "var(--text)";
      metaEl.textContent = (np.author || "Unknown Artist") + " • Durasi: " + np.duration + " • Req: " + np.requested_by;

      const safeThumb = safeHttpUrl(np.thumbnail);
      if (safeThumb) {
        thumbEl.src = safeThumb;
        thumbEl.classList.remove("hidden");
      } else {
        thumbEl.classList.add("hidden");
      }

      const durSecs = np.duration_secs || 0;
      const posMs = np.position_ms || 0;
      liveTrack = { active: true, paused: !!s.music_paused, posMs, durSecs, syncedAt: Date.now(), title: np.title };
      document.getElementById("miniTitle").textContent = np.title;
      document.getElementById("miniSub").textContent = fmtTime(posMs / 1000) + " / " + (durSecs > 0 ? fmtTime(durSecs) : "LIVE");
      document.getElementById("miniPauseBtn").textContent = s.music_paused ? "▶️" : "⏸️";

      if (!isSeeking) {
        if (durSecs > 0) {
          seekSlider.disabled = false;
          seekSlider.max = durSecs;
          seekSlider.value = Math.min(Math.floor(posMs / 1000), durSecs);
          document.getElementById("posLabel").textContent = fmtTime(posMs / 1000);
          document.getElementById("durLabel").textContent = fmtTime(durSecs);
        } else {
          seekSlider.disabled = true;
          seekSlider.max = 100;
          seekSlider.value = 100;
          document.getElementById("posLabel").textContent = fmtTime(posMs / 1000);
          document.getElementById("durLabel").textContent = "LIVE";
        }
      }
    } else {
      isSeeking = false;
      liveTrack = { active: false, paused: false, posMs: 0, durSecs: 0, syncedAt: 0, title: "" };
      titleEl.textContent = "Tidak ada musik diputar.";
      titleEl.style.color = "var(--muted)";
      metaEl.textContent = "Ketik judul lagu atau tempel link YouTube / YT Music / Spotify di bawah.";
      thumbEl.classList.add("hidden");
      seekSlider.disabled = true;
      seekSlider.value = 0;
      document.getElementById("posLabel").textContent = "00:00";
      document.getElementById("durLabel").textContent = "00:00";
    }
    updateMiniPlayerVisibility();

    const canSeek = !!(np && np.duration_secs > 0);
    document.getElementById("btnMusicBack").disabled = !s.has_history && !np;
    document.getElementById("btnSeekBack").disabled = !canSeek;
    document.getElementById("btnSeekFwd").disabled = !canSeek;
    const btnMP = document.getElementById("btnMusicPause");
    btnMP.disabled = !np;
    btnMP.textContent = s.music_paused ? "▶️ Resume" : "⏸️ Pause";
    document.getElementById("btnMusicSkip").disabled = !np;
    document.getElementById("btnMusicStop").disabled = !np && q.length === 0;
    document.getElementById("btnMusicShuffle").disabled = q.length < 2;
    const btnLoop = document.getElementById("btnMusicLoop");
    btnLoop.textContent = "🔁 Loop: " + (s.loop_mode || "Off");
    btnLoop.className = "sm " + ((s.loop_mode && s.loop_mode !== "Off") ? "primary" : "");
    const btnAP = document.getElementById("btnMusicAutoplay");
    btnAP.textContent = s.autoplay ? "♾️ AutoPlay: On" : "♾️ AutoPlay";
    btnAP.className = "sm " + (s.autoplay ? "success" : "");

    // Queue (only rebuild DOM when changed to preserve scroll position)
    document.getElementById("queueHeader").textContent = "📜 Antrean Lagu (" + q.length + ")";
    const qSig = q.map((t, i) => i + ":" + t.title + ":" + t.url + ":" + t.duration + ":" + t.requested_by).join("|");
    if (qSig !== lastQueueSignature) {
      lastQueueSignature = qSig;
      const qEl = document.getElementById("queueList");
      const prevScroll = qEl.scrollTop;
      qEl.innerHTML = "";
      if (q.length === 0) {
        qEl.innerHTML = '<div class="empty-hint">Antrean kosong.</div>';
      } else {
        q.forEach((t, idx) => {
          const row = document.createElement("div");
          row.className = "queue-item";
          const left = document.createElement("div");
          left.className = "queue-left";
          const safeTrackUrl = safeHttpUrl(t.url);
          if (safeTrackUrl) {
            const link = document.createElement("a");
            link.href = safeTrackUrl;
            link.target = "_blank";
            link.rel = "noopener noreferrer";
            link.textContent = (idx + 1) + ". " + t.title;
            left.appendChild(link);
          } else {
            const span = document.createElement("span");
            span.textContent = (idx + 1) + ". " + t.title;
            left.appendChild(span);
          }

          const right = document.createElement("div");
          right.className = "queue-right";
          const meta = document.createElement("span");
          meta.className = "queue-meta";
          meta.textContent = t.duration + " • " + t.requested_by;
          const rmBtn = document.createElement("button");
          rmBtn.className = "sm";
          rmBtn.textContent = "✕";
          rmBtn.title = "Hapus dari antrean";
          rmBtn.onclick = () => sendAction("music_remove", { index: idx });
          right.appendChild(meta);
          right.appendChild(rmBtn);

          row.appendChild(left);
          row.appendChild(right);
          qEl.appendChild(row);
        });
      }
      qEl.scrollTop = prevScroll;
    }

    // Playlists & Timer (only rebuild DOM when changed)
    const pls = s.playlists || [];
    const tm = s.sleep_timer;
    const badgePl = document.getElementById("badgePlaylists");
    badgePl.textContent = tm ? "⏰" : String(pls.length);
    badgePl.classList.toggle("live", !!tm);

    const plSig = pls.map(p => p.name + ":" + p.track_count + ":" + (p.preview || []).join(",")).join("|");
    if (plSig !== lastPlaylistSignature) {
      lastPlaylistSignature = plSig;
      const plEl = document.getElementById("playlistList");
      const prevPlScroll = plEl.scrollTop;
      plEl.innerHTML = "";
      if (pls.length === 0) {
        plEl.innerHTML = '<div class="empty-hint">Belum ada playlist tersimpan.</div>';
      } else {
        pls.forEach(p => {
          const row = document.createElement("div");
          row.className = "list-item";
          const left = document.createElement("div");
          left.style.minWidth = "0";
          const nameDiv = document.createElement("div");
          nameDiv.style.fontWeight = "600";
          nameDiv.textContent = "📁 " + p.name + " (" + p.track_count + " lagu)";
          const subDiv = document.createElement("div");
          subDiv.style.fontSize = "0.76rem";
          subDiv.style.color = "var(--muted)";
          subDiv.style.overflow = "hidden";
          subDiv.style.textOverflow = "ellipsis";
          subDiv.style.whiteSpace = "nowrap";
          subDiv.textContent = (p.preview && p.preview.length) ? p.preview.join(" • ") : ("oleh " + p.saved_by);
          left.appendChild(nameDiv);
          left.appendChild(subDiv);

          const right = document.createElement("div");
          right.className = "queue-right";
          const loadBtn = document.createElement("button");
          loadBtn.className = "success sm";
          loadBtn.textContent = "▶️";
          loadBtn.title = "Putar playlist";
          loadBtn.onclick = () => sendAction("playlist_load", { name: p.name });
          const delBtn = document.createElement("button");
          delBtn.className = "danger sm";
          delBtn.textContent = "🗑️";
          delBtn.title = "Hapus playlist";
          delBtn.onclick = () => sendAction("playlist_delete", { name: p.name });
          right.appendChild(loadBtn);
          right.appendChild(delBtn);

          row.appendChild(left);
          row.appendChild(right);
          plEl.appendChild(row);
        });
      }
      plEl.scrollTop = prevPlScroll;
    }

    const tmBanner = document.getElementById("timerActiveBanner");
    if (tm) {
      tmBanner.classList.remove("hidden");
      const actLabel = tm.action === "stop" ? "Stop Musik" : "Keluar Voice";
      document.getElementById("timerActiveText").textContent =
        "⏰ Sisa " + tm.remaining_label + " → " + actLabel + " (oleh " + tm.set_by + ")";
    } else {
      tmBanner.classList.add("hidden");
    }

    if (s.presence) {
      const pSig = (s.presence.online_status || "") + "|" + (s.presence.activity_type ?? 2) + "|" + (s.presence.activity_text || "");
      const activeId = document.activeElement ? document.activeElement.id : "";
      const editingPresence = activeId === "presenceOnline" || activeId === "presenceType" || activeId === "presenceText";
      if ((!presenceInitialized || pSig !== lastPresenceSignature) && !editingPresence) {
        presenceInitialized = true;
        lastPresenceSignature = pSig;
        document.getElementById("presenceOnline").value = s.presence.online_status || "online";
        document.getElementById("presenceType").value = String(s.presence.activity_type ?? 2);
        document.getElementById("presenceText").value = s.presence.activity_text || "";
        updatePresencePreview();
      }
    }

    const maint = s.maintenance || {};
    document.getElementById("adminSearchCache").textContent = (maint.search_cache_count ?? 0) + " entri";
    document.getElementById("adminLyricsCache").textContent = (maint.lyrics_cache_count ?? 0) + " entri";
    document.getElementById("adminHistoryCount").textContent = (maint.history_count ?? 0) + " lagu";
    document.getElementById("adminFilterVol").textContent =
      (maint.audio_filter_label || "Normal (Off)") + " • " + (maint.volume ?? vol) + "%";


    renderAntiPhishStatus(s.antiphish || {});
    renderAiStatus(s.ai || {});

    latestLogs = s.logs || [];
    document.getElementById("badgeLogs").textContent = latestLogs.length;
    renderLogs();
  } catch (_) {}
}

const initHash = location.hash.replace("#", "");
if (VALID_PAGES.includes(initHash)) switchPage(initHash, false);
refreshStatus();
setInterval(refreshStatus, 2500);
