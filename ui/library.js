/* ================= 飞牛音乐 · 曲库增强（1-6 项） =================
   1 数据库曲库：启动读 SQLite，扫描后入库，不再每次全量重建
   2 歌单：新建 / 改名 / 删除 / 加歌 / 移歌，侧栏可点选
   3 标签编辑：歌名 / 歌手 / 专辑手动修改后标记「已手改」，重扫不覆盖
   4 整理归档：按歌手 / 专辑预览并移动本地文件到对应子文件夹
   5 去重清理：按歌名+歌手识别重复，保留最大文件，其余移出曲库
   6 全屏播放页：大封面 + 逐行歌词 + 进度控制
   本文件不修改既有渲染逻辑，只做增强挂载。
================================================================ */
(function () {
  'use strict';
  if (window.__fnmLib) return;
  window.__fnmLib = true;
  if (typeof state === 'undefined' || typeof audio === 'undefined') return;

  const q = (s, r) => (r || document).querySelector(s);
  const qa = (s, r) => Array.prototype.slice.call((r || document).querySelectorAll(s));
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const esc = (s) => String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const say = (m, t) => { try { toast(m, t || 2200); } catch (e) { /* ignore */ } };

  const SVG = {
    plus: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>',
    heartOff: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M20.4 5.6a5 5 0 0 0-7.1 0L12 6.9l-1.3-1.3a5 5 0 1 0-7.1 7.1l8.4 8.4 8.4-8.4a5 5 0 0 0 0-7.1z"/><path d="M3.5 20.5l17-17"/></svg>',
    pen: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 20h4l9.5-9.5a2.1 2.1 0 0 0-3-3L5 17v3z"/></svg>',
    full: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9V4h5M20 15v5h-5M15 4h5v5M9 20H4v-5"/></svg>'
  };

  const lib = {
    playlists: [],
    dupes: [],
    plId: null,
    currentList: [],
    page: 1,
    pageSize: 50,
    _listRef: null,
    orgRoot: '',
    orgBy: 'artist',
    ready: false,
    fs: { songId: '', lines: [], timed: false, active: -1, open: false, seq: 0 }
  };
  window.fnmLib = lib;
  lib.reload = () => loadLibrary();

  const shortPath = (p) => {
    const s = String(p || '').replace(/\\/g, '/');
    const parts = s.split('/');
    return parts.length > 2 ? '…/' + parts.slice(-2).join('/') : s;
  };

  /* ============================ 通用弹窗 ============================ */
  let moveCtxHandler = null;

  function modal(opts) {
    const mask = document.createElement('div');
    mask.className = 'lib-mask';
    const box = document.createElement('div');
    box.className = 'lib-modal' + (opts.wide ? ' wide' : '');
    const head = document.createElement('div');
    head.className = 'lib-modal-head';
    head.innerHTML = '<span>' + esc(opts.title || '') + '</span>';
    const closeBtn = document.createElement('button');
    closeBtn.className = 'lib-close';
    closeBtn.textContent = '×';
    head.appendChild(closeBtn);
    const body = document.createElement('div');
    body.className = 'lib-modal-body';
    if (typeof opts.body === 'string') body.innerHTML = opts.body;
    else if (opts.body) body.appendChild(opts.body);
    box.appendChild(head);
    box.appendChild(body);

    const api = { close: null, el: box };
    if (opts.okText !== false) {
      const foot = document.createElement('div');
      foot.className = 'lib-modal-foot';
      if (opts.cancelText !== false) {
        const cancel = document.createElement('button');
        cancel.className = 'lib-btn';
        cancel.textContent = opts.cancelText || '取消';
        cancel.addEventListener('click', () => api.close());
        foot.appendChild(cancel);
      }
      const ok = document.createElement('button');
      ok.className = 'lib-btn primary';
      ok.textContent = opts.okText || '确定';
      ok.addEventListener('click', async () => {
        if (!opts.onOk) { api.close(); return; }
        ok.disabled = true;
        let keepOpen = false;
        try { keepOpen = (await opts.onOk()) === false; } catch (e) { keepOpen = true; }
        ok.disabled = false;
        if (!keepOpen) api.close();
      });
      foot.appendChild(ok);
      box.appendChild(foot);
    }

    api.close = () => {
      if (mask.parentNode) mask.parentNode.removeChild(mask);
      document.removeEventListener('keydown', onKey, true);
      if (moveCtxHandler) { document.removeEventListener('mousedown', moveCtxHandler, true); moveCtxHandler = null; }
    };
    const onKey = (e) => {
      if (e.key === 'Escape') { e.stopPropagation(); api.close(); }
    };
    closeBtn.addEventListener('click', () => api.close());
    mask.addEventListener('mousedown', (e) => { if (e.target === mask && !opts.sticky) api.close(); });
    document.addEventListener('keydown', onKey, true);
    mask.appendChild(box);
    document.body.appendChild(mask);
    return api;
  }

  function inputDialog(title, label, value, placeholder) {
    return new Promise((resolve) => {
      const wrap = document.createElement('div');
      wrap.className = 'lib-field';
      wrap.innerHTML = '<label>' + esc(label) + '</label><input type="text" />';
      const inp = q('input', wrap);
      inp.value = value || '';
      if (placeholder) inp.placeholder = placeholder;
      let done = false;
      const m = modal({
        title,
        body: wrap,
        okText: '创建',
        onOk: () => { done = true; resolve(inp.value.trim() || null); return true; },
        onCancel: null
      });
      const origClose = m.close;
      m.close = () => { if (!done) resolve(null); origClose(); };
      inp.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') { e.preventDefault(); done = true; resolve(inp.value.trim() || null); origClose(); }
      });
      setTimeout(() => inp.focus(), 40);
    });
  }

  function confirmDialog(title, text, okText) {
    return new Promise((resolve) => {
      let picked = false;
      const m = modal({
        title,
        body: '<div class="lib-hint">' + esc(text) + '</div>',
        okText: okText || '确定',
        onOk: () => { picked = true; resolve(true); return true; }
      });
      const origClose = m.close;
      m.close = () => { if (!picked) resolve(false); origClose(); };
    });
  }

  function closeCtx() {
    qa('.ctx-menu').forEach((el) => el.parentNode && el.parentNode.removeChild(el));
    if (moveCtxHandler) { document.removeEventListener('mousedown', moveCtxHandler, true); moveCtxHandler = null; }
  }

  /* ============================ 1 曲库数据层 ============================ */
  // 「最近播放」的唯一来源是服务端同步下来的 play_history 表；
  // 本地刚播放但还没同步上去的，用 state.recent 里的顺序顶在前面。
  async function refreshRecentFromDb() {
    if (!window.api || !window.api.libRecent) return;
    try {
      const r = await window.api.libRecent(80);
      if (!r || !r.ok) return;
      const ids = (r.songs || []).map((x) => x.id).filter(Boolean);
      // 服务端有记录就以它为准；本地刚播过、服务端还没收到的最多补 3 条在最前，避免陈旧记录一直霸榜
      const inDb = new Set(ids);
      const localOnly = (state.recent || []).filter((id) => id && !inDb.has(id)).slice(0, 3);
      const seen = new Set();
      const merged = [];
      for (const id of [...localOnly, ...ids]) {
        if (!id || seen.has(id)) continue;
        seen.add(id);
        merged.push(id);
      }
      state.recent = merged.slice(0, 100);
      if (state.view === 'home' && typeof renderRecent === 'function') { try { renderRecent(); } catch (e) {} }
    } catch (e) { /* ignore */ }
  }
  window.refreshRecentFromDb = refreshRecentFromDb;

  // 界面偏好：服务端一份为准。启动/登录后拉一次，改动后推一次。
  // at 只增不减，避免旧机器的设置把新机器的覆盖回去。
  const PREF_KEYS = ['theme', 'themeLight', 'lyricColor', 'lyricOnline', 'gapless', 'noRepeatHours'];
  // 桌面歌词样式在本机是 cfg.ui.dlyric，云端字段叫 dlyricStyle。
  // 以前两边各写各的（前端读一个永远为空的 cfg.ui.dlyricStyle），
  // 结果就是「设置好—同步了—重开又复原」。
  const DLYRIC_STYLE_KEYS = ['fontSize', 'highlight', 'bgAlpha', 'karaoke', 'top', 'lock'];
  let prefPushTimer = null;

  function dlyricStyleOf(ui) {
    const d = (ui && ui.dlyric) || {};
    const out = {};
    for (const k of DLYRIC_STYLE_KEYS) if (d[k] !== undefined && d[k] !== null) out[k] = d[k];
    return out;
  }

  function prefPayload() {
    const ui = (state.cfg && state.cfg.ui) || {};
    const out = {};
    for (const k of PREF_KEYS) if (ui[k] !== undefined) out[k] = ui[k];
    const ds = dlyricStyleOf(ui);
    if (Object.keys(ds).length) out.dlyricStyle = ds;
    return out;
  }

  // 本机这份设置的时间戳：uiAt 是渲染层写的，老数据里是 at
  const localPrefAt = (ui) => Number(ui.uiAt || ui.at || 0);

  async function cloudPrefsPull() {
    if (!window.api || !window.api.cloudPrefsGet) return;
    try {
      const r = await window.api.cloudPrefsGet();
      if (!r || !r.ok) return;
      const remote = r.prefs || {};
      const rAt = Number(r.at || 0);
      const ui = (state.cfg && state.cfg.ui) || {};
      const lAt = localPrefAt(ui);
      if (!rAt) {
        // 服务端还没有偏好，把本机这份当第一版推上去
        if (Object.keys(prefPayload()).length) {
          const at = Date.now();
          await window.api.cloudPrefsPut(prefPayload(), at);
          state.cfg.ui = Object.assign({}, ui, { uiAt: at, at });
          try { await window.api.cfgSave(state.cfg); } catch (e) {}
        }
        return;
      }
      const patch = {};
      for (const k of PREF_KEYS) {
        if (remote[k] !== undefined && JSON.stringify(remote[k]) !== JSON.stringify(ui[k])) patch[k] = remote[k];
      }
      const remoteStyle = (remote.dlyricStyle && typeof remote.dlyricStyle === 'object') ? remote.dlyricStyle : null;
      const localStyle = dlyricStyleOf(ui);
      // 本机样式缺项（配置文件损坏/换机器/老数据只剩了坐标）→ 服务端那份用来补，
      // 这一步不看时间戳，否则「重开还是默认值」这个毛病永远好不了。
      const styleMissing = DLYRIC_STYLE_KEYS.some((k) => localStyle[k] === undefined);
      const styleForce = !!remoteStyle && styleMissing && DLYRIC_STYLE_KEYS.some((k) => remoteStyle[k] !== undefined);
      const styleDiff = !!remoteStyle && DLYRIC_STYLE_KEYS.some((k) => remoteStyle[k] !== undefined && JSON.stringify(remoteStyle[k]) !== JSON.stringify(localStyle[k]));
      if (rAt <= lAt && !styleForce) return;
      if (styleDiff || styleForce) patch.dlyricStyle = remoteStyle;
      const plain = Object.assign({}, patch);
      delete plain.dlyricStyle;
      if (Object.keys(plain).length || rAt > lAt) {
        state.cfg.ui = Object.assign({}, ui, plain, { uiAt: Math.max(rAt, lAt), at: Math.max(rAt, lAt) });
        try { await window.api.cfgSave(state.cfg); } catch (e) {}
      }
      try {
        const A = window.FNM && window.FNM.appearance;
        if (A) {
          if (patch.theme) A.ui.theme = patch.theme;
          if (patch.themeLight) A.ui.themeLight = patch.themeLight;
          if (patch.lyricColor) A.ui.lyricColor = patch.lyricColor;
          try { A.applyTheme(A.ui.theme || 'green'); } catch (e) {}
          try { if (A.applyLyricColor) A.applyLyricColor(A.ui.lyricColor || 'theme'); } catch (e) {}
        }
      } catch (e) { /* ignore */ }
      if (patch.dlyricStyle && typeof patch.dlyricStyle === 'object') {
        // dlyric_set 会把样式合并进 cfg.ui.dlyric 并推给歌词窗口，随后重新读一次配置保持内存一致
        try {
          await window.api.dlyricSet(patch.dlyricStyle);
          state.cfg = await window.api.getConfig();
        } catch (e) { /* ignore */ }
      }
    } catch (e) { /* ignore */ }
  }
  window.cloudPrefsPull = cloudPrefsPull;

  // 设置页改完调这个：稍等一下合并多次改动，再推服务端
  window.cloudPrefsPush = function () {
    if (!window.api || !window.api.cloudPrefsPut) return;
    clearTimeout(prefPushTimer);
    prefPushTimer = setTimeout(async () => {
      try {
        const at = Date.now();
        state.cfg.ui = Object.assign({}, state.cfg.ui || {}, { uiAt: at, at });
        const r = await window.api.cloudPrefsPut(prefPayload(), at);
        if (r && r.ok) { try { await window.api.cfgSave(state.cfg); } catch (e) {} }
      } catch (e) { /* ignore */ }
    }, 700);
  };

  async function loadLibrary() {
    let got = false;
    try {
      const r = await window.api.libAll();
      if (r && r.ok) { state.songs = r.songs || []; got = true; }
    } catch (e) { got = false; }
    try {
      const f = await window.api.favIds();
      if (f && f.ok) state.fav = new Set(f.ids || []);
    } catch (e) { /* ignore */ }
    await reloadPlaylists();
    try { updateBadges(); } catch (e) { /* ignore */ }
    lib.ready = true;
    // 跨端同步：首次进来拉一次服务端（收藏/歌单/次数/最近），之后每 3 分钟对齐一次
    if (window.api && window.api.cloudSyncState) {
      if (!lib._cloudBoot) {
        lib._cloudBoot = true;
        window.api.cloudSyncState().then((r) => {
          if (r && r.ok) setTimeout(() => { loadLibrary(); }, 300);
        }).catch(() => {});
        setInterval(() => {
          window.api.cloudSyncState().then((r) => { if (r && r.ok) loadLibrary(); }).catch(() => {});
        }, 180000);
      }
    }
    // 拉完云端再回填「最近播放」（play_history 是服务端同步下来的那份）
    await refreshRecentFromDb();
    try {
      if (state.view === 'playlist' && lib.plId != null) await openPlaylist(lib.plId, true);
      else if (state.view !== 'settings') setView(state.view);
      else paintStats();
    } catch (e) { /* ignore */ }
    return got;
  }

  window.refreshAll = async function () {
    if (state.scanning) { say('正在扫描中，请稍候'); return; }
    const servers = (state.cfg && state.cfg.servers) || [];
    const folders = (state.cfg && state.cfg.folders) || [];
    // 新架构：曲库的唯一来源是服务端，本机不再需要有 WebDAV/文件夹音源
    if (!servers.length && !folders.length) {
      const cloud = (state.cfg && state.cfg.cloud) || {};
      if (!cloud.token) {
        say('还没登录服务端，先去「设置」里登录');
        setView('settings');
        return;
      }
      state.scanning = true;
      const btn0 = q('#btnRefresh');
      if (btn0) btn0.textContent = '…';
      try {
        say('正在从服务端拉取曲库…', 8000);
        const r = await window.api.cloudSyncLibrary();
        if (r && r.ok) {
          await loadLibrary();
          say('已从服务端同步 ' + (r.count || state.songs.length) + ' 首', 3000);
        } else {
          say((r && r.message) || '同步失败', 3500);
        }
      } catch (e) {
        say('同步出错：' + ((e && e.message) || e), 3200);
      } finally {
        state.scanning = false;
        if (btn0) btn0.textContent = '⟳';
      }
      return;
    }
    state.scanning = true;
    const btn = q('#btnRefresh');
    if (btn) btn.textContent = '…';
    let msg = '';
    try {
      for (const sv of servers) {
        say('正在扫描 ' + (sv.name || '飞牛云') + '…', 8000);
        const r = await window.api.scanServer(sv.id);
        if (r && r.ok) {
          const s = await window.api.libSyncSource(sv.id, r.songs || []);
          if (s && s.ok) msg = s.message || '';
        } else if (r) say(r.message || '扫描失败', 3500);
      }
      for (const dir of folders) {
        say('正在扫描本地文件夹…', 8000);
        const r = await window.api.scanFolder(dir);
        if (r && r.ok) {
          const s = await window.api.libSyncFolder(dir, r.songs || []);
          if (s && s.ok) msg = s.message || msg;
        } else if (r) say(r.message || '扫描失败', 3500);
      }
      await loadLibrary();
      say(msg || ('扫描完成，曲库共 ' + state.songs.length + ' 首'), 3000);
    } catch (e) {
      say('扫描出错：' + ((e && e.message) || e), 3200);
    } finally {
      state.scanning = false;
      if (btn) btn.textContent = '⟳';
    }
  };

  /* ============================ 列表渲染增强 ============================ */
  // 注意：这个函数会覆盖 renderer.js 里的同名实现（本文件后加载），
  // 所以列表的虚拟化必须写在**这里**，写在 renderer.js 里等于没写。
  const LIB_ROW_H = 58;
  // 空态文案按当前页面说话：以前所有页面都提示「请先添加音源」，
  // 本地音乐明明是「曲库里没有本地文件」，却让人以为音源没配好
  function emptyHint() {
    const v = (state && state.view) || '';
    const total = (state && state.songs && state.songs.length) || 0;
    const cloudN = (state && state.songs) ? state.songs.filter((s) => s.source === 'webdav').length : 0;
    const localN = total - cloudN;
    if (v === 'local') {
      if (!total) return '还没有曲库。点本页上方的「选择音乐文件夹」挑一个装歌的文件夹，或到「设置」里连接飞牛云音源。';
      if (!localN) return '「本地音乐」只显示本地文件夹导入的歌。当前曲库 ' + total +
        ' 首全部在飞牛云，到「飞牛云」或「全部歌曲」里就能看到；想加本地歌就点上方「选择文件夹」。';
      return '「本地音乐」只显示本地文件夹导入的歌。当前曲库 ' + total +
        ' 首里有 ' + localN + ' 首本地文件、' + cloudN + ' 首在飞牛云，可到「飞牛云」或「全部歌曲」里查看。';
    }
    if (v === 'cloud') {
      return total ? '还没扫描到飞牛云上的歌，到「设置」点一下「重新扫描」。'
        : '还没有连接飞牛云音源，去「设置」里填 WebDAV 地址、用户名和密码。';
    }
    if (v === 'favorite') return '还没有收藏的歌：在列表里点歌曲右侧的心形按钮收藏。';
    if (v === 'recent') return '还没有播放记录，随便放一首就会出现在这里。';
    if (v === 'rank') return '还没有听歌统计：单曲播放满 20 秒才计 1 次。';
    if (v === 'search') return '没有匹配的歌曲，换个关键词试试。';
    return '暂无歌曲，请先在「设置」里添加飞牛云音源或本地文件夹';
  }

  window.renderSongList = function (list, container) {
    const data = list || (typeof getFiltered === 'function' ? getFiltered() : state.songs) || [];
    const box = container || q('#songList');
    if (!box) return;
    lib.currentList = data;
    // 上一份虚拟列表的滚动监听要拆掉，否则越攒越多
    if (box.__vl) {
      try { box.__vl.destroy(); } catch (e) { /* ignore */ }
      box.__vl = null;
    }
    box.innerHTML = '';
    box.style.position = '';
    box.style.height = '';
    box.style.display = '';
    box.onclick = null;
    box.oncontextmenu = null;
    if (!data.length) {
      // 空列表必须把上一页留下的分页条一起清掉，否则会出现「共 0 首」却又写着「第 1–50 首 · 共 95 首」
      const hostE = box.parentElement;
      if (hostE) hostE.querySelectorAll('.pg-bar').forEach((n) => n.remove());
      lib.page = 1;
      box.innerHTML = '<div class="empty">' + esc(emptyHint()) + '</div>';
      return;
    }

    // 「我喜欢」列表里每行直接给一个取消喜欢，不用再右键翻菜单
    const inFavList = !!(window.FNM && window.FNM.ctx && window.FNM.ctx.state && window.FNM.ctx.state.view === 'favorite');
    const rowHtml = (song, i) =>
      '<div class="s-art"><span>♪</span></div>' +
      '<div class="s-idx">' + String(i + 1).padStart(2, '0') + '</div>' +
      '<div class="s-main"><div class="s-title">' + esc(song.title) + '</div>' +
      '<div class="s-sub">' + esc(song.artist) + (song.size ? ' · ' + fmtSize(song.size) : '') +
      (song.manual ? ' · 已手改' : '') + '</div></div>' +
      '<div class="s-album">' + esc(song.album || '-') + '</div>' +
      '<div class="s-tag ' + (song.source === 'webdav' ? 'cloud' : 'local') + '">' +
      (song.source === 'webdav' ? '飞牛云' : '本地') + '</div>' +
      '<div class="s-dur">' + (song.ext ? String(song.ext).replace('.', '').toUpperCase() : '') +
      '<div class="s-ops">' +
      (inFavList ? '<button class="row-act fav-off" data-act="unfav" title="取消喜欢">' + SVG.heartOff + '</button>' : '') +
      '<button class="row-act" data-act="add" title="加入歌单">' + SVG.plus + '</button>' +
      '<button class="row-act" data-act="tag" title="编辑标签">' + SVG.pen + '</button>' +
      '</div></div>';

    const isPlaying = (song) => {
      const cur = state.queue[state.idx];
      return !!(cur && cur.id === song.id);
    };

    // 事件委托：一个容器一份监听，807 行也只挂两个，不再逐行绑四个
    box.onclick = (e) => {
      const row = e.target.closest ? e.target.closest('.song-row') : null;
      if (!row) return;
      const i = Number(row.dataset.index);
      const song = data[i];
      if (!song) return;
      const act = e.target.closest ? e.target.closest('.row-act') : null;
      if (act) {
        e.stopPropagation();
        if (act.dataset.act === 'add') openSongPicker(song);
        else if (act.dataset.act === 'unfav') {
          const G2 = window.FNM.ctx || {};
          if (G2.toggleFavSong) G2.toggleFavSong(song);
        } else openTagEditor(song);
        return;
      }
      playAt(i, data);
    };
    box.oncontextmenu = (e) => {
      const row = e.target.closest ? e.target.closest('.song-row') : null;
      if (!row) return;
      e.preventDefault();
      const song = data[Number(row.dataset.index)];
      if (song) openCtxMenu(e, song);
    };

    // ---- 分页渲染：几百上千首也只画当前页，翻页即换，滚动不再卡 ----
    const ps = (lib.pageSize = pageSizeOf());
    const total = data.length;
    const pages = Math.max(1, Math.ceil(total / ps));
    if (lib._listRef !== data) {
      lib.page = 1;
      lib._listRef = data;
    }
    const page = (lib.page = Math.min(Math.max(1, lib.page || 1), pages));
    const start = (page - 1) * ps;
    const end = Math.min(total, start + ps);

    const frag = document.createDocumentFragment();
    for (let i = start; i < end; i++) {
      const song = data[i];
      if (!song) continue;
      const row = document.createElement('div');
      row.className = 'song-row' + (isPlaying(song) ? ' playing' : '');
      row.dataset.id = song.id;
      row.dataset.index = String(i);
      row.innerHTML = rowHtml(song, i);
      frag.appendChild(row);
    }
    box.appendChild(frag);
    box.__rowH = 0;
    box.__rowCount = total;
    observeListCovers(box);
    mountPager(box, data);
  };

  /* ---------------- 分页 ---------------- */
  const PAGE_KEY = 'fnm.pageSize';
  const PAGE_SIZES = [50, 100, 200];
  function pageSizeOf() {
    const v = parseInt(localStorage.getItem(PAGE_KEY) || '50', 10);
    return PAGE_SIZES.indexOf(v) >= 0 ? v : 50;
  }
  function pageNums(page, pages) {
    if (pages <= 7) {
      const a = [];
      for (let i = 1; i <= pages; i++) a.push(i);
      return a;
    }
    const out = [1];
    const left = Math.max(2, page - 2);
    const right = Math.min(pages - 1, page + 2);
    if (left > 2) out.push('...');
    for (let i = left; i <= right; i++) out.push(i);
    if (right < pages - 1) out.push('...');
    out.push(pages);
    return out;
  }
  function pagerHtml(total, ps, page, pages, start, end) {
    const nums = pageNums(page, pages);
    return (
      '<div class="pg-bar">' +
      '<div class="pg-size">每页 <select class="pg-sel">' +
      PAGE_SIZES.map((s) => '<option value="' + s + '"' + (s === ps ? ' selected' : '') + '>' + s + '</option>').join('') +
      '</select> 首</div>' +
      '<div class="pg-info">第 ' + (total ? start + 1 : 0) + '–' + end + ' 首 · 共 ' + total + ' 首</div>' +
      '<div class="pg-nav">' +
      '<button class="pg-btn" data-pg="first"' + (page <= 1 ? ' disabled' : '') + '>首页</button>' +
      '<button class="pg-btn" data-pg="prev"' + (page <= 1 ? ' disabled' : '') + '>‹ 上一页</button>' +
      nums
        .map(function (n) {
          return n === '...'
            ? '<span class="pg-dot">…</span>'
            : '<button class="pg-num' + (n === page ? ' on' : '') + '" data-pg="' + n + '">' + n + '</button>';
        })
        .join('') +
      '<button class="pg-btn" data-pg="next"' + (page >= pages ? ' disabled' : '') + '>下一页 ›</button>' +
      '<button class="pg-btn" data-pg="last"' + (page >= pages ? ' disabled' : '') + '>尾页</button>' +
      '</div></div>'
    );
  }
  function mountPager(box, data) {
    const view = q('#view-list');
    if (!view) return;
    // 只清理「这一个列表」自己的分页条，避免同一个页面里的其他列表互相踩
    const host = box.parentElement || view;
    host.querySelectorAll('.pg-bar').forEach((n) => n.remove());
    const ps = lib.pageSize;
    const total = data.length;
    const pages = Math.max(1, Math.ceil(total / ps));
    // 一页装得下的短列表（如推荐的「最近播放」8 首）不显示分页条
    if (pages <= 1) return;
    const page = lib.page || 1;
    const start = (page - 1) * ps;
    const end = Math.min(total, start + ps);
    const html = pagerHtml(total, ps, page, pages, start, end);
    box.insertAdjacentHTML('beforebegin', html);
    box.insertAdjacentHTML('afterend', html);

    const jump = function (v) {
      let p = page;
      if (v === 'first') p = 1;
      else if (v === 'prev') p = page - 1;
      else if (v === 'next') p = page + 1;
      else if (v === 'last') p = pages;
      else p = parseInt(v, 10);
      if (!p || p === page) return;
      lib.page = Math.min(Math.max(1, p), pages);
      window.renderSongList(data, box);
      const main = q('#main');
      if (main) main.scrollTop = 0;
    };

    view.querySelectorAll('.pg-bar').forEach((bar) => {
      bar.addEventListener('click', (e) => {
        const b = e.target.closest ? e.target.closest('[data-pg]') : null;
        if (!b || b.disabled) return;
        jump(b.dataset.pg);
      });
      const sel = bar.querySelector('.pg-sel');
      if (sel) {
        sel.addEventListener('change', (e) => {
          const v = parseInt(e.target.value, 10);
          localStorage.setItem(PAGE_KEY, String(v));
          lib.pageSize = v;
          lib.page = 1;
          window.renderSongList(data, box);
          const main = q('#main');
          if (main) main.scrollTop = 0;
        });
      }
    });
  }

  // 定位播放：列表现在分页渲染，目标行可能不在当前页，
  // 先按 id 在整份数据里算下标 → 换到那一页 → 再滚过去高亮。
  window.libraryLocate = function (songId) {
    const data = lib.currentList || [];
    const idx = data.findIndex((s) => s && s.id === songId);
    if (idx < 0) return false;
    const box = q('#songList');
    const main = q('#main');
    if (!box || !main) return false;
    const ps = lib.pageSize || pageSizeOf();
    const wantPage = Math.floor(idx / ps) + 1;
    if ((lib.page || 1) !== wantPage) {
      lib.page = wantPage;
      window.renderSongList(data, box);
    }
    const flash = () => {
      const row = box.querySelector('.song-row[data-id="' + String(songId).replace(/"/g, '\\"') + '"]');
      if (!row) return false;
      row.scrollIntoView({ block: 'center' });
      row.classList.add('flash');
      setTimeout(() => row.classList.remove('flash'), 1900);
      return true;
    };
    let frames = 0;
    const waitFlash = () => {
      if (flash()) return;
      if (frames++ > 40) return;
      requestAnimationFrame(waitFlash);
    };
    requestAnimationFrame(waitFlash);
    return true;
  };

  // 列表封面：只给真正滚进可视区的行加载，避免一次向 NAS 拉几百首
  let libCoverObs = null;

  function observeListCovers(box) {
    if (!('IntersectionObserver' in window)) return;
    if (libCoverObs) libCoverObs.disconnect();
    libCoverObs = new IntersectionObserver((entries) => {
      entries.forEach((en) => {
        if (!en.isIntersecting) return;
        const row = en.target;
        libCoverObs.unobserve(row);
        const song = (lib.currentList || []).find((s) => s.id === row.dataset.id);
        if (!song) return;
        paintRowCover(row, song);
      });
    }, { root: null, rootMargin: '120px', threshold: 0.01 });
    box.querySelectorAll('.song-row').forEach((r) => libCoverObs.observe(r));
  }

  async function paintRowCover(row, song) {
    const art = row.querySelector('.s-art');
    if (!art || !window.FNM || !window.FNM.coverFor) return;
    const data = await window.FNM.coverFor(song);
    if (!data) return;
    art.innerHTML = '<img src="' + data + '" alt="">';
    art.classList.add('has-art');
  }

  /* ============================ 2 歌单 ============================ */
  function ensureSideGroup() {
    if (q('#plGroup')) return;
    const sb = q('.sidebar');
    if (!sb) return;
    const g = document.createElement('div');
    g.className = 'side-group';
    g.id = 'plGroup';
    g.innerHTML = '<div class="side-title pl-head"><span>我的歌单</span>' +
      '<button class="pl-add" id="plAddBtn" title="新建歌单">＋</button></div>' +
      '<div id="plListBox"></div>';
    const footer = q('.side-footer', sb);
    if (footer && footer.parentNode === sb) sb.insertBefore(g, footer);
    else sb.appendChild(g);
    q('#plAddBtn').addEventListener('click', async (e) => {
      e.stopPropagation();
      const name = await inputDialog('新建歌单', '歌单名称', '', '例如：深夜循环');
      if (!name) return;
      const r = await window.api.plCreate(name);
      if (r && r.ok) { say('已创建「' + name + '」'); await reloadPlaylists(); }
      else say((r && r.message) || '创建失败', 2800);
    });
  }

  // 歌单有任何改动就 3 秒后推一次到服务端（防抖，避免连点刷请求）
  let cloudTimer = 0, cloudBusy = false;
  function cloudTouch() {
    if (!window.api || !window.api.cloudSyncState) return;
    clearTimeout(cloudTimer);
    cloudTimer = setTimeout(() => {
      if (cloudBusy) return;
      cloudBusy = true;
      window.api.cloudSyncState().finally(() => { cloudBusy = false; });
    }, 3000);
  }

  async function reloadPlaylists() {
    try {
      const r = await window.api.plList();
      lib.playlists = (r && r.ok) ? (r.playlists || []) : [];
    } catch (e) { lib.playlists = []; }
    renderPlaylistSidebar();
    cloudTouch();
  }

  function renderPlaylistSidebar() {
    ensureSideGroup();
    const box = q('#plListBox');
    if (!box) return;
    box.innerHTML = '';
    if (!lib.playlists.length) {
      box.innerHTML = '<div class="pl-empty">点右上角 ＋ 新建歌单</div>';
      return;
    }
    lib.playlists.forEach((p) => {
      const el = document.createElement('div');
      el.className = 'side-item';
      el.dataset.view = 'playlist';
      el.dataset.plid = String(p.id);
      if (state.view === 'playlist' && lib.plId === p.id) el.classList.add('active');
      el.innerHTML = '<span class="si-ico pl-ico">♬</span><span>' + esc(p.name) + '</span>' +
        '<span class="si-badge">' + (p.count || 0) + '</span>';
      el.addEventListener('click', () => openPlaylist(p.id));
      el.addEventListener('contextmenu', (e) => { e.preventDefault(); openPlaylistCtx(e, p); });
      box.appendChild(el);
    });
  }

  async function fetchPlaylistSongs(id) {
    try {
      const r = await window.api.plSongs(id);
      return (r && r.ok) ? (r.songs || []) : [];
    } catch (e) { return []; }
  }

  async function openPlaylist(id, quiet) {
    if (id == null) return;
    lib.plId = id;
    state.view = 'playlist';
    const list = await fetchPlaylistSongs(id);
    lib.currentList = list;
    const viewList = q('#view-list');
    // 统一隐藏所有其它视图（含 7-12 新增的 podcast/radio/online/mood）
    ['home', 'settings', 'podcast', 'radio', 'online', 'mood'].forEach(function (v) {
      const el = q('#view-' + v);
      if (el) el.classList.add('hidden');
    });
    if (viewList) viewList.classList.remove('hidden');
    const p = lib.playlists.find((x) => String(x.id) === String(id));
    if (q('#listTitle')) q('#listTitle').textContent = p ? p.name : '歌单';
    if (q('#listMeta')) q('#listMeta').textContent = '共 ' + list.length + ' 首';
    window.renderSongList(list, q('#songList'));
    qa('.side-item').forEach((el) => el.classList.toggle('active', el.dataset.plid === String(id)));
    if (!quiet) renderPlaylistSidebar();
  }

  function openPlaylistCtx(e, p) {
    closeCtx();
    const menu = document.createElement('div');
    menu.className = 'ctx-menu';
    const add = (label, fn, danger) => {
      const it = document.createElement('div');
      it.className = 'ctx-item' + (danger ? ' danger' : '');
      it.textContent = label;
      it.addEventListener('click', () => { closeCtx(); fn(); });
      menu.appendChild(it);
    };
    add('播放这个歌单', () => { openPlaylist(p.id).then(() => { if (lib.currentList.length) playAt(0, lib.currentList); }); });
    add('重命名…', async () => {
      const name = await inputDialog('重命名歌单', '新名称', p.name);
      if (!name) return;
      const r = await window.api.plRename(p.id, name);
      if (r && r.ok) { say('已重命名'); await reloadPlaylists(); }
      else say((r && r.message) || '重命名失败', 2600);
    });
    add('删除歌单', async () => {
      const ok = await confirmDialog('删除歌单', '将删除歌单「' + p.name + '」，歌曲本身不会从曲库移除。', '删除');
      if (!ok) return;
      const r = await window.api.plDelete(p.id);
      if (r && r.ok) {
        say('已删除歌单');
        if (lib.plId === p.id) { lib.plId = null; state.view = 'home'; setView('home'); }
        await reloadPlaylists();
      } else say((r && r.message) || '删除失败', 2600);
    }, true);
    document.body.appendChild(menu);
    placeMenu(menu, e.clientX, e.clientY);
  }

  function openSongPicker(song) {
    const box = document.createElement('div');
    box.className = 'pl-pick';
    const paint = () => {
      box.innerHTML = '';
      if (!lib.playlists.length) {
        box.innerHTML = '<div class="lib-empty-tip">还没有歌单，点下面的「新建歌单…」建一个</div>';
        return;
      }
      lib.playlists.forEach((p) => {
        const row = document.createElement('div');
        row.className = 'pl-pick-row';
        row.title = '点击加入「' + p.name + '」';
        row.innerHTML = '<span class="nm">' + esc(p.name) + '</span>' +
          '<span class="cnt">' + (p.count || 0) + ' 首</span>' +
          '<span class="add">加入</span>';
        row.addEventListener('click', async () => {
          const r = await window.api.plAdd(p.id, song.id);
          if (r && r.ok) { say('已加入「' + p.name + '」'); m.close(); await reloadPlaylists(); }
          else say((r && r.message) || '加入失败', 2600);
        });
        box.appendChild(row);
      });
    };
    paint();
    const m = modal({
      title: '加入歌单 · ' + (song.title || ''),
      body: box,
      okText: '新建歌单…',
      onOk: async () => {
        const name = await inputDialog('新建歌单', '歌单名称', '', '例如：通勤路上');
        if (!name) return false;
        const c = await window.api.plCreate(name);
        if (!c || !c.ok) { say((c && c.message) || '新建失败', 2800); return false; }
        const a = await window.api.plAdd(c.id, song.id);
        if (!a || !a.ok) { say((a && a.message) || '加入失败', 2600); return false; }
        say('已新建并加入「' + name + '」');
        await reloadPlaylists();
        m.close();
        return false;
      }
    });
    setTimeout(() => reloadPlaylists().then(paint), 0);
  }

  /* ============================ 3 标签编辑 ============================ */
  function fieldRow(label, value) {
    const d = document.createElement('div');
    d.className = 'lib-field';
    d.innerHTML = '<label>' + esc(label) + '</label><input type="text" />';
    const inp = q('input', d);
    inp.value = value == null ? '' : value;
    return { el: d, inp };
  }

  function openTagEditor(song) {
    const wrap = document.createElement('div');
    wrap.style.display = 'flex';
    wrap.style.flexDirection = 'column';
    wrap.style.gap = '10px';
    const f1 = fieldRow('歌名', song.title);
    const f2 = fieldRow('歌手', song.artist);
    const f3 = fieldRow('专辑', song.album);
    wrap.appendChild(f1.el);
    wrap.appendChild(f2.el);
    wrap.appendChild(f3.el);
    const hint = document.createElement('div');
    hint.className = 'lib-hint';
    hint.textContent = '手动修改后该曲目标记为「已手改」，重新扫描曲库不会再被文件名覆盖。清空则恢复自动识别。';
    wrap.appendChild(hint);
    const m = modal({
      title: '编辑标签',
      body: wrap,
      okText: '保存',
      onOk: async () => {
        const r = await window.api.libTagSave(song.id, f1.inp.value.trim(), f2.inp.value.trim(), f3.inp.value.trim());
        if (!r || !r.ok) { say((r && r.message) || '保存失败', 2800); return false; }
        say('标签已保存');
        await loadLibrary();
        m.close();
        return false;
      }
    });
    setTimeout(() => f1.inp.focus(), 40);
  }

  async function removeSongFlow(song) {
    const ok = await confirmDialog('从曲库移除', '将从曲库移除「' + (song.title || '') + '」，不会删除磁盘上的音频文件。', '移除');
    if (!ok) return;
    const r = await window.api.libRemove(song.id);
    if (r && r.ok) { say('已从曲库移除'); await loadLibrary(); }
    else say((r && r.message) || '移除失败', 2600);
  }

  function placeMenu(menu, x, y) {
    menu.style.left = Math.max(8, Math.min(x, window.innerWidth - menu.offsetWidth - 12)) + 'px';
    menu.style.top = Math.max(8, Math.min(y, window.innerHeight - menu.offsetHeight - 12)) + 'px';
  }

  /* ---------------- 右键菜单：歌曲 ---------------- */
  // 复制到剪贴板：桌面 WebView2 里 navigator.clipboard 偶尔不给权限，留一条 execCommand 兜底
  async function copyText(t) {
    const s = String(t == null ? '' : t);
    if (!s) return false;
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(s);
        return true;
      }
    } catch (e) { /* 走兜底 */ }
    try {
      const ta = document.createElement('textarea');
      ta.value = s;
      ta.style.position = 'fixed';
      ta.style.left = '-9999px';
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand('copy');
      ta.parentNode.removeChild(ta);
      return ok;
    } catch (e) { return false; }
  }

  // 歌曲信息：曲库里能拿到的字段全摊开，方便核对标签和文件位置
  function openSongInfo(song) {
    const rows = [];
    const put = (k, v) => {
      const s = (v == null ? '' : String(v)).trim();
      if (!s) return;
      rows.push('<div class="si-row"><span class="si-k">' + esc(k) + '</span><span class="si-v" title="' +
        esc(s) + '">' + esc(s) + '</span></div>');
    };
    const G = window.FNM.ctx;
    put('歌名', song.title);
    put('歌手', song.artist);
    put('专辑', song.album);
    put('格式', song.ext ? String(song.ext).replace('.', '').toUpperCase() : '');
    put('大小', song.size ? fmtSize(song.size) : '');
    if (song.duration > 1) put('时长', G.fmtTime(song.duration));
    if (song.size && song.duration > 1) put('码率', Math.round((song.size * 8) / song.duration / 1000) + ' kbps');
    put('来源', song.source === 'webdav' ? '飞牛云（NAS）' : '本地文件');
    put('文件名', song.fileName);
    put('所在目录', song.folder);
    put('完整路径', song.localPath || song.url);
    modal({
      title: '歌曲信息',
      body: '<div class="si-list">' + (rows.join('') || '<div class="lib-hint">这首歌没有更多信息</div>') + '</div>',
      okText: '关闭',
      cancelText: false,
    });
  }

  function openCtxMenu(e, song) {
    closeCtx();
    const G = window.FNM.ctx || {};
    const menu = document.createElement('div');
    menu.className = 'ctx-menu';
    const add = (label, fn, danger) => {
      const it = document.createElement('div');
      it.className = 'ctx-item' + (danger ? ' danger' : '');
      it.textContent = label;
      it.addEventListener('click', () => { closeCtx(); fn(); });
      menu.appendChild(it);
    };
    const sep = () => {
      const d = document.createElement('div');
      d.className = 'ctx-sep';
      menu.appendChild(d);
    };
    const head = document.createElement('div');
    head.className = 'ctx-sub';
    head.textContent = (song.title || '未知').slice(0, 22) + ' · ' + (song.artist || '未知歌手');
    menu.appendChild(head);

    // —— 播放相关 ——
    add('播放', () => {
      const idx = lib.currentList.findIndex((x) => x.id === song.id);
      if (idx >= 0) playAt(idx, lib.currentList);
      else playAt(0, [song]);
    });
    if (G.queueNext) add('下一首播放', () => G.queueNext(song));
    if (G.queueAppend) add('加入播放列表', () => G.queueAppend(song));
    sep();

    // —— 收藏 / 歌单 ——
    const faved = !!(G.state && G.state.fav && G.state.fav.has(song.id));
    if (G.toggleFavSong) add(faved ? '取消喜欢' : '收藏', () => G.toggleFavSong(song));
    add('添加到歌单…', () => openSongPicker(song));
    sep();

    // —— 关联跳转 ——
    add('查看专辑', () => {
      const a = String(song.album || '').trim();
      if (!a) {
        say('这首歌没有专辑信息，右键「编辑标签」可以补上', 3000);
        return;
      }
      if (!G.openCollection) { say('当前版本不支持查看专辑', 2400); return; }
      G.openCollection('album', a);
      const folderTail = String(song.folder || '').split('/').filter(Boolean).pop() || '';
      if (folderTail && a === folderTail) {
        say('「' + a + '」是扫描时取到的文件夹名，不是真专辑；可右键「编辑标签」补', 3600);
      }
    });
    add('查看歌手', () => {
      if (G.openCollection) G.openCollection('artist', song.artist);
      else say('当前版本不支持查看歌手', 2400);
    });
    // 本地文件能直接在资源管理器里定位；NAS 上的歌没有本地路径，退化成复制地址
    const isLocalFile = !!(song.localPath && /^[A-Za-z]:[\\/]/.test(song.localPath));
    if (isLocalFile) {
      add('在文件夹中查看', async () => {
        if (!window.api.revealPath) { say('当前版本不支持定位文件', 2400); return; }
        const r = await window.api.revealPath(song.localPath);
        if (!r || !r.ok) say((r && r.message) || '打开文件夹失败', 2600);
      });
    } else if (song.url) {
      add('复制文件地址', async () => {
        let u = song.url;
        try { u = decodeURIComponent(u); } catch (err) { /* 保留原串 */ }
        const ok = await copyText(u);
        say(ok ? '文件地址已复制' : '复制失败', 2200);
      });
    }
    add('歌曲信息', () => openSongInfo(song));
    sep();

    // —— 编辑与删除 ——
    add('编辑标签…', () => openTagEditor(song));
    add('从曲库移除', () => removeSongFlow(song), true);
    // 真正的物理删除：只对飞牛 NAS 上的文件开放，删完曲库条目也一并摘掉
    if (song.source === 'webdav' && song.url && window.FNM && window.FNM.delNasFile) {
      add('从 NAS 删除文件…', () => window.FNM.delNasFile(song), true);
    }

    document.body.appendChild(menu);
    placeMenu(menu, e.clientX, e.clientY);
    moveCtxHandler = (ev) => {
      if (!menu.contains(ev.target)) closeCtx();
    };
    setTimeout(() => document.addEventListener('mousedown', moveCtxHandler, true), 0);
  }

  /* ============================ 4 整理归档 ============================ */
  function mountSettingsBlocks() {
    const st = q('#view-settings');
    if (!st || q('#libStatsBlock')) return;

    const b1 = document.createElement('div');
    b1.className = 'setting-block';
    b1.id = 'libStatsBlock';
    b1.innerHTML = '<h3>曲库统计</h3>' +
      '<p class="hint">曲库已写入本地 SQLite（%APPDATA%\\fn-music\\library.db），启动直接读库，不再每次全量扫描。</p>' +
      '<div class="lib-stat-grid" id="libStats"></div>' +
      '<div class="lib-row" style="margin-top:10px">' +
      '<button class="lib-btn" id="btnLibReload">重载曲库</button>' +
      '<button class="lib-btn" id="btnLibRescan">全量重扫</button></div>';

    const b2 = document.createElement('div');
    b2.className = 'setting-block';
    b2.id = 'libOrganizeBlock';
    b2.innerHTML = '<h3>整理归档</h3>' +
      '<p class="hint">把本地歌曲按「歌手」或「专辑」移动到对应子文件夹。只处理本地文件，飞牛云直连曲目不动。</p>' +
      '<div class="lib-row"><select id="orgBy"><option value="artist">按歌手</option><option value="album">按专辑</option></select>' +
      '<button class="lib-btn" id="btnOrgPlan">查看分组</button>' +
      '<button class="lib-btn" id="btnOrgPick">选择根目录</button>' +
      '<button class="lib-btn primary" id="btnOrgRun">预览并执行</button></div>' +
      '<div class="lib-hint" id="orgRoot">目标根目录：未选择（默认在原文件夹内按分组建子目录）</div>' +
      '<div class="lib-list" id="orgList"></div>';

    const b3 = document.createElement('div');
    b3.className = 'setting-block';
    b3.id = 'libDupeBlock';
    b3.innerHTML = '<h3>重复歌曲清理</h3>' +
      '<p class="hint">按「歌名 + 歌手」识别重复，可保留体积最大的一首，其余从曲库移除（不删除磁盘文件）。</p>' +
      '<div class="lib-row"><button class="lib-btn" id="btnDupeScan">扫描重复</button>' +
      '<button class="lib-btn ghost" id="btnDupeClean">一键保留最大</button></div>' +
      '<div class="lib-list" id="dupeList"></div>';

    const blocks = qa('.setting-block', st);
    const anchor = blocks.length ? blocks[blocks.length - 1] : null;
    if (anchor && anchor.parentNode) {
      anchor.parentNode.insertBefore(b1, anchor);
      anchor.parentNode.insertBefore(b2, anchor);
      anchor.parentNode.insertBefore(b3, anchor);
    } else {
      st.appendChild(b1);
      st.appendChild(b2);
      st.appendChild(b3);
    }

    q('#btnLibReload').addEventListener('click', async () => { await loadLibrary(); paintStats(); say('已从数据库重载'); });
    q('#btnLibRescan').addEventListener('click', () => refreshAll());
    q('#btnOrgPlan').addEventListener('click', () => orgPlan());
    q('#btnOrgPick').addEventListener('click', () => orgPick());
    q('#btnOrgRun').addEventListener('click', () => orgRun());
    q('#btnDupeScan').addEventListener('click', () => dupeScan());
    q('#btnDupeClean').addEventListener('click', () => dupeCleanAll());
    q('#orgBy').addEventListener('change', (e) => { lib.orgBy = e.target.value; q('#orgList').innerHTML = ''; });
  }

  async function paintStats() {
    const box = q('#libStats');
    if (!box) return;
    let d = null;
    try { d = await window.api.libStats(); } catch (e) { d = null; }
    if (!d) { box.innerHTML = '<div class="lib-empty-tip">统计不可用</div>'; return; }
    const rows = [
      ['曲目总数', d.total],
      ['歌手', d.artists],
      ['专辑', d.albums],
      ['总体积', fmtSize(d.size)],
      ['本地', d.local],
      ['飞牛云', d.cloud]
    ];
    box.innerHTML = rows.map((r) => '<div class="lib-stat"><b>' + esc(r[1] == null ? 0 : r[1]) + '</b><span>' + r[0] + '</span></div>').join('');
  }

  async function orgPlan() {
    const by = (q('#orgBy') && q('#orgBy').value) || 'artist';
    const box = q('#orgList');
    if (box) box.innerHTML = '<div class="lib-empty-tip">正在统计…</div>';
    let r = null;
    try { r = await window.api.libOrganizePlan(by); } catch (e) { r = null; }
    const groups = (r && r.ok) ? (r.groups || []) : [];
    if (!box) return;
    box.innerHTML = '';
    if (!groups.length) { box.innerHTML = '<div class="lib-empty-tip">没有需要整理的本地歌曲</div>'; return; }
    groups.forEach((g) => {
      const row = document.createElement('div');
      row.className = 'lib-plan-row';
      row.innerHTML = '<span class="from">' + esc(g.name || '未分类') + '</span>' +
        '<span class="sz">' + (g.count || 0) + ' 首' + (g.size ? ' · ' + fmtSize(g.size) : '') + '</span>';
      box.appendChild(row);
    });
  }

  async function orgPick() {
    let r = null;
    try { r = await window.api.pickFolder(); } catch (e) { r = null; }
    if (!r || !r.ok || !r.dir) return;
    lib.orgRoot = r.dir;
    const el = q('#orgRoot');
    if (el) el.textContent = '目标根目录：' + r.dir;
  }

  async function orgRun() {
    const by = (q('#orgBy') && q('#orgBy').value) || 'artist';
    let preview = null;
    try { preview = await window.api.libOrganizeRun(by, lib.orgRoot || '', true); } catch (e) { preview = null; }
    if (!preview || !preview.ok) { say((preview && preview.message) || '预览失败', 2800); return; }
    const items = preview.items || [];
    if (!items.length) { say('没有需要移动的文件'); return; }

    const box = document.createElement('div');
    box.className = 'lib-list';
    items.slice(0, 300).forEach((it) => {
      const row = document.createElement('div');
      row.className = 'lib-plan-row';
      row.innerHTML = '<span class="from">' + esc(shortPath(it.from)) + '</span>' +
        '<span class="to">→ ' + esc(shortPath(it.to)) + '</span>';
      box.appendChild(row);
    });
    if (items.length > 300) {
      const more = document.createElement('div');
      more.className = 'lib-empty-tip';
      more.textContent = '仅显示前 300 项，实际将处理 ' + items.length + ' 个文件';
      box.appendChild(more);
    }
    const tip = document.createElement('div');
    tip.className = 'lib-hint';
    tip.textContent = '以上为预览，确认后才会真正移动文件。移动后曲库路径会同步更新。';
    const wrap = document.createElement('div');
    wrap.appendChild(tip);
    wrap.appendChild(box);

    const m = modal({
      title: '整理预览 · 共 ' + items.length + ' 个文件',
      body: wrap,
      okText: '确认移动',
      wide: true,
      onOk: async () => {
        let r2 = null;
        try { r2 = await window.api.libOrganizeRun(by, lib.orgRoot || '', false); } catch (e) { r2 = null; }
        if (r2 && r2.ok) {
          say('已移动 ' + (r2.moved || 0) + ' 个文件' + (r2.failed ? '，失败 ' + r2.failed : ''), 3200);
          await loadLibrary();
          orgPlan();
          m.close();
          return false;
        }
        say((r2 && r2.message) || '移动失败', 2800);
        return false;
      }
    });
  }

  /* ============================ 5 去重清理 ============================ */
  async function dupeScan() {
    const box = q('#dupeList');
    if (box) box.innerHTML = '<div class="lib-empty-tip">正在扫描…</div>';
    let r = null;
    try { r = await window.api.libDupes(300); } catch (e) { r = null; }
    lib.dupes = (r && r.ok) ? (r.groups || []) : [];
    paintDupes();
  }

  function paintDupes() {
    const box = q('#dupeList');
    if (!box) return;
    box.innerHTML = '';
    if (!lib.dupes.length) {
      box.innerHTML = '<div class="lib-empty-tip">没有发现重复歌曲</div>';
      return;
    }
    lib.dupes.forEach((g) => {
      const wrap = document.createElement('div');
      wrap.className = 'lib-dupe-group';
      const head = document.createElement('div');
      head.className = 'lib-dupe-head';
      head.innerHTML = '<span>' + esc(g.key || '') + '</span><span>' + (g.count || (g.songs || []).length) + ' 个版本</span>';
      const keep = document.createElement('button');
      keep.className = 'lib-btn';
      keep.textContent = '保留最大';
      keep.addEventListener('click', () => dupeCleanGroup(g));
      head.appendChild(keep);
      wrap.appendChild(head);
      (g.songs || []).forEach((s) => {
        const row = document.createElement('div');
        row.className = 'lib-dupe-item';
        row.innerHTML = '<span class="p" title="' + esc(s.localPath || s.url || '') + '">' +
          esc(shortPath(s.localPath || s.url || s.fileName || '')) + '</span>' +
          '<span class="sz">' + (s.size ? fmtSize(s.size) : (s.source === 'webdav' ? '云端' : '-')) + '</span>';
        const del = document.createElement('button');
        del.className = 'lib-btn danger';
        del.textContent = '移除';
        del.addEventListener('click', () => removeSongFlow(s));
        row.appendChild(del);
        wrap.appendChild(row);
      });
      box.appendChild(wrap);
    });
  }

  async function dupeCleanGroup(g) {
    const songs = (g.songs || []).slice().sort((a, b) => (b.size || 0) - (a.size || 0));
    if (songs.length < 2) return;
    const keep = songs[0];
    const drop = songs.slice(1);
    const ok = await confirmDialog(
      '清理重复',
      '保留「' + shortPath(keep.localPath || keep.url || '') + '」，其余 ' + drop.length + ' 个版本从曲库移除（不删除磁盘文件）。',
      '清理'
    );
    if (!ok) return;
    let n = 0;
    for (const s of drop) {
      try {
        const r = await window.api.libRemove(s.id);
        if (r && r.ok) n++;
      } catch (e) { /* ignore */ }
    }
    say('已清理 ' + n + ' 个重复版本');
    await loadLibrary();
    dupeScan();
  }

  async function dupeCleanAll() {
    if (!lib.dupes.length) { await dupeScan(); }
    if (!lib.dupes.length) { say('没有发现重复歌曲'); return; }
    const total = lib.dupes.reduce((n, g) => n + Math.max(0, (g.songs || []).length - 1), 0);
    const ok = await confirmDialog(
      '一键清理重复',
      '共 ' + lib.dupes.length + ' 组重复，将保留每组体积最大的一首，移除其余 ' + total + ' 个版本（不删除磁盘文件）。',
      '开始清理'
    );
    if (!ok) return;
    let n = 0;
    for (const g of lib.dupes) {
      const songs = (g.songs || []).slice().sort((a, b) => (b.size || 0) - (a.size || 0));
      for (const s of songs.slice(1)) {
        try {
          const r = await window.api.libRemove(s.id);
          if (r && r.ok) n++;
        } catch (e) { /* ignore */ }
      }
    }
    say('已清理 ' + n + ' 个重复版本', 3000);
    await loadLibrary();
    dupeScan();
  }

  /* ============================ 6 全屏播放页 ============================ */
  function buildFullscreen() {
    if (q('#fsView')) return;
    const v = document.createElement('div');
    v.className = 'fs-view hidden';
    v.id = 'fsView';
    v.innerHTML =
      '<div class="fs-head"><div class="fs-head-title">正在播放</div>' +
      '<button class="fs-close" id="fsClose" title="退出全屏（Esc）">×</button></div>' +
      '<div class="fs-main">' +
      '<div class="fs-left">' +
      '<div class="fs-cover" id="fsCover"><span class="note">♪</span></div>' +
      '<div class="fs-meta"><div class="fs-title" id="fsTitle">未在播放</div>' +
      '<div class="fs-artist" id="fsArtist">选择一首歌曲开始</div></div>' +
      '</div>' +
      '<div class="fs-right"><div class="fs-lyric" id="fsLyric">' +
      '<div class="fs-line-empty">暂无歌词</div></div></div>' +
      '</div>' +
      '<div class="fs-bar">' +
      '<div class="fs-progress-row"><span id="fsCur">00:00</span>' +
      '<div class="fs-progress" id="fsProgress"><div class="fs-progress-fill" id="fsFill"></div></div>' +
      '<span id="fsTotal">00:00</span></div>' +
      '<div class="fs-ctrls">' +
      '<button class="fs-ctrl" id="fsPrev" title="上一首">' + ICON.prev + '</button>' +
      '<button class="fs-ctrl play" id="fsPlay" title="播放/暂停">' + ICON.play + '</button>' +
      '<button class="fs-ctrl" id="fsNext" title="下一首">' + ICON.next + '</button>' +
      '</div>' +
      '<div class="fs-off" id="fsOff">' +
      '<span class="fs-off-lab">歌词</span>' +
      '<button class="fs-off-btn" id="fsOffMinus" title="歌词延后 0.5 秒（快捷键 [）">−</button>' +
      '<button class="fs-off-val" id="fsOffVal" title="点一下回到同步">同步</button>' +
      '<button class="fs-off-btn" id="fsOffPlus" title="歌词提前 0.5 秒（快捷键 ]）">+</button>' +
      '</div>' +
      '<div class="fs-fallback" id="fsTip"></div>' +
      '</div>';
    document.body.appendChild(v);

    q('#fsClose').addEventListener('click', () => closeFs());
    q('#fsPrev').addEventListener('click', () => prevSong());
    q('#fsNext').addEventListener('click', () => nextSong(false));
    q('#fsPlay').addEventListener('click', () => togglePlay());
    q('#fsProgress').addEventListener('click', (e) => {
      if (!audio.duration) return;
      const rect = e.currentTarget.getBoundingClientRect();
      const ratio = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
      audio.currentTime = ratio * audio.duration;
    });
    q('#fsOffMinus').addEventListener('click', () => nudgeLyricOffset(-0.5));
    q('#fsOffPlus').addEventListener('click', () => nudgeLyricOffset(0.5));
    q('#fsOffVal').addEventListener('click', () => setLyricOffset(0));

    // 播放条右下角增加全屏入口
    const right = q('.player-right');
    if (right && !q('#btnFs')) {
      const btn = document.createElement('button');
      btn.className = 'ctrl small';
      btn.id = 'btnFs';
      btn.title = '全屏播放页（Ctrl+F）';
      btn.innerHTML = SVG.full;
      btn.addEventListener('click', () => toggleFs());
      right.appendChild(btn);
    }

    audio.addEventListener('timeupdate', fsTick);
    audio.addEventListener('play', paintFsIcons);
    audio.addEventListener('pause', paintFsIcons);
    audio.addEventListener('loadedmetadata', () => {
      if (q('#fsTotal')) q('#fsTotal').textContent = fmtTime(audio.duration || 0);
    });
    audio.addEventListener('loadstart', () => {
      const song = state.queue[state.idx];
      if (song && song.id !== lib.fs.songId) loadFsLyric(song);
    });

    document.addEventListener('keydown', (e) => {
      const tag = (e.target.tagName || '').toLowerCase();
      if (tag === 'input' || tag === 'textarea') return;
      if (e.ctrlKey && e.code === 'KeyF') { e.preventDefault(); toggleFs(); }
      else if (e.code === 'Escape' && lib.fs.open) { e.preventDefault(); closeFs(); }
      // 歌词对不上时的快捷键：] 提前 0.5s，[ 延后 0.5s
      else if (lib.fs.open && (e.code === 'BracketRight' || e.code === 'BracketLeft')) {
        e.preventDefault();
        nudgeLyricOffset(e.code === 'BracketRight' ? 0.5 : -0.5);
      }
    });
  }

  function openFs() {
    const v = q('#fsView');
    if (!v) return;
    v.classList.remove('hidden');
    lib.fs.open = true;
    fsPaintTrack();
    paintFsOffset();
    const song = state.queue[state.idx];
    if (song && lib.fs.songId !== song.id) loadFsLyric(song);
    fsTick();
  }

  function closeFs() {
    const v = q('#fsView');
    if (v) v.classList.add('hidden');
    lib.fs.open = false;
  }

  function toggleFs() {
    if (lib.fs.open) closeFs();
    else openFs();
  }

  // 对外暴露：单击封面 / 歌词按钮 / Ctrl+L 都走这一套全屏歌词页
  lib.openFs = openFs;
  lib.closeFs = closeFs;
  lib.toggleFs = toggleFs;

  function fsPaintTrack() {
    if (!lib.fs.open) return;
    const song = state.queue[state.idx];
    const t = q('#fsTitle');
    const a = q('#fsArtist');
    if (t) t.textContent = song ? song.title : '未在播放';
    if (a) a.textContent = song ? artistLine(song) : '选择一首歌曲开始';
    paintFsIcons();
    if (q('#fsTotal')) q('#fsTotal').textContent = fmtTime(audio.duration || 0);
    fsPaintCover(song);
  }

  // 封面：左栏放真实专辑图，同一张图放大模糊后当整页背景
  async function fsPaintCover(song) {
    const v = q('#fsView');
    const cover = q('#fsCover');
    if (!v || !cover) return;
    if (!song) return;
    const getCover = window.FNM && window.FNM.coverFor ? window.FNM.coverFor : null;
    if (!getCover) return;
    let data = '';
    try {
      data = await getCover(song);
    } catch (e) {
      data = '';
    }
    if (state.queue[state.idx] !== song) return; // 期间已切歌
    if (!data) {
      cover.innerHTML = '<span class="note">♪</span>';
      cover.classList.remove('has-art');
      v.style.setProperty('--fs-bg', 'none');
      return;
    }
    cover.innerHTML = '<img src="' + data + '" alt="">';
    cover.classList.add('has-art');
    v.style.setProperty('--fs-bg', 'url("' + data + '")');
  }

  function paintFsIcons() {
    const b = q('#fsPlay');
    if (!b) return;
    b.innerHTML = audio.paused ? ICON.play : ICON.pause;
    const cover = q('#fsCover');
    if (cover) cover.classList.toggle('spin', !audio.paused);
  }

  function parseLrcSimple(text) {
    if (!text) return [];
    const rows = String(text).replace(/\r/g, '').split('\n');
    const out = [];
    const plain = [];
    let offset = 0;
    for (const raw of rows) {
      const line = raw.trim();
      if (!line) continue;
      const off = /^\[offset:\s*(-?\d+)\s*\]/i.exec(line);
      if (off) { offset = Number(off[1]) || 0; continue; }
      const re = /\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]/g;
      const tags = [];
      let m;
      while ((m = re.exec(line)) !== null) {
        const sec = Number(m[1]) * 60 + Number(m[2]);
        const frac = m[3] ? Number('0.' + m[3]) : 0;
        tags.push(sec + frac + offset / 1000);
      }
      const body = line.replace(/\[[^\]]*\]/g, '').trim();
      if (!tags.length) {
        if (!/^\[[a-z]+:/i.test(line)) plain.push(body);
        continue;
      }
      tags.forEach((t) => out.push({ t, text: body }));
    }
    if (out.length) {
      out.sort((a, b) => a.t - b.t);
      return out;
    }
    return plain.filter(Boolean).map((text) => ({ t: null, text }));
  }

  async function loadFsLyric(song) {
    if (!song) return;
    const seq = ++lib.fs.seq;
    lib.fs.songId = song.id;
    lib.fs.lines = [];
    lib.fs.timed = false;
    lib.fs.active = -1;
    const box = q('#fsLyric');
    if (box) box.innerHTML = '<div class="fs-line-empty">正在加载歌词…</div>';
    let r = null;
    try {
      r = await window.api.getLyric({
        source: song.source,
        localPath: song.localPath,
        url: song.url,
        sid: song.sid,
        title: song.title,
        artist: song.artist,
        force: false
      });
    } catch (e) { r = null; }
    if (seq !== lib.fs.seq) return;
    if (!r || !r.ok || !r.lrc) {
      if (box) box.innerHTML = '<div class="fs-line-empty">暂无歌词 · 可在歌曲同目录放同名 .lrc 文件</div>';
      return;
    }
    const lines = parseLrcSimple(r.lrc);
    if (!lines.length) {
      if (box) box.innerHTML = '<div class="fs-line-empty">歌词内容为空</div>';
      return;
    }
    lib.fs.lines = lines;
    lib.fs.timed = lines.some((x) => x.t != null);
    if (!box) return;
    box.innerHTML = '';
    lines.forEach((ln, i) => {
      const d = document.createElement('div');
      d.className = 'fs-line' + (lib.fs.timed ? ' clickable' : '');
      d.textContent = ln.text || ' ';
      if (lib.fs.timed && ln.t != null) {
        d.addEventListener('click', () => { audio.currentTime = ln.t; });
      }
      box.appendChild(d);
    });
    fsTick(true);
  }

  /* --------- 歌词时间轴手动校准 ---------
     LRC 时间戳对不上时（现场版、抓轨偏移、剪过的前奏），点 +/− 每次 0.5 秒，
     正数=歌词提前。按歌曲 id 记住，下次放同一首自动套用。 */
  function fmtOffset(v) {
    if (Math.abs(v) < 0.05) return '同步';
    return (v > 0 ? '+' : '−') + Math.abs(v).toFixed(1) + 's';
  }
  function paintFsOffset() {
    const el = q('#fsOffVal');
    if (!el) return;
    const song = state.queue[state.idx];
    const v = song ? window.FNM.lyricOffset.get(song.id) : 0;
    el.textContent = fmtOffset(v);
    el.classList.toggle('on', Math.abs(v) >= 0.05);
  }
  function nudgeLyricOffset(delta) {
    const song = state.queue[state.idx];
    if (!song) return;
    const v = window.FNM.lyricOffset.add(song.id, delta);
    paintFsOffset();
    fsTick(true);
    if (window.__fnmSyncDlyricOffset) { try { window.__fnmSyncDlyricOffset(v); } catch (e) { /* ignore */ } }
  }
  function setLyricOffset(v) {
    const song = state.queue[state.idx];
    if (!song) return;
    window.FNM.lyricOffset.set(song.id, v);
    paintFsOffset();
    fsTick(true);
    if (window.__fnmSyncDlyricOffset) { try { window.__fnmSyncDlyricOffset(window.FNM.lyricOffset.get(song.id)); } catch (e) { /* ignore */ } }
  }

  function fsTick(force) {
    if (!lib.fs.open) return;
    // 歌词页不持有自己的"当前歌曲"，每帧都从播放器状态派生：
    // 一切歌（含后端无缝交接），这里立刻发现并重新拉歌词，
    // 旧请求靠 lib.fs.seq 代际号丢弃，不会出现上一首的歌词覆盖新歌。
    const curSong = state.queue[state.idx];
    if (curSong && lib.fs.songId !== curSong.id) {
      fsPaintTrack();
      paintFsOffset();
      loadFsLyric(curSong);
    }
    const cur = q('#fsCur');
    const fill = q('#fsFill');
    const d = audio.duration || 0;
    if (cur) cur.textContent = fmtTime(audio.currentTime || 0);
    if (fill) fill.style.width = (d ? Math.min(100, (audio.currentTime / d) * 100) : 0) + '%';
    if (!lib.fs.lines.length || !lib.fs.timed) return;
    // 手动校准：正数=歌词提前（等价于把播放位置往前挪）
    const t = (audio.currentTime || 0) + (window.FNM.lyricOffset.get(lib.fs.songId) || 0);
    let idx = -1;
    for (let i = 0; i < lib.fs.lines.length; i++) {
      const lt = lib.fs.lines[i].t;
      if (lt != null && lt <= t + 0.12) idx = i;
      else if (lt != null) break;
    }
    if (idx === lib.fs.active && !force) return;
    lib.fs.active = idx;
    const box = q('#fsLyric');
    if (!box) return;
    const nodes = qa('.fs-line', box);
    nodes.forEach((n, i) => n.classList.toggle('active', i === idx));
    if (idx >= 0 && nodes[idx]) {
      const top = nodes[idx].offsetTop - box.clientHeight / 2 + nodes[idx].offsetHeight / 2;
      if (box.scrollTo) box.scrollTo({ top: Math.max(0, top), behavior: force ? 'auto' : 'smooth' });
    }
  }

  /* ============================ 播放接线 ============================ */
  const rawPlayAt = window.playAt;
  if (typeof rawPlayAt === 'function') {
    window.playAt = function (index, queue) {
      rawPlayAt(index, queue);
      const song = state.queue[state.idx];
      if (song) { try { window.api.libPlay(song.id, false); } catch (e) { /* ignore */ } }
      fsPaintTrack();
    };
  }
  audio.addEventListener('ended', () => {
    const song = state.queue[state.idx];
    if (song) { try { window.api.libPlay(song.id, true); } catch (e) { /* ignore */ } }
  });

  const favBtn = q('#btnFav');
  if (favBtn) {
    // 这里只管「未登录」的提示；真正的收藏动作和页面刷新由 renderer.js 的
    // toggleFavSong 统一处理（以前两边都调 favToggle，结果一按等于按了两下）
    favBtn.addEventListener('click', () => {
      const song = state.queue[state.idx];
      if (!song) return;
      if (window.FNM && window.FNM.acct && !window.FNM.acct.active()) {
        if (typeof toast === 'function') toast('未登录：收藏不会保存，登录后会存到 NAS', 2600);
      }
    });
  }

  // 歌单视图下「播放全部」按歌单播放
  const playAllBtn = q('#btnPlayAll');
  if (playAllBtn) {
    playAllBtn.addEventListener('click', (e) => {
      if (state.view !== 'playlist') return;
      e.stopImmediatePropagation();
      e.preventDefault();
      const list = lib.currentList || [];
      if (list.length) playAt(0, list);
      else say('歌单是空的，先右键歌曲加入');
    }, true);
  }
  const refreshListBtn = q('#btnRefreshList');
  if (refreshListBtn) {
    refreshListBtn.addEventListener('click', (e) => {
      if (state.view !== 'playlist') return;
      e.stopImmediatePropagation();
      e.preventDefault();
      openPlaylist(lib.plId);
    }, true);
  }

  // 视图切换包装：支持 'playlist'
  const rawSetView = window.setView;
  window.setView = function (view, arg) {
    if (view === 'playlist') {
      const id = (arg != null) ? arg : lib.plId;
      if (id == null) { if (typeof rawSetView === 'function') rawSetView('home'); return; }
      openPlaylist(id);
      return;
    }
    if (typeof rawSetView === 'function') rawSetView(view, arg);
  };

  /* ============================ 设置页联动（删除音源 / 重新扫描后入库） ============================ */
  function watchSettingsActions() {
    ['#savedServers', '#savedFolders'].forEach((sel) => {
      const box = q(sel);
      if (!box) return;
      box.addEventListener('click', (e) => {
        const btn = e.target.closest ? e.target.closest('button') : null;
        if (!btn) return;
        const txt = (btn.textContent || '').trim();
        if (/删除|移除/.test(txt)) setTimeout(syncForget, 1200);
        else if (/扫描/.test(txt)) setTimeout(() => { if (!state.scanning) refreshAll(); }, 2500);
      }, true);
    });
    const saveBtn = q('#btnSaveServer');
    if (saveBtn) {
      saveBtn.addEventListener('click', () => setTimeout(() => { if (!state.scanning) refreshAll(); }, 3000));
    }
  }

  async function syncForget() {
    const servers = (state.cfg && state.cfg.servers) || [];
    const folders = (state.cfg && state.cfg.folders) || [];
    const sids = new Set(servers.map((s) => String(s.id)));
    const dirs = folders.map((f) => String(f).replace(/\\/g, '/').toLowerCase());
    let all = [];
    try {
      const r = await window.api.libAll();
      all = (r && r.ok) ? (r.songs || []) : [];
    } catch (e) { return; }
    const staleSid = new Set();
    all.forEach((s) => {
      if (s.source === 'webdav') {
        if (s.sid && !sids.has(String(s.sid))) staleSid.add(String(s.sid));
      } else if (s.localPath) {
        const p = String(s.localPath).replace(/\\/g, '/').toLowerCase();
        if (!dirs.some((d) => p.indexOf(d) === 0)) staleSid.add('loc:' + (s.folder || p));
      }
    });
    if (!staleSid.size) return;
    for (const key of staleSid) {
      try {
        if (key.indexOf('loc:') === 0) await window.api.libForgetFolder(key.slice(4));
        else await window.api.libForgetSource(key);
      } catch (e) { /* ignore */ }
    }
    await loadLibrary();
  }

  /* ============================ 启动 ============================ */
  async function waitCfg() {
    for (let i = 0; i < 40; i++) {
      if (state.cfg && (state.cfg.servers || state.cfg.folders)) return;
      await sleep(100);
    }
  }

  async function boot() {
    ensureSideGroup();
    buildFullscreen();
    mountSettingsBlocks();
    watchSettingsActions();
    await waitCfg();
    await loadLibrary();
    paintStats();
    const servers = (state.cfg && state.cfg.servers) || [];
    const folders = (state.cfg && state.cfg.folders) || [];
    if (!state.songs.length && (servers.length || folders.length)) {
      await refreshAll();
      paintStats();
    }
    // 纯云模式：曲库以服务端为准。启动后静默对一次账，
    // NAS 上删掉的歌本机也跟着消失，不用再手动点「同步曲库」。
    const cloudOn = !!(state.cfg && state.cfg.cloud && state.cfg.cloud.token);
    if (cloudOn && !servers.length && !folders.length) {
      window.api.cloudSyncLibrary().then(async (r) => {
        if (!r || !r.ok) return;
        if (r.removed || (r.count && r.count !== state.songs.length)) {
          await loadLibrary();
          paintStats();
        }
      }).catch(() => {});
    }
    // 未播放时也允许直接进全屏页
    const np = q('.now-playing');
    if (np) np.addEventListener('dblclick', (e) => {
      if (e.target.closest && e.target.closest('#btnFav')) return;
      openFs();
    });
  }

  boot();
})();
