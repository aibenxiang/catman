(() => {
  "use strict";

  const invoke = window.__TAURI__?.core?.invoke;

  const state = {
    daemonOnline: false,
    daemonStarting: false,
    profiles: [],
    selectedId: null,
    detailLoadingId: null,
    detailCache: null,
    fingerprintCache: null,
    statusCache: null,
    pendingActions: new Map(), // id -> "launching" | "stopping" | "deleting"
    modalMode: null, // "create" | "edit" | null
    editingId: null,
    pollTimer: null,
    pollInFlight: false,
    errorTimer: null,
    lastTableKey: "",
    lastDetailKey: "",
  };

  const els = {
    daemonDot: document.getElementById("daemon-dot"),
    daemonText: document.getElementById("daemon-text"),
    daemonBanner: document.getElementById("daemon-banner"),
    btnStartDaemon: document.getElementById("btn-start-daemon"),
    errorBanner: document.getElementById("error-banner"),
    errorBannerText: document.getElementById("error-banner-text"),
    btnCloseError: document.getElementById("btn-close-error"),
    btnNew: document.getElementById("btn-new"),
    btnRefresh: document.getElementById("btn-refresh"),
    profilesCount: document.getElementById("profiles-count"),
    profilesTbody: document.getElementById("profiles-tbody"),
    detailSubtitle: document.getElementById("detail-subtitle"),
    detailBody: document.getElementById("detail-body"),
    modalBackdrop: document.getElementById("modal-backdrop"),
    modalTitle: document.getElementById("modal-title"),
    btnModalClose: document.getElementById("btn-modal-close"),
    btnModalCancel: document.getElementById("btn-modal-cancel"),
    btnModalSave: document.getElementById("btn-modal-save"),
    profileForm: document.getElementById("profile-form"),
    fieldName: document.getElementById("field-name"),
    fieldEngine: document.getElementById("field-engine"),
    fieldOs: document.getElementById("field-os"),
    fieldProxy: document.getElementById("field-proxy"),
    btnCheckProxy: document.getElementById("btn-check-proxy"),
    proxyCheckResult: document.getElementById("proxy-check-result"),
    fieldHeadless: document.getElementById("field-headless"),
    fieldSpoofTimezoneLang: document.getElementById("field-spoof-timezone-lang"),
    fieldNotes: document.getElementById("field-notes"),
    fieldStartUrls: document.getElementById("field-start-urls"),
    modalFormError: document.getElementById("modal-form-error"),
  };

  function normalizeError(err) {
    if (!err) {
      return { kind: "client_error", status: null, code: "UNKNOWN", message: "未知错误" };
    }
    if (typeof err === "string") {
      return { kind: "client_error", status: null, code: "ERROR", message: err };
    }
    return {
      kind: err.kind || "api_error",
      status: err.status ?? null,
      code: err.code || "ERROR",
      message: err.message || "请求失败",
    };
  }

  function showError(err) {
    const e = normalizeError(err);
    if (e.kind === "daemon_unreachable") {
      setDaemonOnline(false);
      return;
    }
    let msg = e.message;
    if (e.status === 401 || e.kind === "unauthorized") {
      msg = "token 不对";
    } else if (e.status === 409 && e.code === "PROFILE_RUNNING") {
      msg = `请先停止运行中的配置（${e.message}）`;
    }
    els.errorBannerText.textContent = msg;
    els.errorBanner.classList.remove("hidden");
    if (state.errorTimer) {
      clearTimeout(state.errorTimer);
    }
    state.errorTimer = setTimeout(() => {
      hideError();
    }, 3000);
  }

  function hideError() {
    if (state.errorTimer) {
      clearTimeout(state.errorTimer);
      state.errorTimer = null;
    }
    els.errorBanner.classList.add("hidden");
    els.errorBannerText.textContent = "";
  }

  function setDaemonOnline(online, runningCount = null) {
    state.daemonOnline = online;
    if (online) {
      els.daemonDot.classList.remove("dot-red");
      els.daemonDot.classList.add("dot-green");
      const countText = runningCount === null ? "" : ` · 运行中 ${runningCount}`;
      els.daemonText.textContent = `daemon 运行中${countText}`;
      els.daemonBanner.classList.add("hidden");
    } else {
      els.daemonDot.classList.remove("dot-green");
      els.daemonDot.classList.add("dot-red");
      els.daemonText.textContent = "daemon 未运行";
      els.daemonBanner.classList.remove("hidden");
    }
  }

  async function callApi(cmd, args = {}) {
    if (!invoke) {
      throw { kind: "client_error", message: "Tauri invoke 不可用" };
    }
    return await invoke(cmd, args);
  }

  async function refreshAll({ silent = false } = {}) {
    if (state.pollInFlight) return;
    state.pollInFlight = true;
    try {
      const health = await callApi("check_health");
      setDaemonOnline(true, health?.profiles_running ?? 0);

      const listResp = await callApi("list_profiles");
      state.profiles = Array.isArray(listResp?.profiles) ? listResp.profiles : [];
      if (state.selectedId && !state.profiles.some((p) => p.id === state.selectedId)) {
        state.selectedId = null;
        state.detailLoadingId = null;
        state.detailCache = null;
        state.fingerprintCache = null;
        state.statusCache = null;
      }

      renderTable();

      if (state.selectedId) {
        await refreshSelectedStatus();
      } else {
        renderDetail();
      }
    } catch (err) {
      const norm = normalizeError(err);
      if (norm.kind === "daemon_unreachable") {
        setDaemonOnline(false);
        if (!state.profiles.length) {
          renderTable();
        }
      } else if (!silent) {
        showError(norm);
      } else if (norm.status === 401 || norm.kind === "unauthorized") {
        showError(norm);
      }
    } finally {
      state.pollInFlight = false;
    }
  }

  async function selectProfile(id) {
    if (state.selectedId !== id) {
      state.detailCache = null;
      state.fingerprintCache = null;
      state.statusCache = null;
      state.lastDetailKey = "";
    }
    state.selectedId = id;
    state.detailLoadingId = id;
    renderTable();
    renderDetail();
    try {
      const [profile, fingerprint, status] = await Promise.all([
        callApi("get_profile", { id }),
        callApi("get_fingerprint", { id }),
        callApi("get_profile_status", { id }),
      ]);
      if (state.selectedId !== id) return;
      state.detailCache = profile;
      state.fingerprintCache = fingerprint;
      state.statusCache = status;
      state.detailLoadingId = null;
      renderDetail();
    } catch (err) {
      if (state.selectedId !== id) return;
      state.detailLoadingId = null;
      state.detailCache = null;
      state.fingerprintCache = null;
      state.statusCache = null;
      showError(err);
      renderDetail();
    }
  }

  async function refreshSelectedStatus() {
    const id = state.selectedId;
    if (!id) return;
    try {
      const [profile, fingerprint, status] = await Promise.all([
        state.detailCache && state.detailCache.id === id
          ? Promise.resolve(state.detailCache)
          : callApi("get_profile", { id }),
        state.fingerprintCache && state.detailCache?.id === id
          ? Promise.resolve(state.fingerprintCache)
          : callApi("get_fingerprint", { id }),
        callApi("get_profile_status", { id }),
      ]);
      if (state.selectedId !== id) return;
      state.detailCache = profile;
      state.fingerprintCache = fingerprint;
      state.statusCache = status;
      renderDetail();
    } catch (_) {
      // Keep existing detail on transient poll error
    }
  }

  function extractPort(endpointUrl) {
    if (!endpointUrl) return "";
    const m = String(endpointUrl).match(/:(\d+)(?:\/|$)/);
    return m ? `:${m[1]}` : "";
  }

  function renderTable() {
    const list = state.profiles;
    els.profilesCount.textContent = `${list.length} 个配置`;

    const pendingPairs = Array.from(state.pendingActions.entries()).sort();
    const tableKey = JSON.stringify({
      online: state.daemonOnline,
      selectedId: state.selectedId,
      pending: pendingPairs,
      profiles: list,
    });
    if (tableKey === state.lastTableKey) {
      return;
    }
    state.lastTableKey = tableKey;

    const tbody = els.profilesTbody;
    tbody.textContent = "";

    if (!list.length) {
      const tr = document.createElement("tr");
      const td = document.createElement("td");
      td.colSpan = 6;
      td.className = "empty-cell";
      td.textContent = state.daemonOnline ? "暂无配置，点击右上角「新建配置」创建" : "daemon 未运行";
      tr.appendChild(td);
      tbody.appendChild(tr);
      return;
    }

    for (const p of list) {
      const tr = document.createElement("tr");
      if (p.id === state.selectedId) {
        tr.classList.add("selected");
      }
      tr.addEventListener("click", () => {
        selectProfile(p.id);
      });

      const pending = state.pendingActions.get(p.id);

      const tdName = document.createElement("td");
      tdName.className = "cell-ellipsis";
      tdName.title = p.name;
      tdName.textContent = p.name;

      const tdEngine = document.createElement("td");
      const engineName = p.engine || "camoucat";
      tdEngine.className = "cell-ellipsis mono";
      if (engineName === "chrome" && p.chrome_seed != null) {
        tdEngine.title = `chrome (seed=${p.chrome_seed})`;
        tdEngine.textContent = "chrome";
      } else {
        tdEngine.title = engineName;
        tdEngine.textContent = engineName;
      }

      const tdOs = document.createElement("td");
      tdOs.textContent = p.os;

      const tdProxy = document.createElement("td");
      tdProxy.className = "cell-ellipsis mono";
      tdProxy.title = p.proxy_url || "";
      tdProxy.textContent = p.proxy_url || "—";

      const tdStatus = document.createElement("td");
      const badge = document.createElement("span");
      if (pending === "launching") {
        badge.className = "badge badge-stopped";
        badge.textContent = "启动中…";
      } else if (pending === "stopping") {
        badge.className = "badge badge-running";
        badge.textContent = "停止中…";
      } else if (p.running) {
        badge.className = "badge badge-running";
        const portSuffix = extractPort(p.cdp || p.ws);
        badge.textContent = portSuffix ? `运行中 ${portSuffix}` : "运行中";
      } else {
        badge.className = "badge badge-stopped";
        badge.textContent = "已停止";
      }
      tdStatus.appendChild(badge);

      const tdActions = document.createElement("td");
      const wrap = document.createElement("div");
      wrap.className = "row-actions";

      const btnToggle = document.createElement("button");
      btnToggle.type = "button";
      btnToggle.className = "btn btn-sm";
      btnToggle.disabled = Boolean(pending);
      if (p.running) {
        btnToggle.textContent = pending === "stopping" ? "停止中" : "■ 停止";
        btnToggle.addEventListener("click", (ev) => {
          ev.stopPropagation();
          handleStop(p.id);
        });
      } else {
        btnToggle.textContent = pending === "launching" ? "启动中" : "▶ 启动";
        btnToggle.addEventListener("click", (ev) => {
          ev.stopPropagation();
          handleLaunch(p.id);
        });
      }

      const btnEdit = document.createElement("button");
      btnEdit.type = "button";
      btnEdit.className = "btn btn-sm";
      btnEdit.textContent = "编辑";
      btnEdit.disabled = Boolean(pending);
      btnEdit.addEventListener("click", (ev) => {
        ev.stopPropagation();
        openEditModal(p.id);
      });

      const btnDelete = document.createElement("button");
      btnDelete.type = "button";
      btnDelete.className = "btn btn-sm btn-danger";
      btnDelete.textContent = "删除";
      btnDelete.disabled = Boolean(pending);
      btnDelete.addEventListener("click", (ev) => {
        ev.stopPropagation();
        handleDelete(p);
      });

      wrap.append(btnToggle, btnEdit, btnDelete);
      tdActions.appendChild(wrap);

      tr.append(tdName, tdEngine, tdOs, tdProxy, tdStatus, tdActions);
      tbody.appendChild(tr);
    }
  }

  function addKvRow(grid, keyText, valText, mono = false) {
    const k = document.createElement("div");
    k.className = "kv-key";
    k.textContent = keyText;

    const v = document.createElement("div");
    v.className = mono ? "kv-val mono" : "kv-val";
    v.textContent = valText;

    grid.append(k, v);
  }

  function formatTimestamp(iso) {
    if (!iso) return "";
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return String(iso);
    return d.toLocaleString("zh-CN", { hour12: false });
  }

  function renderDetail() {
    const p = state.detailCache && state.detailCache.id === state.selectedId
      ? state.detailCache
      : null;
    const fp = p && state.fingerprintCache && state.detailCache?.id === state.selectedId
      ? state.fingerprintCache
      : null;
    const st = p && state.statusCache && state.detailCache?.id === state.selectedId
      ? state.statusCache
      : null;
    const loading = Boolean(state.selectedId) && state.detailLoadingId === state.selectedId;
    const listSummary = state.selectedId
      ? state.profiles.find((item) => item.id === state.selectedId) || null
      : null;
    const hasStorageState = listSummary
      ? Boolean(listSummary.has_storage_state)
      : Boolean(p?.has_storage_state);
    const storageUpdatedAt = listSummary
      ? listSummary.storage_state_updated_at ?? null
      : p?.storage_state_updated_at ?? null;

    const detailKey = JSON.stringify({
      selectedId: state.selectedId,
      p,
      fp,
      st,
      loading,
      hasStorageState,
      storageUpdatedAt,
    });
    if (detailKey === state.lastDetailKey) {
      return;
    }
    state.lastDetailKey = detailKey;

    const container = els.detailBody;
    container.textContent = "";

    if (!state.selectedId) {
      els.detailSubtitle.textContent = "未选择";
      const empty = document.createElement("div");
      empty.className = "empty-detail";
      empty.textContent = "点击左侧配置行查看详情与指纹摘要";
      container.appendChild(empty);
      return;
    }
    if (!p) {
      els.detailSubtitle.textContent = loading ? "加载中…" : "详情读取失败";
      const empty = document.createElement("div");
      empty.className = "empty-detail";
      empty.textContent = loading ? "正在加载配置详情…" : "配置详情读取失败，请重试。";
      container.appendChild(empty);
      return;
    }

    els.detailSubtitle.textContent = p.name;

    if (st?.running && (st?.cdp || st?.ws)) {
      const isChromeEndpoint = Boolean(st?.cdp);
      const endpointValue = isChromeEndpoint ? st.cdp : st.ws;
      const endpointDisplay = isChromeEndpoint ? `CDP ${st.cdp}` : st.ws;
      const wsSec = document.createElement("div");
      wsSec.className = "detail-section";
      const wsTitle = document.createElement("h3");
      wsTitle.className = "detail-section-title";
      wsTitle.textContent = isChromeEndpoint ? "Chrome CDP 地址" : "Playwright WebSocket 地址";
      const wsBox = document.createElement("div");
      wsBox.className = "ws-box";
      const wsUrl = document.createElement("span");
      wsUrl.className = "ws-url";
      wsUrl.textContent = endpointDisplay;
      wsUrl.title = endpointValue;
      const btnCopy = document.createElement("button");
      btnCopy.type = "button";
      btnCopy.className = "btn btn-sm";
      btnCopy.textContent = "复制";
      btnCopy.addEventListener("click", () => copyWsUrl(endpointValue, btnCopy));
      wsBox.append(wsUrl, btnCopy);
      wsSec.append(wsTitle, wsBox);
      container.appendChild(wsSec);
    }

    if (st?.last_error) {
      const errSec = document.createElement("div");
      errSec.className = "detail-section";
      const errTitle = document.createElement("h3");
      errTitle.className = "detail-section-title";
      errTitle.textContent = "最近错误（last_error）";
      const errBox = document.createElement("div");
      errBox.className = "last-error-box mono";
      errBox.textContent = st.last_error;
      errSec.append(errTitle, errBox);
      container.appendChild(errSec);
    }

    const baseSec = document.createElement("div");
    baseSec.className = "detail-section";
    const baseTitle = document.createElement("h3");
    baseTitle.className = "detail-section-title";
    baseTitle.textContent = "基础信息";
    const baseGrid = document.createElement("div");
    baseGrid.className = "kv-grid";
    addKvRow(baseGrid, "ID", p.id, true);
    addKvRow(baseGrid, "engine", p.engine || "camoucat", true);
    if ((p.engine || "camoucat") === "chrome") {
      addKvRow(baseGrid, "chrome_seed", p.chrome_seed != null ? String(p.chrome_seed) : "—", true);
      addKvRow(baseGrid, "spoof_timezone_lang", p.spoof_timezone_lang ? "true" : "false", true);
    }
    addKvRow(baseGrid, "proxy_url", p.proxy_url || "—", true);
    addKvRow(baseGrid, "headless", p.headless ? "true" : "false", true);
    addKvRow(baseGrid, "notes", p.notes ? p.notes : "—", false);

    const kUrls = document.createElement("div");
    kUrls.className = "kv-key";
    kUrls.textContent = "start_urls";
    const vUrls = document.createElement("div");
    vUrls.className = "kv-val";
    if (Array.isArray(p.start_urls) && p.start_urls.length) {
      const ul = document.createElement("ul");
      ul.className = "url-list mono";
      for (const u of p.start_urls) {
        const li = document.createElement("li");
        li.textContent = u;
        ul.appendChild(li);
      }
      vUrls.appendChild(ul);
    } else {
      vUrls.textContent = "—";
    }
    baseGrid.append(kUrls, vUrls);

    const kStorage = document.createElement("div");
    kStorage.className = "kv-key";
    kStorage.textContent = "已存 Cookie/存储";
    const vStorage = document.createElement("div");
    vStorage.className = "kv-val storage-row";
    const storageText = document.createElement("span");
    if (hasStorageState) {
      const ts = formatTimestamp(storageUpdatedAt);
      storageText.textContent = ts ? `是（${ts}）` : "是";
    } else {
      storageText.textContent = "否";
    }
    const btnClearStorage = document.createElement("button");
    btnClearStorage.type = "button";
    btnClearStorage.className = "btn btn-sm btn-danger";
    btnClearStorage.textContent = "清除存储";
    btnClearStorage.disabled = !hasStorageState;
    btnClearStorage.addEventListener("click", () =>
      handleClearStorageState(p.id, p.name, btnClearStorage)
    );
    vStorage.append(storageText, btnClearStorage);
    baseGrid.append(kStorage, vStorage);

    baseSec.append(baseTitle, baseGrid);
    container.appendChild(baseSec);

    const fpSec = document.createElement("div");
    fpSec.className = "detail-section";
    const fpTitle = document.createElement("h3");
    fpTitle.className = "detail-section-title";
    fpTitle.textContent = "指纹摘要";
    const fpGrid = document.createElement("div");
    fpGrid.className = "kv-grid";
    if (fp) {
      if (fp.engine === "chrome" || (p.engine || "camoucat") === "chrome") {
        addKvRow(fpGrid, "engine", fp.engine || "chrome", true);
        addKvRow(
          fpGrid,
          "chrome_seed",
          fp.chrome_seed != null ? String(fp.chrome_seed) : String(p.chrome_seed ?? "—"),
          true
        );
        addKvRow(
          fpGrid,
          "note",
          fp.note || "identity comes from fingerprint-chromium launch flags",
          false
        );
      } else {
        addKvRow(fpGrid, "os", fp.os || "—", true);
        addKvRow(fpGrid, "platform", fp.platform || "—", true);
        const scr = fp.screen ? `${fp.screen.width} × ${fp.screen.height}` : "—";
        addKvRow(fpGrid, "screen", scr, true);
        addKvRow(fpGrid, "user_agent", fp.user_agent || "—", true);
        addKvRow(fpGrid, "webgl_renderer", fp.webgl_renderer || "—", true);
      }
    } else {
      addKvRow(fpGrid, "状态", "暂无指纹信息", false);
    }
    fpSec.append(fpTitle, fpGrid);
    container.appendChild(fpSec);
  }

  async function copyWsUrl(ws, btn) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(ws);
      } else {
        await callApi("copy_text", { text: ws });
      }
    } catch (_) {
      try {
        await callApi("copy_text", { text: ws });
      } catch (err) {
        showError(err);
        return;
      }
    }
    const prev = btn.textContent;
    btn.textContent = "已复制";
    setTimeout(() => {
      btn.textContent = prev;
    }, 1500);
  }

  async function handleStartDaemon() {
    if (state.daemonStarting) return;
    state.daemonStarting = true;
    els.btnStartDaemon.disabled = true;
    els.btnStartDaemon.textContent = "启动中…";
    try {
      const health = await callApi("start_daemon");
      setDaemonOnline(true, health?.profiles_running ?? 0);
      await refreshAll();
    } catch (err) {
      showError(err);
    } finally {
      state.daemonStarting = false;
      els.btnStartDaemon.disabled = false;
      els.btnStartDaemon.textContent = "启动 daemon";
    }
  }

  async function handleLaunch(id) {
    if (state.pendingActions.has(id)) return;
    state.pendingActions.set(id, "launching");
    renderTable();
    try {
      await callApi("launch_profile", { id });
      await refreshAll();
      if (state.selectedId === id) {
        await selectProfile(id);
      }
    } catch (err) {
      showError(err);
      await refreshAll({ silent: true });
    } finally {
      state.pendingActions.delete(id);
      renderTable();
    }
  }

  async function handleStop(id) {
    if (state.pendingActions.has(id)) return;
    state.pendingActions.set(id, "stopping");
    renderTable();
    try {
      await callApi("stop_profile", { id });
      await refreshAll();
      if (state.selectedId === id) {
        await selectProfile(id);
      }
    } catch (err) {
      showError(err);
      await refreshAll({ silent: true });
    } finally {
      state.pendingActions.delete(id);
      renderTable();
    }
  }

  async function handleClearStorageState(id, profileName, btn) {
    const confirmed = window.confirm(
      `确定要清除配置「${profileName}」的已保存 Cookie/存储快照吗？不会关闭运行中的浏览器或清除 Chrome 原生用户目录。`
    );
    if (!confirmed) return;
    if (btn) {
      btn.disabled = true;
      btn.textContent = "清除中…";
    }
    try {
      await callApi("delete_storage_state", { id });
      await refreshAll();
      if (state.selectedId === id) {
        await selectProfile(id);
      }
    } catch (err) {
      showError(err);
      if (btn) {
        btn.disabled = false;
        btn.textContent = "清除存储";
      }
    }
  }

  async function handleDelete(profile) {
    if (state.pendingActions.has(profile.id)) return;
    const confirmed = window.confirm(`确定要删除配置「${profile.name}」吗？`);
    if (!confirmed) return;

    state.pendingActions.set(profile.id, "deleting");
    renderTable();
    try {
      await callApi("delete_profile", { id: profile.id });
      if (state.selectedId === profile.id) {
        state.selectedId = null;
        state.detailLoadingId = null;
        state.detailCache = null;
        state.fingerprintCache = null;
        state.statusCache = null;
      }
      await refreshAll();
    } catch (err) {
      showError(err);
    } finally {
      state.pendingActions.delete(profile.id);
      renderTable();
    }
  }

  function resetModalFeedback() {
    els.proxyCheckResult.className = "proxy-result hidden";
    els.proxyCheckResult.textContent = "";
    els.modalFormError.classList.add("hidden");
    els.modalFormError.textContent = "";
  }

  function openCreateModal() {
    state.modalMode = "create";
    state.editingId = null;
    els.modalTitle.textContent = "新建配置";
    els.fieldName.value = "";
    els.fieldEngine.value = "camoucat";
    els.fieldOs.value = "macos";
    els.fieldProxy.value = "";
    els.fieldHeadless.checked = false;
    els.fieldSpoofTimezoneLang.checked = false;
    els.fieldNotes.value = "";
    els.fieldStartUrls.value = "";
    resetModalFeedback();
    els.modalBackdrop.classList.remove("hidden");
    els.fieldName.focus();
  }

  async function openEditModal(id) {
    resetModalFeedback();
    try {
      const profile = await callApi("get_profile", { id });
      state.modalMode = "edit";
      state.editingId = id;
      els.modalTitle.textContent = `编辑配置 · ${profile.name}`;
      els.fieldName.value = profile.name || "";
      els.fieldEngine.value = profile.engine || "camoucat";
      els.fieldOs.value = profile.os || "macos";
      els.fieldProxy.value = profile.proxy_url || "";
      els.fieldHeadless.checked = Boolean(profile.headless);
      els.fieldSpoofTimezoneLang.checked = Boolean(profile.spoof_timezone_lang);
      els.fieldNotes.value = profile.notes || "";
      els.fieldStartUrls.value = Array.isArray(profile.start_urls)
        ? profile.start_urls.join("\n")
        : "";
      els.modalBackdrop.classList.remove("hidden");
      els.fieldName.focus();
    } catch (err) {
      showError(err);
    }
  }

  function closeModal() {
    state.modalMode = null;
    state.editingId = null;
    els.modalBackdrop.classList.add("hidden");
  }

  async function handleCheckProxy() {
    const proxyUrl = els.fieldProxy.value.trim();
    if (!proxyUrl) {
      els.proxyCheckResult.className = "proxy-result err";
      els.proxyCheckResult.textContent = "请先输入代理 URL";
      return;
    }

    els.btnCheckProxy.disabled = true;
    els.proxyCheckResult.className = "proxy-result";
    els.proxyCheckResult.textContent = "检测代理中…";

    try {
      const res = await callApi("check_proxy", { proxyUrl });
      if (res?.ok) {
        const loc = [res.country, res.city].filter(Boolean).join("/") || "—";
        const tz = res.timezone || "—";
        const ip = res.exit_ip || "—";
        const latency = res.latency_ms ?? "-";
        els.proxyCheckResult.className = "proxy-result ok";
        els.proxyCheckResult.textContent = `${ip} · ${loc} · ${tz} · ${latency} ms`;
      } else {
        els.proxyCheckResult.className = "proxy-result err";
        els.proxyCheckResult.textContent = res?.error || "代理检测失败";
      }
    } catch (err) {
      const norm = normalizeError(err);
      els.proxyCheckResult.className = "proxy-result err";
      els.proxyCheckResult.textContent = norm.message;
      showError(norm);
    } finally {
      els.btnCheckProxy.disabled = false;
    }
  }

  async function handleSaveForm(ev) {
    ev.preventDefault();
    els.modalFormError.classList.add("hidden");

    const name = els.fieldName.value.trim();
    if (!name) {
      els.modalFormError.textContent = "名称不能为空";
      els.modalFormError.classList.remove("hidden");
      return;
    }

    const engine = els.fieldEngine.value;
    const os = els.fieldOs.value;
    const proxyUrl = els.fieldProxy.value.trim();
    const headless = els.fieldHeadless.checked;
    const spoofTimezoneLang = els.fieldSpoofTimezoneLang.checked;
    const notes = els.fieldNotes.value;
    const startUrls = els.fieldStartUrls.value
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);

    els.btnModalSave.disabled = true;
    els.btnModalSave.textContent = "保存中…";

    try {
      let saved;
      if (state.modalMode === "edit" && state.editingId) {
        const payload = {
          name,
          engine,
          os,
          headless,
          spoof_timezone_lang: spoofTimezoneLang,
          notes,
          start_urls: startUrls,
        };
        if (proxyUrl) {
          payload.proxy_url = proxyUrl;
        } else {
          payload.clear_proxy = true;
        }
        saved = await callApi("patch_profile", { id: state.editingId, payload });
      } else {
        const payload = {
          name,
          engine,
          os,
          proxy_url: proxyUrl || null,
          headless,
          spoof_timezone_lang: spoofTimezoneLang,
          notes,
          start_urls: startUrls,
        };
        saved = await callApi("create_profile", { payload });
      }

      closeModal();
      await refreshAll();
      if (saved?.id) {
        await selectProfile(saved.id);
      }
    } catch (err) {
      const norm = normalizeError(err);
      els.modalFormError.textContent = norm.message;
      els.modalFormError.classList.remove("hidden");
      showError(norm);
    } finally {
      els.btnModalSave.disabled = false;
      els.btnModalSave.textContent = "保存";
    }
  }

  function bindEvents() {
    els.btnCloseError.addEventListener("click", hideError);
    els.btnStartDaemon.addEventListener("click", handleStartDaemon);
    els.btnNew.addEventListener("click", openCreateModal);
    els.btnRefresh.addEventListener("click", () => refreshAll());
    els.btnModalClose.addEventListener("click", closeModal);
    els.btnModalCancel.addEventListener("click", closeModal);
    els.btnCheckProxy.addEventListener("click", handleCheckProxy);
    els.profileForm.addEventListener("submit", handleSaveForm);
    els.modalBackdrop.addEventListener("click", (ev) => {
      if (ev.target === els.modalBackdrop) {
        closeModal();
      }
    });
    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && state.modalMode) {
        closeModal();
      }
    });
  }

  function init() {
    bindEvents();
    refreshAll();
    state.pollTimer = setInterval(() => {
      refreshAll({ silent: true });
    }, 2000);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
