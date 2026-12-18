// --- Multi-Page Navigation ---
const VALID_PAGES = ["player", "playlists", "voice", "admin", "logs"];
let currentPage = "player";

function switchPage(page, updateHash = true) {
  if (!VALID_PAGES.includes(page)) page = "player";
  currentPage = page;
  document.querySelectorAll(".page-view").forEach(el => {
    el.classList.toggle("active", el.id === "page-" + page);
  });
  document.querySelectorAll("#navMenu .nav-btn").forEach(btn => {
    btn.classList.toggle("active", btn.dataset.page === page);
  });
  if (updateHash && location.hash !== "#" + page) {
    history.replaceState(null, "", "#" + page);
  }
  updateMiniPlayerVisibility();
}

window.addEventListener("hashchange", () => {
  const h = location.hash.replace("#", "");
  if (VALID_PAGES.includes(h)) switchPage(h, false);
});

// --- Auth & Toast ---
let savedPassword = localStorage.getItem("kei_web_pw") || "";
const pwInput = document.getElementById("passwordInput");
if (savedPassword) pwInput.value = savedPassword;

function safeHttpUrl(raw) {
  if (!raw || typeof raw !== "string") return null;
  try {
    const u = new URL(raw);
    if (u.protocol === "http:" || u.protocol === "https:") return u.href;
  } catch (_) {}
  return null;
}

function savePassword() {
  savedPassword = pwInput.value.trim();
  localStorage.setItem("kei_web_pw", savedPassword);
  setToast("Password disimpan di browser.", "ok");
  refreshStatus();
}

let toastTimer = null;
function setToast(msg, cls = "") {
  const el = document.getElementById("toast");
  el.textContent = msg;
  el.className = "toast-float show " + cls;
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.classList.remove("show"); }, 3200);
}

function fmtTime(totalSecs) {
  totalSecs = Math.max(0, Math.floor(totalSecs || 0));
  const h = Math.floor(totalSecs / 3600);
  const m = Math.floor((totalSecs % 3600) / 60);
  const s = totalSecs % 60;
  const mm = String(m).padStart(2, "0");
  const ss = String(s).padStart(2, "0");
  return h > 0 ? (h + ":" + mm + ":" + ss) : (mm + ":" + ss);
}


function fmtNum(n) {
  return Number(n || 0).toLocaleString("id-ID");
}

async function sendAction(action, extra = {}) {
  setToast("Mengirim perintah...");
  try {
    const headers = { "Content-Type": "application/json" };
    if (savedPassword) headers["X-Dashboard-Password"] = savedPassword;

    const res = await fetch("/api/action", {
      method: "POST",
      headers,
      body: JSON.stringify({ action, ...extra })
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setToast(data.error || ("Gagal (" + res.status + ")"), "err");
      return false;
    }
    setToast(data.message || "Perintah berhasil dikirim.", "ok");
    setTimeout(refreshStatus, 250);
    return true;
  } catch (e) {
    setToast("Gagal terhubung ke server: " + e.message, "err");
    return false;
  }
}

let currentInviteUrl = "";
async function copyInvite() {
  if (!currentInviteUrl) return;
  try {
    await navigator.clipboard.writeText(currentInviteUrl);
    setToast("Link invite bot berhasil disalin!", "ok");
  } catch (_) {
    prompt("Salin link invite bot:", currentInviteUrl);
  }
}
