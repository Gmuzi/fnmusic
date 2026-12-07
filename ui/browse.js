/* 发现页：歌手 / 专辑 / 风格 浏览 + 歌手详情
 * ------------------------------------------------------------------
 * 数据来自 fnmusic-server：/api/artists /api/albums /api/artist /api/genres /api/genre
 * 请求必须走 Rust 的 http_fetch —— 打包后的 CSP 没放开 connect-src，
 * 页面里直接 fetch 会被拦；图片可以直连（img-src 已允许 http/https）。
 *
 * 兼容：服务端连不上 / 老版本没有这些接口时，退回本地曲库聚合，
 * 只是没有头像和封面，页面本身不空。歌曲列表永远用本地 song 对象播，
 * 服务端返回的行只用来对 id，避免拿不到可播地址。
 */
(function () {
  const FNM = (window.FNM = window.FNM || {});
  const enc = encodeURIComponent;

  /* B = 这个模块自己的页面状态；切视图不销毁，返回时能原位复原 */
  const B = { mode: 'home', genre: '', artist: '', tab: 'songs', scroll: 0, restore: null };
  const idxCache = { data: null, at: 0 };
  let lastCount = -1;
  const IDX_TTL = 60000;

  /* ---------------- 基础 ---------------- */
  function st() {
    const c = window.FNM.ctx;
    return (c && c.state) || {};
  }
  function ctx() { return window.FNM.ctx || {}; }
  function conf() { const s = st(); return (s.cfg && s.cfg.cloud) || {}; }
  function base() { return String(conf().baseUrl || '').replace(/\/+$/, ''); }
  function token() { return String(conf().token || ''); }
  function online() { return !!(base() && token()); }
  function songs() { return st().songs || []; }
  function toast(msg) { if (ctx().toast) ctx().toast(msg); }

  function invoke(cmd, args) {
    const core = window.__TAURI__ && window.__TAURI__.core;
    if (!core) return Promise.reject(new Error('当前环境不支持本地请求'));
    return core.invoke(cmd, args);
  }

  async function api(path) {
    const r = await invoke('http_fetch', {
      url: base() + path,
      method: 'GET',
      headers: { Authorization: 'Bearer ' + token() },
    });
    if (!r || !r.ok) throw new Error((r && r.message) || '网络错误');
    if (r.statusCode && r.statusCode !== 200) throw new Error('HTTP ' + r.statusCode);
    return JSON.parse(r.body || '{}');
  }

  function imgUrl(kind, q) {
    if (!online()) return '';
    const parts = ['token=' + enc(token())];
    Object.keys(q || {}).forEach((k) => {
      const v = q[k];
      if (v !== null && v !== undefined && String(v) !== '') parts.push(enc(k) + '=' + enc(v));
    });
    return base() + '/api/img/' + kind + '?' + parts.join('&');
  }

  /* ---------------- DOM 小工具 ---------------- */
  function el(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }
  function btn(cls, label, onClick) {
    const b = el('button', cls, label);
    b.type = 'button';
    if (onClick) b.addEventListener('click', onClick);
    return b;
  }
  function firstChar(name) {
    const s = String(name || '').trim();
    return s ? s.slice(0, 1) : '♪';
  }
  function norm(s) { return String(s == null ? '' : s).trim().toLowerCase(); }

  /* 封面：先铺底色首字，有网络图就盖上；图挂了自动退回首字 */
  function cover(cls, letter, src) {
    const c = el('div', 'bw-cover ' + cls);
    c.appendChild(el('span', 'bw-ph', letter));
    if (src) {
      const im = document.createElement('img');
      im.alt = '';
      im.loading = 'lazy';
      im.decoding = 'async';
      im.addEventListener('error', function () { im.remove(); });
      im.src = src;
      c.appendChild(im);
    }
    return c;
  }

  function grid(nodes, cls) {
    const g = el('div', cls || 'bw-grid');
    nodes.forEach((n) => g.appendChild(n));
    return g;
  }

  /* ---------------- 本地聚合（服务端不在时的兜底） ---------------- */
  function localArtists() {
    const m = new Map();
    songs().forEach((s) => {
      const name = String(s.artist || '未知歌手').trim();
      const k = norm(name);
      let e = m.get(k);
      if (!e) { e = { name: name, n: 0, albums: new Set(), img: false }; m.set(k, e); }
      e.n++;
      if (s.album) e.albums.add(String(s.album).trim());
    });
    return Array.from(m.values()).map((e) => ({ name: e.name, n: e.n, albums: e.albums.size, img: false }));
  }
  function localAlbums() {
    const m = new Map();
    songs().forEach((s) => {
      const album = String(s.album || '').trim();
      if (!album) return;
      const artist = String(s.artist || '').trim();
      const k = norm(artist) + '\u0000' + norm(album);
      let e = m.get(k);
      if (!e) { e = { album: album, artist: artist, n: 0, year: s.year || '', lang: s.lang || '', img: false }; m.set(k, e); }
      e.n++;
      if (!e.year && s.year) e.year = s.year;
      if (!e.lang && s.lang) e.lang = s.lang;
    });
    return Array.from(m.values());
  }
  function localGenres() {
    const m = new Map();
    songs().forEach((s) => {
      const g = String(s.genre || '').trim();
      if (!g) return;
      m.set(g, (m.get(g) || 0) + 1);
    });
    return Array.from(m.entries()).map((e) => ({ name: e[0], n: e[1], artists: 0 }));
  }

  /* 一次拿齐三份索引；60 秒内复用，来回切页不重复打服务端 */
  async function loadIndex() {
    // 曲库首数变了（同步完 / 换账号）说明缓存的统计已经过时
    const cnt = songs().length;
    if (cnt !== lastCount) { lastCount = cnt; idxCache.data = null; }
    if (idxCache.data && Date.now() - idxCache.at < IDX_TTL) return idxCache.data;
    const out = { artists: localArtists(), albums: localAlbums(), genres: localGenres(), online: false };
    if (online()) {
      const [a, b, g] = await Promise.all([
        api('/api/artists').catch(() => null),
        api('/api/albums').catch(() => null),
        api('/api/genres').catch(() => null),
      ]);
      if (a && Array.isArray(a.artists) && a.artists.length) { out.artists = a.artists; out.online = true; }
      if (b && Array.isArray(b.albums) && b.albums.length) out.albums = b.albums;
      if (g && Array.isArray(g.genres) && g.genres.length) out.genres = g.genres;
    }
    idxCache.data = out;
    idxCache.at = Date.now();
    return out;
  }
  function dropIndex() { idxCache.data = null; idxCache.at = 0; }

  /* ---------------- 字母分区 ---------------- */
  let pyMapCache = null;
  function pyMap() {
    if (pyMapCache) return pyMapCache;
    pyMapCache = new Map();
    const d = window.FNM && window.FNM.pinyinDict;
    if (d && typeof d.chars === 'string' && typeof d.pinyins === 'string') {
      const ps = d.pinyins.split(',');
      const cs = d.chars;
      for (let i = 0; i < cs.length && i < ps.length; i++) pyMapCache.set(cs.charAt(i), ps[i]);
    }
    return pyMapCache;
  }
  function initialOf(name) {
    const s = String(name || '').trim();
    if (!s) return '#';
    const c = s.charAt(0);
    if (/[A-Za-z]/.test(c)) return c.toUpperCase();
    if (!/[\u4e00-\u9fa5]/.test(c)) return '#';
    const py = pyMap().get(c);
    return py ? py.charAt(0).toUpperCase() : '#';
  }
  const LETTERS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'.split('').concat(['#']);
  const coll = new Intl.Collator('zh-Hans-CN', { sensitivity: 'base' });

  function groupByLetter(list) {
    const m = new Map();
    list.forEach((it) => {
      const L = initialOf(it.name || it.album);
      if (!m.has(L)) m.set(L, []);
      m.get(L).push(it);
    });
    return LETTERS.filter((L) => m.has(L)).map((L) => ({
      letter: L,
      items: m.get(L).sort((x, y) => coll.compare(String(x.name || x.album), String(y.name || y.album))),
    }));
  }

  /* ---------------- 卡片 ---------------- */
  function artistCard(a) {
    const card = el('div', 'bw-card');
    const src = a.img === false ? '' : imgUrl('artist', { name: a.name });
    card.appendChild(cover('is-round', firstChar(a.name), src));
    card.appendChild(el('div', 'bw-name', a.name || '未知歌手'));
    card.appendChild(el('div', 'bw-meta', (a.n || 0) + ' 首' + (a.albums ? ' · ' + a.albums + ' 张' : '')));
    card.addEventListener('click', () => openArtist(a.name));
    return card;
  }

  function albumCard(a, opts) {
    const card = el('div', 'bw-card');
    const src = a.img === false ? '' : imgUrl('album', { artist: a.artist, album: a.album });
    const name = a.album || '未知专辑';
    card.appendChild(cover('is-square', firstChar(name), src));
    card.appendChild(el('div', 'bw-name', name));
    const bits = [];
    // 专辑网格里同一歌手会连成一片，歌手详情里的专辑墙就不用再重复一遍歌手名
    if (a.artist && !(opts && opts.hideArtist)) bits.push(a.artist);
    if (a.year) bits.push(String(a.year));
    if (a.n) bits.push(a.n + ' 首');
    card.appendChild(el('div', 'bw-meta', bits.join(' · ') || '—'));
    card.addEventListener('click', () => openAlbum(name));
    return card;
  }

  /* ---------------- 页面骨架 ---------------- */
  function pageHead(title, sub) {
    const h = el('div', 'bw-head');
    h.appendChild(el('h1', 'bw-h1', title));
    if (sub) h.appendChild(el('div', 'bw-sub', sub));
    return h;
  }
  function backBar(title, backLabel, onClick) {
    const bar = el('div', 'bw-bar');
    bar.appendChild(btn('bw-back', backLabel, onClick));
    bar.appendChild(el('span', 'bw-bar-title', title));
    return bar;
  }
  function section(title, count, moreLabel, onMore, body) {
    const sec = el('section', 'bw-sec');
    const head = el('div', 'bw-sec-head');
    const left = el('div', 'bw-sec-left');
    left.appendChild(el('h2', 'bw-sec-title', title));
    if (count) left.appendChild(el('span', 'bw-sec-count', count));
    head.appendChild(left);
    if (moreLabel && onMore) head.appendChild(btn('bw-more', moreLabel, onMore));
    sec.appendChild(head);
    sec.appendChild(body);
    return sec;
  }

  /* ---------------- 导航 ---------------- */
  function nav(view) {
    if (typeof window.setView === 'function') window.setView(view);
  }
  function openArtist(name) {
    B.artist = String(name || '');
    B.tab = 'songs';
    const sc = document.getElementById('main');
    B.scroll = sc ? sc.scrollTop : 0;
    nav('artist');
  }
  function openAlbum(name) {
    if (ctx().openCollection) ctx().openCollection('album', name);
  }
  function playList(list) {
    if (!list || !list.length) { toast('没有可播放的歌'); return; }
    if (ctx().playAt) ctx().playAt(0, list);
  }
  function shuffle(list) {
    const q = list.slice();
    for (let i = q.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      const t = q[i]; q[i] = q[j]; q[j] = t;
    }
    return q;
  }

  /* ---------------- 发现（首页） ---------------- */
  async function renderBrowse(box) {
    if (B.mode === 'artists') return renderAllArtists(box);
    if (B.mode === 'albums') return renderAllAlbums(box);
    if (B.mode === 'genre') return renderGenre(box);

    box.innerHTML = '';
    const page = el('div', 'bw-page');
    box.appendChild(page);
    page.appendChild(pageHead('发现', '按歌手、专辑、风格逛一遍曲库'));
    const loading = el('div', 'bw-loading', '正在读取曲库…');
    page.appendChild(loading);

    let idx;
    try { idx = await loadIndex(); } catch (e) { idx = { artists: localArtists(), albums: localAlbums(), genres: [] }; }
    loading.remove();

    if (!idx.artists.length && !idx.albums.length) {
      page.appendChild(el('div', 'bw-empty', '曲库还是空的：先在「设置」里登录服务端并同步曲库。'));
      return;
    }

    const topArtists = idx.artists.slice().sort((a, b) => (b.n || 0) - (a.n || 0)).slice(0, 18);
    page.appendChild(section(
      '歌手', idx.artists.length + ' 位', '全部歌手 ›',
      () => { B.mode = 'artists'; nav('browse'); },
      grid(topArtists.map(artistCard), 'bw-grid bw-grid-artist')
    ));

    const topAlbums = idx.albums.slice().sort((a, b) => (b.n || 0) - (a.n || 0)).slice(0, 12);
    page.appendChild(section(
      '专辑', idx.albums.length + ' 张', '全部专辑 ›',
      () => { B.mode = 'albums'; nav('browse'); },
      grid(topAlbums.map(albumCard), 'bw-grid bw-grid-album')
    ));

    const genres = idx.genres.filter((g) => g && g.n).sort((a, b) => b.n - a.n).slice(0, 16);
    if (genres.length) {
      const chips = el('div', 'bw-chips');
      genres.forEach((g) => {
        const label = (g.name || '未标注') + ' · ' + g.n + ' 首';
        const chip = btn('bw-chip', label, () => { B.genre = g.name || ''; B.mode = 'genre'; nav('browse'); });
        chips.appendChild(chip);
      });
      page.appendChild(section('音乐风格', genres.length + ' 类', '', null, chips));
    }

    if (B.restore !== null) {
      const sc = document.getElementById('main');
      if (sc) sc.scrollTop = B.restore;
      B.restore = null;
    }
  }

  /* ---------------- 全部歌手（字母分区） ---------------- */
  async function renderAllArtists(box) {
    box.innerHTML = '';
    const page = el('div', 'bw-page');
    box.appendChild(page);
    page.appendChild(backBar('全部歌手', '‹ 发现', () => { B.mode = 'home'; B.restore = 0; nav('browse'); }));

    const idx = await loadIndex();
    const groups = groupByLetter(idx.artists);
    if (!groups.length) { page.appendChild(el('div', 'bw-empty', '还没有歌手信息。')); return; }

    page.appendChild(el('div', 'bw-sub', idx.artists.length + ' 位歌手' + (idx.online ? '' : '（服务端未连接，按本地曲库统计）')));

    const jump = el('div', 'bw-jump');
    groups.forEach((g) => {
      jump.appendChild(btn('bw-jbtn', g.letter, () => {
        const t = document.getElementById('bwG-' + g.letter);
        if (t) t.scrollIntoView({ block: 'start', behavior: 'smooth' });
      }));
    });
    page.appendChild(jump);

    groups.forEach((g) => {
      const sec = el('div', 'bw-group');
      sec.id = 'bwG-' + g.letter;
      const head = el('div', 'bw-group-head');
      head.appendChild(el('span', 'bw-group-l', g.letter));
      head.appendChild(el('span', 'bw-group-n', g.items.length + ' 位'));
      sec.appendChild(head);
      sec.appendChild(grid(g.items.map(artistCard), 'bw-grid bw-grid-artist'));
      page.appendChild(sec);
    });
  }

  /* ---------------- 全部专辑 ---------------- */
  async function renderAllAlbums(box) {
    box.innerHTML = '';
    const page = el('div', 'bw-page');
    box.appendChild(page);
    page.appendChild(backBar('全部专辑', '‹ 发现', () => { B.mode = 'home'; B.restore = 0; nav('browse'); }));

    const idx = await loadIndex();
    const list = idx.albums.slice().sort((a, b) => {
      const ya = parseInt(a.year, 10) || 0;
      const yb = parseInt(b.year, 10) || 0;
      if (yb !== ya) return yb - ya;
      return coll.compare(String(a.album || ''), String(b.album || ''));
    });
    if (!list.length) { page.appendChild(el('div', 'bw-empty', '还没有专辑信息。')); return; }
    page.appendChild(el('div', 'bw-sub', list.length + ' 张专辑' + (idx.online ? ' · 按年代从新到旧' : '（服务端未连接，按本地曲库统计）')));
    page.appendChild(grid(list.map(albumCard), 'bw-grid bw-grid-album'));
  }

  /* ---------------- 风格详情 ---------------- */
  async function renderGenre(box) {
    box.innerHTML = '';
    const page = el('div', 'bw-page');
    box.appendChild(page);
    page.appendChild(backBar('音乐风格', '‹ 发现', () => { B.mode = 'home'; B.restore = 0; nav('browse'); }));

    const name = B.genre || '';
    const head = el('div', 'bw-head');
    head.appendChild(el('h1', 'bw-h1', name || '未标注风格'));
    page.appendChild(head);

    let rows = [];
    let stat = '';
    // name 为空表示「未标注风格」，服务端不认空名，直接按本地标签筛
    if (online() && name) {
      try {
        const g = await api('/api/genre?name=' + enc(name));
        rows = (g && g.songs) || [];
        stat = (g.n || rows.length) + ' 首' + (g.artists ? ' · ' + g.artists + ' 位歌手' : '');
      } catch (e) { /* 老服务端没有这个接口，走下面的本地分组 */ }
    }
    let list = mapToLocal(rows);
    if (!list.length && name) {
      list = songs().filter((s) => norm(s.genre) === norm(name));
    }
    page.appendChild(el('div', 'bw-sub', stat || (list.length + ' 首')));

    const acts = el('div', 'bw-acts');
    acts.appendChild(btn('bw-btn primary', '随机混合', () => playList(shuffle(list))));
    acts.appendChild(btn('bw-btn', '顺序播放', () => playList(list)));
    page.appendChild(acts);

    if (!list.length) { page.appendChild(el('div', 'bw-empty', '这个风格下暂时没有可播放的歌。')); return; }
    const box2 = el('div', 'song-list bw-songs');
    page.appendChild(box2);
    if (window.renderSongList) window.renderSongList(list, box2);
  }

  function mapToLocal(rows) {
    if (!rows || !rows.length) return [];
    const byId = new Map();
    songs().forEach((s) => { if (s && s.id) byId.set(s.id, s); });
    const out = [];
    rows.forEach((r) => {
      const s = byId.get(r && r.id);
      if (s) out.push(s);
    });
    return out;
  }

  /* ---------------- 歌手详情 ---------------- */
  function songsOfArtist(name) {
    const k = norm(name);
    return songs().filter((s) => norm(s.artist) === k);
  }
  function albumsOfArtist(list) {
    const m = new Map();
    list.forEach((s) => {
      const album = String(s.album || '').trim();
      if (!album) return;
      let e = m.get(album);
      if (!e) { e = { album: album, artist: s.artist, n: 0, year: s.year || '', lang: s.lang || '' }; m.set(album, e); }
      e.n++;
      if (!e.year && s.year) e.year = s.year;
      if (!e.lang && s.lang) e.lang = s.lang;
    });
    return Array.from(m.values());
  }

  function renderArtist(box) {
    const name = B.artist || '';
    box.innerHTML = '';
    const page = el('div', 'bw-page bw-detail');
    box.appendChild(page);
    page.appendChild(backBar('歌手', '‹ 发现', () => {
      B.mode = 'home';
      B.restore = B.scroll || 0;
      nav('browse');
    }));

    const list = songsOfArtist(name);
    const albums = albumsOfArtist(list);

    const hero = el('div', 'bw-hero');
    const av = el('div', 'bw-avatar');
    av.appendChild(el('span', 'bw-ph', firstChar(name)));
    const src = imgUrl('artist', { name: name });
    if (src) {
      const im = document.createElement('img');
      im.alt = '';
      im.decoding = 'async';
      im.addEventListener('error', function () { im.remove(); });
      im.src = src;
      av.appendChild(im);
    }
    hero.appendChild(av);

    const info = el('div', 'bw-hero-info');
    info.appendChild(el('h1', 'bw-hero-name', name || '未知歌手'));
    info.appendChild(el('div', 'bw-hero-stat', list.length + ' 首 · ' + albums.length + ' 张专辑'));
    const desc = el('p', 'bw-desc', '');
    info.appendChild(desc);
    const acts = el('div', 'bw-acts');
    acts.appendChild(btn('bw-btn primary', '播放全部', () => playList(list)));
    acts.appendChild(btn('bw-btn', '随机播放', () => playList(shuffle(list))));
    info.appendChild(acts);
    hero.appendChild(info);
    page.appendChild(hero);

    const tabs = el('div', 'bw-tabs');
    const pane = el('div', 'bw-pane');
    const tSongs = btn('bw-tab', '歌曲 ' + list.length, () => { B.tab = 'songs'; paint(); });
    const tAlbums = btn('bw-tab', '专辑 ' + albums.length, () => { B.tab = 'albums'; paint(); });
    tabs.appendChild(tSongs);
    tabs.appendChild(tAlbums);
    page.appendChild(tabs);
    page.appendChild(pane);

    function paint() {
      tSongs.classList.toggle('on', B.tab === 'songs');
      tAlbums.classList.toggle('on', B.tab === 'albums');
      pane.innerHTML = '';
      if (B.tab === 'songs') {
        if (!list.length) { pane.appendChild(el('div', 'bw-empty', '这个歌手的歌不在本机曲库里。')); return; }
        const box2 = el('div', 'song-list bw-songs');
        pane.appendChild(box2);
        if (window.renderSongList) window.renderSongList(list, box2);
      } else {
        if (!albums.length) { pane.appendChild(el('div', 'bw-empty', '没有专辑信息。')); return; }
        pane.appendChild(grid(albums.map((a) => albumCard(a, { hideArtist: true })), 'bw-grid bw-grid-album'));
      }
    }
    paint();

    if (online()) {
      api('/api/artist?name=' + enc(name)).then((m) => {
        const d = String((m && m.desc) || '').trim();
        if (d) desc.textContent = d;
        else desc.remove();
      }).catch(() => desc.remove());
    } else {
      desc.remove();
    }
  }

  /* ---------------- 对外 ---------------- */
  function render(box, view) {
    if (!box) return;
    if (view === 'artist') { renderArtist(box); return; }
    renderBrowse(box);
  }

  FNM.browse = {
    render: render,
    openArtist: openArtist,
    // 曲库变了（同步/扫描完）就把索引缓存作废，下次进来重新统计
    invalidate: dropIndex,
  };
})();
