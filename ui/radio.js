/* =========================================================================
 * 第 9 项前端：网络电台
 * 导出 window.FNM.radio = { render(container), destroy() }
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

  const ICON = {
    play: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M8 5.2v13.6c0 .62.68.99 1.2.66l10.55-6.8a.78.78 0 0 0 0-1.32L9.2 4.54C8.68 4.21 8 4.58 8 5.2z"/></svg>',
    add: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M12 5.4v13.2M5.4 12h13.2"/></svg>',
    radio: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="2.2"/><path d="M7.8 7.8a5.9 5.9 0 0 0 0 8.4"/><path d="M16.2 16.2a5.9 5.9 0 0 0 0-8.4"/><path d="M4.9 4.9a10 10 0 0 0 0 14.2"/><path d="M19.1 19.1a10 10 0 0 0 0-14.2"/></svg>',
    search: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="6.2"/><path d="M15.6 15.6L20 20"/></svg>',
    close: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M6.4 6.4l11.2 11.2M17.6 6.4L6.4 17.6"/></svg>'
  };

  const GENRES = ['全部', '流行', '古典', '爵士', '新闻', '电子', '自定义'];

  /* ---- 状态 ---- */
  let root = null;
  let builtinList = [];
  let customList = [];
  let remoteList = null;      // 搜索时临时替换
  let genre = '全部';
  let keyword = '';
  let lastSongId = '';

  /* ---- 渲染骨架 ---- */
  function render(container) {
    if (!container) return;
    root = container;
    root.innerHTML = `
      <div class="rad-wrap">
        <div class="rad-head">
          <h1 class="rad-title">电台</h1>
          <div class="rad-tools">
            <div class="rad-search">
              <span class="rad-search-ico">${ICON.search}</span>
              <input id="radKw" type="text" spellcheck="false" placeholder="搜索全球电台（Radio Browser）" />
            </div>
            <button class="rad-add" id="radAdd">${ICON.add}添加电台</button>
          </div>
        </div>
        <div class="rad-tabs" id="radTabs"></div>
        <div class="rad-grid" id="radGrid"></div>
        <div class="rad-foot">点击卡片立即播放；电台来自公开目录与你自己添加的流地址</div>
      </div>`;

    // 分类标签
    const tabs = root.querySelector('#radTabs');
    tabs.innerHTML = GENRES.map((g) => `<button class="rad-tab${g === genre ? ' on' : ''}" data-g="${g}">${g}</button>`).join('');
    tabs.querySelectorAll('.rad-tab').forEach((b) => {
      b.addEventListener('click', () => {
        genre = b.dataset.g;
        tabs.querySelectorAll('.rad-tab').forEach((x) => x.classList.toggle('on', x.dataset.g === genre));
        paint();
      });
    });

    // 搜索（防抖 260ms）
    const kw = root.querySelector('#radKw');
    let timer = null;
    kw.addEventListener('input', () => {
      clearTimeout(timer);
      timer = setTimeout(async () => {
        const v = (kw.value || '').trim();
        keyword = v;
        if (!v) { remoteList = null; paint(); return; }
        try {
          const r = await invoke('radio_search', { keyword: v, limit: 40 });
          if (r && r.ok) remoteList = r.data || [];
          else { remoteList = []; toast((r && r.message) || '搜索失败'); }
        } catch (e) {
          remoteList = [];
          toast('搜索失败：' + (e.message || e));
        }
        paint();
      }, 260);
    });

    // 添加电台弹层
    root.querySelector('#radAdd').addEventListener('click', openAddForm);

    loadAll();
  }

  async function loadAll() {
    try {
      const [a, b] = await Promise.all([invoke('radio_builtin'), invoke('radio_custom_list')]);
      builtinList = (a && a.ok && a.data) || [];
      customList = (b && b.ok && b.data) || [];
    } catch (e) {
      builtinList = [];
      customList = [];
      toast('电台清单读取失败');
    }
    paint();
  }

  /* ---- 列表绘制 ---- */
  function pool() {
    if (remoteList) return remoteList;
    return builtinList.concat(customList);
  }

  function filtered() {
    const all = pool();
    if (genre === '全部') return all;
    return all.filter((s) => (s.genre || '') === genre || (s.genre || '').indexOf(genre) >= 0);
  }

  function paint() {
    const grid = root && root.querySelector('#radGrid');
    if (!grid) return;
    const list = filtered();
    if (!list.length) {
      grid.innerHTML = `<div class="rad-empty">
        <div class="rad-empty-ico">${ICON.radio}</div>
        <div class="rad-empty-t">${remoteList ? '没有搜到电台' : '这个分类下还没有电台'}</div>
        <div class="rad-empty-d">换个分类，或点右上角「添加电台」填自己的流地址</div>
      </div>`;
      return;
    }
    const songs = list.map(songOf);
    grid.innerHTML = list.map((s, i) => `
      <div class="rad-card${lastSongId && s.id === lastSongId ? ' playing' : ''}" data-i="${i}">
        <div class="rad-icon">${s.favicon ? `<img src="${escapeHtml(s.favicon)}" alt="" onerror="this.style.display='none'">` : ICON.radio}</div>
        <div class="rad-meta">
          <div class="rad-name" title="${escapeHtml(s.name)}">${escapeHtml(s.name)}</div>
          <div class="rad-sub">${escapeHtml(s.country || '未知地区')}${s.bitrate ? ' · ' + s.bitrate + ' kbps' : ''}</div>
        </div>
        <button class="rad-play" title="播放">${ICON.play}</button>
      </div>`).join('');

    grid.querySelectorAll('.rad-card').forEach((card) => {
      card.addEventListener('click', () => {
        const i = Number(card.dataset.i) || 0;
        lastSongId = list[i] && list[i].id;
        playSongs(i, songs);
        grid.querySelectorAll('.rad-card').forEach((c) => c.classList.toggle('playing', c.dataset.i === String(i)));
      });
    });
  }

  function songOf(st) {
    return {
      id: st.id,
      title: st.name,
      artist: [st.country, st.genre].filter(Boolean).join(' · ') || '网络电台',
      album: '电台',
      url: st.url,
      localPath: '',
      source: 'radio',
      sid: '',
      size: 0,
      ext: '.mp3',
      fileName: st.name,
      folder: ''
    };
  }

  function playSongs(index, songs) {
    const fn = ctx().playAt;
    if (typeof fn === 'function') { fn(index, songs); return; }
    toast('播放接口未就绪（window.FNM.ctx.playAt）');
  }

  /* ---- 添加自定义电台 ---- */
  function openAddForm() {
    if (!root) return;
    const old = root.querySelector('.rad-mask');
    if (old) old.remove();

    const mask = document.createElement('div');
    mask.className = 'rad-mask';
    mask.innerHTML = `
      <div class="rad-modal">
        <div class="rad-modal-head">
          <span>添加电台</span>
          <button class="rad-modal-x" title="关闭">${ICON.close}</button>
        </div>
        <label class="rad-field"><span>名称</span>
          <input id="radName" type="text" placeholder="例如：我的私人电台" />
        </label>
        <label class="rad-field"><span>流地址</span>
          <input id="radUrl" type="text" placeholder="http:// 或 https:// 开头的 mp3 / aac 直链" />
        </label>
        <div class="rad-modal-tip">只支持可直连的 mp3 / aac 流，m3u8（HLS）当前播放器解不了</div>
        <div class="rad-modal-foot">
          <button class="rad-btn ghost" id="radCancel">取消</button>
          <button class="rad-btn" id="radOk">添加</button>
        </div>
      </div>`;
    root.appendChild(mask);

    const close = () => mask.remove();
    mask.addEventListener('click', (e) => { if (e.target === mask) close(); });
    mask.querySelector('.rad-modal-x').addEventListener('click', close);
    mask.querySelector('#radCancel').addEventListener('click', close);

    mask.querySelector('#radOk').addEventListener('click', async () => {
      const name = (mask.querySelector('#radName').value || '').trim();
      const url = (mask.querySelector('#radUrl').value || '').trim();
      if (!name || !url) { toast('名称和流地址都要填'); return; }
      try {
        const r = await invoke('radio_custom_add', { name: name, url: url });
        if (r && r.ok) {
          toast('已添加');
          close();
          remoteList = null;
          keyword = '';
          const kwEl = root.querySelector('#radKw');
          if (kwEl) kwEl.value = '';
          await loadAll();
          genre = '自定义';
          root.querySelectorAll('.rad-tab').forEach((x) => x.classList.toggle('on', x.dataset.g === '自定义'));
          paint();
        } else {
          toast((r && r.message) || '添加失败');
        }
      } catch (e) {
        toast('添加失败：' + (e.message || e));
      }
    });

    setTimeout(() => {
      const n = mask.querySelector('#radName');
      if (n) n.focus();
    }, 30);
  }

  /* ---- 销毁 ---- */
  function destroy() {
    if (root) root.innerHTML = '';
    root = null;
    builtinList = [];
    customList = [];
    remoteList = null;
    genre = '全部';
    keyword = '';
  }

  window.FNM.radio = { render: render, destroy: destroy };
})();