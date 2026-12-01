(() => {
  "use strict";

  const $ = (id) => document.getElementById(id);
  const state = {
    data: null,
    shots: [],
    bdinfo: null,
    bdinfoMode: "summary",
    bdinfoPlIdx: 0,
    lastToastSeq: 0,
    frameSeq: 0,
    frameLoopRunning: false,
    lastBlobUrl: null,
    lastMoveAt: 0,
    draggingSeek: false,
    browserPath: "",
    browserParent: null,
    lightboxIdx: -1,
    lightboxZoom: 1,
    authEnabled: false,
  };

  let toastTimer = null;
  function showToast(msg, warn = false, ms = 2600) {
    const el = $("toast");
    el.textContent = msg;
    el.classList.toggle("warn", !!warn);
    el.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.add("hidden"), ms);
  }

  function fmtMs(ms) {
    if (!ms || ms < 0) return "00:00";
    const s = Math.floor(ms / 1000);
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = s % 60;
    const p = (n) => String(n).padStart(2, "0");
    return h > 0 ? `${p(h)}:${p(m)}:${p(sec)}` : `${p(m)}:${p(sec)}`;
  }

  async function api(url, opts = {}) {
    const res = await fetch(url, {
      headers: opts.body ? { "Content-Type": "application/json" } : undefined,
      ...opts,
    });
    if (res.status === 401) {
      showLogin();
      throw new Error("未登录");
    }
    const text = await res.text();
    let json = null;
    try { json = text ? JSON.parse(text) : null; } catch {}
    if (!res.ok) {
      throw new Error((json && json.error) || `请求失败 (${res.status})`);
    }
    return json;
  }

  // ---- 主题切换 ----
  function applyTheme(t) {
    document.documentElement.setAttribute("data-theme", t);
    localStorage.setItem("bdms_theme", t);
  }
  applyTheme(localStorage.getItem("bdms_theme") || "dark");
  $("btn-theme").onclick = () => {
    const cur = document.documentElement.getAttribute("data-theme");
    applyTheme(cur === "dark" ? "light" : "dark");
  };

  // ---- 鉴权 ----
  function showLogin() {
    $("login-overlay").classList.remove("hidden");
    setTimeout(() => $("login-password").focus(), 40);
  }
  function hideLogin() {
    $("login-overlay").classList.add("hidden");
    $("login-error").classList.add("hidden");
  }

  $("login-form").onsubmit = async (e) => {
    e.preventDefault();
    const pwd = $("login-password").value;
    try {
      await api("/api/auth/login", { method: "POST", body: JSON.stringify({ password: pwd }) });
      $("login-password").value = "";
      hideLogin();
      await bootWorkspace();
    } catch (err) {
      const box = $("login-error");
      box.textContent = err.message;
      box.classList.remove("hidden");
    }
  };

  $("btn-logout").onclick = async () => {
    await fetch("/api/auth/logout", { method: "POST" });
    showLogin();
  };

  // ---- 帧流长轮询（零缓冲堆积、穿透任何反代） ----
  async function startFrameLoop() {
    if (state.frameLoopRunning) return;
    state.frameLoopRunning = true;
    const imgEl = $("stage-frame");
    while (state.frameLoopRunning) {
      const hasDisc = state.data && state.data.discs && state.data.discs.length > 0;
      const engReady = state.data && state.data.engine_ready;
      if (!hasDisc || !engReady || document.hidden) {
        await new Promise((r) => setTimeout(r, 320));
        continue;
      }
      try {
        const res = await fetch(`/api/frame.jpg?after=${state.frameSeq}`, { cache: "no-store" });
        if (res.status === 401) {
          showLogin();
          await new Promise((r) => setTimeout(r, 1000));
          continue;
        }
        if (res.status === 200) {
          const seq = Number(res.headers.get("x-frame-seq") || "0");
          const blob = await res.blob();
          const url = URL.createObjectURL(blob);
          if (seq > 0) state.frameSeq = seq;
          imgEl.src = url;
          $("loading-pill").classList.add("hidden");
          if (state.lastBlobUrl) URL.revokeObjectURL(state.lastBlobUrl);
          state.lastBlobUrl = url;
        } else {
          await new Promise((r) => setTimeout(r, 90));
        }
      } catch {
        await new Promise((r) => setTimeout(r, 500));
      }
    }
  }

  // ---- 状态轮询与 UI 同步 ----
  function syncSelectOptions(sel, items, curVal, emptyLabel) {
    const key = items.map((x) => `${x.v}:${x.l}`).join("|");
    if (sel.dataset.key !== key) {
      sel.dataset.key = key;
      sel.innerHTML = "";
      if (!items.length) {
        const o = document.createElement("option");
        o.textContent = emptyLabel;
        sel.appendChild(o);
      } else {
        for (const it of items) {
          const o = document.createElement("option");
          o.value = String(it.v);
          o.textContent = it.l;
          sel.appendChild(o);
        }
      }
    }
    if (items.length && curVal !== undefined && curVal !== null) {
      sel.value = String(curVal);
    }
    const selOpt = sel.options[sel.selectedIndex];
    sel.title = selOpt ? selOpt.textContent : emptyLabel;
  }

  function renderState(d) {
    const prevDiscKey = state.data && state.data.discs[state.data.active_disc_idx]?.root_path;
    const prevShotsCnt = state.data ? state.data.shots_count : -1;
    state.data = d;

    const disc = d.discs && d.discs.length ? d.discs[d.active_disc_idx] : null;
    const hasDisc = !!disc;

    // 引擎空态提示
    const engLine = d.engine_ready
      ? `VLC ${d.engine_version} · ${d.bdj_ready ? "BD-J 就绪" : "无 JRE"} · ${d.platform.toUpperCase()}`
      : `离线模式 (${d.engine_error || "未检测到 libVLC"} — BDInfo 与 HDMV 导出仍可用)`;
    $("engine-pill-empty").textContent = engLine;

    // 顶栏
    $("disc-title").textContent = disc ? disc.name : "未加载原盘";
    $("btn-close-disc").classList.toggle("hidden", !hasDisc);
    $("btn-capture").disabled = !hasDisc || !d.engine_ready;
    $("btn-export-igs").classList.toggle("hidden", !(disc && disc.has_bdmv));

    if (disc) {
      $("badge-kind").textContent = disc.badge;
      $("badge-kind").classList.remove("hidden");
      $("badge-uhd").classList.toggle("hidden", !disc.is_uhd);
    } else {
      $("badge-kind").classList.add("hidden");
      $("badge-uhd").classList.add("hidden");
    }

    const sw = $("disc-switcher");
    if (d.discs && d.discs.length > 1) {
      sw.classList.remove("hidden");
      syncSelectOptions(
        sw,
        d.discs.map((x) => ({ v: x.index, l: `${x.index + 1}. ${x.short_label}` })),
        d.active_disc_idx,
        ""
      );
    } else {
      sw.classList.add("hidden");
    }

    // 舞台切换
    $("empty-state").classList.toggle("hidden", hasDisc);
    $("video-wrap").classList.toggle("hidden", !hasDisc);
    if (hasDisc && !d.engine_ready) {
      $("offline-banner").classList.remove("hidden");
      $("offline-banner-text").textContent =
        `当前服务器未启用实时播放引擎（${d.engine_error || "未检测到 libVLC"}），可在右侧「原盘」与「BDInfo」栏直接查看信息与离线导出 HDMV 菜单。`;
      $("stage-frame").classList.add("hidden");
    } else {
      $("offline-banner").classList.add("hidden");
      $("stage-frame").classList.remove("hidden");
    }

    // 播控状态
    const pb = d.playback || {};
    const canPlay = hasDisc && d.engine_ready;
    $("btn-play").disabled = !canPlay;
    document.querySelectorAll(".ctrl-need-disc").forEach((el) => { el.disabled = !canPlay; });
    $("ico-play").classList.toggle("hidden", !!pb.playing);
    $("ico-pause").classList.toggle("hidden", !pb.playing);

    $("time-cur").textContent = fmtMs(pb.time_ms);
    $("time-len").textContent = pb.length_ms > 0 ? fmtMs(pb.length_ms) : "菜单";
    const slider = $("seek-slider");
    slider.disabled = !(canPlay && pb.length_ms > 0);
    if (!state.draggingSeek) {
      slider.value = pb.length_ms > 0 ? Math.round((pb.position || 0) * 1000) : 0;
    }

    // 信号与分辨率
    const hdr = d.hdr;
    const sigEl = $("hdr-signal-tag");
    if (hdr && hdr.is_hdr) {
      sigEl.textContent = hdr.signal_short;
      sigEl.classList.remove("hidden");
    } else {
      sigEl.classList.add("hidden");
    }
    const vs = pb.video_size || [0, 0];
    $("res-tag").textContent = vs[0] > 0 ? `${vs[0]}×${vs[1]}` : "";

    // 跳过片头高亮
    $("btn-skip-intro").classList.toggle("active", !!d.skip_intro_active);
    $("btn-skip-intro").textContent = d.skip_intro_active ? "跳过中…" : "跳过片头";

    // 下拉列表同步
    syncSelectOptions(
      $("sel-title"),
      (pb.titles || []).map((t) => ({ v: t.index, l: `${t.is_menu ? "★ " : ""}${t.name}` })),
      pb.cur_title,
      "标题"
    );
    syncSelectOptions(
      $("sel-chapter"),
      (pb.chapters || []).map((c) => ({ v: c.index, l: `${c.name} (${fmtMs(c.time_offset_ms)})` })),
      pb.cur_chapter,
      "章节"
    );
    syncSelectOptions(
      $("sel-audio"),
      (pb.audio_tracks || []).map((a) => ({ v: a.id, l: a.name })),
      pb.cur_audio,
      "音轨"
    );
    syncSelectOptions(
      $("sel-spu"),
      (pb.spu_tracks || []).map((s) => ({ v: s.id, l: s.name })),
      pb.cur_spu,
      "字幕"
    );
    $("sel-region").value = d.active_region || "A";

    // HDR 按钮与弹窗同步
    if (hdr) {
      const algoMap = { Bt2390: "BT.2390", Mobius: "Mobius", Aces: "ACES", Reinhard: "Reinhard", Hable: "Hable", Off: "原生" };
      $("hdr-btn-label").textContent = `HDR · ${algoMap[hdr.algo] || hdr.algo}`;
      $("btn-hdr-pop").classList.toggle("active", hdr.is_hdr && hdr.algo !== "Off");
      syncHdrModal(hdr);
    }

    // 原盘与 IGS 侧栏
    renderDiscPane(d, disc);
    $("tab-shots-count").textContent = String(d.shots_count || 0);

    // Toast 同步
    if (d.toast && d.toast.seq > state.lastToastSeq) {
      state.lastToastSeq = d.toast.seq;
      showToast(d.toast.msg, d.toast.warn);
    }

    // 若切盘或截图数变化则刷新画廊
    const curDiscKey = disc?.root_path;
    if (curDiscKey !== prevDiscKey) {
      state.frameSeq = 0;
      state.bdinfo = null;
      $("bdinfo-pre").textContent = disc?.has_bdmv
        ? "点击「扫描」即可解析此原盘 BDInfo。"
        : "当前媒体不包含 BDMV 结构。";
      $("sel-bdinfo-pl").innerHTML = "";
      if (hasDisc && d.engine_ready) {
        $("loading-pill").classList.remove("hidden");
      }
      refreshShots();
    } else if (d.shots_count !== prevShotsCnt) {
      refreshShots();
    }
  }

  function renderDiscPane(d, disc) {
    const infoBox = $("disc-info-box");
    if (!disc) {
      infoBox.innerHTML = `<div class="muted" style="font-size:12px;">尚未加载原盘</div>`;
      $("collection-section").classList.add("hidden");
      $("igs-section").classList.add("hidden");
      return;
    }
    infoBox.innerHTML = `
      <div class="section-head">光盘信息</div>
      <div class="kv-row"><span class="kv-k">类型</span><span class="kv-v">${disc.badge}${disc.is_uhd ? " · UHD" : ""}</span></div>
      ${disc.video_codec ? `<div class="kv-row"><span class="kv-k">编码</span><span class="kv-v mono-num">${disc.video_codec}</span></div>` : ""}
      ${disc.total_size_label ? `<div class="kv-row"><span class="kv-k">体积</span><span class="kv-v mono-num">${disc.total_size_label}</span></div>` : ""}
      ${disc.region_label ? `<div class="kv-row"><span class="kv-k">锁区</span><span class="kv-v">${disc.region_label}</span></div>` : ""}
      <div class="kv-row"><span class="kv-k">路径</span><span class="kv-v mono-num" title="${disc.root_path}">${disc.root_path}</span></div>
    `;

    // 合集列表
    const colSec = $("collection-section");
    if (d.discs.length > 1) {
      colSec.classList.remove("hidden");
      const cl = $("collection-list");
      const k = d.discs.map((x) => `${x.index}:${x.short_label}:${x.index === d.active_disc_idx}`).join("|");
      if (cl.dataset.key !== k) {
        cl.dataset.key = k;
        cl.innerHTML = "";
        for (const item of d.discs) {
          const btn = document.createElement("button");
          btn.className = `flat-item ${item.index === d.active_disc_idx ? "active" : ""}`;
          btn.innerHTML = `<span>${item.index + 1}. ${item.short_label}</span><span class="mono-num muted">${item.is_uhd ? "UHD" : item.badge}</span>`;
          btn.onclick = () => selectDisc(item.index);
          cl.appendChild(btn);
        }
      }
    } else {
      colSec.classList.add("hidden");
    }

    // HDMV IGS 轨道列表与导出进度
    const igsSec = $("igs-section");
    if (disc.has_bdmv) {
      igsSec.classList.remove("hidden");
      const list = $("igs-list");
      const ik = (disc.igs_clips || []).map((c) => c.clip_id).join(",");
      if (list.dataset.key !== ik) {
        list.dataset.key = ik;
        list.innerHTML = "";
        if (!disc.igs_clips || !disc.igs_clips.length) {
          list.innerHTML = `<div class="muted" style="font-size:11.5px;">未预扫到独立 IGS，可直接点下方按钮全盘扫描导出。</div>`;
        } else {
          for (const clip of disc.igs_clips) {
            const lbl = document.createElement("label");
            lbl.className = "chk-row";
            lbl.innerHTML = `<input type="checkbox" class="igs-clip-chk" value="${clip.clip_id}" checked /> <span class="mono-num">${clip.clip_id}.m2ts</span> <span class="muted mono-num ml-auto">${clip.size_label}${clip.is_in_mux ? " · 嵌流" : ""}</span>`;
            list.appendChild(lbl);
          }
        }
      }
      const exp = d.export || {};
      $("btn-run-igs").disabled = !!exp.running;
      $("btn-run-igs").textContent = exp.running ? "正在离线导出…" : "开始离线导出";
      const pbox = $("igs-progress");
      if (exp.running || exp.message) {
        pbox.classList.remove("hidden");
        const pct = exp.total > 0 ? ` (${exp.done}/${exp.total})` : "";
        pbox.textContent = exp.error ? `错误: ${exp.error}` : `${exp.message}${pct}`;
      } else {
        pbox.classList.add("hidden");
      }
    } else {
      igsSec.classList.add("hidden");
    }
  }

  async function pollStateOnce() {
    try {
      const d = await api("/api/state");
      renderState(d);
    } catch {}
  }

  // ---- 画布鼠标交互（悬停 + 左键点击 + 右键菜单） ----
  const frameEl = $("stage-frame");
  function getNormXY(e) {
    const r = frameEl.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return null;
    const x = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
    const y = Math.max(0, Math.min(1, (e.clientY - r.top) / r.height));
    return { x, y };
  }

  frameEl.addEventListener("mousemove", (e) => {
    const now = performance.now();
    if (now - state.lastMoveAt < 85) return;
    state.lastMoveAt = now;
    const pt = getNormXY(e);
    if (!pt) return;
    fetch("/api/player/mouse", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ action: "move", x: pt.x, y: pt.y }),
    }).catch(() => {});
  });

  frameEl.addEventListener("click", (e) => {
    hideCtxMenu();
    const pt = getNormXY(e);
    if (!pt) return;
    fetch("/api/player/mouse", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ action: "click", x: pt.x, y: pt.y }),
    }).catch(() => {});
  });

  frameEl.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    const m = $("ctx-menu");
    m.classList.remove("hidden");
    const x = Math.min(e.clientX, window.innerWidth - 190);
    const y = Math.min(e.clientY, window.innerHeight - 220);
    m.style.left = `${x}px`;
    m.style.top = `${y}px`;
  });

  function hideCtxMenu() { $("ctx-menu").classList.add("hidden"); }
  document.addEventListener("click", (e) => {
    if (!e.target.closest("#ctx-menu")) hideCtxMenu();
  });

  $("ctx-menu").addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-ctx]");
    if (!btn) return;
    hideCtxMenu();
    const act = btn.dataset.ctx;
    if (act === "cap-smart") doCapture("smart");
    else if (act === "cap-composite") doCapture("composite");
    else if (act === "cap-native") doCapture("native");
    else if (act === "skip-intro") sendCmd("skip_intro");
    else if (act === "top-menu") sendCmd("top_menu");
    else if (act === "popup") sendCmd("navigate", null, "popup");
  });

  // ---- 播控指令 ----
  async function sendCmd(cmd, value = null, str_value = null) {
    try {
      await api("/api/player/cmd", {
        method: "POST",
        body: JSON.stringify({ cmd, value, str_value }),
      });
      setTimeout(pollStateOnce, 120);
    } catch (err) {
      showToast(err.message, true);
    }
  }

  $("btn-play").onclick = () => sendCmd("toggle_pause");
  $("btn-skip-intro").onclick = () => sendCmd("skip_intro");
  document.querySelectorAll("button[data-cmd]").forEach((b) => {
    b.onclick = () => sendCmd(b.dataset.cmd, b.dataset.val ? Number(b.dataset.val) : null);
  });
  document.querySelectorAll("button[data-nav]").forEach((b) => {
    b.onclick = () => sendCmd("navigate", null, b.dataset.nav);
  });
  $("sel-rate").onchange = (e) => sendCmd("set_rate", Number(e.target.value));
  $("sel-title").onchange = (e) => sendCmd("set_title", Number(e.target.value));
  $("sel-chapter").onchange = (e) => sendCmd("set_chapter", Number(e.target.value));
  $("sel-audio").onchange = (e) => sendCmd("set_audio", Number(e.target.value));
  $("sel-spu").onchange = (e) => sendCmd("set_spu", Number(e.target.value));
  $("sel-region").onchange = (e) => sendCmd("set_region", null, e.target.value);
  $("disc-switcher").onchange = (e) => selectDisc(Number(e.target.value));

  const seekSlider = $("seek-slider");
  seekSlider.oninput = () => { state.draggingSeek = true; };
  seekSlider.onchange = () => {
    state.draggingSeek = false;
    sendCmd("seek_pos", Number(seekSlider.value) / 1000);
  };

  async function copyText(text) {
    if (!text) return false;
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(ta);
      return ok;
    }
  }

  // ---- 截图与画廊 ----
  async function doCapture(forceMode) {
    const mode = forceMode || $("sel-cap-mode").value || "smart";
    $("btn-capture").disabled = true;
    try {
      const item = await api("/api/capture", {
        method: "POST",
        body: JSON.stringify({ mode }),
      });
      if (item.uploaded && item.uploaded.formatted) {
        const copied = await copyText(item.uploaded.formatted);
        showToast(
          `已保存 ${item.width}×${item.height} · 已自动上传${copied ? "并复制外链" : ""}`
        );
      } else {
        showToast(`已保存 ${item.width}×${item.height} (${item.size_label})`);
      }
      await refreshShots();
    } catch (err) {
      showToast(err.message, true);
    } finally {
      $("btn-capture").disabled = !(state.data && state.data.discs.length && state.data.engine_ready);
    }
  }
  $("btn-capture").onclick = () => doCapture();
  $("btn-refresh-shots").onclick = () => refreshShots();

  async function uploadSingleShot(shot, force = false) {
    if (!force && shot.uploaded && shot.uploaded.formatted) {
      const ok = await copyText(shot.uploaded.formatted);
      showToast(ok ? "已复制图床链接" : shot.uploaded.direct_url);
      return shot.uploaded;
    }
    showToast(`正在上传 ${shot.name} 至图床…`);
    try {
      const u = await api("/api/shots/upload", {
        method: "POST",
        body: JSON.stringify({ rel_path: shot.rel_path, force }),
      });
      shot.uploaded = u;
      $("gallery-list").dataset.key = "";
      renderGallery();
      if (state.lightboxIdx >= 0 && state.shots[state.lightboxIdx]?.rel_path === shot.rel_path) {
        updateLightboxUploadBtn(shot);
      }
      const copied = await copyText(u.formatted || u.direct_url);
      showToast(copied ? "图床上传成功 · 已复制链接" : `上传成功: ${u.direct_url}`);
      return u;
    } catch (err) {
      showToast(err.message, true, 4500);
      return null;
    }
  }

  $("btn-upload-all").onclick = async () => {
    if (!state.shots.length) {
      showToast("画廊暂无截图可上传", true);
      return;
    }
    const btn = $("btn-upload-all");
    btn.disabled = true;
    btn.textContent = "上传中…";
    try {
      const res = await api("/api/shots/upload-batch", {
        method: "POST",
        body: JSON.stringify({ rel_paths: state.shots.map((s) => s.rel_path) }),
      });
      await refreshShots();
      if (res.joined_text) {
        await copyText(res.joined_text);
      }
      if (res.err_count === 0) {
        showToast(`批量上传完成 (${res.ok_count} 张) · 已复制全部链接`);
      } else {
        showToast(`上传完成：成功 ${res.ok_count}、失败 ${res.err_count}`, true, 4500);
      }
    } catch (err) {
      showToast(err.message, true, 4500);
    } finally {
      btn.disabled = false;
      btn.textContent = "全部上传";
    }
  };

  async function refreshShots() {
    try {
      const list = await api("/api/shots");
      state.shots = list || [];
      $("tab-shots-count").textContent = String(state.shots.length);
      renderGallery();
    } catch {}
  }

  function shotUrl(rel, download = false) {
    const enc = rel.split("/").map(encodeURIComponent).join("/");
    return `/api/shots/${enc}${download ? "?download=true" : ""}`;
  }

  function renderGallery() {
    const box = $("gallery-list");
    const key = state.shots
      .map((s) => `${s.rel_path}:${s.file_bytes}:${s.uploaded?.direct_url || ""}`)
      .join("|");
    if (box.dataset.key === key) return;
    box.dataset.key = key;
    if (!state.shots.length) {
      box.innerHTML = `<div class="muted" style="font-size:12px;padding:18px 4px;text-align:center;">暂无截图，按 F12 或点上方「截图」捕获无损 PNG</div>`;
      return;
    }
    box.innerHTML = "";
    state.shots.forEach((s, idx) => {
      const card = document.createElement("div");
      card.className = "shot-card";
      const hasUp = !!(s.uploaded && s.uploaded.direct_url);
      const upIcon = hasUp
        ? `<svg viewBox="0 0 24 24" class="ico"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>`
        : `<svg viewBox="0 0 24 24" class="ico"><path d="M7 18a4.5 4.5 0 0 1-.8-8.9A5.5 5.5 0 0 1 17 8.5a4 4 0 0 1 1 7.8"/><path d="M12 20v-8m-3 3 3-3 3 3"/></svg>`;
      const upTitle = hasUp
        ? `已上传 · 点击复制外链 (Shift+点击重传)\n${s.uploaded.direct_url}`
        : "一键上传至图床并复制链接";
      card.innerHTML = `
        <div class="shot-thumb-wrap"><img src="${shotUrl(s.rel_path)}" alt="${s.name}" /></div>
        <div class="shot-foot">
          <div class="shot-meta">
            <span class="shot-name" title="${s.name}">${s.name}</span>
            <span class="shot-sub mono-num">${s.width}×${s.height} · ${s.size_label} · ${s.time_label}</span>
          </div>
          <div class="shot-acts">
            <button class="btn-icon btn-up-shot ${hasUp ? "uploaded" : ""}" title="${upTitle}">${upIcon}</button>
            <a class="btn-icon" href="${shotUrl(s.rel_path, true)}" download="${s.name}" title="下载原图">
              <svg viewBox="0 0 24 24" class="ico"><path d="M12 3v12M7 10l5 5 5-5M4 19h16"/></svg>
            </a>
            <button class="btn-icon btn-del-shot" title="删除">
              <svg viewBox="0 0 24 24" class="ico"><path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14"/></svg>
            </button>
          </div>
        </div>
      `;
      card.querySelector(".shot-thumb-wrap").onclick = () => openLightbox(idx);
      card.querySelector(".btn-up-shot").onclick = (ev) => {
        ev.stopPropagation();
        uploadSingleShot(s, !!ev.shiftKey);
      };
      card.querySelector(".btn-del-shot").onclick = async () => {
        try {
          await api(shotUrl(s.rel_path), { method: "DELETE" });
          await refreshShots();
        } catch (err) {
          showToast(err.message, true);
        }
      };
      box.appendChild(card);
    });
  }

  // ---- 灯箱 ----
  function updateLightboxUploadBtn(s) {
    const btn = $("lb-upload");
    if (s && s.uploaded && s.uploaded.direct_url) {
      btn.textContent = "复制外链";
      btn.classList.add("active");
      btn.title = `已上传 · 点击复制 (Shift+点击重传)\n${s.uploaded.direct_url}`;
    } else {
      btn.textContent = "上传图床";
      btn.classList.remove("active");
      btn.title = "一键上传至图床并复制外链";
    }
  }

  function openLightbox(idx) {
    if (idx < 0 || idx >= state.shots.length) return;
    state.lightboxIdx = idx;
    state.lightboxZoom = 1;
    const s = state.shots[idx];
    $("lb-title").textContent = s.name;
    $("lb-meta").textContent = `${s.width}×${s.height} · ${s.size_label} · ${idx + 1}/${state.shots.length}`;
    $("lb-download").href = shotUrl(s.rel_path, true);
    $("lb-download").download = s.name;
    updateLightboxUploadBtn(s);
    const img = $("lb-img");
    img.src = shotUrl(s.rel_path);
    img.style.transform = "scale(1)";
    $("lightbox-modal").classList.remove("hidden");
  }
  $("lb-upload").onclick = (ev) => {
    const s = state.shots[state.lightboxIdx];
    if (s) uploadSingleShot(s, !!ev.shiftKey);
  };
  function closeLightbox() { $("lightbox-modal").classList.add("hidden"); state.lightboxIdx = -1; }
  $("lb-close").onclick = closeLightbox;
  $("lb-prev").onclick = () => openLightbox((state.lightboxIdx - 1 + state.shots.length) % state.shots.length);
  $("lb-next").onclick = () => openLightbox((state.lightboxIdx + 1) % state.shots.length);
  $("lb-canvas").addEventListener("wheel", (e) => {
    e.preventDefault();
    const f = e.deltaY < 0 ? 1.12 : 1 / 1.12;
    state.lightboxZoom = Math.max(0.25, Math.min(4, state.lightboxZoom * f));
    $("lb-img").style.transform = `scale(${state.lightboxZoom.toFixed(3)})`;
  }, { passive: false });

  // ---- 原盘打开、切换与目录浏览 ----
  async function openDisc(path) {
    try {
      const d = await api("/api/disc/open", { method: "POST", body: JSON.stringify({ path }) });
      $("browser-modal").classList.add("hidden");
      renderState(d);
    } catch (err) {
      showToast(err.message, true);
    }
  }

  async function selectDisc(index) {
    try {
      const d = await api("/api/disc/select", { method: "POST", body: JSON.stringify({ index }) });
      renderState(d);
    } catch (err) {
      showToast(err.message, true);
    }
  }

  $("btn-close-disc").onclick = async () => {
    const d = await api("/api/disc/close", { method: "POST" });
    renderState(d);
  };

  $("quick-open-form").onsubmit = (e) => {
    e.preventDefault();
    const p = $("quick-path-input").value.trim();
    if (p) openDisc(p);
  };

  async function loadBrowser(path = "", q = "") {
    try {
      const qs = new URLSearchParams();
      if (path) qs.set("path", path);
      if (q) qs.set("q", q);
      const res = await api(`/api/fs/list?${qs.toString()}`);
      state.browserPath = res.current;
      state.browserParent = res.parent;
      $("browser-cur-path").textContent = res.current;
      $("btn-browser-up").disabled = !res.parent;

      // 根目录快切芯片
      const rbox = $("browser-roots");
      rbox.innerHTML = "";
      for (const r of res.roots || []) {
        const b = document.createElement("button");
        b.className = `chip ${res.current.startsWith(r.path) ? "active" : ""}`;
        b.textContent = r.name;
        b.title = r.path;
        b.onclick = () => loadBrowser(r.path, $("browser-filter").value);
        rbox.appendChild(b);
      }

      const list = $("browser-list");
      list.innerHTML = "";
      if (!res.items.length) {
        list.innerHTML = `<div class="muted" style="padding:24px;text-align:center;">空目录或无匹配项</div>`;
        return;
      }
      for (const it of res.items) {
        const row = document.createElement("div");
        row.className = "browser-row";
        const ico = it.is_dir
          ? `<svg viewBox="0 0 24 24" class="ico"><path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>`
          : `<svg viewBox="0 0 24 24" class="ico"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5"/></svg>`;
        const badges = [
          it.disc_badge ? `<span class="pill pill-kind">${it.disc_badge}</span>` : "",
          it.is_uhd ? `<span class="pill pill-uhd">UHD</span>` : "",
        ].join("");
        row.innerHTML = `
          ${ico}
          <span class="browser-row-name" title="${it.name}">${it.name}</span>
          ${badges}
          ${it.disc_badge ? `<button class="btn btn-primary btn-sm btn-row-open">打开</button>` : ""}
        `;
        const openBtn = row.querySelector(".btn-row-open");
        if (openBtn) {
          openBtn.onclick = (ev) => { ev.stopPropagation(); openDisc(it.path); };
        }
        row.onclick = () => {
          if (it.is_dir && !it.disc_badge) {
            $("browser-filter").value = "";
            loadBrowser(it.path);
          } else if (it.is_dir && it.disc_badge) {
            openDisc(it.path);
          } else {
            openDisc(it.path);
          }
        };
        row.ondblclick = () => {
          if (it.is_dir) loadBrowser(it.path);
        };
        list.appendChild(row);
      }
    } catch (err) {
      showToast(err.message, true);
    }
  }

  function openBrowserModal() {
    $("browser-modal").classList.remove("hidden");
    loadBrowser(state.browserPath);
  }
  $("btn-open-browser").onclick = openBrowserModal;
  $("btn-empty-browse").onclick = openBrowserModal;
  $("btn-close-browser").onclick = () => $("browser-modal").classList.add("hidden");
  $("btn-browser-up").onclick = () => { if (state.browserParent) loadBrowser(state.browserParent); };
  $("btn-browser-open-cur").onclick = () => { if (state.browserPath) openDisc(state.browserPath); };
  let filterTimer = null;
  $("browser-filter").oninput = () => {
    clearTimeout(filterTimer);
    filterTimer = setTimeout(() => loadBrowser(state.browserPath, $("browser-filter").value), 160);
  };

  // ---- 统一多标签设置弹窗（常规与 OptiPNG / 蓝光 / HDR / 图床）----
  let setCapMode = "Smart";
  let setOptLevel = 2;
  let setRegion = "A";
  let setLang = "";
  let ihProvider = "Pixhost";
  let ihFormat = "BbcodeThumb";
  let ihClearKey = false;
  let ihClearSpCookie = false;

  function syncHdrModal(hdr) {
    document.querySelectorAll("#hdr-algo-group .chip").forEach((c) => {
      c.classList.toggle("active", c.dataset.algo === hdr.algo);
    });
    if (document.activeElement !== $("hdr-nits-range")) {
      $("hdr-nits-range").value = hdr.target_nits;
    }
    $("hdr-nits-val").textContent = `${hdr.target_nits} nits`;
    if (document.activeElement !== $("hdr-peak-range")) {
      $("hdr-peak-range").value = hdr.source_peak;
    }
    $("hdr-peak-val").textContent = `${hdr.source_peak} nits`;
    $("hdr-spu-chk").checked = !!hdr.spu_tonemap;
    $("hdr-snap-chk").checked = !!hdr.snapshot_tonemap;
    $("hdr-meta-foot").textContent = `信号: ${hdr.signal_label} · 离线导出: ${hdr.ffmpeg_libplacebo ? "libplacebo" : "zscale"}`;
  }

  async function patchHdr(payload) {
    try {
      const hdr = await api("/api/hdr", { method: "POST", body: JSON.stringify(payload) });
      syncHdrModal(hdr);
      if (state.data) state.data.hdr = hdr;
    } catch (err) {
      showToast(err.message, true);
    }
  }

  function switchSettingsTab(tab) {
    document.querySelectorAll("#settings-nav .snav-item").forEach((b) => {
      b.classList.toggle("active", b.dataset.stab === tab);
    });
    document.querySelectorAll(".settings-pane").forEach((p) => {
      p.classList.toggle("hidden", p.dataset.spane !== tab);
    });
  }

  function refreshSettingsChips() {
    document.querySelectorAll("#set-capmode-group .chip").forEach((c) => {
      c.classList.toggle("active", c.dataset.capmode === setCapMode);
    });
    document.querySelectorAll("#set-optlevel-group .chip").forEach((c) => {
      c.classList.toggle("active", Number(c.dataset.optlv) === setOptLevel);
    });
    $("set-optipng-lv-row").classList.toggle("hidden", !$("set-optipng-chk").checked);
    document.querySelectorAll("#set-region-group .chip").forEach((c) => {
      c.classList.toggle("active", c.dataset.reg === setRegion);
    });
    document.querySelectorAll("#set-lang-group .chip").forEach((c) => {
      c.classList.toggle("active", c.dataset.lang === setLang);
    });
    document.querySelectorAll("#ih-provider-group .chip").forEach((c) => {
      c.classList.toggle("active", c.dataset.prov === ihProvider);
    });
    document.querySelectorAll("#ih-format-group .chip").forEach((c) => {
      c.classList.toggle("active", c.dataset.fmt === ihFormat);
    });
    const needEp = ["Chevereto", "Lsky", "Custom"].includes(ihProvider);
    const needKey = ["Picx", "Imgbb", "Chevereto", "Lsky", "Custom"].includes(ihProvider);
    $("ih-row-slowpics").classList.toggle("hidden", ihProvider !== "SlowPics");
    $("ih-row-endpoint").classList.toggle("hidden", !needEp);
    $("ih-row-key").classList.toggle("hidden", !needKey);
    $("ih-row-custom").classList.toggle("hidden", ihProvider !== "Custom");
  }

  async function openSettingsModal(initialTab = "general") {
    try {
      const s = await api("/api/settings");
      setCapMode = s.capture_mode || "Smart";
      setOptLevel = Number(s.png_optipng_level || 2);
      setRegion = s.bluray_region || "A";
      setLang = s.menu_language || "";
      $("set-optipng-chk").checked = !!s.png_optipng_enabled;
      const badge = $("set-optipng-badge");
      if (s.optipng_version) {
        badge.textContent = s.optipng_version;
        badge.classList.add("ok");
      } else {
        badge.textContent = "内置无损兜底";
        badge.classList.remove("ok");
      }
      $("set-shots-dir").textContent = s.shots_dir || "";
      $("set-automatch-chk").checked = !!s.auto_match_region;
      $("set-autoskip-chk").checked = !!s.auto_skip_intro;
      const cacheMs = Number(s.disc_caching_ms || 300);
      $("set-cache-range").value = cacheMs;
      $("set-cache-val").textContent = `${cacheMs} ms`;

      if (s.hdr) syncHdrModal(s.hdr);

      const ih = s.image_host || {};
      ihProvider = ih.provider || "Pixhost";
      ihFormat = ih.link_format || "BbcodeThumb";
      ihClearKey = false;
      ihClearSpCookie = false;
      $("ih-sp-cookie").value = "";
      $("ih-sp-status").textContent = ih.slowpics_cookie_set ? "(已配置登录态)" : "(匿名)";
      $("btn-clear-spcookie").classList.toggle("hidden", !ih.slowpics_cookie_set);
      $("ih-sp-bid").value = ih.slowpics_browser_id || "";
      $("ih-endpoint").value = ih.endpoint || "";
      $("ih-apikey").value = "";
      $("ih-key-status").textContent = ih.api_key_set ? "(已配置)" : "";
      $("btn-clear-apikey").classList.toggle("hidden", !ih.api_key_set);
      $("ih-field").value = ih.field_name || "file";
      $("ih-header").value = ih.custom_header || "";
      $("ih-jpath").value = ih.json_path || "";
      $("ih-proxy").value = ih.proxy || "";
      $("ih-auto-chk").checked = !!ih.auto_upload;

      refreshSettingsChips();
      switchSettingsTab(initialTab);
      $("settings-modal").classList.remove("hidden");
    } catch (err) {
      showToast(err.message, true);
    }
  }

  function closeSettingsModal() {
    $("settings-modal").classList.add("hidden");
  }

  $("btn-settings").onclick = () => openSettingsModal("general");
  $("btn-hdr-pop").onclick = () => openSettingsModal("hdr");
  $("btn-imghost-pop").onclick = () => openSettingsModal("imghost");
  $("btn-close-settings").onclick = closeSettingsModal;
  $("btn-cancel-settings").onclick = closeSettingsModal;
  $("settings-modal").onclick = (e) => {
    if (e.target === $("settings-modal")) closeSettingsModal();
  };
  document.querySelectorAll("#settings-nav .snav-item").forEach((b) => {
    b.onclick = () => switchSettingsTab(b.dataset.stab);
  });

  document.querySelectorAll("#set-capmode-group .chip").forEach((c) => {
    c.onclick = () => { setCapMode = c.dataset.capmode; refreshSettingsChips(); };
  });
  document.querySelectorAll("#set-optlevel-group .chip").forEach((c) => {
    c.onclick = () => { setOptLevel = Number(c.dataset.optlv); refreshSettingsChips(); };
  });
  $("set-optipng-chk").onchange = refreshSettingsChips;
  document.querySelectorAll("#set-region-group .chip").forEach((c) => {
    c.onclick = () => { setRegion = c.dataset.reg; refreshSettingsChips(); };
  });
  document.querySelectorAll("#set-lang-group .chip").forEach((c) => {
    c.onclick = () => { setLang = c.dataset.lang; refreshSettingsChips(); };
  });
  $("set-cache-range").oninput = (e) => {
    $("set-cache-val").textContent = `${Number(e.target.value)} ms`;
  };

  document.querySelectorAll("#hdr-algo-group .chip").forEach((c) => {
    c.onclick = () => patchHdr({ algo: c.dataset.algo });
  });
  $("hdr-nits-range").oninput = (e) => {
    const v = Number(e.target.value);
    $("hdr-nits-val").textContent = `${v} nits`;
    patchHdr({ target_nits: v });
  };
  $("hdr-peak-range").oninput = (e) => {
    const v = Number(e.target.value);
    $("hdr-peak-val").textContent = `${v} nits`;
    patchHdr({ source_peak: v });
  };
  $("hdr-spu-chk").onchange = (e) => patchHdr({ spu_tonemap: e.target.checked });
  $("hdr-snap-chk").onchange = (e) => patchHdr({ snapshot_tonemap: e.target.checked });

  document.querySelectorAll("#ih-provider-group .chip").forEach((c) => {
    c.onclick = () => { ihProvider = c.dataset.prov; refreshSettingsChips(); };
  });
  document.querySelectorAll("#ih-format-group .chip").forEach((c) => {
    c.onclick = () => { ihFormat = c.dataset.fmt; refreshSettingsChips(); };
  });
  $("btn-clear-apikey").onclick = () => {
    ihClearKey = true;
    $("ih-apikey").value = "";
    $("ih-key-status").textContent = "(保存后清除)";
    $("btn-clear-apikey").classList.add("hidden");
  };
  $("ih-sp-cookie").oninput = () => {
    const hasVal = $("ih-sp-cookie").value.trim().length > 0;
    if (hasVal) {
      ihClearSpCookie = false;
      $("btn-clear-spcookie").classList.remove("hidden");
    }
  };
  $("btn-clear-spcookie").onclick = () => {
    ihClearSpCookie = true;
    $("ih-sp-cookie").value = "";
    $("ih-sp-status").textContent = "(保存后切换匿名)";
    $("btn-clear-spcookie").classList.add("hidden");
  };
  $("btn-gen-spbid").onclick = () => {
    const id = (crypto && crypto.randomUUID)
      ? crypto.randomUUID()
      : "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (c) => {
          const r = (Math.random() * 16) | 0;
          return (c === "x" ? r : (r & 0x3) | 0x8).toString(16);
        });
    $("ih-sp-bid").value = id;
    showToast("已生成持久化 Browser ID（保存生效）");
  };
  $("btn-verify-slowpics").onclick = async () => {
    const btn = $("btn-verify-slowpics");
    btn.disabled = true;
    btn.textContent = "验证中…";
    try {
      const ck = $("ih-sp-cookie").value.trim();
      const pr = $("ih-proxy").value.trim();
      const r = await api("/api/slowpics/verify", {
        method: "POST",
        body: JSON.stringify({ cookie: ck || null, proxy: pr || null }),
      });
      if (r.logged_in) {
        $("ih-sp-status").textContent = "(已登录账号 ✓)";
        showToast("已验证：Slow.pics 账号登录有效，上传后可自由删图");
      } else {
        $("ih-sp-status").textContent = "(匿名会话)";
        showToast("当前为匿名模式，填入登录 Cookie 可绑定个人账号");
      }
    } catch (err) {
      $("ih-sp-status").textContent = "(验证失败)";
      showToast(err.message, true);
    } finally {
      btn.disabled = false;
      btn.textContent = "验证登录";
    }
  };

  $("btn-save-settings").onclick = async () => {
    try {
      const ihPayload = {
        provider: ihProvider,
        endpoint: $("ih-endpoint").value.trim(),
        field_name: $("ih-field").value.trim() || "file",
        custom_header: $("ih-header").value.trim(),
        json_path: $("ih-jpath").value.trim(),
        proxy: $("ih-proxy").value.trim(),
        link_format: ihFormat,
        auto_upload: $("ih-auto-chk").checked,
        clear_api_key: ihClearKey,
        clear_slowpics_cookie: ihClearSpCookie,
        slowpics_browser_id: $("ih-sp-bid").value.trim(),
      };
      const k = $("ih-apikey").value.trim();
      if (k) {
        ihPayload.api_key = k;
        ihPayload.clear_api_key = false;
      }
      const spCk = $("ih-sp-cookie").value.trim();
      if (spCk) {
        ihPayload.slowpics_cookie = spCk;
        ihPayload.clear_slowpics_cookie = false;
      }
      const payload = {
        capture_mode: setCapMode,
        png_optipng_enabled: $("set-optipng-chk").checked,
        png_optipng_level: setOptLevel,
        bluray_region: setRegion,
        auto_match_region: $("set-automatch-chk").checked,
        auto_skip_intro: $("set-autoskip-chk").checked,
        menu_language: setLang,
        disc_caching_ms: Number($("set-cache-range").value),
        image_host: ihPayload,
      };
      const saved = await api("/api/settings", { method: "POST", body: JSON.stringify(payload) });
      // 同步画廊默认截图模式与底栏区码选择器
      const modeMap = { Smart: "smart", Composite: "composite", NativeVideo: "native" };
      if (modeMap[saved.capture_mode]) $("sel-cap-mode").value = modeMap[saved.capture_mode];
      if (saved.bluray_region) $("sel-region").value = saved.bluray_region;
      closeSettingsModal();
      showToast("设置已保存");
    } catch (err) {
      showToast(err.message, true);
    }
  };

  // ---- HDMV 离线导出 ----
  async function triggerIgsExport() {
    const clips = Array.from(document.querySelectorAll(".igs-clip-chk:checked")).map((c) => c.value);
    try {
      await api("/api/hdmv/export", {
        method: "POST",
        body: JSON.stringify({
          clips,
          overlay_only: $("chk-igs-overlay").checked,
          hdr_tonemap: $("chk-igs-hdr").checked,
        }),
      });
      switchSideTab("disc");
      pollStateOnce();
    } catch (err) {
      showToast(err.message, true);
    }
  }
  $("btn-run-igs").onclick = triggerIgsExport;
  $("btn-export-igs").onclick = () => {
    switchSideTab("disc");
    $("side-panel").classList.remove("hidden");
    $("btn-toggle-side").classList.add("active");
  };

  // ---- BDInfo ----
  async function scanBdInfo() {
    $("bdinfo-pre").textContent = "正在解析 BDMV MPLS / CLPI / M2TS 头部…";
    try {
      const rep = await api("/api/bdinfo");
      state.bdinfo = rep;
      state.bdinfoPlIdx = 0;
      const sel = $("sel-bdinfo-pl");
      const mSel = $("sel-bdinfo-modal-pl");
      sel.innerHTML = "";
      mSel.innerHTML = "";
      (rep.playlists || []).forEach((pl, i) => {
        const label = `${pl.playlist} · ${pl.duration_label} · ${pl.size_label}`;
        const o = document.createElement("option");
        o.value = String(i);
        o.textContent = label;
        sel.appendChild(o);
        mSel.appendChild(o.cloneNode(true));
      });
      renderBdInfoText();
    } catch (err) {
      $("bdinfo-pre").textContent = `扫描失败: ${err.message}`;
    }
  }

  function renderBdInfoText() {
    if (!state.bdinfo || !state.bdinfo.playlists.length) return;
    const pl = state.bdinfo.playlists[state.bdinfoPlIdx] || state.bdinfo.playlists[0];
    const txt =
      state.bdinfoMode === "full"
        ? pl.full_report
        : state.bdinfoMode === "chapters"
        ? pl.ogm_chapters
        : pl.quick_summary;
    $("bdinfo-pre").textContent = txt;
    $("bdinfo-modal-pre").textContent = txt;
    $("sel-bdinfo-pl").value = String(state.bdinfoPlIdx);
    $("sel-bdinfo-modal-pl").value = String(state.bdinfoPlIdx);
    document.querySelectorAll(".bdinfo-mode-bar .chip[data-bmode], #bdinfo-modal-modes .chip").forEach((x) => {
      x.classList.toggle("active", x.dataset.bmode === state.bdinfoMode);
    });
  }

  async function copyCurrentBdInfo() {
    const txt = $("bdinfo-pre").textContent;
    if (!txt) return;
    try {
      await navigator.clipboard.writeText(txt);
      showToast("已复制到剪贴板");
    } catch {
      const ta = document.createElement("textarea");
      ta.value = txt;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
      showToast("已复制到剪贴板");
    }
  }

  $("btn-bdinfo-scan").onclick = scanBdInfo;
  $("sel-bdinfo-pl").onchange = (e) => { state.bdinfoPlIdx = Number(e.target.value); renderBdInfoText(); };
  $("sel-bdinfo-modal-pl").onchange = (e) => { state.bdinfoPlIdx = Number(e.target.value); renderBdInfoText(); };
  document.querySelectorAll(".bdinfo-mode-bar .chip[data-bmode], #bdinfo-modal-modes .chip").forEach((c) => {
    c.onclick = () => {
      state.bdinfoMode = c.dataset.bmode;
      renderBdInfoText();
    };
  });
  $("btn-bdinfo-copy").onclick = copyCurrentBdInfo;
  $("btn-bdinfo-modal-copy").onclick = copyCurrentBdInfo;
  $("btn-bdinfo-expand").onclick = async () => {
    if (!state.bdinfo && state.data?.discs[state.data.active_disc_idx]?.has_bdmv) {
      await scanBdInfo();
    }
    if (!state.bdinfo) {
      showToast("请先打开含 BDMV 的蓝光原盘", true);
      return;
    }
    renderBdInfoText();
    $("bdinfo-modal").classList.remove("hidden");
  };
  $("btn-close-bdinfo-modal").onclick = () => $("bdinfo-modal").classList.add("hidden");
  $("bdinfo-modal").onclick = (e) => {
    if (e.target === $("bdinfo-modal")) $("bdinfo-modal").classList.add("hidden");
  };
  $("btn-bdinfo-modal-dl").onclick = () => {
    const txt = $("bdinfo-modal-pre").textContent;
    if (!txt) return;
    const pl = state.bdinfo?.playlists?.[state.bdinfoPlIdx];
    const name = `BDInfo_${(pl?.playlist || "report").replace(/\.MPLS$/i, "")}.txt`;
    const blob = new Blob([txt], { type: "text/plain;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  };

  // ---- 侧栏 Tab 切换与折叠 ----
  function switchSideTab(tab) {
    document.querySelectorAll(".side-tab").forEach((b) => b.classList.toggle("active", b.dataset.tab === tab));
    $("pane-gallery").classList.toggle("hidden", tab !== "gallery");
    $("pane-disc").classList.toggle("hidden", tab !== "disc");
    $("pane-bdinfo").classList.toggle("hidden", tab !== "bdinfo");
    if (tab === "bdinfo" && !state.bdinfo && state.data?.discs[state.data.active_disc_idx]?.has_bdmv) {
      scanBdInfo();
    }
  }
  document.querySelectorAll(".side-tab").forEach((b) => {
    b.onclick = () => switchSideTab(b.dataset.tab);
  });
  $("btn-toggle-side").onclick = () => {
    const p = $("side-panel");
    const vis = p.classList.toggle("hidden");
    $("btn-toggle-side").classList.toggle("active", !vis);
  };

  // ---- 全局快捷键 ----
  document.addEventListener("keydown", (e) => {
    if (e.target && (e.target.tagName === "INPUT" || e.target.tagName === "TEXTAREA")) return;
    if (e.key === "Escape") {
      if (!$("lightbox-modal").classList.contains("hidden")) closeLightbox();
      else if (!$("bdinfo-modal").classList.contains("hidden")) $("bdinfo-modal").classList.add("hidden");
      else if (!$("browser-modal").classList.contains("hidden")) $("browser-modal").classList.add("hidden");
      else if (!$("settings-modal").classList.contains("hidden")) closeSettingsModal();
      else hideCtxMenu();
      return;
    }
    if (e.key === "," && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if ($("settings-modal").classList.contains("hidden")) openSettingsModal("general");
      else closeSettingsModal();
      return;
    }
    if (!$("lightbox-modal").classList.contains("hidden")) {
      if (e.key === "ArrowLeft") $("lb-prev").click();
      if (e.key === "ArrowRight") $("lb-next").click();
      return;
    }
    if (e.ctrlKey && e.key.toLowerCase() === "o") {
      e.preventDefault();
      openBrowserModal();
      return;
    }
    if (!state.data || !state.data.discs.length) return;
    switch (e.key) {
      case " ": e.preventDefault(); sendCmd("toggle_pause"); break;
      case "F12": e.preventDefault(); doCapture(e.shiftKey ? "composite" : undefined); break;
      case "ArrowUp": e.preventDefault(); sendCmd("navigate", null, "up"); break;
      case "ArrowDown": e.preventDefault(); sendCmd("navigate", null, "down"); break;
      case "ArrowLeft": e.preventDefault(); sendCmd("navigate", null, "left"); break;
      case "ArrowRight": e.preventDefault(); sendCmd("navigate", null, "right"); break;
      case "Enter": e.preventDefault(); sendCmd("navigate", null, "activate"); break;
      case "n": case "N": sendCmd("skip_intro"); break;
      case "m": case "M": sendCmd("top_menu"); break;
      case "p": case "P": sendCmd("navigate", null, "popup"); break;
      case "e": case "E": sendCmd("next_frame"); break;
      case "[": sendCmd("seek_delta", -10000); break;
      case "]": sendCmd("seek_delta", 10000); break;
    }
  });

  // ---- 启动初始化 ----
  let pollHandle = null;
  async function bootWorkspace() {
    await pollStateOnce();
    await refreshShots();
    startFrameLoop();
    if (!pollHandle) {
      pollHandle = setInterval(() => {
        if (!document.hidden) pollStateOnce();
      }, 1000);
    }
  }
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && pollHandle) pollStateOnce();
  });

  (async function init() {
    try {
      const auth = await fetch("/api/auth/status").then((r) => r.json());
      state.authEnabled = !!auth.enabled;
      $("btn-logout").classList.toggle("hidden", !auth.enabled);
      if (auth.enabled && !auth.authenticated) {
        showLogin();
      } else {
        await bootWorkspace();
      }
    } catch {
      showToast("无法连接到 BDMenuSnap 服务", true, 5000);
    }
  })();
})();
