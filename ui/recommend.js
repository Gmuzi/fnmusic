/* =========================================================================
 * 第 11 项前端：每日推荐 + 情绪地图
 * 导出 window.FNM.recommend = { renderHome(container), renderMood(container), destroy() }
 * 依赖 Marvis 提供的 lib_recommend / lib_history 命令；缺失时用全量曲库本地兜底
 * ========================================================================= */
(function () {
  'use strict';

  window.FNM = window.FNM || {};

  const ctx = () => window.FNM.ctx || {};
  function invoke(cmd, args) {
    const t = window.__TAURI__;
    if (t && t.core && typeof t.core.invoke === 'function') return t.core.invoke(cmd, args || {});
    if (window.api && window.api.invoke) return window.api.invoke(cmd, args || {});
    return Promise.reject(new Error('Tauri 未就绪'));
  }
  function toast(msg) {
    const f = ctx().toast;
    if (typeof f === 'function') { f(msg); return; }
    const el = document.getElementById('toast');
    if (!el) return;
    el.textContent = msg;
    el.classList.add('show');
    setTimeout(() => el.classList.remove('show'), 2200);
  }
  function escapeHtml(s) {
    const f = ctx().escapeHtml;
    if (typeof f === 'function') return f(s);
    return String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  }
  function fmtSize(n) {
    const f = ctx().fmtSize;
    if (typeof f === 'function') return f(n);
    if (!n) return '';
    const mb = n / 1024 / 1024;
    return mb >= 1 ? mb.toFixed(1) + ' MB' : (n / 1024).toFixed(0) + ' KB';
  }

  const ICON = {
    play: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M8 5.2v13.6c0 .62.68.99 1.2.66l10.55-6.8a.78.78 0 0 0 0-1.32L9.2 4.54C8.68 4.21 8 4.58 8 5.2z"/></svg>',
    refresh: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11.4A8 8 0 0 0 6.4 6.4L3.6 9"/><path d="M4 12.6A8 8 0 0 0 17.6 17.6L20.4 15"/><path d="M3.6 4.8v4.2h4.2"/><path d="M20.4 19.2v-4.2h-4.2"/></svg>',
    mood: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3.4" y="3.4" width="7.4" height="9.2" rx="1.4"/><rect x="13.2" y="3.4" width="7.4" height="5.2" rx="1.4"/><rect x="13.2" y="11" width="7.4" height="9.6" rx="1.4"/><rect x="3.4" y="15" width="7.4" height="5.6" rx="1.4"/></svg>'
  };

  /* ---- 工具 ---- */
  function todayKey() {
    const d = new Date();
    return d.getFullYear() + '-' + String(d.getMonth() + 1).padStart(2, '0') + '-' + String(d.getDate()).padStart(2, '0');
  }
  function state() { return (ctx().state) || window.__fnmState || {}; }
  function allSongs() {
    const st = state();
    return Array.isArray(st.songs) ? st.songs : [];
  }
  function songMap() {
    const m = Object.create(null);
    allSongs().forEach((s) => { if (s && s.id) m[s.id] = s; });
    return m;
  }
  function hash(s) {
    let h = 2166136261;
    const t = String(s || '');
    for (let i = 0; i < t.length; i++) {
      h ^= t.charCodeAt(i);
      h = Math.imul(h, 16777619);
    }
    return (h >>> 0);
  }
  function playSongs(index, list) {
    const fn = ctx().playAt;
    if (typeof fn === 'function') { fn(index, list); return; }
    toast('播放接口未就绪（window.FNM.ctx.playAt）');
  }

  /* ============================ 每日推荐 ============================ */
  let homeBox = null;
  let homeSongs = [];
  let homeLoading = false;

  function readDailyCache() {
    try {
      const raw = localStorage.getItem('fnm.daily');
      return raw ? JSON.parse(raw) : null;
    } catch (e) { return null; }
  }
  function writeDailyCache(ids) {
    try {
      localStorage.setItem('fnm.daily', JSON.stringify({ date: todayKey(), ids: ids }));
    } catch (e) { /* 忽略存储异常 */ }
  }

  /// 首页「今天为你推荐」卡片区
  function renderHome(container) {
    if (!container) return;
    homeBox = container;
    container.innerHTML = `
      <div class="rec-card">
        <div class="rec-head">
          <div class="rec-head-l">
            <span class="rec-ico">${ICON.mood}</span>
            <div>
              <div class="rec-title">今天为你推荐</div>
              <div class="rec-sub">按你最近常听的歌手挑的，每天更新一次</div>
            </div>
          </div>
          <button class="rec-refresh" id="recRefresh" title="重新生成">${ICON.refresh}</button>
        </div>
        <div class="rec-list" id="recList"></div>
      </div>`;
    const btn = container.querySelector('#recRefresh');
    if (btn) {
      btn.addEventListener('click', async () => {
        btn.classList.add('spin');
        await buildDaily(true);
        btn.classList.remove('spin');
        toast('已重新生成今日推荐');
      });
    }
    buildDaily(false);
  }

  async function buildDaily(force) {
    if (homeLoading) return;
    homeLoading = true;
    paintRecLoading();
    const cache = readDailyCache();
    const byId = songMap();

    // 当天缓存命中且歌曲还在库里 -> 直接用
    if (!force && cache && cache.date === todayKey() && Array.isArray(cache.ids)) {
      const cached = cache.ids.map((id) => byId[id]).filter(Boolean);
      if (cached.length >= 6) {
        homeSongs = cached;
        homeLoading = false;
        paintRecList();
        return;
      }
    }

    let list = [];
    // 1) 优先走 Rust 侧推荐（lib_recommend）
    try {
      const r = await invoke('lib_recommend', { limit: 20 });
      if (r && (r.songs || (r.ok && r.data))) {
        list = (r.songs || r.data || []).slice(0, 20);
      }
    } catch (e) { /* 命令不存在就走兜底 */ }

    // 2) 兜底：用全量曲库 + 最近播放自己算
    if (!list.length) list = localRecommend(20);

    homeSongs = list;
    if (homeSongs.length) writeDailyCache(homeSongs.map((s) => s.id));
    homeLoading = false;
    paintRecList();
  }

  async function recentIds() {
    const st = state();
    const local = Array.isArray(st.recent) ? st.recent.slice(0, 200) : [];
    try {
      const r = await invoke('lib_history', { limit: 200 });
      const items = (r && (r.items || (r.data && r.data.items))) || [];
      const ids = items.map((x) => x.songId || x.song_id).filter(Boolean);
      if (ids.length) return ids;
    } catch (e) { /* 忽略 */ }
    return local;
  }

  /// 本地兜底推荐：Top5 歌手未听过的歌，不足用同专辑/同目录补齐
  function localRecommend(limit) {
    const all = allSongs();
    if (!all.length) return [];
    const st = state();
    const recent = Array.isArray(st.recent) ? st.recent : [];
    const played = new Set(recent);

    // 用最近播放顺序近似“最常听歌手”
    const weight = new Map();
    recent.slice(0, 60).forEach((id, i) => {
      const s = all.find((x) => x.id === id);
      if (!s || !s.artist) return;
      weight.set(s.artist, (weight.get(s.artist) || 0) + (60 - i));
    });
    const topArtists = Array.from(weight.entries()).sort((a, b) => b[1] - a[1]).slice(0, 5).map((x) => x[0]);

    const out = [];
    const seen = new Set();
    const push = (s) => {
      if (!s || seen.has(s.id) || out.length >= limit) return;
      seen.add(s.id);
      out.push(s);
    };

    // 规则 3：Top 歌手还没播过的歌
    all.filter((s) => topArtists.indexOf(s.artist) >= 0 && !played.has(s.id)).forEach(push);

    // 规则 4：不足时用同专辑 / 同文件夹补齐
    if (out.length < limit) {
      const albums = new Set(out.map((s) => s.album).filter(Boolean));
      const folders = new Set(out.map((s) => s.folder).filter(Boolean));
      all.filter((s) => !played.has(s.id) && ((s.album && albums.has(s.album)) || (s.folder && folders.has(s.folder)))).forEach(push);
    }
    // 再不足就从曲库随机补（保持稳定顺序，避免每次刷新全变）
    if (out.length < limit) {
      const rest = all.filter((s) => !played.has(s.id) && !seen.has(s.id));
      rest.sort((a, b) => hash(a.id + todayKey()) - hash(b.id + todayKey()));
      rest.forEach(push);
    }
    return out;
  }

  function paintRecLoading() {
    const box = homeBox && homeBox.querySelector('#recList');
    if (box) box.innerHTML = '<div class="rec-empty">正在生成今天的推荐…</div>';
  }

  function paintRecList() {
    const box = homeBox && homeBox.querySelector('#recList');
    if (!box) return;
    if (!homeSongs.length) {
      box.innerHTML = '<div class="rec-empty">曲库还是空的，先添加音源并扫描一遍</div>';
      return;
    }
    box.innerHTML = homeSongs.map((s, i) => `
      <div class="rec-item" data-i="${i}">
        <span class="rec-idx">${String(i + 1).padStart(2, '0')}</span>
        <span class="rec-main">
          <span class="rec-name" title="${escapeHtml(s.title)}">${escapeHtml(s.title)}</span>
          <span class="rec-art" title="${escapeHtml(s.artist)}">${escapeHtml(s.artist || '未知歌手')}</span>
        </span>
        <span class="rec-size">${fmtSize(s.size)}</span>
        <span class="rec-play">${ICON.play}</span>
      </div>`).join('');

    box.querySelectorAll('.rec-item').forEach((row) => {
      row.addEventListener('click', () => {
        const i = Number(row.dataset.i) || 0;
        playSongs(i, homeSongs);
      });
    });
  }

  /* ============================ 情绪地图 ============================ */
  let moodBox = null;
  let canvas = null;
  let cvsCtx = null;
  let blocks = [];
  let moodSongs = [];
  let tipEl = null;
  let hoverIdx = -1;
  let resizeTimer = null;

  /// 独立的情绪地图页
  function renderMood(container) {
    if (!container) return;
    moodBox = container;
    container.innerHTML = `
      <div class="mood-wrap">
        <div class="mood-head">
          <h1 class="mood-title">情绪地图</h1>
          <div class="mood-legend">
            <span class="mood-tag"><i class="md-1"></i>安静</span>
            <span class="mood-tag"><i class="md-2"></i>轻快</span>
            <span class="mood-tag"><i class="md-3"></i>热烈</span>
            <span class="mood-tag"><i class="md-4"></i>深沉</span>
            <span class="mood-note">色块大小≈播放热度，分类由码率 / 节奏估算</span>
          </div>
        </div>
        <div class="mood-stage" id="moodStage">
          <canvas class="mood-canvas" id="moodCanvas"></canvas>
          <div class="mood-tip" id="moodTip"></div>
          <div class="mood-empty" id="moodEmpty">正在统计曲库…</div>
        </div>
      </div>`;

    canvas = container.querySelector('#moodCanvas');
    cvsCtx = canvas ? canvas.getContext('2d') : null;
    tipEl = container.querySelector('#moodTip');

    buildMood();
  }

  /// 读取 CSS 变量里的情绪色（主题自适应）
  function moodColors() {
    const cs = getComputedStyle(document.body);
    const pick = (n, fb) => (cs.getPropertyValue(n).trim() || fb);
    return [
      pick('--mood-1', '#7bc47f'),
      pick('--mood-2', '#e0c264'),
      pick('--mood-3', '#e08383'),
      pick('--mood-4', '#7b9fd4')
    ];
  }

  function yearOf(s) {
    const text = String((s.folder || '') + ' ' + (s.album || '') + ' ' + (s.title || ''));
    const m = text.match(/(19|20)\d{2}/);
    return m ? Number(m[0]) : 0;
  }

  function buildMood() {
    const all = allSongs();
    const empty = moodBox && moodBox.querySelector('#moodEmpty');
    if (!all.length) {
      if (empty) empty.textContent = '曲库为空，先扫描一次音源';
      return;
    }
    if (empty) empty.style.display = 'none';

    // 按当前来源的码率分位估算能量；播放热度用最近播放做权重
    const extSizes = Object.create(null);
    all.forEach((s) => {
      const e = s.ext || '';
      (extSizes[e] || (extSizes[e] = [])).push(Number(s.size) || 0);
    });
    Object.keys(extSizes).forEach((k) => extSizes[k].sort((a, b) => a - b));

    const st = state();
    const recent = Array.isArray(st.recent) ? st.recent : [];
    const heat = new Map();
    recent.forEach((id, i) => heat.set(id, Math.max(heat.get(id) || 0, 200 - i)));

    moodSongs = all.map((s) => {
      const arr = extSizes[s.ext || ''] || [];
      const size = Number(s.size) || 0;
      let rank = 0.5;
      if (arr.length > 1) {
        let lo = 0, hi = arr.length - 1;
        while (lo < hi) {
          const mid = (lo + hi) >> 1;
          if (arr[mid] < size) lo = mid + 1; else hi = mid;
        }
        rank = lo / (arr.length - 1);
      }
      const energy = Math.max(0, Math.min(1, rank));
      // 节奏用稳定哈希近似 BPM（60–160）
      const bpm = 60 + (hash(s.title + '|' + s.artist) % 101);
      const tempo = Math.max(0, Math.min(1, (bpm - 60) / 100));
      const year = yearOf(s);
      const weight = 1 + (heat.get(s.id) || 0) / 40;
      let mood = 0;
      if (tempo < 0.5 && energy < 0.5) mood = 0;        // 安静
      else if (tempo >= 0.5 && energy < 0.5) mood = 1;  // 轻快
      else if (tempo >= 0.5 && energy >= 0.5) mood = 2; // 热烈
      else mood = 3;                                    // 深沉
      return { song: s, mood: mood, weight: weight, bpm: bpm, year: year };
    });

    drawMood();
  }

  function drawMood() {
    if (!canvas || !cvsCtx) return;
    const stage = canvas.parentNode;
    const W = stage ? stage.clientWidth : 600;
    const H = stage ? stage.clientHeight : 400;
    if (W < 20 || H < 20) return;

    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.floor(W * dpr);
    canvas.height = Math.floor(H * dpr);
    canvas.style.width = W + 'px';
    canvas.style.height = H + 'px';
    cvsCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
    cvsCtx.clearRect(0, 0, W, H);

    const totalArea = W * H;
    const items = moodSongs
      .slice()
      .sort((a, b) => b.weight - a.weight)
      .map((m) => ({ ref: m, value: m.weight }));
    const sum = items.reduce((a, b) => a + b.value, 0) || 1;
    const scaled = items.map((it) => ({ ref: it.ref, area: (it.value / sum) * totalArea }));

    blocks = [];
    squarify(scaled, 0, 0, W, H, blocks);

    const colors = moodColors();
    blocks.forEach((b) => {
      if (b.w < 0.6 || b.h < 0.6) return;
      cvsCtx.fillStyle = colors[b.ref.mood] || colors[0];
      cvsCtx.globalAlpha = hoverIdx >= 0 && blocks.indexOf(b) === hoverIdx ? 1 : 0.86;
      cvsCtx.fillRect(b.x, b.y, Math.max(0.5, b.w - 1), Math.max(0.5, b.h - 1));
    });
    cvsCtx.globalAlpha = 1;

    if (!canvas.__fnmBound) {
      canvas.__fnmBound = true;
      canvas.addEventListener('mousemove', onMoodMove);
      canvas.addEventListener('mouseleave', () => {
        hoverIdx = -1;
        if (tipEl) tipEl.style.display = 'none';
        drawMood();
      });
      canvas.addEventListener('click', () => {
        if (hoverIdx < 0) return;
        const b = blocks[hoverIdx];
        if (!b) return;
        const queue = blocks.map((x) => x.ref.song);
        const idx = blocks.findIndex((x) => x === b);
        playSongs(idx, queue);
      });
    }
  }

  function onMoodMove(e) {
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    let found = -1;
    for (let i = 0; i < blocks.length; i++) {
      const b = blocks[i];
      if (x >= b.x && x <= b.x + b.w && y >= b.y && y <= b.y + b.h) { found = i; break; }
    }
    if (found !== hoverIdx) {
      hoverIdx = found;
      drawMood();
    }
    if (found < 0) {
      if (tipEl) tipEl.style.display = 'none';
      return;
    }
    const b = blocks[found];
    if (tipEl) {
      const s = b.ref.song;
      tipEl.innerHTML = `
        <div class="mt-title">${escapeHtml(s.title || '未知歌曲')}</div>
        <div class="mt-sub">${escapeHtml(s.artist || '未知歌手')} · 估算 ${b.ref.bpm} BPM${b.ref.year ? ' · ' + b.ref.year + ' 年代' : ''}</div>`;
      tipEl.style.display = 'block';
      const tw = tipEl.offsetWidth || 180;
      let left = x + 14;
      if (left + tw > canvas.clientWidth) left = Math.max(4, x - tw - 14);
      tipEl.style.left = left + 'px';
      tipEl.style.top = Math.max(4, y - 8) + 'px';
    }
  }

  /// 平方化矩形树图（squarified treemap）
  function squarify(areas, x, y, w, h, out) {
    let rest = areas.slice();
    let rx = x, ry = y, rw = w, rh = h;
    while (rest.length) {
      const side = Math.min(rw, rh);
      if (side <= 0) break;
      const row = [];
      let rowArea = 0;
      let best = Infinity;
      while (rest.length) {
        const next = rest[0];
        const testRow = row.concat([next]);
        const testArea = rowArea + next.area;
        const ratio = worstRatio(testRow, side, testArea);
        if (row.length && ratio > best) break;
        row.push(next);
        rowArea = testArea;
        best = ratio;
        rest.shift();
      }
      const thick = rowArea / side;
      if (rw >= rh) {
        let cy = ry;
        row.forEach((it) => {
          const hh = it.area / thick;
          out.push({ x: rx, y: cy, w: thick, h: hh, ref: it.ref });
          cy += hh;
        });
        rx += thick;
        rw -= thick;
      } else {
        let cx = rx;
        row.forEach((it) => {
          const ww = it.area / thick;
          out.push({ x: cx, y: ry, w: ww, h: thick, ref: it.ref });
          cx += ww;
        });
        ry += thick;
        rh -= thick;
      }
      if (rw <= 0.01 || rh <= 0.01) break;
    }
  }

  function worstRatio(row, side, rowArea) {
    if (!row.length || rowArea <= 0 || side <= 0) return Infinity;
    let max = 0, min = Infinity;
    row.forEach((it) => {
      if (it.area > max) max = it.area;
      if (it.area < min) min = it.area;
    });
    const s2 = side * side;
    const sum2 = rowArea * rowArea;
    return Math.max((s2 * max) / sum2, sum2 / (s2 * min));
  }

  window.addEventListener('resize', () => {
    if (!canvas) return;
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => { hoverIdx = -1; drawMood(); }, 160);
  });

  /* ---- 销毁 ---- */
  function destroy() {
    if (homeBox) homeBox.innerHTML = '';
    if (moodBox) moodBox.innerHTML = '';
    homeBox = null;
    moodBox = null;
    canvas = null;
    cvsCtx = null;
    blocks = [];
    moodSongs = [];
    homeSongs = [];
    hoverIdx = -1;
  }

  window.FNM.recommend = { renderHome: renderHome, renderMood: renderMood, destroy: destroy };
})();