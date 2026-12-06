/* =========================================================================
 * 第 8 项前端：播客视图
 * 导出 window.FNM.podcast = { render(container), destroy() }
 * 只新增文件；播放走 window.FNM.ctx.playAt
 * ========================================================================= */
(function () {
  'use strict';

  window.FNM = window.FNM || {};

  /* ---- 工具：优先用 ctx，缺失时兜底 ---- */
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
  function fmtTime(sec) {
    const f = ctx().fmtTime;
    if (typeof f === 'function') return f(sec);
    const s = Math.max(0, Math.floor(Number(sec) || 0));
    const m = Math.floor(s / 60);
    return String(m).padStart(2, '0') + ':' + String(s % 60).padStart(2, '0');
  }

  const ICON = {
    add: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M12 5.4v13.2M5.4 12h13.2"/></svg>',
    rss: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="6.4" cy="17.6" r="1.9" fill="currentColor" stroke="none"/><path d="M4.6 10.4a9 9 0 0 1 9 9"/><path d="M4.6 4.8a14.6 14.6 0 0 1 14.6 14.6"/></svg>',
    play: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M8 5.2v13.6c0 .62.68.99 1.2.66l10.55-6.8a.78.78 0 0 0 0-1.32L9.2 4.54C8.68 4.21 8 4.58 8 5.2z"/></svg>',
    trash: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M4.6 7.2h14.8"/><path d="M9.4 7.2V5.4h5.2v1.8"/><path d="M6.6 7.2l.9 11.2h9l.9-11.2"/></svg>'
  };

  /* ---- 运行时状态 ---- */
  let root = null;
  let feeds = [];            // [{url,title,cover}]
  let episodes = [];         // 当前播客剧集
  let currentUrl = '';
  let loading = false;
  let cache = new Map();     // url -> {title,cover,episodes}

  /* ---- 渲染骨架 ---- */
  function render(container) {
    if (!container) return;
    root = container;
    root.innerHTML = `
      <div class="pod-wrap">
        <div class="pod-head">
          <h1 class="pod-title">播客</h1>
          <div class="pod-form">
            <input class="pod-input" id="podUrl" type="text" spellcheck="false"
                   placeholder="粘贴播客 RSS 地址，如 https://example.com/feed.xml" />
            <button class="pod-btn" id="podAdd">${ICON.add}添加订阅</button>
          </div>
        </div>
        <div class="pod-body">
          <div class="pod-side" id="podSide"></div>
          <div class="pod-main" id="podMain"></div>
        </div>
        <div class="pod-foot">播客内容来自你自行填写的 RSS 订阅源，音频由原站直连播放</div>
      </div>`;

    const input = root.querySelector('#podUrl');
    const addBtn = root.querySelector('#podAdd');

    const doAdd = async () => {
      const url = (input.value || '').trim();
      if (!url) { toast('请先粘贴 RSS 地址'); input.focus(); return; }
      addBtn.disabled = true;
      addBtn.classList.add('busy');
      try {
        const r = await invoke('podcast_add', { url: url });
        if (r && r.ok) {
          input.value = '';
          toast('订阅成功');
          await loadFeeds();
          if (r.data && r.data.url) await openFeed(r.data.url);
        } else {
          toast((r && r.message) || '订阅失败');
        }
      } catch (e) {
        toast('订阅失败：' + (e.message || e));
      } finally {
        addBtn.disabled = false;
        addBtn.classList.remove('busy');
      }
    };
    addBtn.addEventListener('click', doAdd);
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') doAdd(); });

    loadFeeds();
  }

  /* ---- 订阅列表 ---- */
  async function loadFeeds() {
    try {
      const r = await invoke('podcast_list');
      feeds = (r && r.data) || [];
    } catch (e) {
      feeds = [];
    }
    renderSide();
    if (!feeds.length) {
      episodes = [];
      currentUrl = '';
      renderEmpty();
      return;
    }
    const exists = feeds.some((f) => f.url === currentUrl);
    if (!exists) await openFeed(feeds[0].url);
  }

  function renderSide() {
    const box = root && root.querySelector('#podSide');
    if (!box) return;
    if (!feeds.length) {
      box.innerHTML = '<div class="pod-side-empty">还没有订阅</div>';
      return;
    }
    box.innerHTML = feeds.map((f) => `
      <div class="pod-item${f.url === currentUrl ? ' on' : ''}" data-url="${escapeHtml(f.url)}">
        <div class="pod-cover">${f.cover
          ? `<img src="${escapeHtml(f.cover)}" alt="" onerror="this.style.display='none'">`
          : ICON.rss}</div>
        <div class="pod-name">${escapeHtml(f.title || f.url)}</div>
        <button class="pod-del" title="取消订阅" data-del="${escapeHtml(f.url)}">${ICON.trash}</button>
      </div>`).join('');

    box.querySelectorAll('.pod-item').forEach((el) => {
      el.addEventListener('click', (e) => {
        if (e.target.closest('[data-del]')) return;
        openFeed(el.dataset.url);
      });
    });
    box.querySelectorAll('[data-del]').forEach((btn) => {
      btn.addEventListener('click', async (e) => {
        e.stopPropagation();
        const url = btn.dataset.del;
        try {
          const r = await invoke('podcast_remove', { url: url });
          if (r && r.ok) {
            cache.delete(url);
            if (currentUrl === url) currentUrl = '';
            toast('已取消订阅');
            await loadFeeds();
          } else {
            toast((r && r.message) || '取消失败');
          }
        } catch (err) {
          toast('取消失败：' + (err.message || err));
        }
      });
    });
  }

  /* ---- 打开某个播客 ---- */
  async function openFeed(url) {
    if (!url) return;
    currentUrl = url;
    renderSide();
    const cached = cache.get(url);
    if (cached) {
      episodes = cached.episodes || [];
      renderEpisodes(cached.title, cached.cover, episodes);
      return;
    }
    renderLoading();
    try {
      const r = await invoke('podcast_fetch', { url: url });
      if (r && r.ok) {
        const d = r.data || {};
        episodes = d.episodes || [];
        cache.set(url, d);
        renderEpisodes(d.title, d.cover, episodes);
      } else {
        episodes = [];
        renderError((r && r.message) || '解析失败');
      }
    } catch (e) {
      episodes = [];
      renderError('解析失败：' + (e.message || e));
    }
  }

  /* ---- 剧集列表 ---- */
  function songOf(ep) {
    // 统一转换成标准 Song 结构，交给现有音频引擎播放
    return {
      id: ep.id,
      title: ep.title,
      artist: ep.podcast,
      album: '播客',
      url: ep.url,
      localPath: '',
      source: 'podcast',
      sid: '',
      size: 0,
      ext: '.mp3',
      fileName: ep.title,
      folder: ''
    };
  }

  function renderEpisodes(title, cover, list) {
    const main = root && root.querySelector('#podMain');
    if (!main) return;
    if (!list.length) {
      main.innerHTML = '<div class="pod-empty">这个订阅里没有可播放的节目</div>';
      return;
    }
    main.innerHTML = `
      <div class="pod-hero">
        <div class="pod-hero-cover">${cover ? `<img src="${escapeHtml(cover)}" alt="">` : ICON.rss}</div>
        <div class="pod-hero-meta">
          <div class="pod-hero-title">${escapeHtml(title || '播客')}</div>
          <div class="pod-hero-sub">共 ${list.length} 集 · 按发布时间倒序</div>
        </div>
        <button class="pod-btn ghost" id="podPlayAll">${ICON.play}播放全部</button>
      </div>
      <div class="pod-list">
        ${list.map((ep, i) => `
          <div class="pod-ep" data-i="${i}">
            <div class="pod-ep-play">${ICON.play}</div>
            <div class="pod-ep-main">
              <div class="pod-ep-title">${escapeHtml(ep.title)}</div>
              <div class="pod-ep-sub">${escapeHtml(ep.published || '未知日期')}${ep.duration ? ' · ' + fmtTime(ep.duration) : ''}</div>
            </div>
          </div>`).join('')}
      </div>`;

    const songs = list.map(songOf);
    main.querySelectorAll('.pod-ep').forEach((row) => {
      row.addEventListener('click', () => {
        const i = Number(row.dataset.i) || 0;
        playSongs(i, songs);
      });
    });
    const playAll = main.querySelector('#podPlayAll');
    if (playAll) playAll.addEventListener('click', () => playSongs(0, songs));
  }

  function playSongs(index, songs) {
    const fn = ctx().playAt;
    if (typeof fn === 'function') {
      fn(index, songs);
      return;
    }
    toast('播放接口未就绪（window.FNM.ctx.playAt）');
  }

  function renderLoading() {
    const main = root && root.querySelector('#podMain');
    if (main) main.innerHTML = '<div class="pod-empty">正在拉取节目列表…</div>';
  }

  function renderError(msg) {
    const main = root && root.querySelector('#podMain');
    if (main) main.innerHTML = `<div class="pod-empty">${escapeHtml(msg)}</div>`;
  }

  function renderEmpty() {
    const main = root && root.querySelector('#podMain');
    if (main) {
      main.innerHTML = `
        <div class="pod-empty big">
          <div class="pod-empty-ico">${ICON.rss}</div>
          <div class="pod-empty-t">还没有订阅播客</div>
          <div class="pod-empty-d">在上方输入播客 RSS 地址，例如小宇宙、喜马拉雅节目页里的订阅链接</div>
        </div>`;
    }
  }

  /* ---- 销毁 ---- */
  function destroy() {
    if (root) root.innerHTML = '';
    root = null;
    episodes = [];
    feeds = [];
    currentUrl = '';
    cache = new Map();
  }

  window.FNM.podcast = { render: render, destroy: destroy };
})();