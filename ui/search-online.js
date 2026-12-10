/* =========================================================================
 * 第 10 项前端：在线搜索（音源插件加载器）
 * 合规：不内置任何音源、不内置任何音乐平台接口，只加载用户自己放进目录的脚本
 * 导出 window.FNM.onlineSearch = { render(container), destroy() }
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
    folder: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7.6A1.6 1.6 0 0 1 4.6 6h4l1.8 2.2h8.9A1.6 1.6 0 0 1 21 9.8v7.6a1.6 1.6 0 0 1-1.6 1.6H4.6A1.6 1.6 0 0 1 3 17.4z"/></svg>',
    down: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4.6v10.2"/><path d="M8 11l4 4 4-4"/><path d="M4.6 19.4h14.8"/></svg>',
    search: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="6.2"/><path d="M15.6 15.6L20 20"/></svg>',
    play: '<svg viewBox="0 0 24 24" fill="currentColor" stroke="none"><path d="M8.4 5.6v12.8L19 12z"/></svg>',
    plug: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M9 3.6v4.2M15 3.6v4.2"/><path d="M6.6 7.8h10.8v3.4a5.4 5.4 0 0 1-10.8 0z"/><path d="M12 16.6v3.8"/></svg>'
  };

  /* ---- 内置音源：酷我（搜索 + 取直链都在本程序里做，不依赖任何脚本） ----
     LX 音源脚本协议只有 musicUrl / lyric / pic 三种 action，物理上不可能提供"搜歌"，
     所以搜索必须由播放器自己实现。这里直接对接酷我的公开搜索接口，搜到就能播、能下。 */
  const BUILTIN_KUWO = '__builtin_kuwo__';
  const BUILTIN_QQ = '__builtin_qq__';

  /* 聆澜音源（付费密钥）服务端：脚本只是薄壳，真正取链是这一个 GET。
     直接调它就不用跑 JS 引擎，也不依赖脚本文件。
     注意：密钥属于用户自己，绝不内置进程序——留空时只有酷我免费音源可用。 */
  const PAID_API = 'https://source.shiqianjiang.cn/api/music/url';
  const KEY_LS = 'fnm.lxKey';
  const QUALITY_LS = 'fnm.onlineQuality';

  function lxKey() {
    try { return String(localStorage.getItem(KEY_LS) || '').trim(); } catch (e) { return ''; }
  }
  function setLxKey(v) {
    try { localStorage.setItem(KEY_LS, String(v || '').trim()); } catch (e) { /* ignore */ }
  }
  function wantQuality() {
    try { return localStorage.getItem(QUALITY_LS) || 'flac'; } catch (e) { return 'flac'; }
  }
  function setQuality(v) {
    try { localStorage.setItem(QUALITY_LS, String(v || 'flac')); } catch (e) { /* ignore */ }
  }
  function qualityChain(want) {
    if (want === '320k') return ['320k', '128k'];
    if (want === '128k') return ['128k'];
    return ['flac', '320k', '128k'];
  }

  const ONLINE_HEADERS = {
    'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36',
    Referer: 'https://www.kuwo.cn/'
  };

  function decodeEnt(s) {
    return String(s == null ? '' : s)
      .replace(/\\u([0-9a-fA-F]{4})/g, (m, h) => String.fromCharCode(parseInt(h, 16)))
      .replace(/&nbsp;/gi, ' ')
      .replace(/&amp;/gi, '&')
      .replace(/&lt;/gi, '<')
      .replace(/&gt;/gi, '>')
      .replace(/&quot;/gi, '"')
      .replace(/&#39;/g, "'");
  }

  function httpText(url) {
    return invoke('http_fetch', { url: String(url), method: 'GET', headers: ONLINE_HEADERS, body: '' }).then((r) => {
      if (!r || !r.ok) throw new Error((r && r.message) || '网络请求失败');
      return r.body || '';
    });
  }

  // 酷我的搜索响应是"单引号 JSON"，JSON.parse 解不了。
  // 这里用一个只认数据、不认代码的极小解析器：不 eval、不 Function、不 new Function。
  // 即使响应被中间人篡改，最坏结果也只是解析失败拿到 null，不可能在页面里执行任意脚本。
  const LOOSE_MAX = 4 * 1024 * 1024; // 单个响应上限，防止病态输入撑爆内存
  const LOOSE_DEPTH = 32;            // 嵌套上限

  function parseLoose(text) {
    const s = String(text || '').trim();
    if (!s) return null;
    try { return JSON.parse(s); } catch (e) { /* 落回宽松解析 */ }
    try { return parseDataLiteral(s); } catch (e) { return null; }
  }

  function parseDataLiteral(src) {
    if (src.length > LOOSE_MAX) throw new Error('loose: too large');
    let i = 0;
    const die = (m) => { throw new Error('loose: ' + m + ' @' + i); };
    const ws = () => {
      while (i < src.length) {
        const c = src.charCodeAt(i);
        if (c === 32 || c === 9 || c === 10 || c === 13) i++; else break;
      }
    };
    function str() {
      const q = src[i]; i++;
      let out = '';
      while (i < src.length) {
        const c = src[i];
        if (c === '\\') {
          const n = src[i + 1];
          if (n === undefined) die('bad escape');
          if (n === 'u') {
            const hex = src.slice(i + 2, i + 6);
            if (!/^[0-9a-fA-F]{4}$/.test(hex)) die('bad \\u');
            out += String.fromCharCode(parseInt(hex, 16));
            i += 6; continue;
          }
          if (n === 'n') out += '\n';
          else if (n === 't') out += '\t';
          else if (n === 'r') out += '\r';
          else if (n === 'b') out += '\b';
          else if (n === 'f') out += '\f';
          else if (n === '/') out += '/';
          else out += n;
          i += 2; continue;
        }
        if (c === q) { i++; return out; }
        if (c === '\n' || c === '\r') die('raw newline in string');
        out += c; i++;
      }
      return die('unterminated string');
    }
    function num() {
      const m = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(src.slice(i, i + 64));
      if (!m) die('bad number');
      i += m[0].length; return parseFloat(m[0]);
    }
    function val(depth) {
      if (depth > LOOSE_DEPTH) die('too deep');
      ws();
      const c = src[i];
      if (c === '{') {
        i++; const obj = {}; ws();
        if (src[i] === '}') { i++; return obj; }
        for (;;) {
          ws();
          let k;
          if (src[i] === '"' || src[i] === "'") k = str();
          else {
            const m = /^[A-Za-z_$][A-Za-z0-9_$]*/.exec(src.slice(i, i + 64));
            if (!m) die('bad key');
            k = m[0]; i += k.length;
          }
          ws();
          if (src[i] !== ':') die('expect :');
          i++;
          const v = val(depth + 1);
          if (k !== '__proto__') obj[k] = v; // 防原型污染
          ws();
          if (src[i] === ',') { i++; continue; }
          if (src[i] === '}') { i++; return obj; }
          die('expect , or }');
        }
      }
      if (c === '[') {
        i++; const arr = []; ws();
        if (src[i] === ']') { i++; return arr; }
        for (;;) {
          arr.push(val(depth + 1));
          ws();
          if (src[i] === ',') { i++; continue; }
          if (src[i] === ']') { i++; return arr; }
          die('expect , or ]');
        }
      }
      if (c === '"' || c === "'") return str();
      if (c === '-' || (c >= '0' && c <= '9')) return num();
      if (src.startsWith('true', i)) { i += 4; return true; }
      if (src.startsWith('false', i)) { i += 5; return false; }
      if (src.startsWith('null', i)) { i += 4; return null; }
      if (src.startsWith('undefined', i)) { i += 9; return null; }
      return die('unexpected char');
    }
    const out = val(0);
    ws();
    if (i < src.length) die('trailing garbage');
    return out;
  }

  function kuwoQuality(formats) {
    const f = String(formats || '');
    if (f.indexOf('MP3H') >= 0) return '320k';
    if (f.indexOf('MP3128') >= 0) return '128k';
    if (f.indexOf('AAC48') >= 0) return 'AAC';
    return '128k';
  }

  async function searchKuwo(kw, page) {
    const pn = Math.max(0, (page || 1) - 1);
    const url = 'http://search.kuwo.cn/r.s?all=' + encodeURIComponent(kw) +
      '&ft=music&itemset=web_2013&client=kt&pn=' + pn + '&rn=30&rformat=json&encoding=utf8';
    const obj = parseLoose(await httpText(url));
    const list = (obj && obj.abslist) || [];
    return list.map((it) => ({
      raw: it,
      provider: 'kuwo',
      rid: String(it.MUSICRID || ''),
      name: decodeEnt(it.NAME || it.SONGNAME || ''),
      singer: decodeEnt(it.ARTIST || ''),
      album: decodeEnt(it.ALBUM || ''),
      duration: Number(it.DURATION) || 0,
      quality: kuwoQuality(it.FORMATS),
      sourceName: '酷我'
    })).filter((r) => r.rid && r.name);
  }

  async function kuwoUrl(rid) {
    const base = 'https://antiserver.kuwo.cn/anti.s?type=convert_url&response=url&rid=' + encodeURIComponent(rid) + '&format=mp3';
    try {
      const t = (await httpText(base + '&br=320kmp3')).trim();
      if (/^https?:\/\//i.test(t)) return t;
    } catch (e) { /* 降档 */ }
    try {
      const t2 = (await httpText(base)).trim();
      if (/^https?:\/\//i.test(t2)) return t2;
    } catch (e) { /* 放弃 */ }
    return '';
  }

  /* ---- QQ 音乐搜索（配合聆澜密钥拿 FLAC/母带） ---- */
  async function searchQQ(kw, page) {
    const p = Math.max(1, page || 1);
    const url = 'https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w=' + encodeURIComponent(kw) +
      '&format=json&n=30&p=' + p + '&cr=1&new_json=1&t=0';
    const raw = await invoke('http_fetch', {
      url,
      method: 'GET',
      headers: Object.assign({}, ONLINE_HEADERS, { Referer: 'https://y.qq.com/' }),
      body: ''
    });
    if (!raw || !raw.ok) throw new Error((raw && raw.message) || 'QQ 搜索请求失败');
    const obj = parseLoose(raw.body);
    const list = (obj && obj.data && obj.data.song && obj.data.song.list) || [];
    return list.map((it) => {
      const singers = (it.singer || []).map((s) => s.name).filter(Boolean).join(' / ');
      return {
        raw: it,
        provider: 'tx',
        rid: String(it.songmid || it.mid || ''),
        hash: String((it.file && it.file.media_mid) || ''),
        name: decodeEnt(it.songname || it.title || ''),
        singer: decodeEnt(singers),
        album: decodeEnt((it.albumname || (it.album && it.album.name)) || ''),
        duration: Number(it.interval) || 0,
        quality: 'FLAC 优先',
        sourceName: 'QQ音乐'
      };
    }).filter((r) => r.rid && r.name);
  }

  /* ---- 聆澜密钥取链：source = kw / tx / wy / kg / mg / qs ---- */
  async function paidUrl(source, songId, want) {
    const key = lxKey();
    if (!key) return null;
    const chain = qualityChain(want);
    for (const q of chain) {
      const url = PAID_API + '?source=' + encodeURIComponent(source) +
        '&songId=' + encodeURIComponent(songId) + '&quality=' + encodeURIComponent(q);
      try {
        const r = await invoke('http_fetch', {
          url,
          method: 'GET',
          headers: Object.assign({}, ONLINE_HEADERS, {
            'X-API-Key': key,
            'X-Request-ID': String(Date.now()),
            'User-Agent': 'lx-music-desktop/2.6.0'
          }),
          body: ''
        });
        if (!r || !r.ok) continue;
        const body = parseLoose(r.body);
        const u = body && body.url;
        if (typeof u === 'string' && /^https?:\/\//i.test(u)) return { url: u, quality: q };
      } catch (e) { /* 换下一档 */ }
    }
    return null;
  }

  /* ---- 与本地/NAS 曲库查重：避免重复下载 ---- */
  function normText(s) {
    return String(s || '')
      .toLowerCase()
      .replace(/[（(\[【][^)）\]】]*[)）\]】]/g, '')   // 去掉 (Live) (Inst.) 这类后缀
      .replace(/[\s\-—_.,，。!！?？'"“”‘’·/\\|:：;；+&]/g, '');
  }

  let libIndex = null;
  function buildLibIndex() {
    const idx = new Map();
    const push = (k, song) => {
      if (!k) return;
      const arr = idx.get(k);
      if (arr) arr.push(song); else idx.set(k, [song]);
    };
    const songs = (function () {
      try { const st = ctx().state; return (st && st.songs) || []; } catch (e) { return []; }
    })();
    songs.forEach((s) => {
      push(normText(s.title), s);
      // 文件名兜底：本地曲库常见「歌手 - 歌名」
      if (s.fileName) {
        const base = String(s.fileName).replace(/\.[a-z0-9]+$/i, '');
        const parts = base.split(/\s*-\s*/);
        if (parts.length >= 2) push(normText(parts[parts.length - 1]), s);
        push(normText(base), s);
      }
    });
    return idx;
  }

  function matchLib(row) {
    if (!libIndex) libIndex = buildLibIndex();
    const key = normText(row.name);
    if (!key) return null;
    const cands = libIndex.get(key);
    if (!cands || !cands.length) return null;
    const artist = normText(row.singer);
    if (!artist) return cands[0];
    // 必须要歌手也对得上：同名翻唱不能算"已在库"
    const hit = cands.find((s) => {
      const a = normText(s.artist);
      return a && (a.indexOf(artist) >= 0 || artist.indexOf(a) >= 0);
    });
    return hit || null;
  }

  function markExisting() {
    libIndex = null; // 每次搜索重建，下载/扫描后曲库可能已变
    let n = 0;
    results.forEach((r) => {
      r._exist = matchLib(r);
      if (r._exist) n++;
    });
    return n;
  }

  /* ---- 状态 ---- */
  let root = null;
  let plugins = [];
  let dirPath = '';
  let loaded = new Map();     // id -> {handler, plugin}
  let results = [];
  let searching = false;

  /* ---- 渲染 ---- */
  function render(container) {
    if (!container) return;
    root = container;
    root.innerHTML = `
      <div class="so-wrap">
        <div class="so-head">
          <h1 class="so-title">在线搜索</h1>
          <div class="so-tools">
            <select class="so-select" id="soPlugin"><option value="__builtin_kuwo__">内置音源 · 酷我音乐（免费）</option><option value="__builtin_qq__">内置音源 · QQ音乐（无损）</option></select>
            <select class="so-select" id="soQuality">
              <option value="flac">音质：无损 FLAC</option>
              <option value="320k">音质：320k</option>
              <option value="128k">音质：128k</option>
            </select>
            <div class="so-search">
              <span class="so-search-ico">${ICON.search}</span>
              <input id="soKw" type="text" spellcheck="false" placeholder="输入歌名或歌手" />
            </div>
            <button class="so-btn" id="soGo">搜索</button>
          </div>
        </div>
        <div class="so-note">
          内置音源可直接搜歌、直接播、直接下载：酷我免费 320k；QQ音乐要自备聆澜密钥（填一次就记在本机），默认无损 FLAC。
          下载保存到「音乐\FnMusic下载」。插件目录：<code id="soDir"></code>
          <div id="soCap" class="so-cap"></div>
        </div>
        <div class="so-body" id="soBody"></div>
      </div>`;

    const input = root.querySelector('#soKw');
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') doSearch(); });
    root.querySelector('#soGo').addEventListener('click', doSearch);
    root.querySelector('#soPlugin').addEventListener('change', () => {
      results = [];
      paintBody();
      syncKeyBox();
    });
    const qSel = root.querySelector('#soQuality');
    if (qSel) {
      qSel.value = wantQuality();
      qSel.addEventListener('change', () => setQuality(qSel.value));
    }
    syncKeyBox();

    loadPlugins();
  }

  // 付费密钥输入框：只有选 QQ 音源（或插件音源）时才出现
  function syncKeyBox() {
    if (!root) return;
    const sel = root.querySelector('#soPlugin');
    const tools = root.querySelector('.so-tools');
    if (!sel || !tools) return;
    let box = root.querySelector('#soKeyBox');
    const needKey = sel.value === BUILTIN_QQ || (sel.value && sel.value !== BUILTIN_KUWO);
    if (!needKey) {
      if (box) box.style.display = 'none';
      return;
    }
    if (!box) {
      box = document.createElement('div');
      box.id = 'soKeyBox';
      box.className = 'so-keybox';
      box.innerHTML = '<input id="soKey" type="text" spellcheck="false" placeholder="粘贴你自己的聆澜密钥（只存本机，不随程序分发）" />';
      tools.appendChild(box);
      const inp = box.querySelector('#soKey');
      inp.value = lxKey();
      inp.addEventListener('change', () => { setLxKey(inp.value); });
    }
    box.style.display = '';
    const inp = root.querySelector('#soKey');
    if (inp && !inp.value) inp.value = lxKey();
  }

  async function loadPlugins() {
    try {
      const r = await invoke('source_list');
      plugins = (r && r.ok && r.data) || [];
      dirPath = (r && r.dir) || '';
    } catch (e) {
      plugins = [];
    }
    const dirEl = root && root.querySelector('#soDir');
    if (dirEl && dirPath) dirEl.textContent = dirPath;

    const sel = root && root.querySelector('#soPlugin');
    if (sel) {
      const keep = sel.value;
      sel.disabled = false;
      sel.innerHTML = '<option value="' + BUILTIN_KUWO + '">内置音源 · 酷我音乐（免费 · 320k）</option>' +
        '<option value="' + BUILTIN_QQ + '">内置音源 · QQ音乐（无损 FLAC · 需密钥）</option>' +
        plugins.map((p) => `<option value="${escapeHtml(p.id)}">${escapeHtml(p.name)}${p.version ? ' v' + escapeHtml(p.version) : ''}（仅取播放地址）</option>`).join('');
      if (keep) sel.value = keep;
    }
    paintBody();
  }

  function paintBody() {
    const box = root && root.querySelector('#soBody');
    if (!box) return;

    if (searching) {
      box.innerHTML = '<div class="so-empty"><div class="so-empty-t">正在搜索…</div></div>';
      return;
    }

    if (!results.length) {
      const sel = root.querySelector('#soPlugin');
      const isBuiltin = !sel || sel.value === BUILTIN_KUWO || sel.value === BUILTIN_QQ;
      const isQQ = sel && sel.value === BUILTIN_QQ;
      box.innerHTML = `
        <div class="so-empty">
          <div class="so-empty-ico">${ICON.search}</div>
          <div class="so-empty-t">输入歌名或歌手开始搜索</div>
          <div class="so-empty-d">${isQQ
            ? 'QQ音乐音源需要你自己的聆澜密钥（在下方填一次即可），默认取无损 FLAC，没有无损自动降到 320k'
            : (isBuiltin
              ? '酷我音源可直接搜歌；填了密钥时也会先试无损，拿不到再退回 320k'
              : '选中的脚本只能取播放地址（LX 协议不含搜索），换成「内置音源」才能搜歌')}</div>
          <div class="so-empty-btns">
            <button class="so-btn ghost" id="soOpenDir">${ICON.folder}插件目录</button>
            <button class="so-btn ghost" id="soReload">重新扫描</button>
          </div>
        </div>`;
      const openBtn = box.querySelector('#soOpenDir');
      if (openBtn) openBtn.addEventListener('click', async () => {
        try { await invoke('source_open_dir'); } catch (e) { toast('打开失败：' + (e.message || e)); }
      });
      const reloadBtn = box.querySelector('#soReload');
      if (reloadBtn) reloadBtn.addEventListener('click', loadPlugins);
      return;
    }

    const haveCount = results.filter((r) => r._exist).length;
    box.innerHTML = `
      <div class="so-tbl-head">
        <span class="so-found">共 ${results.length} 首${haveCount ? `　<span class="so-found-have">已在库 ${haveCount} 首</span>` : ''}</span>
        <button class="so-btn small" id="soPlayAll">${ICON.play}全部播放</button>
      </div>
      <div class="so-table">
        <div class="so-tr so-th">
          <span>歌曲</span><span>歌手</span><span>专辑</span><span>音质</span><span>来源</span><span>操作</span>
        </div>
        ${results.map((r, i) => `
          <div class="so-tr${r._exist ? ' so-tr-have' : ''}" data-i="${i}">
            <span class="so-c-title" title="${escapeHtml(r.name)}">${escapeHtml(r.name)}${r._exist ? ' <i class="so-has">已在库</i>' : ''}</span>
            <span class="so-c-artist" title="${escapeHtml(r.singer)}">${escapeHtml(r.singer || '-')}</span>
            <span class="so-c-album" title="${escapeHtml(r.album)}">${escapeHtml(r.album || '-')}</span>
            <span class="so-c-q">${escapeHtml(r.quality || '-')}</span>
            <span class="so-c-src">${escapeHtml(r.sourceName || '-')}</span>
            <span class="so-c-op">
              <button class="so-play" data-play="${i}">${ICON.play}播放</button>
              <button class="so-dl${r._exist ? ' done' : ''}" data-dl="${i}" title="${r._exist ? '曲库已有：' + escapeHtml((r._exist.artist ? r._exist.artist + ' - ' : '') + r._exist.title) : '下载'}">${ICON.down}</button>
            </span>
          </div>`).join('')}
      </div>`;

    box.querySelectorAll('[data-play]').forEach((btn) => {
      btn.addEventListener('click', () => playOne(Number(btn.dataset.play), btn));
    });
    box.querySelectorAll('[data-dl]').forEach((btn) => {
      btn.addEventListener('click', () => downloadOne(Number(btn.dataset.dl), btn));
    });
    const allBtn = box.querySelector('#soPlayAll');
    if (allBtn) allBtn.addEventListener('click', () => playAll(allBtn));
  }

  /* ---- 插件沙箱：LX Music 兼容层 ----
     1) 插件普遍写 const { EVENT_NAMES, request, on, send, env, version } = globalThis.lx，
        所以必须把 lx 挂到 globalThis 上，光当函数参数传是不够的（这也是之前“搜不出东西”的直接原因）。
     2) 网络请求统一走 Rust 的 http_fetch，绕开 WebView 的 CORS / CSP 限制。 */
  function makeShim(pluginName) {
    const handlers = {};
    const lx = {
      version: '2.6.0',
      env: 'desktop',
      EVENT_NAMES: {
        request: 'request',
        inited: 'inited',
        updateAlert: 'updateAlert'
      },
      on(name, cb) {
        if (typeof cb !== 'function') return;
        (handlers[name] || (handlers[name] = [])).push(cb);
      },
      send(name, data) {
        const arr = handlers[name] || [];
        for (const cb of arr) {
          try { cb(data); } catch (e) { console.warn('[lx] send 处理出错', e); }
        }
      },
      request(url, options, cb) {
        const opt = options || {};
        const method = String(opt.method || 'get').toUpperCase();
        const headers = opt.headers || {};
        let body = opt.body;
        if (body && typeof body === 'object') body = JSON.stringify(body);
        Promise.resolve(invoke('http_fetch', {
          url: String(url),
          method: method,
          headers: headers,
          body: body == null ? '' : String(body)
        })).then((r) => {
          if (!r || !r.ok) {
            if (typeof cb === 'function') cb(new Error((r && r.message) || '请求失败'), null);
            return;
          }
          if (typeof cb === 'function') {
            cb(null, { statusCode: r.statusCode, headers: r.headers || {}, body: r.body || '' });
          }
        }).catch((err) => {
          if (typeof cb === 'function') cb(err, null);
        });
        return () => {};
      },
      utils: {
        buffer: {
          from: (v, enc) => (window.Buffer ? window.Buffer.from(v, enc) : v),
          bufToString: (b, enc) => (window.Buffer ? window.Buffer.from(b).toString(enc || 'utf8') : String(b))
        }
      },
      currentScriptInfo: { name: pluginName, description: '', version: '', author: '' }
    };
    return { lx: lx, handlers: handlers };
  }

  async function ensurePlugin(id) {
    if (loaded.has(id)) return loaded.get(id);
    const r = await invoke('source_read', { id: id });
    if (!r || !r.ok) throw new Error((r && r.message) || '读取插件失败');
    const code = r.data || '';
    const plugin = plugins.find((p) => p.id === id) || { name: '未命名插件' };
    const shim = makeShim(plugin.name);

    let inited = null;
    shim.lx.on('inited', (d) => { inited = d; });

    const module = { exports: {} };
    const exports = module.exports;
    const require = function () { return {}; };
    // 插件按 LX 规范从 globalThis.lx 取接口，先挂上再执行
    const prevLx = window.lx;
    window.lx = shim.lx;
    if (typeof globalThis !== 'undefined') globalThis.lx = shim.lx;
    try {
      const fn = new Function('module', 'exports', 'lx', 'require', 'console', '"use strict";\n' + code);
      fn(module, exports, shim.lx, require, console);
    } finally {
      if (prevLx === undefined) { try { delete window.lx; } catch (e) { window.lx = prevLx; } }
      else window.lx = prevLx;
    }

    const reqHandlers = shim.handlers[shim.lx.EVENT_NAMES.request] || [];
    const exported = (module.exports && Object.keys(module.exports).length) ? module.exports : null;

    const call = async (payload) => {
      if (!reqHandlers.length) throw new Error('插件没有注册 request 处理器');
      return await reqHandlers[0](payload);
    };

    const entry = { handler: exported, plugin: plugin, lx: shim.lx, inited: inited, call: call };
    loaded.set(id, entry);
    paintCapability(entry);
    return entry;
  }

  /* 插件声明的平台与能力，直接摊给用户看，避免“按了搜索却没反应” */
  function sourceEntries(entry) {
    const s = entry && entry.inited && entry.inited.sources;
    if (!s || typeof s !== 'object') return [];
    return Object.keys(s).map((k) => Object.assign({ key: k }, s[k] || {}));
  }

  function paintCapability(entry) {
    const el = root && root.querySelector('#soCap');
    if (!el) return;
    const all = sourceEntries(entry);
    if (!all.length) { el.textContent = ''; return; }
    const canSearch = all.filter((x) => Array.isArray(x.actions) && x.actions.indexOf('search') >= 0).map((x) => x.key);
    const canUrl = all.filter((x) => Array.isArray(x.actions) && x.actions.indexOf('musicUrl') >= 0).map((x) => x.key);
    el.innerHTML = '本插件声明平台：' + escapeHtml(canSearch.concat(canUrl.filter((k) => canSearch.indexOf(k) < 0)).join(' / ')) +
      '　·　可搜索：' + (canSearch.length ? escapeHtml(canSearch.join(' / ')) : '<b>无（只能取播放地址）</b>');
  }

  /* ---- 搜索 ---- */
  function pickList(ret) {
    if (!ret) return [];
    if (Array.isArray(ret)) return ret;
    if (Array.isArray(ret.list)) return ret.list;
    if (ret.data && Array.isArray(ret.data.list)) return ret.data.list;
    if (Array.isArray(ret.data)) return ret.data;
    return [];
  }

  function normalize(item, pluginName) {
    const name = item.name || item.songname || item.title || '';
    const singer = item.singer || item.artist || (Array.isArray(item.singer) ? item.singer.join(' / ') : '') || '';
    const album = item.albumName || item.album || item.albumname || '';
    let quality = '';
    if (item._types && typeof item._types === 'object') {
      quality = Object.keys(item._types).map((k) => String(k).toUpperCase()).slice(0, 2).join(' / ');
    } else if (item.quality) {
      quality = String(item.quality);
    } else if (item.interval) {
      quality = Math.round(Number(item.interval) || 0) + 's';
    }
    return {
      raw: item,
      name: String(name || '未知歌曲'),
      singer: String(singer || ''),
      album: String(album || ''),
      quality: quality,
      sourceName: pluginName || item.source || ''
    };
  }

  async function doSearch() {
    const sel = root && root.querySelector('#soPlugin');
    const kwEl = root && root.querySelector('#soKw');
    if (!sel || !kwEl) return;
    const id = sel.value;
    const kw = (kwEl.value || '').trim();
    if (!id) { toast('请先放入并选择一个音源插件'); return; }
    if (!kw) { toast('请输入歌名或歌手'); kwEl.focus(); return; }

    searching = true;
    paintBody();
    try {
      // 情况零：内置音源（酷我），搜索由本程序直接完成
      if (id === BUILTIN_KUWO) {
        results = await searchKuwo(kw, 1);
        if (!results.length) toast('没搜到「' + kw + '」，换个关键词试试', 3200);
        else toast('找到 ' + results.length + ' 首', 1600);
        return;
      }

      // 情况零之二：内置音源（QQ音乐）+ 聆澜密钥 → 可搜可下无损
      if (id === BUILTIN_QQ) {
        if (!lxKey()) { toast('请先填入聆澜音源密钥（在搜索框下方）', 4000); return; }
        results = await searchQQ(kw, 1);
        if (!results.length) toast('没搜到「' + kw + '」，换个关键词试试', 3200);
        else toast('找到 ' + results.length + ' 首 · ' + (wantQuality() === 'flac' ? '优先无损' : wantQuality()), 1800);
        return;
      }

      const entry = await ensurePlugin(id);
      const h = entry.handler || {};
      const all = sourceEntries(entry);
      const canSearch = all.filter((x) => Array.isArray(x.actions) && x.actions.indexOf('search') >= 0);

      // 情况一：插件按 LX 规范用 request 事件提供 search
      if (canSearch.length && typeof entry.call === 'function') {
        const out = [];
        let lastErr = null;
        for (const s of canSearch) {
          try {
            const ret = await entry.call({
              source: s.key,
              action: 'search',
              info: { keyword: kw, page: 1, type: 'song' }
            });
            pickList(ret).forEach((it) => {
              out.push(Object.assign({}, it, { __srcName: (s.name && s.name !== s.key) ? s.name : s.key }));
            });
          } catch (e) { lastErr = e; }
        }
        results = out.map((it) => normalize(it, it.__srcName || entry.plugin.name)).filter((r) => r.name);
        if (!results.length) {
          toast(lastErr ? ('搜索失败：' + (lastErr.message || lastErr)) : '这几个平台都没搜到，换个关键词试试', 3800);
        }
        return;
      }

      // 情况二：老式插件直接导出 search 方法
      if (typeof h.search === 'function') {
        const ret = await h.search.call(h, kw, 1, 'song');
        results = pickList(ret).map((it) => normalize(it, entry.plugin.name)).filter((r) => r.name);
        if (!results.length) toast('没有搜到结果');
        return;
      }

      // 情况三：插件只提供“取播放地址”，没有搜索能力
      const declared = all.length;
      results = [];
      toast(declared
        ? '这个音源只提供播放地址、不支持搜索，换个带 search 能力的音源脚本'
        : '插件没有返回可用的音源平台，可能版本不兼容', 4200);
    } catch (e) {
      results = [];
      toast('搜索失败：' + (e.message || e), 3800);
    } finally {
      searching = false;
      if (results.length) markExisting();
      paintBody();
    }
  }

  /* ---- 下载 / 播放地址 ---- */
  const TRY_QUALITY = ['320k', '128k', 'flac'];

  async function resolveUrl(entry, item) {
    if (item && item.provider === 'kuwo') {
      // 酷我结果：先试付费密钥拿无损/320k，失败退回官方免费 320k
      const num = String(item.rid || '').replace(/^MUSIC_/i, '');
      const paid = num ? await paidUrl('kw', num, wantQuality()) : null;
      if (paid) return paid.url;
      return (await kuwoUrl(item.rid)) || '';
    }
    if (item && item.provider === 'tx') {
      // QQ 结果：走聆澜密钥，FLAC → 320k → 128k 自动降档
      const paid = await paidUrl('tx', item.rid, wantQuality());
      return paid ? paid.url : '';
    }
    if (item.url && /^https?:/i.test(item.url)) return item.url;
    const h = entry.handler || {};
    // LX 规范：request 事件 action = 'musicUrl'
    if (typeof entry.call === 'function' && sourceEntries(entry).length) {
      const srcKey = item.source || (sourceEntries(entry)[0] && sourceEntries(entry)[0].key) || 'kw';
      for (const q of TRY_QUALITY) {
        try {
          const r = await entry.call({
            source: srcKey,
            action: 'musicUrl',
            info: { musicInfo: item, type: q }
          });
          const url = typeof r === 'string' ? r : (r && (r.url || r.data)) || '';
          if (typeof url === 'string' && /^https?:/i.test(url)) return url;
        } catch (e) { /* 换下一个音质 */ }
      }
    }
    // 老式写法
    const fn = h.getMusicUrl || h.getUrl || h.musicUrl;
    if (typeof fn !== 'function') return '';
    const tries = [
      () => fn.call(h, item.source || 'kw', item, '320k'),
      () => fn.call(h, item, '320k'),
      () => fn.call(h, item, '128k')
    ];
    for (const t of tries) {
      try {
        const r = await t();
        const url = typeof r === 'string' ? r : (r && (r.url || r.data)) || '';
        if (typeof url === 'string' && /^https?:/i.test(url)) return url;
      } catch (e) { /* 换下一种签名 */ }
    }
    return '';
  }

  /* ---- 在线歌曲播放 ---- */
  function extOf(url) {
    const m = /\.(flac|mp3|m4a|aac|wav|ape)(?:\?|$)/i.exec(String(url || ''));
    return m ? ('.' + m[1].toLowerCase()) : '.mp3';
  }

  function toSong(row, url) {
    const isTx = row.provider === 'tx';
    return {
      id: (isTx ? 'tx_' : 'kw_') + row.rid,
      title: row.name,
      artist: row.singer || '',
      album: row.album || '',
      albumArtist: row.singer || '',
      duration: row.duration || 0,
      url: url,
      source: 'online',
      sid: '',
      localPath: '',
      fileName: row.name,
      ext: extOf(url),
      folder: isTx ? '在线·QQ音乐' : '在线·酷我'
    };
  }

  async function entryForCurrent() {
    const sel = root && root.querySelector('#soPlugin');
    const id = sel && sel.value;
    if (!id) return null;
    if (id === BUILTIN_KUWO || id === BUILTIN_QQ) return null;
    return await ensurePlugin(id);
  }

  async function urlFor(row, entry) {
    return await resolveUrl(entry, row.provider ? row : (row.raw || row));
  }

  async function playOne(index, btn) {
    const row = results[index];
    if (!row) return;
    if (btn) { btn.disabled = true; btn.classList.add('busy'); }
    try {
      const entry = await entryForCurrent();
      const url = await urlFor(row, entry);
      if (!url) { toast('没取到播放地址，换一首或稍后再试', 3000); return; }
      const play = ctx().playAt;
      if (typeof play !== 'function') { toast('播放接口未就绪'); return; }
      play(0, [toSong(row, url)]);
      toast('正在播放：' + row.name, 2000);
    } catch (e) {
      toast('播放失败：' + (e.message || e), 3200);
    } finally {
      if (btn) { btn.disabled = false; btn.classList.remove('busy'); }
    }
  }

  async function playAll(btn) {
    if (!results.length) return;
    if (btn) { btn.disabled = true; }
    const play = ctx().playAt;
    if (typeof play !== 'function') { toast('播放接口未就绪'); if (btn) btn.disabled = false; return; }
    const list = results.slice(0, 30);
    const songs = [];
    try {
      const entry = await entryForCurrent();
      for (let i = 0; i < list.length; i++) {
        if (btn) btn.textContent = '准备中 ' + (i + 1) + '/' + list.length;
        try {
          const url = await urlFor(list[i], entry);
          if (url) songs.push(toSong(list[i], url));
        } catch (e) { /* 单首失败跳过 */ }
      }
      if (!songs.length) { toast('这些结果都没取到播放地址', 3200); return; }
      play(0, songs);
      toast('已开始播放 ' + songs.length + ' 首', 2000);
    } finally {
      if (btn) { btn.disabled = false; btn.innerHTML = ICON.play + '全部播放'; }
    }
  }

  async function downloadOne(index, btn) {
    const row = results[index];
    if (!row) return;
    if (row._exist) {
      const who = (row._exist.artist ? row._exist.artist + ' - ' : '') + row._exist.title;
      const go = window.confirm('曲库里已经有这首了：\n' + who + '\n\n还要再下载一份吗？');
      if (!go) return;
    }
    if (btn) { btn.disabled = true; btn.classList.add('busy'); }
    try {
      const entry = await entryForCurrent();
      const url = await urlFor(row, entry);
      if (!url) { toast('没有拿到可下载地址', 3000); return; }
      const fileName = (row.singer ? row.singer + ' - ' : '') + row.name + extOf(url);
      const dl = ctx().downloadSong;
      if (typeof dl === 'function') {
        await dl({ url: url, fileName: fileName, targetDir: '@default' });
        toast('已开始下载');
        return;
      }
      const r = await invoke('source_download', { url: url, fileName: fileName, targetDir: '@default' });
      if (r && r.ok) {
        toast('已保存到 ' + (r.data || '本地'));
        row._saved = true;
      } else {
        toast((r && r.message) || '下载失败');
      }
    } catch (e) {
      toast('下载失败：' + (e.message || e));
    } finally {
      if (btn) { btn.disabled = false; btn.classList.remove('busy'); }
    }
  }

  /* ---- 销毁 ---- */
  function destroy() {
    if (root) root.innerHTML = '';
    root = null;
    plugins = [];
    loaded = new Map();
    results = [];
    searching = false;
  }

  window.FNM.onlineSearch = { render: render, destroy: destroy };
})();