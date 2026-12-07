/* Tauri 调用入口：renderer.js 一直没有定义 invoke，
   之前所有 invoke(...) 都在抛 "invoke is not defined"，所以预载下一首、听歌计数、
   曲库分析按钮全部静默失效。这里补上。 */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args || {});
/* ================= 飞牛音乐 渲染进程 ================= */
const $ = (s) => document.querySelector(s);
const $$ = (s) => Array.from(document.querySelectorAll(s));

const state = {
  cfg: { servers: [], folders: [] },
  songs: [],
  view: 'home',
  queue: [],
  idx: -1,
  mode: (function () {
    // 播放模式记住上次的选择（列表循环 / 单曲循环 / 随机），重启不再被重置
    var m = null;
    try { m = localStorage.getItem('fnm.mode'); } catch (e) {}
    return ['loop-list', 'loop-one', 'shuffle'].indexOf(m) >= 0 ? m : 'loop-list';
  })(),
  filter: '',
  scanning: false,
  fav: (function () {
    // localStorage 里这一格只要被写坏（断电、别的版本写错类型），
    // 直接 JSON.parse 会让整个 renderer.js 在定义阶段就抛异常 ——
    // 表现是窗口白屏、按钮全死。所以这里必须稳如老狗。
    try {
      var a = JSON.parse(localStorage.getItem('fnm.fav') || '[]');
      return new Set(Array.isArray(a) ? a.filter(function (x) { return typeof x === 'string'; }) : []);
    } catch (e) { return new Set(); }
  })(),
  recent: (function () {
    try {
      var a = JSON.parse(localStorage.getItem('fnm.recent') || '[]');
      return Array.isArray(a) ? a.filter(function (x) { return typeof x === 'string'; }).slice(0, 100) : [];
    } catch (e) { return []; }
  })(),
  // 播放历史：真正放过什么就记什么，「上一曲」按它倒着走，
  // 随机模式下才不会退回到列表里相邻的那首（那根本不是刚放过的歌）
  hist: [],
  histPos: -1
};

/* Tauri 版：音频解码与输出在 Rust 侧完成，这里用兼容外壳接管 audio 元素接口 */
/* 音量记忆由 extras.js 负责保存（localStorage['fnm.vol'] = {v,m}）；
   这里在构造音频壳时就先读出来，避免启动瞬间先按 70% 响一下再被改写 */
function readSavedVol() {
  let vol = 0.7;
  let muted = false;
  try {
    const raw = localStorage.getItem('fnm.vol');
    if (raw !== null) {
      let o = null;
      try { o = JSON.parse(raw); } catch (e) { o = Number(raw); }
      if (typeof o === 'number') { if (isFinite(o)) vol = o; }
      else if (o && typeof o.v === 'number') { vol = o.v; muted = !!o.m; }
      if (!(vol >= 0 && vol <= 1)) vol = 0.7;
    }
  } catch (e) {}
  return { vol: vol, muted: muted };
}
const VOL0 = readSavedVol();
const audio = window.createEngineAudio({ volume: VOL0.vol, muted: VOL0.muted });

/* ---------------- 图标：内联 SVG，避免 emoji 在 Windows 上渲染成彩色方块 ---------------- */
const ICON = {
  prev: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="6" width="2.2" height="12" rx="1"/><path d="M19 6.5v11L9.5 12z"/></svg>',
  next: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="15.8" y="6" width="2.2" height="12" rx="1"/><path d="M5 6.5v11L14.5 12z"/></svg>',
  play: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M8 5.2v13.6c0 .62.68.99 1.2.66l10.55-6.8a.78.78 0 0 0 0-1.32L9.2 4.54C8.68 4.21 8 4.58 8 5.2z"/></svg>',
  pause: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="7" y="5" width="3.6" height="14" rx="1.2"/><rect x="13.4" y="5" width="3.6" height="14" rx="1.2"/></svg>',
  'loop-list': '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17 2.8l3.4 3.4L17 9.6"/><path d="M3.6 11.6V10a4 4 0 0 1 4-4h12.8"/><path d="M7 21.2l-3.4-3.4L7 14.4"/><path d="M20.4 12.4V14a4 4 0 0 1-4 4H3.6"/></svg>',
  'loop-one': '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17 2.8l3.4 3.4L17 9.6"/><path d="M3.6 11.6V10a4 4 0 0 1 4-4h12.8"/><path d="M7 21.2l-3.4-3.4L7 14.4"/><path d="M20.4 12.4V14a4 4 0 0 1-4 4H3.6"/><text x="12" y="15.2" font-size="8.5" font-weight="700" text-anchor="middle" fill="currentColor" stroke="none">1</text></svg>',
  shuffle: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6.5h2.8c4.6 0 6.2 11 10.8 11H21"/><path d="M3 17.5h2.8c1.7 0 2.9-1.5 4-3.2"/><path d="M13.6 9.7c1.1-1.8 2-3.2 3-3.2H21"/><path d="M18.4 3.8L21 6.5l-2.6 2.7"/><path d="M18.4 14.8L21 17.5l-2.6 2.7"/></svg>',
  volHigh: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.5L6.8 9H3.4v6h3.4L11 18.5z" fill="currentColor" stroke="none"/><path d="M14.8 9.2a4.4 4.4 0 0 1 0 5.6"/><path d="M17.6 6.4a8.2 8.2 0 0 1 0 11.2"/></svg>',
  volMute: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.5L6.8 9H3.4v6h3.4L11 18.5z" fill="currentColor" stroke="none"/><path d="M15 9.5l5.5 5.5"/><path d="M20.5 9.5L15 15"/></svg>',
  heart: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 20.4l-1.3-1.2C6.1 14.9 3.4 12.5 3.4 9.5A4.7 4.7 0 0 1 8.1 4.8c1.6 0 3.1.75 3.9 1.95.8-1.2 2.3-1.95 3.9-1.95a4.7 4.7 0 0 1 4.7 4.7c0 3-2.7 5.4-7.3 9.7l-1.3 1.2z"/></svg>',
  dlyric: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2.8" y="5.6" width="18.4" height="12.8" rx="3.2"/><path d="M6.6 10.2h6.2"/><path d="M6.6 13.9h9.6"/><path d="M16.2 10.2h1.4"/></svg>',
  // 和「歌词」图标（三横线 + 音符）区分开：这里是带圆点的列表
  queue: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6.6h14.4"/><path d="M6 12h14.4"/><path d="M6 17.4h8.4"/><circle cx="3.2" cy="6.6" r="1.15" fill="currentColor"/><circle cx="3.2" cy="12" r="1.15" fill="currentColor"/><circle cx="3.2" cy="17.4" r="1.15" fill="currentColor"/></svg>'
};

function volIsMute() {
  return audio.muted || audio.volume < 0.01;
}

function paintIcons() {
  $('#btnPrev').innerHTML = ICON.prev;
  $('#btnNext').innerHTML = ICON.next;
  $('#btnPlay').innerHTML = audio.paused ? ICON.play : ICON.pause;
  $('#btnFav').innerHTML = ICON.heart;
  $('#btnMode').innerHTML = ICON[state.mode] || ICON['loop-list'];
  $('#btnMode').title = { 'loop-list': '列表循环', 'loop-one': '单曲循环', 'shuffle': '随机播放' }[state.mode] || '';
  $('#btnMute').innerHTML = volIsMute() ? ICON.volMute : ICON.volHigh;
  $('#btnMute').title = volIsMute() ? '取消静音' : '静音';
  const dlBtn = $('#btnDlyric');
  if (dlBtn) dlBtn.innerHTML = ICON.dlyric;
  const qBtn = $('#btnQueue');
  if (qBtn) { qBtn.innerHTML = ICON.queue; qBtn.title = '播放队列'; }
  $('#volumeFill').style.width = (audio.muted ? 0 : audio.volume * 100) + '%';
}

/* ---------------- 工具 ---------------- */
function fmtTime(sec) {
  if (!isFinite(sec) || sec < 0) sec = 0;
  const m = Math.floor(sec / 60);
  const s = Math.floor(sec % 60);
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function fmtSize(n) {
  if (!n) return '';
  const gb = n / 1024 / 1024 / 1024;
  if (gb >= 1) return (gb >= 100 ? gb.toFixed(0) : gb.toFixed(1)) + ' GB';
  const mb = n / 1024 / 1024;
  return mb >= 1 ? mb.toFixed(1) + ' MB' : (n / 1024).toFixed(0) + ' KB';
}

let toastTimer = null;
function toast(msg, ms = 2200) {
  const el = $('#toast');
  el.textContent = msg;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), ms);
}

function songUrl(song) {
  // 播客剧集 / 网络电台走 http(s) 直链
  if (song && typeof song.url === 'string' && /^https?:\/\//i.test(song.url)) return song.url;
  if (song.source === 'webdav') {
    return `fnaudio://play/?sid=${encodeURIComponent(song.sid)}&u=${encodeURIComponent(song.url)}`;
  }
  return `localaudio://play/?p=${encodeURIComponent(song.localPath)}`;
}

function persist() {
  localStorage.setItem('fnm.fav', JSON.stringify(Array.from(state.fav)));
  localStorage.setItem('fnm.recent', JSON.stringify(state.recent.slice(0, 100)));
}

/* 右键菜单用到的四个动作：下一首播放 / 加入播放列表 / 收藏切换 / 按关键词跳转 */
// 插到当前播放的下一首；已在队列里的先摘掉再插，避免同一首出现两遍
function queueNext(song) {
  if (!song) return;
  // 还没开始放：直接播这一首，比"插进空队列"更符合直觉
  if (!state.queue.length || state.idx < 0) {
    playAt(0, [song]);
    toast('已开始播放');
    return;
  }
  let at = state.idx + 1;
  const dup = state.queue.findIndex((s) => s.id === song.id);
  if (dup >= 0) {
    state.queue.splice(dup, 1);
    // 摘掉的那首如果在当前歌前面，当前歌的下标会整体左移一位；
    // 不改 state.idx 的话界面会把正在播的这首认成别的歌（下一首也就跟着错位）
    if (dup < state.idx) state.idx -= 1;
    if (dup < at) at -= 1;
  }
  state.queue.splice(Math.min(Math.max(0, at), state.queue.length), 0, song);
  // 随机模式下 pickNextIdx 是摇出来的，光插进来轮不到它。
  // 这里记一个「必须下一首」，pickNextIdx 优先认它，播到就作废。
  pinnedNext = song.id;
  pickFor = -1;
  // 关键一步：无缝接歌时后端已经把"原来的下一首"预载好了，光改前端队列没用，
  // 声音还是会走到旧的那首。插完必须按新队列重算一次预载，下一首才真的变。
  try { seamlessNext(); } catch (e) { /* 预载失败不影响队列本身 */ }
  toast('已设为下一首播放');
}

// 打开「歌手 / 专辑」集合页：只列这个歌手（或专辑）的歌，不是把名字塞进搜索框
function openCollection(kind, name) {
  const key = String(name == null ? '' : name).trim();
  if (!key) {
    toast(kind === 'artist' ? '这首歌没有歌手信息' : '这首歌没有专辑信息');
    return;
  }
  const songs = state.songs.filter((s) => {
    const v = kind === 'artist' ? s.artist : s.album;
    return String(v || '').trim() === key;
  });
  if (!songs.length) {
    toast((kind === 'artist' ? '没有「' + key + '」的歌' : '专辑「' + key + '」下没有歌'));
    return;
  }
  state.collection = { kind: kind, name: key, songs: songs };
  // 集合页和自己带进来的搜索词互斥，清掉免得再叠一层过滤
  state.filter = '';
  const inp = $('#searchInput');
  if (inp) inp.value = '';
  const sb = $('.searchbox');
  if (sb) sb.classList.remove('has-text');
  setView('collection');
}

// 追加到队列末尾
function queueAppend(song) {
  if (!song) return;
  if (state.queue.some((s) => s.id === song.id)) {
    toast('已经在播放列表里了');
    return;
  }
  state.queue.push(song);
  toast('已加入播放列表');
}

/* 从队列里移除一首（播放条「播放队列」抽屉用）。
   队列一改，「下一首」就变了，必须按新队列重算预载，
   否则后端缓冲里还是旧的下一首，界面和声音会对不上（同 queueNext 的坑）。 */
function queueRemoveAt(i) {
  const q = state.queue;
  if (!q.length || i < 0 || i >= q.length) return { ok: false, message: '队列里没有这一首' };
  if (i === state.idx) return { ok: false, message: '正在播的这首先切走再删' };
  const song = q[i];
  q.splice(i, 1);
  if (i < state.idx) state.idx -= 1;
  if (state.idx >= q.length) state.idx = q.length - 1;
  try { seamlessNext(); } catch (e) { /* 预载失败不影响队列 */ }
  return { ok: true, title: (song && (song.title || song.fileName)) || '' };
}

// 收藏/取消收藏任意一首（不只是正在放的那首）
function toggleFavSong(song) {
  if (!song) return;
  const had = state.fav.has(song.id);
  if (had) state.fav.delete(song.id);
  else state.fav.add(song.id);
  persist();
  try { window.api.favToggle(song.id); } catch (e) { /* ignore */ }
  try { updateBadges(); } catch (e) { /* ignore */ }
  const cur = state.queue[state.idx];
  if (cur && cur.id === song.id) $('#btnFav').classList.toggle('on', !had);
  // 当前在哪个页面就刷哪个页面（原来只刷「我喜欢」，别处加的喜欢看不到）
  refreshView();
  toast(had ? '已取消喜欢' : '已加入我喜欢');
}

// 跳到「全部歌曲」并按关键词过滤（右键里的“查看专辑/查看歌手”）
function showFilter(term) {
  const t = String(term == null ? '' : term).trim();
  if (!t) return;
  const inp = $('#searchInput');
  if (inp) inp.value = t;
  state.filter = t;
  const sb = $('.searchbox');
  if (sb) sb.classList.add('has-text');
  setView('all');
}

/* ---------------- 视图切换 ---------------- */
function setView(view, opts) {
  state.view = view;
  $$('.side-item').forEach((el) => {
    const dv = el.dataset.view;
    // 歌手详情是从「歌手 · 专辑」进去的二级页，侧栏保持高亮不让用户迷路
    el.classList.toggle('active', dv === view || (view === 'artist' && dv === 'browse'));
  });
  // 换页从头看：不重置的话，从「全部歌曲」第 300 首直接切到统计页，
  // 会停在统计页中部，还把吸顶看板顶在榜单标题上，看着像页面错乱。
  // 但数据变了要原地重画时（keepScroll）必须保留滚动位置，否则每次收藏都弹回顶部。
  const scroller = $('#main');
  if (scroller && !(opts && opts.keepScroll)) scroller.scrollTop = 0;

  const home = $('#view-home');
  const list = $('#view-list');
  // 统计页不需要「播放全部 / 重新扫描」
  const listActs = document.querySelector('#view-list .list-actions');
  if (listActs) listActs.style.display = view === 'rank' ? 'none' : '';

  // 页头小标签：每个列表页一行英文，位置固定，切页不跳
  const KICKERS = {
    all: 'LIBRARY',
    local: 'LOCAL FILES',
    cloud: 'NAS · WEBDAV',
    favorite: 'FAVORITES',
    recent: 'RECENTLY PLAYED',
    rank: 'LISTENING STATS',
    collection: 'COLLECTION',
  };
  const kick = $('#listKicker');
  if (kick) kick.textContent = KICKERS[view] || 'LIBRARY';
  // 统计页要单独挂吸顶的时长条，用类名区分，别影响其他列表页
  const vlist = $('#view-list');
  if (vlist) vlist.classList.toggle('is-rank', view === 'rank');
  // 本地文件夹管理条只在「本地音乐」页出现
  const lbar = $('#localBar');
  if (lbar) lbar.classList.toggle('hidden', view !== 'local');
  // 「选择文件夹」放进页头的操作按钮那一行，和播放全部/重新扫描并排
  const pickBtn = $('#btnPickLocal');
  if (pickBtn) pickBtn.classList.toggle('hidden', view !== 'local');
  const settings = $('#view-settings');
  const extra = ['podcast', 'radio', 'online', 'mood', 'browse', 'artist']
    .map((v) => $('#view-' + v))
    .filter(Boolean);
  home.classList.add('hidden');
  list.classList.add('hidden');
  settings.classList.add('hidden');
  extra.forEach((el) => el.classList.add('hidden'));

  if (view === 'home') {
    home.classList.remove('hidden');
    renderRecent();
    if (window.FNM && window.FNM.recommend) window.FNM.recommend.renderHome($('#homeRecommend'));
  } else if (view === 'podcast' || view === 'radio' || view === 'online' || view === 'mood') {
    const box = $('#view-' + view);
    if (box) box.classList.remove('hidden');
    try {
      if (view === 'podcast' && window.FNM.podcast) window.FNM.podcast.render(box);
      else if (view === 'radio' && window.FNM.radio) window.FNM.radio.render(box);
      else if (view === 'online' && window.FNM.onlineSearch) window.FNM.onlineSearch.render(box);
      else if (view === 'mood' && window.FNM.recommend) window.FNM.recommend.renderMood(box);
    } catch (e) {
      toast('页面加载失败：' + (e && e.message ? e.message : e));
    }
  } else if (view === 'browse' || view === 'artist') {
    const box = $('#view-' + view);
    if (box) box.classList.remove('hidden');
    try {
      if (window.FNM.browse) window.FNM.browse.render(box, view);
    } catch (e) {
      toast('页面加载失败：' + (e && e.message ? e.message : e));
    }
  } else if (view === 'settings') {
    settings.classList.remove('hidden');
    renderSaved();
    if (window.FNM && window.FNM.traySettings) window.FNM.traySettings.render($('#trayPanel'));
  } else if (view === 'local') {
    list.classList.remove('hidden');
    $('#listTitle').textContent = '本地音乐';
    const local = state.songs.filter((s) => s.source === 'local');
    renderLocalBar();
    renderSongList(local, $('#songList'));
    $('#listMeta').textContent = `共 ${local.length} 首`;
  } else if (view === 'cloud') {
    list.classList.remove('hidden');
    $('#listTitle').textContent = '飞牛云';
    const cloud = state.songs.filter((s) => s.source === 'webdav');
    renderSongList(cloud, $('#songList'));
    $('#listMeta').textContent = `共 ${cloud.length} 首`;
  } else if (view === 'favorite') {
    list.classList.remove('hidden');
    $('#listTitle').textContent = '我喜欢';
    const favs = state.songs.filter((s) => state.fav.has(s.id));
    renderSongList(favs, $('#songList'));
    $('#listMeta').textContent = `共 ${favs.length} 首`;
  } else if (view === 'recent') {
    list.classList.remove('hidden');
    $('#listTitle').textContent = '最近播放';
    const rec = state.recent
      .map((id) => state.songs.find((s) => s.id === id))
      .filter(Boolean);
    renderSongList(rec, $('#songList'));
    $('#listMeta').textContent = `共 ${rec.length} 首`;
  } else if (view === 'rank') {
    list.classList.remove('hidden');
    $('#listTitle').textContent = '听歌统计';
    $('#listMeta').textContent = '按播放次数排名 · 单曲满 20 秒计 1 次';
    renderRank($('#songList'));
  } else if (view === 'collection' && state.collection) {
    list.classList.remove('hidden');
    const c = state.collection;
    $('#listTitle').textContent = (c.kind === 'artist' ? '歌手 · ' : '专辑 · ') + c.name;
    $('#listMeta').textContent = '共 ' + c.songs.length + ' 首';
    if (!(opts && opts.keepScroll) && window.fnmLib) { window.fnmLib.page = 1; window.fnmLib._listRef = null; }
    renderSongList(c.songs, $('#songList'));
  } else {
    list.classList.remove('hidden');
    $('#listTitle').textContent = state.filter ? `搜索「${state.filter}」` : '全部歌曲';
    const base = getFiltered();
    // 重新进「全部歌曲」回第 1 页；原地刷新（keepScroll）时保持当前页
    if (!(opts && opts.keepScroll) && window.fnmLib) { window.fnmLib.page = 1; window.fnmLib._listRef = null; }
    renderSongList(base, $('#songList'));
    $('#listMeta').textContent = `共 ${base.length} 首`;
  }
}

/* ---------------- 数据一变就原地重画，不用再点一次侧栏 ----------------
 * 以前只有「切换视图」才会重画，所以在别处改了数据（加/取消喜欢、扫描完、
 * 歌词小窗那边改了设置）当前页保持旧样子，得再点一下侧栏才看到。
 * 现在统一成：谁改了数据就调 refreshView()，当前页原地重画。
 *  - 保留滚动位置（收藏第 300 首不会把你弹回页首）
 *  - 设置页正在输入时不整页重画，免得把没提交的表单冲掉
 *  - 70ms 内多次调用只重画一次（连续操作不会反复重排 800 行）
 */
let __refreshTimer = null;

function typingInside(sel) {
  const a = document.activeElement;
  const box = document.querySelector(sel);
  if (!a || !box || !box.contains(a)) return false;
  return /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName);
}

function refreshView() {
  if (__refreshTimer) return;
  __refreshTimer = setTimeout(() => {
    __refreshTimer = null;
    const v = state.view || 'home';
    try {
      if (v === 'settings' && typingInside('#view-settings')) {
        renderSaved();
        return;
      }
      setView(v, { keepScroll: true });
    } catch (e) { /* 重画失败不影响主流程 */ }
  }, 70);
}

function getFiltered() {  if (!state.filter) return state.songs;
  // 优先走拼音/首字母搜索引擎（FNM.search），缺失时退回子串匹配
  if (window.FNM && window.FNM.search) {
    try {
      return window.FNM.search.filter(state.songs, state.filter);
    } catch (e) { /* 降级 */ }
  }
  const k = state.filter.toLowerCase();
  return state.songs.filter((s) =>
    (s.title || '').toLowerCase().includes(k) ||
    (s.artist || '').toLowerCase().includes(k) ||
    (s.album || '').toLowerCase().includes(k)
  );
}

/* ---------------- 列表渲染 ----------------
 * 807 首一次性建 807 个 DOM + 807 个监听 = 点一下卡半天的元凶。
 * 这里做三件事：
 *   1. 长列表虚拟化：只渲染可视区 ± 缓冲（约 20 行），滚动时换窗口；
 *   2. 点击走事件委托，一行一个 DOM，只记下标，不再逐行绑函数；
 *   3. 播放后不重建整个视图，只改 .playing 类。
 */
const VL_MAX_PLAIN = 60; // 这个数量以下直接全量渲染，反而更简单更快
let ROW_H = 54;

function songRowInner(song, i, playing) {
  return `
      <div class="s-idx">${String(i + 1).padStart(2, '0')}</div>
      <div class="s-main">
        <div class="s-title">${escapeHtml(song.title)}</div>
        <div class="s-sub">${escapeHtml(song.artist)}${song.size ? ' · ' + fmtSize(song.size) : ''}</div>
      </div>
      <div class="s-album">${escapeHtml(song.album || '-')}</div>
      <div class="s-tag ${song.source === 'webdav' ? 'cloud' : 'local'}">${song.source === 'webdav' ? '飞牛云' : '本地'}</div>
      <div class="s-dur">${song.ext ? song.ext.replace('.', '').toUpperCase() : ''}</div>`;
}

function renderSongList(list, container) {
  // library.js 后加载会接管列表渲染（分页）；这里必须转交给它，
  // 否则「全部歌曲」还是走下面这套全量渲染，807 首一路建到底，越往下越卡。
  if (typeof window !== 'undefined' && window.renderSongList && window.renderSongList !== renderSongList) {
    return window.renderSongList(list, container);
  }
  // 上一份虚拟列表要拆干净，避免监听器越攒越多
  if (container.__vl) {
    try { container.__vl.destroy(); } catch (e) { /* ignore */ }
    container.__vl = null;
  }
  container.innerHTML = '';
  container.style.position = '';
  container.style.height = '';
  container.style.display = '';
  container.onclick = null;
  if (!list.length) {
    container.innerHTML = state.view === 'local'
      ? '<div class="empty">这个列表还是空的：点上面的「选择音乐文件夹」挑一个装歌的文件夹就行</div>'
      : '<div class="empty">暂无歌曲，请先在「设置」里添加飞牛云音源或本地文件夹</div>';
    return;
  }

  const curId = state.queue[state.idx] ? state.queue[state.idx].id : '';

  // 点一下就把下标交给 playAt，不在这里做任何 IO
  const onClick = (e) => {
    const row = e.target && e.target.closest ? e.target.closest('.song-row') : null;
    if (!row) return;
    const i = Number(row.dataset.index);
    if (Number.isFinite(i)) playAt(i, list);
  };

  if (list.length <= VL_MAX_PLAIN) {
    const frag = document.createDocumentFragment();
    list.forEach((song, i) => {
      const row = document.createElement('div');
      row.className = 'song-row' + (curId && curId === song.id ? ' playing' : '');
      row.dataset.id = song.id;
      row.dataset.index = String(i);
      row.innerHTML = songRowInner(song, i, false);
      frag.appendChild(row);
    });
    container.appendChild(frag);
    container.onclick = onClick;
    return;
  }

  // ---- 虚拟列表 ----
  // 先量一次真实行高（不同主题/字号可能不同），量不到就用默认值
  const probe = document.createElement('div');
  probe.className = 'song-row';
  probe.style.visibility = 'hidden';
  probe.innerHTML = songRowInner(list[0], 0, false);
  container.appendChild(probe);
  const h = probe.offsetHeight;
  container.removeChild(probe);
  if (h > 20) ROW_H = h + 0;

  container.style.position = 'relative';
  container.style.display = 'block';
  container.style.height = list.length * ROW_H + 'px';

  let start = -1;
  let end = -1;

  const makeRow = (song, i) => {
    const row = document.createElement('div');
    // 这里必须现读播放状态：滚出屏再滚回来的行是新建的，
    // 用渲染那一刻的 id 会让正在播的那行丢掉高亮
    const liveId = state.queue[state.idx] ? state.queue[state.idx].id : '';
    row.className = 'song-row' + (liveId && liveId === song.id ? ' playing' : '');
    row.dataset.id = song.id;
    row.dataset.index = String(i);
    row.style.position = 'absolute';
    row.style.left = '0';
    row.style.right = '0';
    row.style.top = i * ROW_H + 'px';
    row.innerHTML = songRowInner(song, i, false);
    return row;
  };

  const paint = () => {
    if (!container.isConnected) return;
    const box = container.getBoundingClientRect();
    const viewH = window.innerHeight || 800;
    // 容器相对视口顶部的位置（容器可能已被滚出屏幕）
    const topInView = box.top;
    const visibleTop = Math.max(0, -topInView);
    const from = Math.max(0, Math.floor(visibleTop / ROW_H) - 6);
    const to = Math.min(list.length, Math.ceil((visibleTop + viewH) / ROW_H) + 6);
    if (from === start && to === end) return;
    start = from;
    end = to;
    const frag = document.createDocumentFragment();
    for (let i = from; i < to; i++) frag.appendChild(makeRow(list[i], i));
    container.innerHTML = '';
    container.appendChild(frag);
  };

  // 捕获阶段监听：滚动可能发生在任意祖先元素上，这样一次就够
  const onScroll = () => paint();
  document.addEventListener('scroll', onScroll, true);
  window.addEventListener('resize', onScroll);

  container.onclick = onClick;
  container.__vl = {
    destroy() {
      document.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', onScroll);
    }
  };
  paint();
}

// 播放后只改高亮，不重建列表（原来 setView 会重建 800 多行，这是卡顿主因）
function markPlayingRow() {
  const curId = state.queue[state.idx] ? state.queue[state.idx].id : '';
  const rows = document.querySelectorAll('.song-row, .rk-card');
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    row.classList.toggle('playing', !!curId && row.dataset.id === curId);
  }
}

const GENERIC_ALBUM = ['music', 'music2', '音乐', '歌曲', '未分类', 'unknown', 'downloads', 'audio'];

function artistLine(song) {
  const artist = (song && song.artist) || '未知歌手';
  const album = song && song.album ? String(song.album).trim() : '';
  if (!album) return artist;
  if (album === artist) return artist;
  if (GENERIC_ALBUM.includes(album.toLowerCase())) return artist;
  return `${artist} · ${album}`;
}

function escapeHtml(s) {
  return String(s || '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

function renderRecent() {
  const rec = state.recent.map((id) => state.songs.find((s) => s.id === id)).filter(Boolean).slice(0, 8);
  const box = $('#homeRecent');
  box.innerHTML = '';
  if (!rec.length) {
    box.innerHTML = '<div class="empty">还没有播放记录</div>';
    return;
  }
  renderSongList(rec, box);
}

/* ---------------- 听歌统计（时长/趋势/Top，数据来自账号云端合并） ---------------- */
function statDayKey(d) {
  d = d || new Date();
  return d.getFullYear() + '-' + String(d.getMonth() + 1).padStart(2, '0') + '-' + String(d.getDate()).padStart(2, '0');
}

function statFmt(sec) {
  if (!sec) return '0 分钟';
  if (sec >= 3600) return (sec / 3600).toFixed(1) + ' 小时';
  return Math.max(1, Math.round(sec / 60)) + ' 分钟';
}

function statTop(map, n) {
  if (!map) return [];
  return Object.keys(map)
    .map(function (k) { return { k: k, v: Number(map[k]) || 0 }; })
    .filter(function (x) { return x.v > 0; })
    .sort(function (a, b) { return b.v - a.v; })
    .slice(0, n);
}

function renderStatDash() {
  const box = document.querySelector('#statDash');
  if (!box) return;
  const st = (window.FNM && window.FNM.stats && window.FNM.stats.get) ? window.FNM.stats.get() : { days: {}, songs: {}, artists: {}, total: 0 };
  const days = st.days || {};
  const today = days[statDayKey()] || 0;
  let week = 0;
  for (let i = 0; i < 7; i++) {
    const d = new Date();
    d.setDate(d.getDate() - i);
    week += days[statDayKey(d)] || 0;
  }

  let max = 1;
  const arr = [];
  for (let j = 6; j >= 0; j--) {
    const dd = new Date();
    dd.setDate(dd.getDate() - j);
    const v = days[statDayKey(dd)] || 0;
    if (v > max) max = v;
    arr.push({ v: v, label: (dd.getMonth() + 1) + '/' + dd.getDate() });
  }

  const bars = arr
    .map(function (x) {
      const h = Math.max(2, Math.round((x.v / max) * 62));
      return '<div class="ep-day"><div class="bar' + (x.v ? '' : ' zero') + '" style="height:' + (x.v ? h : 2) + 'px" title="' +
        statFmt(x.v) + '"></div><i>' + x.label + '</i></div>';
    })
    .join('');

  // 每组抓 10 条，渲染时再折成左右两列（共 4 列、20 条），歌名和时长不至于离太远
  const aTop = statTop(st.artists, 10);
  const sTop = statTop(st.songs, 10);

  // 时长卡片单独挂到 #rankKpis（#songList 的直接子元素）上：
  // sticky 只能在自己的父容器范围内滑动，放在 #statDash 里父容器一滚出去就失效。
  const kpiHost = document.querySelector('#rankKpis');
  const kpiHtml =
    '<div class="ep-kpis">' +
    '<div class="ep-kpi"><span>今日</span><b>' + statFmt(today) + '</b></div>' +
    '<div class="ep-kpi"><span>近 7 天</span><b>' + statFmt(week) + '</b></div>' +
    '<div class="ep-kpi"><span>累计</span><b>' + statFmt(st.total || 0) + '</b></div>' +
    '</div>';
  const daysHtml =
    '<div class="ep-sec-t">近 7 天</div>' +
    (arr.every(function (x) { return !x.v; })
      ? '<div class="ep-zero">近 7 天还没有播放记录，听满 20 秒就会记一次</div>'
      : '<div class="ep-days">' + bars + '</div>');

  const colsHtml =
    '<div class="stat-cols">' +
    '<div class="stat-col"><div class="ep-sec-t">最常听的歌手</div><div class="ep-list ep-list-2">' +
    (aTop.length
      ? aTop.map(function (x) { return '<div class="ep-item"><span class="nm">' + escapeHtml(x.k) + '</span><span class="vv">' + statFmt(x.v) + '</span></div>'; }).join('')
      : '<div class="ep-item"><span class="nm" style="color:var(--text-3)">还没有数据，先放几首歌吧</span></div>') +
    '</div></div>' +
    '<div class="stat-col"><div class="ep-sec-t">最常听的歌</div><div class="ep-list ep-list-2">' +
    (sTop.length
      ? sTop.map(function (x) {
          const p = x.k.split('|');
          return '<div class="ep-item"><span class="nm">' + escapeHtml(p[0]) + '</span><span class="vv">' + statFmt(x.v) + '</span></div>';
        }).join('')
      : '<div class="ep-item"><span class="nm" style="color:var(--text-3)">暂无记录</span></div>') +
    '</div></div>' +
    '</div>';

  if (kpiHost) {
    // 页头吸顶区：只放时长看板（今日/近7天/累计 + 近7天柱图），和以前一样一整块
    kpiHost.innerHTML = kpiHtml + daysHtml;
    // 「最常听的歌手 / 最常听的歌」放回正文，紧跟页头、在播放排行榜上面（不在页面底部）
    const colsHost = document.querySelector('#rankCols');
    if (colsHost) colsHost.innerHTML = colsHtml;
    else box.innerHTML = colsHtml;
  } else {
    box.innerHTML = kpiHtml + daysHtml + colsHtml;
  }
}

/* ---------------- 听歌排行榜 ---------------- */
const RANK_RANGE_KEY = 'fnm.rankRange';

async function renderRank(box) {
  if (!box) return;
  // 先拆掉「全部歌曲」留下的虚拟列表：它还挂在 document 的 scroll 上，
  // 一滚动就会按旧数据重画，把排行榜内容整片顶掉。
  if (box.__vl) {
    try { box.__vl.destroy(); } catch (e) { /* ignore */ }
    box.__vl = null;
  }
  box.__rowH = 0;
  box.__rowCount = 0;
  // 进统计页前把「全部歌曲」的分页条拆掉，不然它会挂在榜单上下变成两条孤儿
  document.querySelectorAll('#view-list .pg-bar').forEach((n) => n.remove());
  box.style.position = '';
  box.style.height = '';
  box.style.display = '';
  box.onclick = null;
  box.oncontextmenu = null;
  const range = localStorage.getItem(RANK_RANGE_KEY) || 'all';
  const tabs = [
    ['all', '全部'],
    ['month', '本月'],
    ['week', '本周'],
  ];
  // 时长看板挪进页头右侧（跟着页头一起吸顶），不再占列表首屏
  const head = document.querySelector('#view-list .list-head');
  if (head) {
    let kpi = head.querySelector('#rankKpis');
    if (!kpi) {
      kpi = document.createElement('div');
      kpi.id = 'rankKpis';
      kpi.className = 'rk-kpis';
      head.appendChild(kpi);
    }
  }
  box.innerHTML =
    '<div id="statDash"></div>' +
    '<div id="rankCols" class="rank-cols"></div>' +
    '<div class="rk-secrow">' +
    '<div class="rk-sectitle">播放排行榜<i>按播放次数</i></div>' +
    '<div class="rk-seg">' +
    tabs
      .map(
        ([k, label]) =>
          '<button class="rank-tab' + (k === range ? ' on' : '') + '" data-range="' + k + '">' + label + '</button>'
      )
      .join('') +
    '</div></div><div class="rank-body" id="rankBody"><div class="empty">统计中…</div></div>';

  renderStatDash();

  box.querySelectorAll('.rank-tab').forEach((b) => {
    b.addEventListener('click', () => {
      localStorage.setItem(RANK_RANGE_KEY, b.dataset.range);
      renderRank(box);
    });
  });

  let res;
  // 先读服务端（跨设备聚合，和网页端同一个数）；拿不到才退回本地表
  try {
    res = await invoke('stats_remote', { range });
  } catch (e) {
    res = null;
  }
  if (!res || !res.ok) {
    try {
      res = await invoke('rank_list', { range });
    } catch (e) {
      res = null;
    }
  }
  const body = box.querySelector('#rankBody');
  if (!body) return;
  const list = (res && res.list) || [];
  if (!list.length) {
    body.innerHTML = '<div class="empty">还没有统计数据，听满 20 秒就会记录一次</div>';
    return;
  }
  const songs = list
    .map((r) => {
      const s = state.songs.find((x) => x.id === r.id);
      return s ? { song: s, count: r.count } : null;
    })
    .filter(Boolean);

  const queue = songs.map((x) => x.song);
  const maxCount = Math.max(1, songs[0] ? songs[0].count : 1);
  const curId = state.queue[state.idx] ? state.queue[state.idx].id : '';

  body.innerHTML = '';

  // ---- 分页：一页 50 首（跟「全部歌曲」共用每页条数设置），超出就翻页 ----
  const PS_KEY = 'fnm.pageSize';
  const ps = (function () {
    const v = parseInt(localStorage.getItem(PS_KEY) || '50', 10);
    return [50, 100, 200].indexOf(v) >= 0 ? v : 50;
  })();
  const sig = range + '|' + songs.length + '|' + (songs[0] ? songs[0].song.id + songs[0].count : '');
  if (box.__rankSig !== sig) {
    box.__rankSig = sig;
    box.__rankPage = 1;
  }
  const pages = Math.max(1, Math.ceil(songs.length / ps));
  const page = Math.min(Math.max(1, box.__rankPage || 1), pages);
  box.__rankPage = page;
  const pageStart = page === 1 ? 0 : (page - 1) * ps;
  const pageEnd = Math.min(songs.length, page * ps);

  // ---- 前三名：三张卡，第一名描金边、封面大一号（只在第一页出现） ----
  const topN = page === 1 ? songs.slice(0, 3) : [];
  if (topN.length) {
    const pod = document.createElement('div');
    pod.className = 'rk-podium';
    topN.forEach((item, i) => {
      const card = document.createElement('div');
      card.className = 'rk-card' + (i === 0 ? ' top' : '') + (item.song.id === curId ? ' playing' : '');
      card.dataset.id = item.song.id;
      card.innerHTML =
        '<div class="rk-medal m' + (i + 1) + '">' + (i + 1) + '</div>' +
        '<div class="s-art rk-cov"><span>♪</span></div>' +
        '<div class="rk-info">' +
        '<div class="rk-name">' + escapeHtml(item.song.title) + '</div>' +
        '<div class="rk-artist">' + escapeHtml(item.song.artist || '未知歌手') + '</div>' +
        '<div class="rk-cnt"><b>' + item.count + '</b> 次播放</div>' +
        '</div>';
      card.addEventListener('click', () => playAt(i, queue));
      pod.appendChild(card);
    });
    body.appendChild(pod);
  }

  // ---- 第四名往后：标准行 + 次数胶囊（按当前页切片） ----
  const restFrom = page === 1 ? 3 : pageStart;
  const rest = songs.slice(restFrom, pageEnd);
  if (rest.length) {
    const wrap = document.createElement('div');
    wrap.className = 'rk-list';
    rest.forEach((item, k) => {
      const i = restFrom + k;
      const row = document.createElement('div');
      row.className = 'song-row rk-row' + (item.song.id === curId ? ' playing' : '');
      row.dataset.id = item.song.id;
      row.innerHTML =
        '<div class="rk-no">' + (i + 1) + '</div>' +
        '<div class="s-art rk-cov-s"><span>♪</span></div>' +
        '<div class="rk-info2">' +
        '<div class="rk-name">' + escapeHtml(item.song.title) + '</div>' +
        '<div class="rk-artist">' + escapeHtml(item.song.artist || '未知歌手') + '</div>' +
        '</div>' +
        '<div class="rk-bar"><i style="width:' + Math.max(2, Math.round((item.count / maxCount) * 100)) + '%"></i></div>' +
        '<div class="rk-cnt-s">' + item.count + ' 次</div>';
      row.addEventListener('click', () => playAt(i, queue));
      wrap.appendChild(row);
    });
    body.appendChild(wrap);
  }

  // ---- 分页条（超过一页才出现） ----
  if (pages > 1) {
    const numsOf = function (p, n) {
      if (n <= 7) {
        const a = [];
        for (let i = 1; i <= n; i++) a.push(i);
        return a;
      }
      const out = [1];
      const l = Math.max(2, p - 2);
      const r = Math.min(n - 1, p + 2);
      if (l > 2) out.push('...');
      for (let i = l; i <= r; i++) out.push(i);
      if (r < n - 1) out.push('...');
      out.push(n);
      return out;
    };
    const shownFrom = page === 1 ? 1 : pageStart + 1;
    const bar = document.createElement('div');
    bar.className = 'pg-bar';
    bar.innerHTML =
      '<div class="pg-size">每页 <select class="pg-sel">' +
      [50, 100, 200]
        .map((s) => '<option value="' + s + '"' + (s === ps ? ' selected' : '') + '>' + s + '</option>')
        .join('') +
      '</select> 首</div>' +
      '<div class="pg-info">第 ' + shownFrom + '–' + pageEnd + ' 首 · 共 ' + songs.length + ' 首</div>' +
      '<div class="pg-nav">' +
      '<button class="pg-btn" data-pg="first"' + (page <= 1 ? ' disabled' : '') + '>首页</button>' +
      '<button class="pg-btn" data-pg="prev"' + (page <= 1 ? ' disabled' : '') + '>‹ 上一页</button>' +
      numsOf(page, pages)
        .map((n) =>
          n === '...'
            ? '<span class="pg-dot">…</span>'
            : '<button class="pg-num' + (n === page ? ' on' : '') + '" data-pg="' + n + '">' + n + '</button>'
        )
        .join('') +
      '<button class="pg-btn" data-pg="next"' + (page >= pages ? ' disabled' : '') + '>下一页 ›</button>' +
      '<button class="pg-btn" data-pg="last"' + (page >= pages ? ' disabled' : '') + '>尾页</button>' +
      '</div>';
    body.appendChild(bar);
    bar.addEventListener('click', (e) => {
      const b = e.target.closest ? e.target.closest('[data-pg]') : null;
      if (!b || b.disabled) return;
      let p = page;
      const v = b.dataset.pg;
      if (v === 'first') p = 1;
      else if (v === 'prev') p = page - 1;
      else if (v === 'next') p = page + 1;
      else if (v === 'last') p = pages;
      else p = parseInt(v, 10);
      if (!p || p === page) return;
      box.__rankPage = Math.min(Math.max(1, p), pages);
      renderRank(box);
      const main = document.querySelector('#main');
      if (main) main.scrollTop = 0;
    });
    const sel = bar.querySelector('.pg-sel');
    if (sel) {
      sel.addEventListener('change', (e) => {
        localStorage.setItem(PS_KEY, String(parseInt(e.target.value, 10)));
        box.__rankPage = 1;
        renderRank(box);
      });
    }
  }

  // ---- 封面懒加载（卡片与行统一走 .s-art）----
  const tops = Array.prototype.slice.call(body.querySelectorAll('.rk-card'));
  const rows = Array.prototype.slice.call(body.querySelectorAll('.rk-row'));
  const all = tops.concat(rows);
  const obs = new IntersectionObserver((entries) => {
    entries.forEach(async (en) => {
      if (!en.isIntersecting) return;
      obs.unobserve(en.target);
      const idx = Number(en.target.dataset.idx);
      const item = songs[idx];
      if (!item) return;
      const data = await window.FNM.coverFor(item.song);
      if (!data) return;
      const art = en.target.querySelector('.s-art');
      if (art) {
        art.innerHTML = '<img src="' + data + '" alt="">';
        art.classList.add('has-art');
      }
    });
  }, { rootMargin: '120px' });
  all.forEach((el, i) => {
    el.dataset.idx = String(i);
    obs.observe(el);
  });
}

/* ---------------- 播放 ---------------- */
/* 播放历史：每次真正开播都记一条，最多留 300 条。
 * 「上一曲」从这里往回退，所以随机模式也能准确回到刚放过的那首。 */
const HIST_MAX = 300;

function histPush(song) {
  if (!song) return;
  // 从历史里往回退过之后又放新歌，前面那些“未来”记录就作废
  if (state.histPos >= 0 && state.histPos < state.hist.length - 1) {
    state.hist.length = state.histPos + 1;
  }
  const last = state.hist[state.hist.length - 1];
  if (last && last.id === song.id) return; // 同一首重播不重复记
  state.hist.push({ id: song.id });
  if (state.hist.length > HIST_MAX) state.hist.shift();
  state.histPos = state.hist.length - 1;
}

function histSong(entry) {
  if (!entry) return null;
  return state.songs.find((s) => s.id === entry.id) ||
    state.queue.find((s) => s.id === entry.id) || null;
}

function playAt(index, queue, opts) {
  if (typeof syncInterceptPlayAt === 'function' && syncInterceptPlayAt(index, queue, opts)) return;
  if (!queue || !queue.length) return;
  state.queue = queue.slice();
  state.idx = index;
  const song = state.queue[index];
  if (!song) return;
  // 「下一首播放」的钉子只值一次：不管这首是不是它，播到这儿就作废
  pinnedNext = '';
  if (!(opts && opts.noHist)) histPush(song);
  try { invoke('js_note', { msg: 'PLAYAT idx=' + index + ' title=' + song.title + ' id=' + song.id }); } catch (e) {}

  $('#npTitle').textContent = song.title;
  $('#npArtist').textContent = artistLine(song);
  $('#cover').classList.add('playing');
  $('#btnFav').classList.toggle('on', state.fav.has(song.id));
  paintCover(song);

  // 电台是无限直播流：没有总时长、没有歌词、不能拖进度。
  // 以前这里拿不到时长又硬按“歌曲”处理，进度条停在 0、时长是上一首的，
  // 点一下就看着像卡住了。
  state.live = song.source === 'radio';
  if (state.live) {
    $('#totalTime').textContent = '直播';
    $('#curTime').textContent = '00:00';
    $('#progressFill').style.width = '0%';
    $('#progressThumb').style.left = '0%';
  } else {
    // 从电台切回普通歌曲：不能让上一首的「直播」标签留着，等 loadedmetadata 再填真时长
    $('#totalTime').textContent = '--:--';
  }

  preloadIdx = null;
  audio.src = songUrl(song);
  // 显式状态：从这里开始，「当前曲目」只有一个写入点
  if (window.FNM) window.FNM.setTrack({ song: song, idx: index, src: audio.src, title: song.title, artist: song.artist });
  if (window.FNM) window.FNM.requestLyric(song);
  resetCount();
  audio.play().catch((err) => {
    console.error(err);
    toast('无法播放：' + (err.message || '请检查音源连接'), 3000);
  });
  // 切歌即推一次现场：换设备/重开就能接着这首
  try { sessPush(true); } catch (e) { /* ignore */ }

  state.recent = [song.id, ...state.recent.filter((x) => x !== song.id)].slice(0, 100);
  persist();
  if (window.api && window.api.libHistAdd) {
    try { window.api.libHistAdd(song.id, Date.now()); } catch (e) { /* ignore */ }
  }
  // 换歌了就重算「下一首」并刷新冷却名单（一分钟最多查一次库）
  pickFor = -1; pickIdx = -1; pickTag = '';
  refreshRecentBlocked(false);

  // 不重建整个视图：只把高亮挪到当前行（原来这里 setView 会重画 800+ 行）
  try { markPlayingRow(); } catch (e) { /* ignore */ }
  if (state.view === 'home') renderRecent();
}

/* ---------------- 播放现场同步（服务端 session） ----------------
   铁律：服务端是唯一数据源。队列 + 当前曲 + 进度 + 模式全部放服务端，
   这样 Safari、主屏 PWA、这台 Windows 电脑随时能接着同一首继续。
   以前现场只在本机（resume_get），换设备/重装就断档。 */
let sessPushAt = 0;

function sessSnapshot() {
  const song = state.queue[state.idx] || null;
  return {
    ids: state.queue.map((s) => s && s.id).filter(Boolean).slice(0, 1000),
    qi: state.idx,
    t: Math.round((audio.currentTime || 0) * 10) / 10,
    mode: state.mode,
    shuffle: state.mode === 'shuffle',
    client_ts: Date.now(),
    title: song ? song.title : '',
    artist: song ? song.artist : ''
  };
}

// 切歌/暂停立刻推，播放中最多 5 秒一次（和网页端同一套节流逻辑）
function sessPush(force) {
  if (!window.api || !window.api.cloudSessionPut) return;
  // 新客户端走锚点通道（sync_beat），不再写 legacy 快照，避免两个通道互相打架
  if (typeof SYNC !== 'undefined' && (SYNC.active() || SYNC.claiming())) return;
  if (!state.queue.length || state.idx < 0) return;
  // 刚被别人接管现场时别回推：否则两边轮流改设备名，白折腾
  if (window.__sessAdopting) return;
  const now = Date.now();
  if (!force && now - sessPushAt < 5000) return;
  sessPushAt = now;
  const d = sessSnapshot();
  try { sessLastTs = d.client_ts; } catch (e) {}
  try { window.api.cloudSessionPut(d, d.client_ts, 'desktop').catch(() => {}); } catch (e) {}
}
window.fnmSessPush = sessPush;

setInterval(() => { try { if (!audio.paused) sessPush(false); } catch (e) {} }, 5000);
window.addEventListener('beforeunload', () => { try { if (!audio.paused) sessPush(true); } catch (e) {} });

/// 启动时接服务端现场：只摆好队列和进度，不自动出声，点播放继续。
/// 已经在放（比如后端自动接手）就不打断。
async function sessRestore() {
  try {
    if (!window.api || !window.api.cloudSessionGet) return;
    if (!state.songs.length) return;
    if (state.queue.length) return;
    let r = null;
    try { r = await window.api.cloudSessionGet(); } catch (e) { return; }
    if (!r || !r.ok || !r.session || !Array.isArray(r.session.ids) || !r.session.ids.length) return;
    // 别端正在出声：打开就跟着别人放，别自己起一首歌跟它打架（老客户端 owner 为空也算在放）
    const an0 = r.anchor;
    if (an0 && an0.playing && an0.owner !== 'desktop') return;
    if (state.queue.length) return; // 期间用户自己点了歌，别抢
    const d = r.session;
    const byId = new Map(state.songs.map((s) => [s.id, s]));
    const arr = d.ids.map((id) => byId.get(id)).filter(Boolean);
    // 曲库对不上（换了音源/删了歌）就不恢复，免得队列里全是空壳
    if (arr.length < Math.min(d.ids.length, 3)) return;
    state.queue = arr;
    state.idx = Math.max(0, Math.min(Number(d.qi) || 0, arr.length - 1));
    if (['loop-list', 'loop-one', 'shuffle'].includes(d.mode)) state.mode = d.mode;
    try { paintIcons(); } catch (e) {}
    const song = state.queue[state.idx];
    if (!song) return;
    const url = songUrl(song);
    // 在线直链带时效签名，重启后必然失效，恢复只会拿到 403
    if (/^https?:/i.test(url)) return;
    const t = Number(d.t) || 0;
    if (typeof audio.adoptPaused === 'function') audio.adoptPaused(url, t);
    try { await invoke('player_play_paused', { src: url, pos: t }); } catch (e) {}
    $('#npTitle').textContent = song.title;
    $('#npArtist').textContent = artistLine(song);
    try { paintCover(song); } catch (e) {}
    try { $('#btnFav').classList.toggle('on', state.fav.has(song.id)); } catch (e) {}
    if (window.FNM) window.FNM.setTrack({ song: song, idx: state.idx, src: url, title: song.title, artist: song.artist });
    if (window.FNM) window.FNM.requestLyric(song);
    $('#curTime').textContent = fmtTime(t);
    try { markPlayingRow(); } catch (e) {}
    window.__sessRestoredFromServer = true;
    try { invoke('js_note', { msg: 'SESS-RESTORE n=' + arr.length + ' qi=' + state.idx + ' t=' + t }); } catch (e) {}
    toast('已接上上次的播放现场，按播放继续', 4000);
  } catch (e) { /* 现场恢复失败不影响正常使用 */ }
}
window.fnmSessRestore = sessRestore;

/* 反向接管：本机暂停着，别的设备（手机网页）开始放 → 桌面端跟着换过去。
   只在本机没出声时才动手，绝不打断正在播的这台。 */
let sessLastTs = 0;
async function applySessPaused(d) {
  const byId = new Map(state.songs.map((s) => [s.id, s]));
  const arr = d.ids.map((id) => byId.get(id)).filter(Boolean);
  if (arr.length < Math.min(d.ids.length, 3)) return;
  state.queue = arr;
  state.idx = Math.max(0, Math.min(Number(d.qi) || 0, arr.length - 1));
  if (['loop-list', 'loop-one', 'shuffle'].includes(d.mode)) state.mode = d.mode;
  try { paintIcons(); } catch (e) {}
  const song = state.queue[state.idx];
  if (!song) return;
  const url = songUrl(song);
  if (/^https?:/i.test(url)) return;
  const t = Number(d.t) || 0;
  if (typeof audio.adoptPaused === 'function') audio.adoptPaused(url, t);
  try { await invoke('player_play_paused', { src: url, pos: t }); } catch (e) {}
  $('#npTitle').textContent = song.title;
  $('#npArtist').textContent = artistLine(song);
  try { paintCover(song); } catch (e) {}
  try { $('#btnFav').classList.toggle('on', state.fav.has(song.id)); } catch (e) {}
  if (window.FNM) window.FNM.setTrack({ song: song, idx: state.idx, src: url, title: song.title, artist: song.artist });
  if (window.FNM) window.FNM.requestLyric(song);
  $('#curTime').textContent = fmtTime(t);
  try { markPlayingRow(); } catch (e) {}
  if (state.view === 'home') renderRecent();
}
let sessPullAt = 0;
setInterval(async () => {
  try {
    if (!window.api || !window.api.cloudSessionGet) return;
    if (typeof SYNC !== 'undefined' && SYNC.active()) return;
    if (!audio.paused || !state.queue.length || document.hidden) return;
    if (Date.now() - sessPullAt < 10000) return;
    sessPullAt = Date.now();
    const r = await window.api.cloudSessionGet();
    if (!r || !r.ok || !r.session || !Array.isArray(r.session.ids) || !r.session.ids.length) return;
    if (r.device === 'desktop') return;
    const ts = Number(r.client_ts) || 0;
    if (ts <= sessLastTs) return;
    const cur = state.queue[state.idx];
    if (cur && r.session.ids[Number(r.session.qi) || 0] === cur.id) return;
    sessLastTs = ts;
    window.__sessAdopting = true;
    try { await applySessPaused(r.session); } catch (e) {}
    setTimeout(function () { window.__sessAdopting = false; }, 2500);
    toast('已接上另一台设备的播放现场', 3000);
  } catch (e) { /* ignore */ }
}, 10000);

/* ======================= 播放现场同步（桌面端） =======================
   方案 A：一台出声，其余设备静音跟随（歌词、进度同步），点「在这里播放」才接管。
   服务端是唯一数据源：锚点(anchor) 在服务端，本机只在三种身份之间切换：
     owner  —— 本机在放：上报位置，随心跳重锚定
     follow —— 别的设备在放：后端暂停 + 静音，界面按锚点画进度和歌词
     idle   —— 谁都没在放
   任何改变可听位置的动作（play/pause/seek/切歌）立即写锚点，自然播放 5 秒一次。
   ==================================================================== */
const SYNC = (function () {
  const api = window.api || {};
  let role = 'idle';
  let anchor = null;
  let epoch = 0;
  let offset = 0;                 // serverNow = Date.now() + offset
  let startupMs = 350;            // 本机起播耗时（接管时提前定位用）
  let latencyMs = 35;             // 输出延迟
  let lagMs = Number(localStorage.getItem('fnm.sync.lag') || 0) || 0;
  let beatAt = 0;
  let busy = false;
  let peer = '';
  let barEl = null;
  let revoke = null;              // { timer, until }
  let shown = '';                 // 已刷新到界面的 song id
  let claiming = false;           // 正在抢权：这段时间内 legacy 通道必须闭嘴
  let streamAlive = false;        // SSE 是否连着
  let lastAnchorAt = 0;           // 最近一次收到锚点的时间戳

  const nowMs = () => Date.now() + offset;
  const isOwner = () => role === 'owner';
  const isFollowing = () => role === 'follow';
  const active = () => role !== 'idle';

  const labelOf = (id) => {
    if (!id) return '另一台设备';
    if (id === 'desktop') return '电脑';
    if (id.indexOf('web') === 0) return '手机浏览器';
    if (id.indexOf('iphone') === 0 || id.indexOf('ios') === 0) return 'iPhone';
    return id;
  };

  function durMs() {
    if (anchor && anchor.dur_ms) return anchor.dur_ms;
    const d = audio.duration;
    return (d && isFinite(d)) ? Math.round(d * 1000) : 0;
  }

  // 「现在应该听到的位置」：播放中按服务端时钟外推，暂停就停在锚点
  function posMs() {
    if (!anchor) return Math.round((audio.currentTime || 0) * 1000);
    let p = anchor.playing ? anchor.pos_ms + (nowMs() - anchor.server_ms) * (anchor.rate || 1) : anchor.pos_ms;
    const d = durMs();
    if (d > 0) p = Math.min(p, d);
    return Math.max(0, Math.round(p));
  }

  // 本机真正听到的位置：Sink 已消费位置 - 输出延迟 - 手动补偿
  function heardMs() {
    const base = (typeof audio.heardMs === 'function') ? audio.heardMs() : Math.round((audio.currentTime || 0) * 1000);
    return Math.max(0, Math.round(base - latencyMs - lagMs));
  }

  /* ---------- 时钟：采样三次，取往返最小的一次 ---------- */
  async function clockSync(times) {
    if (!api.syncNow) return;
    let best = null;
    for (let i = 0; i < (times || 3); i++) {
      let r;
      try { r = await api.syncNow(); } catch (e) { return; }
      if (!r || !r.ok) return;
      const rtt = r.t1 - r.t0;
      const off = r.server_ms + rtt / 2 - (r.t0 + r.t1) / 2;
      if (!best || rtt < best.rtt) best = { rtt: rtt, off: off };
    }
    if (best) offset = best.off;
  }

  /* ---------- 顶部提示条：谁在放 + 接管/切回 ---------- */
  function bar() {
    if (barEl && document.body.contains(barEl)) return barEl;
    barEl = document.createElement('div');
    barEl.id = 'syncBar';
    barEl.style.cssText = 'position:fixed;left:50%;transform:translateX(-50%);top:12px;z-index:90;display:none;'
      + 'align-items:center;gap:10px;padding:7px 8px 7px 14px;border-radius:14px;'
      + 'background:rgba(24,20,17,.93);color:#f4e9dc;font:13px/1.4 "Microsoft YaHei",sans-serif;'
      + 'box-shadow:0 8px 28px rgba(0,0,0,.42);-webkit-app-region:no-drag';
    barEl.innerHTML = '<span id="syncBarText" style="max-width:52vw;overflow:hidden;text-overflow:ellipsis;white-space:nowrap"></span>'
      + '<button id="syncBarBtn" style="border:0;border-radius:10px;padding:5px 12px;font:600 13px "Microsoft YaHei",sans-serif;background:#e57840;color:#fff;cursor:pointer">在这里播放</button>';
    document.body.appendChild(barEl);
    barEl.querySelector('#syncBarBtn').addEventListener('click', () => {
      if (revoke) cancelRevoke(true);
      else takeOver();
    });
    return barEl;
  }
  function showBar(text, btn) {
    const el = bar();
    el.querySelector('#syncBarText').textContent = text;
    el.querySelector('#syncBarBtn').textContent = btn || '在这里播放';
    el.style.display = 'flex';
  }
  function hideBar() { if (barEl) barEl.style.display = 'none'; }

  /* ---------- 跟随：不出声，按锚点画进度和歌词 ---------- */
  function followTrack(a) {
    const id = a.song_id;
    if (!id) return;
    let idx = state.queue.findIndex((s) => s && s.id === id);
    if (idx < 0) {
      const s = state.songs.find((x) => x.id === id);
      if (!s) return;
      state.queue = [s];
      state.idx = 0;
      idx = 0;
    }
    if (idx !== state.idx) state.idx = idx;
    const song = state.queue[state.idx];
    if (!song) return;
    if (shown !== song.id) {
      shown = song.id;
      $('#npTitle').textContent = song.title;
      $('#npArtist').textContent = artistLine(song);
      try { paintCover(song); } catch (e) {}
      try { $('#btnFav').classList.toggle('on', state.fav.has(song.id)); } catch (e) {}
      if (window.FNM) window.FNM.setTrack({ song: song, idx: state.idx, src: songUrl(song), title: song.title, artist: song.artist });
      if (window.FNM) window.FNM.requestLyric(song);
      try { markPlayingRow(); } catch (e) {}
    }
    if (a.dur_ms > 0) $('#totalTime').textContent = fmtTime(a.dur_ms / 1000);
  }

  /* ---------- 跟随端：把 owner 的队列和模式搬过来 ----------
     锚点（v2）只带「当前这首」，整套队列 ids 在抢权时被服务端顺手写进兼容快照里，
     所以这里按 epoch 拉一次快照，把队列整套拼回来；不这么做的话，
     网页点「漫游播放」（随机 50 首另起一条队列）后，桌面端只有一个空壳队列，
     列表、第几首、下一首全都对不上。 */
  let adoptAt = 0, adoptEpoch = -1;
  function adoptMode(a) {    if (!a) return;
    let want = '';
    if (a.shuffle === true || a.mode === 'shuffle' || a.mode === 'random') want = 'shuffle';
    else if (a.mode === 'loop-one' || a.mode === 'single') want = 'loop-one';
    else if (a.mode === 'loop-list' || a.mode === 'list') want = 'loop-list';
    if (!want || state.mode === want) return;
    state.mode = want;
    pickFor = -1; pickIdx = -1; pickTag = '';   // 换了算法，缓存的「下一首」作废
    try { paintIcons(); } catch (e) {}
    try { invoke('js_note', { msg: 'SYNC MODE ' + want }); } catch (e) {}
  }

  async function adoptQueue(a) {
    try {
      if (!a || !window.api || !window.api.cloudSessionGet) return;
      const ep = Number(a.epoch) || 0;
      if (ep === adoptEpoch) return;
      if (Date.now() - adoptAt < 3000) return;
      adoptAt = Date.now();
      let r = null;
      try { r = await window.api.cloudSessionGet(); } catch (e) { return; }
      const d = r && r.session;
      if (!d || !Array.isArray(d.ids) || !d.ids.length) return;
      // 期间身份/轮次变了就别动队列，免得把正在放的对错
      if (role !== 'follow' || !anchor || Number(anchor.epoch) !== ep) return;
      const byId = new Map(state.songs.map((s) => [s.id, s]));
      const arr = d.ids.map((id) => byId.get(id)).filter(Boolean);
      if (arr.length !== d.ids.length) return;   // 曲库对不上就别拼个半截队列
      const want = anchor.song_id || '';
      const at = arr.findIndex((s) => s.id === want);
      if (at < 0) return;                        // 这份快照不是眼下这一轮，宁可不换
      adoptEpoch = ep;
      const same = arr.length === state.queue.length
        && arr.every((s, i) => state.queue[i] && state.queue[i].id === s.id);
      state.idx = at;
      if (!same) {
        state.queue = arr;
        pickFor = -1; pickIdx = -1; pickTag = '';
      }
      try { markPlayingRow(); } catch (e) {}
      if (window.FNM && window.FNM.queue) window.FNM.queue.refresh(true);
      try { invoke('js_note', { msg: 'SYNC ADOPT n=' + arr.length + ' qi=' + at + (same ? ' same' : '') }); } catch (e) {}
    } catch (e) { /* 队列对齐失败不影响跟随本身 */ }
  }

  function enterFollow(a) {
    role = 'follow';
    // owner 为空 = 还在走老快照通道的客户端（老网页）在放，人还是得跟
    peer = a.owner ? labelOf(a.owner) : '另一台设备';
    // 静音跟随：后端立刻静音并暂停，本机不拉流、不出声
    try { if (typeof audio.adopt === 'function') audio.adopt(''); } catch (e) {}
    try { audio.pause(); } catch (e) {}
    try { invoke('player_duck', { on: true }); } catch (e) {}
    try { invoke('player_pause'); } catch (e) {}
    adoptMode(a);
    followTrack(a);
    adoptQueue(a);
    // 换成虚拟时钟：进度条、歌词、时间全按锚点走
    audio.virtual(() => posMs() / 1000, (a.dur_ms || 0) / 1000);
    showBar(peer + '正在播放 · ' + ((state.queue[state.idx] || {}).title || ''));
    try { invoke('js_note', { msg: 'SYNC FOLLOW owner=' + a.owner + ' pos=' + a.pos_ms }); } catch (e) {}
  }

  function enterOwner() {
    role = 'owner';
    hideBar();
    if (typeof audio.unvirtual === 'function') audio.unvirtual();
    try { invoke('js_note', { msg: 'SYNC OWNER epoch=' + epoch + ' pos=' + (anchor ? anchor.pos_ms : -1) }); } catch (e) {}
  }

  function enterIdle() {
    role = 'idle';
    hideBar();
    shown = '';
    if (typeof audio.unvirtual === 'function') audio.unvirtual();
  }

  /* ---------- 锚点应用（SSE 推送 / 拉取共用） ---------- */
  function applyAnchor(a) {
    if (!a || !a.seq) return;
    if (anchor && a.epoch === anchor.epoch && a.seq <= anchor.seq) return;
    // 幽灵现场：出声端每 5 秒一次心跳，20 秒没动静就当它已经停了。
    // 不然手机/电脑关掉没来得及 release，另一端会一直跟着一首没有声音的歌。
    const age = nowMs() - (a.server_ms || 0);
    if (a.playing && age > 20000) {
      let p = (a.pos_ms || 0) + age * (a.rate || 1);
      const dur = a.dur_ms || 0;
      if (dur > 0) p = Math.min(p, dur);
      a = Object.assign({}, a, { playing: false, pos_ms: Math.round(p), owner: '', stale: true });
    }
    anchor = a;
    lastAnchorAt = Date.now();
    epoch = a.epoch || 0;
    if (a.owner === 'desktop') {
      if (role !== 'owner') enterOwner();
      return;
    }
    if (a.owner) {
      if (role === 'owner') startRevoke(a);
      else if (role !== 'follow') enterFollow(a);
      else { peer = labelOf(a.owner); adoptMode(a); followTrack(a); adoptQueue(a); }
      return;
    }
    // owner 为空但确实在放：这是老客户端的 legacy 现场，本机也得跟过去，
    // 否则两端各播一首、谁也不认谁（实测就是「打开 exe 和网页曲目不一致」）。
    if (a.playing && a.song_id && role !== 'owner') {
      if (role === 'follow') followTrack(a);
      else if (!claiming && !busy) enterFollow(a);
      return;
    }
    if (role === 'owner') {
      // 现场被别人释放了（手机点了暂停/关页面）：先退回 idle，
      // 本机要是还在出声，5 秒看门狗会立刻重新认领，别拿着旧 epoch 硬推。
      role = 'idle';
      hideBar();
    }
    if (role === 'follow') enterIdle();
  }

  /* 本机没收到新帧时也要能发现「对面其实已经停了」：20 秒没心跳就当暂停 */
  function reapStale() {
    if (!anchor || !anchor.playing) return;
    const age = nowMs() - (anchor.server_ms || 0);
    if (age <= 20000) return;
    let p = (anchor.pos_ms || 0) + age * (anchor.rate || 1);
    const dur = anchor.dur_ms || 0;
    if (dur > 0) p = Math.min(p, dur);
    anchor = Object.assign({}, anchor, { playing: false, pos_ms: Math.round(p), owner: '', stale: true });
    if (role === 'follow') enterIdle();
  }

  async function refreshAnchor() {
    if (!api.syncAnchor) return;
    try {
      const r = await api.syncAnchor();
      if (r && r.ok !== false && r.anchor) applyAnchor(r.anchor);
    } catch (e) {}
  }

  /* ---------- 接管：抢权 → 提前定位起播 → 出声后 ack 校准 ---------- */
  async function takeOver() {
    if (busy) return false;
    const song = state.queue[state.idx];
    if (!song) { toast('先选一首歌'); return false; }
    const url = songUrl(song);
    if (!url) return false;
    busy = true;
    claiming = true;
    try {
      const want = posMs();
      const r = await api.syncClaim({
        expectEpoch: epoch,
        songId: song.id,
        qi: state.idx,
        posMs: Math.round(want),
        durMs: Math.round(durMs() || 0),
        mode: state.mode,
        shuffle: state.mode === 'shuffle',
        ids: state.queue.map((x) => x && x.id).filter(Boolean).slice(0, 1000)
      });
      if (!r || r.ok === false) {
        toast('这台设备没能接管：' + ((r && r.message) || '稍后再试'), 3000);
        return false;
      }
      if (r.anchor) { anchor = r.anchor; epoch = r.anchor.epoch; }
      if (r.startup_ms) startupMs = r.startup_ms;
      if (r.latency_ms) latencyMs = r.latency_ms;
      role = 'owner';
      hideBar();
      if (revoke) { clearTimeout(revoke.timer); revoke = null; }
      audio.unvirtual();
      shown = '';
      const target = (want + startupMs) / 1000;
      try { await invoke('player_play_at', { src: url, pos: target }); } catch (e) {}
      // 后端已经在这个位置出声了：只把 UI 认账，绝不再走 player_play（会从 0 重开）
      try { audio.markPlaying(url, target); } catch (e) {}
      try { invoke('player_duck', { on: false }); } catch (e) {}
      setTimeout(() => { push(true, true); }, 260);
      toast('已切到这台电脑播放', 2200);
      return true;
    } finally {
      busy = false;
      claiming = false;
    }
  }

  // 跟随态下用户点了别的歌：先把现场抢过来，再按正常流程起播
  async function playAsOwner(index, queueArr, opts) {
    const q = queueArr && queueArr.length ? queueArr.slice() : state.queue.slice();
    const song = q[index];
    if (!song) return false;
    if (busy) return true;
    busy = true;
    claiming = true;
    try {
      const r = await api.syncClaim({
        expectEpoch: epoch, songId: song.id, qi: index, posMs: 0, durMs: 0,
        mode: state.mode, shuffle: state.mode === 'shuffle',
        ids: q.map((x) => x && x.id).filter(Boolean).slice(0, 1000)
      });
      if (!r || r.ok === false) {
        toast('没能接管现场：' + ((r && r.message) || '稍后再试'), 3000);
        return true;
      }
      if (r.anchor) { anchor = r.anchor; epoch = r.anchor.epoch; }
      role = 'owner';
      hideBar();
      if (revoke) { clearTimeout(revoke.timer); revoke = null; }
      audio.unvirtual();
      shown = '';
    } finally {
      busy = false;
      claiming = false;
    }
    playAt(index, q, opts);
    return true;
  }

  /* ---------- 上报：离散动作立刻写，自然播放 5 秒一次 ---------- */
  const songClaimed = new Set();   // 已经为哪几首补过 claim（老镜像兜底，避免反复 bump epoch）
  async function push(playing, force) {
    if (role !== 'owner' || !api.syncBeat) return;
    const now = Date.now();
    if (!force && now - beatAt < 5000) return;
    beatAt = now;
    const pos = Math.round(playing ? heardMs() : posMs());
    // 心跳要带上「现在放的是哪首」：自动接歌之后不带上，服务端锚点会一直停在
    // 抢权那一刻那首，另一端跟随就一直在画上一首（实测：电脑放一生何求，网页显示千千阙歌）
    const song = state.queue[state.idx] || null;
    try {
      const r = await api.syncBeat(epoch, pos, !!playing,
        song ? song.id : '', state.idx, Math.round(durMs() || 0));
      if (r && r.ok === false) {
        const msg = String(r.message || '');
        if (msg.indexOf('epoch') >= 0 || msg.indexOf('owner') >= 0) {
          role = 'idle';
          refreshAnchor();
        }
      } else if (r && r.anchor && song && r.anchor.song_id !== song.id && !songClaimed.has(song.id)) {
        // 服务端还是老镜像（beat 只认位置，带的 song_id 被忽略）：锚点里的歌没换过来。
        // 补一次 claim 把这首歌报上去 —— 每首歌只补一次，不会每 5 秒 bump epoch。
        songClaimed.add(song.id);
        resyncSong();
      }
    } catch (e) {}
  }

  async function resyncSong() {
    if (role !== 'owner' || !api.syncClaim) return;
    const song = state.queue[state.idx] || null;
    if (!song) return;
    try {
      const r = await api.syncClaim({
        expectEpoch: epoch, songId: song.id, qi: state.idx,
        posMs: Math.round(posMs()), durMs: Math.round(durMs() || 0),
        mode: state.mode, shuffle: state.mode === 'shuffle',
        ids: state.queue.map((x) => x && x.id).filter(Boolean).slice(0, 1000)
      });
      if (r && r.ok !== false && r.anchor) {
        anchor = r.anchor;
        epoch = r.anchor.epoch;
        // claim 之后 playing 会被置回 false，得再确认一次才有人跟
        setTimeout(() => push(true, true), 200);
      }
    } catch (e) {}
  }

  /* ---------- 被别的设备抢走：静音 3 秒，可一键切回 ---------- */
  function startRevoke(a) {
    if (revoke) return;                  // 已经在倒计时
    try { invoke('player_duck', { on: true }); } catch (e) {}
    revoke = { timer: 0, until: Date.now() + 3000 };
    const tick = () => {
      if (!revoke) return;
      const left = Math.max(0, Math.ceil((revoke.until - Date.now()) / 1000));
      showBar('已切到' + labelOf(a.owner) + ' · 切回（' + left + '）', '切回');
      if (left <= 0) { finishRevoke(); return; }
      revoke.timer = setTimeout(tick, 250);
    };
    tick();
  }
  function cancelRevoke(byUser) {
    if (!revoke) return;
    clearTimeout(revoke.timer);
    revoke = null;
    if (!byUser) return;
    // 这 3 秒里后端一直在解码（只是被 duck 静音），位置没丢：
    // 直接抢回来 + 恢复音量，比重新 play_at 再等 360ms 更准也更顺
    if (audio.src) resumeFromRevoke();
    else takeOver();
  }
  async function resumeFromRevoke() {
    if (busy) return;
    const song = state.queue[state.idx];
    if (!song || !api.syncClaim) return;
    busy = true;
    claiming = true;
    try {
      const r = await api.syncClaim({
        expectEpoch: epoch, songId: song.id, qi: state.idx,
        posMs: Math.round(audio.heardMs()), durMs: Math.round(durMs() || 0),
        mode: state.mode, shuffle: state.mode === 'shuffle',
        ids: state.queue.map((x) => x && x.id).filter(Boolean).slice(0, 1000)
      });
      if (!r || r.ok === false) {
        toast('没能切回来：' + ((r && r.message) || '稍后再试'), 2600);
        refreshAnchor();
        return;
      }
      if (r.anchor) { anchor = r.anchor; epoch = r.anchor.epoch; }
      role = 'owner';
      hideBar();
      try { invoke('player_duck', { on: false }); } catch (e) {}
      setTimeout(() => push(true, true), 220);
    } finally {
      busy = false;
      claiming = false;
    }
  }
  function finishRevoke() {
    if (!revoke) return;
    clearTimeout(revoke.timer);
    revoke = null;
    try { invoke('player_duck', { on: false }); } catch (e) {}
    try { audio.pause(); } catch (e) {}
    try { invoke('player_pause'); } catch (e) {}
    role = 'idle';
    refreshAnchor();
  }

  /* ---------- 播放状态回调（由 audio 的 play/pause/seek 触发） ---------- */
  function onPlayState(playing) {
    if (revoke) return;
    if (playing) {
      if (role === 'owner') push(true, true);
      else if (role === 'idle') claimQuiet();
    } else if (role === 'owner') {
      push(false, true);
    }
  }

  // 谁都没持权时，本机起播就顺手把现场拿下（没人可抢，claim 只会成功）。
  // 启动时这台还没跟服务端对过 epoch（是 0），第一次 claim 必然 409，
  // 不重试就会变成「在放但服务端不知道」的隐形播放器 —— 网页那边于是各播各的。
  async function claimQuiet() {
    if (busy || claiming || role !== 'idle' || !api.syncClaim) return;
    const song = state.queue[state.idx];
    if (!song) return;
    busy = true;
    claiming = true;
    try {
      for (let i = 0; i < 3; i++) {
        const r = await api.syncClaim({
          expectEpoch: epoch, songId: song.id, qi: state.idx,
          posMs: Math.round((audio.currentTime || 0) * 1000), durMs: Math.round(durMs() || 0),
          mode: state.mode, shuffle: state.mode === 'shuffle',
          ids: state.queue.map((x) => x && x.id).filter(Boolean).slice(0, 1000)
        });
        if (r && r.ok !== false) {
          if (r.anchor) { anchor = r.anchor; epoch = r.anchor.epoch; }
          role = 'owner';
          hideBar();
          // 拿下了现场立刻确认一次，否则服务端一直是「claimed 但没出声」
          setTimeout(() => push(true, true), 200);
          return;
        }
        // epoch 过期 → 先把真实现场读回来再试；别端正在出声就别抢
        await refreshAnchor();
        if (role === 'owner') return;
        if (anchor && anchor.owner && anchor.owner !== 'desktop') return;
        if (role === 'follow') return;
      }
    } catch (e) {} finally {
      busy = false;
      claiming = false;
    }
  }

  function onSeek() { if (role === 'owner') push(false, true); }

  /* ---------- 启动 ---------- */
  async function init() {
    if (!api.syncAnchor) return;
    await clockSync(3);
    try { await api.syncStreamStart(); } catch (e) {}
    const T = window.__TAURI__;
    if (T && T.event) {
      T.event.listen('sync-anchor', (ev) => {
        streamAlive = true;
        lastAnchorAt = Date.now();
        try { applyAnchor(ev.payload); } catch (e) {}
      });
      T.event.listen('sync-stream', (ev) => {
        const alive = ev && ev.payload && ev.payload.alive;
        streamAlive = alive !== false;
        if (alive === false) setTimeout(refreshAnchor, 1500);
      });
    }
    await refreshAnchor();
    // 打开就和现场对齐：哪怕没人持权，也显示服务端那首歌，别让两端各说各的
    if (role === 'idle' && anchor && anchor.song_id) {
      try { followTrack(anchor); } catch (e) {}
    }
    // 重启前是这台在放、但现在其实没出声：把真实状态写回去，
    // 否则别的设备会一直对着一个「电脑在放」的假现场空转。
    if (role === 'owner' && anchor && anchor.playing && audio.paused) {
      setTimeout(() => push(false, true), 800);
    }
    setInterval(() => clockSync(2), 600000);                 // 10 分钟续校时钟
    setInterval(() => { if (!isOwner()) refreshAnchor(); }, 10000);  // SSE 兜底
    setInterval(reapStale, 5000);                                    // 幽灵现场兜底
    // 有人在放却 15 秒收不到推送：SSE 大概哑了，主动补一次，别停在旧位置
    setInterval(() => {
      if (anchor && anchor.playing && Date.now() - lastAnchorAt > 15000) refreshAnchor();
    }, 6000);
    setInterval(() => { if (role === 'owner' && !audio.paused) push(true, false); }, 5000);
    // 看门狗：本机真的在出声、但现场不是自己的（被释放/被抢后掉队）→ 立刻认领，
    // 否则这台就是个服务端看不见的隐形播放器，另一端也就跟着放另一首。
    setInterval(() => {
      if (!audio.paused && role === 'idle' && !claiming && !busy) claimQuiet();
    }, 5000);
  }

  /* ---------- 桌面歌词的时间轴 ----------
     跟随态本机没出声，引擎位置是旧的（甚至是 0），桌面歌词窗口自己轮询
     读到引擎位置就会和主窗推的锚点位置来回打架 —— 表现为歌词一行行乱跳。
     所以由这里统一决定「这一秒该唱哪儿」，并且打上 sync 标记，
     让 Rust 侧别再拿引擎位置覆盖。 */
  function timeline() {
    if (role === 'follow' && anchor) {
      return { pos: posMs() / 1000, playing: !!anchor.playing };
    }
    if (role === 'owner' && audio.heardMs) {
      return { pos: audio.heardMs() / 1000, playing: !audio.paused };
    }
    return null;
  }

  return {
    init: init,
    isOwner: isOwner,
    isFollowing: isFollowing,
    active: active,
    claiming: () => claiming,
    posMs: posMs,
    timeline: timeline,
    hasAnchor: () => !!anchor,
    takeOver: takeOver,
    playAsOwner: playAsOwner,
    onPlayState: onPlayState,
    onSeek: onSeek,
    push: push,
    refreshAnchor: refreshAnchor,
    debug: () => ({ role: role, epoch: epoch, offset: offset, startupMs: startupMs,
      owner: anchor && anchor.owner, seq: anchor && anchor.seq, pos: anchor && anchor.pos_ms,
      playing: anchor && anchor.playing, revoke: !!revoke, claiming: claiming,
      streamAlive: streamAlive, anchorAge: lastAnchorAt ? Date.now() - lastAnchorAt : -1 })
  };
})();
window.__FNM_SYNC = SYNC;

/* 跟随态拦截：用户手势要接管，不能被别的设备的现场按着走 */
function syncInterceptPlayAt(index, queueArr, opts) {
  if (!SYNC.isFollowing()) return false;
  SYNC.playAsOwner(index, queueArr, opts);
  return true;
}
function syncInterceptToggle() {
  if (!SYNC.isFollowing()) return false;
  SYNC.takeOver();
  return true;
}

const coverCache = new Map();// 取封面（带内存缓存）：优先内嵌图，取不到再由 Rust 端找同目录 cover.jpg
async function coverFor(song) {
  // 直播流没有内嵌封面，去后端读 1.5MB 会白等（而且请求的是无限的长流）
  if (song && song.source === 'radio') return '';
  const url = songUrl(song);
  let data = coverCache.get(url);
  if (data === undefined) {
    try {
      data = await invoke('song_cover', { src: url });
    } catch (e) {
      data = '';
    }
    // 云端流（webdav）的音频是 HTTP 长流，头部没有元数据块 → 问服务端要内嵌封面
    if (!data && song && song.id && window.api && window.api.songCoverCloud) {
      try { data = await window.api.songCoverCloud(song.id); } catch (e) { /* ignore */ }
    }
    coverCache.set(url, data || '');
  }
  return data || '';
}

// 从封面取主色，喂给深色玻璃主题的环境光（--amb-1/--amb-2）
function ambientFrom(data) {
  if (!data) return;
  const img = new Image();
  img.onload = function () {
    try {
      const c = document.createElement('canvas');
      c.width = 16; c.height = 16;
      const g = c.getContext('2d');
      g.drawImage(img, 0, 0, 16, 16);
      const d = g.getImageData(0, 0, 16, 16).data;
      let r = 0, gg = 0, b = 0, n = 0;
      for (let i = 0; i < d.length; i += 4) { r += d[i]; gg += d[i + 1]; b += d[i + 2]; n++; }
      r /= n; gg /= n; b /= n;
      const up = (v) => Math.min(255, Math.round(v * 1.15 + 26));
      document.body.style.setProperty('--amb-1', up(r) + ',' + up(gg) + ',' + up(b));
      document.body.style.setProperty('--amb-2', Math.round(b * 0.9 + 28) + ',' + Math.round(r * 0.55 + 18) + ',' + Math.round(gg * 1.05 + 40));
    } catch (e) { /* 取色失败不影响界面 */ }
  };
  img.src = data;
}

async function paintCover(song) {
  // 电台有台标就用台标当封面，没有就显示音符
  let data = (song && song.source === 'radio' && song.favicon) ? song.favicon : await coverFor(song);
  data = data || '';
  if (state.queue[state.idx] !== song) return; // 期间已切歌
  const paint = (node) => {
    if (!node) return;
    if (data) {
      node.innerHTML = '<img src="' + data + '" alt="">';
      node.classList.add('has-art');
    } else {
      node.innerHTML = '<span>♪</span>';
      node.classList.remove('has-art');
    }
  };
  paint($('#cover'));
  paint($('#lpCover'));
  ambientFrom(data);
}

/* ---------------- 听歌次数 ----------------
   计次只走一条路：extras.js 的 rankTick（满 20 秒 → rank_inc，device='pc'，累加）。
   这里原来还有一条 stats_count(device=dev-xxx, MAX 不累加)，同一次播放会被记两遍，
   导致本地排行榜虚高、上传给服务端的数字也跟着翻倍，已删除。 */
const DEVICE_KEY = 'fnm.device';

function deviceId() {
  let d = localStorage.getItem(DEVICE_KEY);
  if (!d) {
    d = 'dev-' + Math.random().toString(36).slice(2, 10);
    localStorage.setItem(DEVICE_KEY, d);
  }
  return d;
}

function todayStr() {
  const d = new Date();
  const p = (n) => String(n).padStart(2, '0');
  return d.getFullYear() + '-' + p(d.getMonth() + 1) + '-' + p(d.getDate());
}

// 切歌时留的空钩子（原来用来清计时），计数已交给 extras.js，这里不需要做事
function resetCount() {}

function togglePlay() {
  if (typeof syncInterceptToggle === 'function' && syncInterceptToggle()) return;
  if (!audio.src) {
    const list = getFiltered();
    if (list.length) playAt(0, list);
    return;
  }
  if (audio.paused) audio.play().catch(() => {});
  else audio.pause();
}

/* ---------------- 接歌防重复（冷却窗口） ----------------
   自动接歌时，窗口内播过的歌不接。原因很实在：随机池只有几十首，
   两三个小时就绕回来，听着就是「旋律差不多的老在重复，别的轮不到」。
   规则：先在队列里挑没播过的；队列全在冷却期 →
   随机模式从全库补一首新的（挂到队尾），列表模式挑「最早播过」的那首。
   预载和真正切歌必须问同一个函数，否则预载的和放的对不上，无缝就白做了。 */
let recentBlocked = new Set();
let recentMap = new Map();   // id -> 最近一次听到的时间戳，用来在「全被挡住」时挑最早播过的
let recentBlockedAt = 0;
/* 右键「下一首播放」钉住的那首：随机模式下必须优先认它，播到就清空 */
let pinnedNext = '';
function curNoRepeat() {
  const ui = (state.cfg && state.cfg.ui) || {};
  const v = Number(ui.noRepeatHours);
  return isFinite(v) && v >= 0 ? v : 5;
}
async function refreshRecentBlocked(force) {
  if (!force && Date.now() - recentBlockedAt < 60 * 1000) return;
  recentBlockedAt = Date.now();
  try {
    const r = await invoke('lib_recent_played', { hours: curNoRepeat() });
    if (r && r.ok && Array.isArray(r.items)) {
      recentBlocked = new Set();
      recentMap = new Map();
      r.items.forEach((x) => {
        if (!x || !x.id) return;
        recentBlocked.add(x.id);
        recentMap.set(x.id, Number(x.at) || 0);
      });
    }
  } catch (e) { /* 老版本没有这个命令：退化成不拦，不阻断播放 */ }
}
window.__refreshRecentBlocked = function (force) { return refreshRecentBlocked(!!force); };

let pickFor = -1, pickIdx = -1, pickTag = '';
function pickTagNow() {
  return state.idx + '|' + state.queue.length + '|' + (state.queue[state.idx] ? state.queue[state.idx].id : '') + '|' + curNoRepeat();
}
function pickNextIdx() {
  const q = state.queue;
  if (!q.length) return -1;
  const tag = pickTagNow();
  if (pickFor === state.idx && pickTag === tag && pickIdx >= 0 && pickIdx < q.length) return pickIdx;

  // 钉住的「下一首」优先：随机模式摇出来的那首不会正好是你插的这首
  const pinIdx = pinnedNext ? q.findIndex((s) => s && s.id === pinnedNext) : -1;
  if (pinIdx >= 0 && pinIdx !== state.idx) {
    pickFor = state.idx;
    pickIdx = pinIdx;
    pickTag = pickTagNow();
    return pinIdx;
  }
  pinnedNext = '';

  let idx = -1;
  const cands = [];
  for (let i = 0; i < q.length; i++) {
    if (i !== state.idx && q[i] && !recentBlocked.has(q[i].id)) cands.push(i);
  }
  if (cands.length) {
    if (state.mode === 'shuffle') {
      idx = cands[Math.floor(Math.random() * cands.length)];
    } else {
      for (let k = 1; k < q.length; k++) {
        const i = (state.idx + k) % q.length;
        if (cands.indexOf(i) >= 0) { idx = i; break; }
      }
    }
  } else {
    const curId = q[state.idx] ? q[state.idx].id : '';
    const pool = (state.mode === 'shuffle' && Array.isArray(state.songs)) ? state.songs : [];
    const fresh = pool.filter((s) => s && s.id && s.id !== curId && !recentBlocked.has(s.id));
    if (fresh.length) {
      q.push(fresh[Math.floor(Math.random() * fresh.length)]);
      idx = q.length - 1;
    } else {
      let oldest = Infinity;
      for (let i = 0; i < q.length; i++) {
        if (i === state.idx || !q[i]) continue;
        const t = recentMap.get(q[i].id) || 0;   // 没记录的当最久以前：先放它
        if (t < oldest) { oldest = t; idx = i; }
      }
      if (idx < 0) idx = q.length > 1 ? (state.idx + 1) % q.length : 0;
    }
  }
  pickFor = state.idx;
  pickIdx = idx;
  pickTag = pickTagNow();
  return idx;
}

function nextSong(auto) {
  if (!state.queue.length) return;
  // 自动接歌时先确认这首真的放到尾了：卡顿或交接竞态会让后端提前报"播完"，
  // 一报就重播同一首，就成了同一段里反复从头开始。
  if (auto && audio.duration > 1 && (audio.currentTime || 0) < audio.duration - 5) {
    return;
  }
  if (state.mode === 'loop-one' && auto) {
    audio.currentTime = 0;
    audio.play().catch(() => {});
    return;
  }
  // 顺序/随机的分支已经在 pickNextIdx 里按 state.mode 处理
  let next = pickNextIdx();
  if (next < 0) next = 0;
  playAt(next, state.queue);
}

function prevSong() {
  if (!state.queue.length && !state.hist.length) return;
  // 「上一曲」= 刚才真正放过的那首，一直按就一直往回退，
  // 不掺随机、也不看列表相邻项（随机模式下按列表 idx-1 会跳到没放过的歌）。
  let target = null;
  while (state.histPos > 0) {
    state.histPos--;
    const s = histSong(state.hist[state.histPos]);
    if (s) { target = s; break; }
  }
  if (target) {
    const qi = state.queue.findIndex((x) => x.id === target.id);
    if (qi >= 0) {
      playAt(qi, state.queue, { noHist: true });
    } else {
      // 这首已经不在当前播放队列里（换过列表/重扫过库）：塞进队列再放
      state.queue.push(target);
      playAt(state.queue.length - 1, state.queue, { noHist: true });
    }
    return;
  }
  // 历史到头了：退化成「回到本首开头」，别让按钮变成死键
  if (!state.live && (audio.currentTime || 0) > 1) {
    audio.currentTime = 0;
    if (audio.paused) audio.play().catch(() => {});
  }
}

/* ---------------- 进度 / 音量 ---------------- */
let seeking = false;
// 拖动进度条：按下时只预览，鼠标移动跟手，松开才真正 seek。
// 以前只在 mousedown 那一下 seek 一次，按住往右拖条子不动，松手也没反应。
let seekRatio = 0;

function progressRatioAt(e) {
  const rect = $('#progress').getBoundingClientRect();
  return Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
}

function paintSeekPreview(ratio) {
  $('#progressFill').style.width = ratio * 100 + '%';
  $('#progressThumb').style.left = ratio * 100 + '%';
  $('#curTime').textContent = fmtTime(ratio * (audio.duration || 0));
}

function onSeekMove(e) {
  if (!seeking) return;
  seekRatio = progressRatioAt(e);
  paintSeekPreview(seekRatio);
}

function onSeekUp() {
  document.removeEventListener('mousemove', onSeekMove);
  if (!seeking) return;
  seeking = false;
  if (state.live || !audio.duration) return;
  audio.currentTime = seekRatio * audio.duration;
  try { SYNC.onSeek(); } catch (e) {}
}

$('#progress').addEventListener('mousedown', (e) => {
  if (state.live || !audio.duration) return; // 直播不能拖
  if (SYNC.isFollowing()) { toast('先点「在这里播放」接管，才能拖进度', 2600); return; }
  seeking = true;
  seekRatio = progressRatioAt(e);
  paintSeekPreview(seekRatio);
  document.addEventListener('mousemove', onSeekMove);
  document.addEventListener('mouseup', onSeekUp, { once: true });
});

let volDragging = false;
let lastVolume = VOL0.vol > 0.01 ? VOL0.vol : 0.7;

function applyVolume(e) {
  const rect = $('#volume').getBoundingClientRect();
  const ratio = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
  audio.volume = ratio;
  audio.muted = ratio === 0;
  if (ratio > 0) lastVolume = ratio;
  paintIcons();
}

function onVolMove(e) {
  if (volDragging) applyVolume(e);
}

function onVolUp() {
  volDragging = false;
  document.removeEventListener('mousemove', onVolMove);
}

$('#volume').addEventListener('mousedown', (e) => {
  volDragging = true;
  applyVolume(e);
  document.addEventListener('mousemove', onVolMove);
  document.addEventListener('mouseup', onVolUp, { once: true });
});

// 鼠标滚轮调音量（在音量条上滚动，不影响页面滚动）
$('#volume').addEventListener('wheel', (e) => {
  e.preventDefault();
  const step = e.deltaY < 0 ? 0.05 : -0.05;
  const v = Math.min(1, Math.max(0, (audio.volume || 0) + step));
  audio.muted = false;
  audio.volume = v;
  if (v > 0) lastVolume = v;
  paintIcons();
}, { passive: false });

// 双击音量条：静音 / 取消静音
$('#volume').addEventListener('dblclick', (e) => {
  e.preventDefault();
  $('#btnMute').click();
});

function paintProgress(cur, d) {
  if (state.live) {
    // 直播没有进度可画：条子归零，只显示已经听了多久
    $('#progressFill').style.width = '0%';
    $('#progressThumb').style.left = '0%';
    $('#curTime').textContent = fmtTime(cur);
    return;
  }
  const ratio = d ? Math.min(1, Math.max(0, cur / d)) : 0;
  $('#progressFill').style.width = ratio * 100 + '%';
  $('#progressThumb').style.left = ratio * 100 + '%';
  $('#curTime').textContent = fmtTime(cur);
}

// 状态回传每 200ms 一次，界面却按 60fps 自己推算位置，
// 进度条/时间不会再一格一格地跳（那就是"掉帧"的由来）
const uiPos = { v: 0, t: 0, playing: false, dur: 0 };

// 进度上报：服务端是唯一数据源，每 15 秒把位置推上去（网页端/另一台机才能接着放）
let cloudProgAt = 0;
function cloudTick(force) {
  if (state.live) return;
  const s = state.queue[state.idx];
  if (!s || !s.id) return;
  const now = Date.now();
  if (!force && now - cloudProgAt < 15000) return;
  cloudProgAt = now;
  try {
    if (window.api.cloudPushProgress) {
      window.api.cloudPushProgress(s.id, Math.floor((audio.currentTime || 0) * 1000));
    }
  } catch (e) { /* ignore */ }
}

audio.addEventListener('timeupdate', () => {
  if (seeking) return;
  const d = audio.duration || 0;
  uiPos.v = audio.currentTime || 0;
  uiPos.t = performance.now();
  uiPos.playing = !audio.paused;
  uiPos.dur = d;
  paintProgress(uiPos.v, d);
  if (uiPos.playing) cloudTick(false);
  // 无缝接歌：剩 20 秒就把下一首交给后端预开连接并排进 Sink（后端窗口 25 秒，留 5 秒余量）。
  // 6 秒还没等到交接就再发一次，防止那一条指令丢在 IPC 路上。
  if (d > 8 && audio.currentTime > d - 20 && (preloadIdx === null || Date.now() - preloadAt > 6000)) seamlessNext();
});

(function smoothProgress() {
  requestAnimationFrame(smoothProgress);
  if (seeking || !uiPos.playing || !uiPos.dur) return;
  const est = Math.min(uiPos.dur, uiPos.v + (performance.now() - uiPos.t) / 1000);
  paintProgress(est, uiPos.dur);
})();

audio.addEventListener('loadedmetadata', () => {
  if (state.live) {
    $('#totalTime').textContent = '直播';
    return;
  }
  $('#totalTime').textContent = fmtTime(audio.duration);
  const song = state.queue[state.idx];
  if (song) {
    song.duration = audio.duration;
  }
  try { invoke('js_note', { msg: 'META dur=' + (audio.duration || 0).toFixed(2) + ' title=' + (song ? song.title : '-') + ' idx=' + state.idx }); } catch (e) {}
});

audio.addEventListener('play', () => { paintIcons(); try { SYNC.onPlayState(true); } catch (e) {} });
audio.addEventListener('pause', () => { paintIcons(); cloudTick(true); try { SYNC.onPlayState(false); } catch (e) {} try { sessPush(true); } catch (e) {} });
// 无缝交接刚发生时，后端可能还残留一次"播完"（队列被抽走的瞬间 sink 是空的），
// 这类假 ended 一接就会触发 nextSong，把队列索引往前推、甚至倒回上一首。
let lastHandoffAt = 0;
audio.addEventListener('ended', () => {
  if (Date.now() - lastHandoffAt < 2000) return;
  nextSong(true);
});

/* ---- 第 18 项：无缝接歌（防御式重写）----
   原则：交接只影响"界面显示哪首"，不影响播放本身。
   任何一步对不上，就退回原来的 ended 流程，绝不让播放卡住。 */
let preloadIdx = null;
let preloadAt = 0;

function seamlessNext() {
  try {
    // 开关关掉时前端也别去占 NAS 连接：预载了后端也会丢掉
    if (window.__fnmGapless === false) return;
    if (!state.queue.length || state.mode === 'loop-one') return;
    const next = pickNextIdx();
    if (next < 0 || next === state.idx) return;
    const nx = state.queue[next];
    if (!nx) return;
    const cur = state.queue[state.idx];
    preloadIdx = next;
    preloadAt = Date.now();
    try { invoke('js_note', { msg: 'PRELOAD idx=' + next + ' title=' + nx.title + ' src=' + songUrl(nx) }); } catch (e) {}
    // 硬接不叠音：不要过渡评分、也不要淡化时长（淡化段留 0，后端按"立刻换手"处理）
    if (window.__fnmGaplessMode === 'hard') {
      invoke('player_fade', { ms: 0 }).catch(() => {});
      invoke('player_preload', { src: songUrl(nx) }).catch(() => { preloadIdx = null; });
      return;
    }
    // 先问后端这两首的过渡评分：分数高、能量接得上就淡长一点，人声要打架就缩短
    const plan = (cur && cur.id && nx.id)
      ? invoke('mix_plan', { a: cur.id, b: nx.id }).catch(() => null)
      : Promise.resolve(null);
    plan.then((r) => {
      if (r && r.ok && r.fade) {
        invoke('player_fade', { ms: Math.round(r.fade * 1000) }).catch(() => {});
        try { invoke('js_note', { msg: 'MIX score=' + r.score.toFixed(3) + ' fade=' + r.fade + 's vocal=' + (r.vocalClash || 0).toFixed(2) }); } catch (e) {}
      }
    }).finally(() => {
      invoke('player_preload', { src: songUrl(nx) }).catch(() => { preloadIdx = null; });
    });
  } catch (e) {
    preloadIdx = null;
  }
}

/* 无缝交接：以「后端实际在放的源」为唯一真相。
   以前只看前端自己的 preloadIdx，一旦它被清掉或算错，就会出现
   "声音已经是下一首、界面还停在上一首"（歌名和声音对不上）。 */
/* 源的比对口径：优先严格比 songUrl 全串，再退一步只比最后一段文件名
   （本地路径 / fnaudio 的 u= 编码方式在不同入口下可能略有差别）。 */
function srcTail(u) {
  const s = String(u || '');
  const q1 = s.split('u=')[1];
  const raw = q1 ? decodeURIComponent(q1) : s;
  return raw.split('/').pop().split('?')[0];
}

function indexOfSrc(list, src) {
  if (!src || !list || !list.length) return -1;
  try {
    for (let i = 0; i < list.length; i++) {
      if (songUrl(list[i]) === src) return i;
    }
    const t = srcTail(src);
    if (!t) return -1;
    for (let i = 0; i < list.length; i++) {
      if (srcTail(songUrl(list[i])) === t) return i;
    }
  } catch (e) { /* ignore */ }
  return -1;
}

function findIdxBySrc(src) {
  return indexOfSrc(state.queue, src);
}

function onHandoff() {
  lastHandoffAt = Date.now();
  let idx = findIdxBySrc(audio.lastSrc);
  let song = idx >= 0 ? state.queue[idx] : null;
  // 队列里找不到（启动恢复、库里直接播单曲等），去整库兜底：
  // 只有队列本来就是空的/没定位时才重建，绝不打断用户自己排的队列
  if (!song && (state.queue.length === 0 || state.idx < 0)) {
    const gi = indexOfSrc(state.songs, audio.lastSrc);
    if (gi >= 0) {
      state.queue = state.songs.slice();
      idx = gi;
      song = state.queue[gi];
    }
  }
  if (!song && preloadIdx !== null) {
    idx = preloadIdx;
    song = state.queue[idx];
  }
  preloadIdx = null;
  pinnedNext = '';
  if (!song) return;
  try { invoke('js_note', { msg: 'HANDOFF idx=' + idx + ' title=' + song.title + ' prevIdx=' + state.idx }); } catch (e) {}
  // 无缝交接不走 playAt，历史得在这里补一条，否则「上一曲」会跳过这首
  histPush(song);
  state.idx = idx;
  try {
    if (typeof audio.adopt === 'function') audio.adopt(songUrl(song));
    if (window.FNM) window.FNM.setTrack({ song: song, idx: idx, src: audio.lastSrc || songUrl(song), title: song.title, artist: song.artist });
    if (window.FNM) window.FNM.requestLyric(song); // 无缝交接不触发 loadstart，必须主动换歌词
    $('#npTitle').textContent = song.title;
    $('#npArtist').textContent = artistLine(song);
    $('#btnFav').classList.toggle('on', state.fav.has(song.id));
    paintCover(song);
    resetCount();
    state.recent = [song.id, ...state.recent.filter((x) => x !== song.id)].slice(0, 100);
    persist();
    if (window.api && window.api.libHistAdd) {
      try { window.api.libHistAdd(song.id, Date.now()); } catch (e) { /* ignore */ }
    }
    // 无缝接歌不走 playAt，这里必须自己把当前行高亮和首页「最近播放」刷新一下，
    // 否则推荐页要手动切视图才会看到新歌顶上去
    try { markPlayingRow(); } catch (e) { /* ignore */ }
    if (state.view === 'home') { try { renderRecent(); } catch (e) { /* ignore */ } }
    if (state.view !== 'home' && state.view !== 'settings') refreshView();
  } catch (e) { /* 界面出错不影响播放 */ }
}

audio.addEventListener('handoff', onHandoff);

// 播放出错自动重试：NAS 抖一下、Wi-Fi 断一下就整首没了太脆。
// 同一首歌最多重试 2 次，还不行才报错（避免死循环刷请求）。
let errRetry = { src: '', n: 0 };
audio.addEventListener('error', () => {
  if (!audio.src) return;
  // 跟随态本来就不该出声，报错也不要重试——重试会把本机声音放出来
  if (typeof SYNC !== 'undefined' && (SYNC.isFollowing() || SYNC.claiming())) return;
  const src = audio.src;
  if (errRetry.src !== src) errRetry = { src: src, n: 0 };
  if (errRetry.n < 2) {
    errRetry.n++;
    const pos = audio.currentTime || 0;
    toast('播放中断，正在重试（' + errRetry.n + '/2）…', 2200);
    setTimeout(() => {
      if (audio.src !== src) return;
      audio.src = src;
      audio.play().catch(() => {});
      if (pos > 1) setTimeout(() => { audio.currentTime = pos; }, 1000);
    }, 1200);
    return;
  }
  toast('播放出错：音频格式不支持或网络中断', 3000);
});

/* ---------------- 按钮绑定 ---------------- */
$('#btnPlay').addEventListener('click', togglePlay);
$('#btnNext').addEventListener('click', () => nextSong(false));
$('#btnPrev').addEventListener('click', prevSong);

$('#btnMute').addEventListener('click', () => {
  if (volIsMute()) {
    audio.muted = false;
    if (audio.volume < 0.01) audio.volume = lastVolume || 0.7;
    toast('取消静音');
  } else {
    lastVolume = audio.volume;
    audio.muted = true;
    toast('已静音');
  }
  paintIcons();
});

$('#btnMode').addEventListener('click', () => {
  const order = ['loop-list', 'loop-one', 'shuffle'];
  const names = { 'loop-list': '列表循环', 'loop-one': '单曲循环', 'shuffle': '随机播放' };
  const i = order.indexOf(state.mode);
  state.mode = order[(i + 1) % order.length];
  try { localStorage.setItem('fnm.mode', state.mode); } catch (e) {}
  paintIcons();
  toast(names[state.mode]);
});

$('#btnFav').addEventListener('click', () => {
  const song = state.queue[state.idx];
  if (!song) return;
  // 走统一入口：本地状态、后端落库、当前页重画一次到位
  toggleFavSong(song);
});

/* 桌面歌词开关（播放条上的小按钮） */
const btnDl = $('#btnDlyric');
let dlBusy = false;
async function refreshDlBtn() {
  if (!btnDl || dlBusy) return;
  try {
    const on = await invoke('dlyric_is_open');
    btnDl.classList.toggle('on', !!on);
    btnDl.title = on ? '关闭桌面歌词' : '桌面歌词（置顶显示在桌面上）';
  } catch (e) { /* ignore */ }
}
if (btnDl) {
  btnDl.addEventListener('contextmenu', (e) => { e.preventDefault(); e.stopPropagation(); });
  btnDl.addEventListener('click', async (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (dlBusy) return;
    dlBusy = true;
    btnDl.classList.add('busy');
    try {
      // 加超时：万一后端没回，也不能让按钮一直"点了没反应"
      const r = await Promise.race([
        invoke('dlyric_toggle'),
        new Promise((_, rej) => setTimeout(() => rej(new Error('桌面歌词窗口响应超时（6 秒）')), 6000)),
      ]);
      if (r && r.ok === false) {
        toast('桌面歌词打不开：' + (r.message || '未知原因'), 5000);
      } else {
        btnDl.classList.toggle('on', !!(r && r.on));
        toast(r && r.on ? '桌面歌词已开启，可拖动摆位置' : '桌面歌词已关闭');
      }
    } catch (err) {
      toast('桌面歌词操作失败：' + (err && err.message ? err.message : err), 5000);
    } finally {
      dlBusy = false;
      btnDl.classList.remove('busy');
      setTimeout(refreshDlBtn, 250);
    }
  });
  refreshDlBtn();
  setInterval(refreshDlBtn, 4000);
}
/* 无缝切歌三态：关 / 硬接 / 淡化（点一下循环：关→硬接→淡化→关） */
(function gaplessToggle() {
  const btn = $('#btnGapless');
  if (!btn) return;
  // 三个图标都用"方块"语汇，只改相对位置：
  // 关 = 单块；硬接 = 两块贴边（不留缝）；淡化 = 两块叠着
  const ICONS = {
    off: '<rect x="5" y="5" width="14" height="14" rx="3.5"/>',
    hard: '<rect x="2.6" y="5.4" width="8.8" height="13.2" rx="2.6"/>' +
          '<rect x="12.6" y="5.4" width="8.8" height="13.2" rx="2.6"/>',
    fade: '<rect x="3" y="3.6" width="12.4" height="12.4" rx="3.2"/>' +
          '<rect x="8.6" y="8.6" width="12.4" height="12.4" rx="3.2"/>',
  };
  const TIPS = {
    off: '无缝切歌：关（一首放完再开下一首，中间可能有取流空档）',
    hard: '无缝切歌：硬接（尾部一开始静音就立刻换下一首，不叠音、不留空窗）',
    fade: '无缝切歌：淡化（下一首提前起播，两首交叉淡化过去）',
  };
  const TOAST = {
    off: '无缝切歌已关闭，下首会等前一首放完',
    hard: '无缝切歌：硬接（尾部一静音就立刻切，不叠音）',
    fade: '无缝切歌：淡化（两首交叉过渡）',
  };
  let mode = 'fade';
  function paint() {
    btn.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' +
      ICONS[mode] + '</svg>';
    btn.classList.toggle('on', mode !== 'off');
    btn.dataset.mode = mode;
    btn.title = TIPS[mode] + '（点击切换）';
    // 老闸门是布尔：非"关"都算在无缝里，预载别被拦掉
    window.__fnmGapless = mode !== 'off';
    window.__fnmGaplessMode = mode;
  }
  async function load() {
    try {
      const r = await invoke('player_gapless');
      if (r && r.mode) mode = r.mode;
      else if (r && typeof r.on === 'boolean') mode = r.on ? 'fade' : 'off';
    } catch (e) { /* 旧版本没有这个命令时保持默认 */ }
    paint();
  }
  btn.addEventListener('click', async () => {
    const next = mode === 'off' ? 'hard' : mode === 'hard' ? 'fade' : 'off';
    mode = next;
    paint();
    try {
      const r = await invoke('player_gapless', { mode: next });
      if (r && r.mode) mode = r.mode;
      paint();
      toast(TOAST[mode]);
    } catch (e) {
      toast('切换无缝切歌失败：' + (e && e.message ? e.message : e), 5000);
    }
  });
  load();
})();

/* 接歌防重复档位：0 / 3 / 5 / 8 / 10 / 12 小时；存本机 cfg，同时推服务端偏好（两端同一个键） */
(function noRepeatToggle() {
  const btn = $('#btnNoRepeat');
  if (!btn) return;
  const CH = [0, 3, 5, 8, 10, 12];
  const TXT = { 0: '关闭', 3: '3 小时', 5: '5 小时', 8: '8 小时', 10: '10 小时', 12: '12 小时' };
  function paint() {
    const v = curNoRepeat();
    btn.textContent = TXT[v] || (v + ' 小时');
    const tip = $('#noRepeatTip');
    if (tip) {
      tip.textContent = v
        ? v + ' 小时内不重复接同一首（队列播完自动从全库补）'
        : '已关闭：自动接歌可能很快又绕回同一首';
    }
    window.__fnmNoRepeat = v;
  }
  window.__fnmPaintNoRepeat = paint;
  btn.addEventListener('click', async () => {
    const v = CH[(CH.indexOf(curNoRepeat()) + 1) % CH.length];
    state.cfg = state.cfg || {};
    state.cfg.ui = Object.assign({}, state.cfg.ui || {}, { noRepeatHours: v });
    try { await window.api.cfgSave(state.cfg); } catch (e) { /* ignore */ }
    paint();
    pickFor = -1; pickIdx = -1; pickTag = '';
    refreshRecentBlocked(true);
    try { if (window.cloudPrefsPush) window.cloudPrefsPush(); } catch (e) {}
    toast(v ? ('接歌防重复：' + v + ' 小时内不再接同一首') : '接歌防重复已关闭', 3000);
  });
  paint();
})();

/* 播放条上禁用 WebView2 默认右键菜单：在无系统边框的窗口里它偶尔会把渲染进程卡住 */
document.addEventListener('contextmenu', (e) => {
  if (e.target && e.target.closest && e.target.closest('.now-playing, .player, .np-line, .np-meta')) {
    e.preventDefault();
  }
}, true);

$('#btnMin').addEventListener('click', () => window.api.winAction('min'));$('#btnMax').addEventListener('click', () => window.api.winAction('max'));
$('#btnClose').addEventListener('click', () => window.api.winAction('close'));

$$('.side-item').forEach((el) => el.addEventListener('click', () => setView(el.dataset.view)));
$$('.card').forEach((el) => el.addEventListener('click', () => setView(el.dataset.view)));

$('#btnGoSettings').addEventListener('click', () => setView('settings'));
$('#btnPlayAll').addEventListener('click', () => {
  const list = getFiltered();
  if (list.length) playAt(0, list);
  else toast('列表为空');
});
$('#btnRefreshList').addEventListener('click', () => refreshAll());
$('#btnRefresh').addEventListener('click', () => refreshAll());

$('#searchInput').addEventListener('input', (e) => {
  state.filter = e.target.value.trim();
  $('.searchbox').classList.toggle('has-text', !!state.filter);
  if (state.filter) {
    setView('all');
  } else if (state.view === 'all') {
    setView('all');
  }
});

$('#searchClear').addEventListener('click', () => {
  $('#searchInput').value = '';
  state.filter = '';
  $('.searchbox').classList.remove('has-text');
  if (state.view === 'all') setView('all');
});

/* ---------------- 音源管理 ---------------- */
function updateBadges() {
  $('#badgeAll').textContent = state.songs.length;
  $('#badgeFav').textContent = state.fav.size;
  const cloudCount = state.songs.filter((s) => s.source === 'webdav').length;
  const cloudOn = (state.cfg.cloud && state.cfg.cloud.token) ? 1 : 0;
  const hasCloud = state.cfg.servers.length > 0 || cloudOn > 0;
  $('#dotCloud').classList.toggle('on', !!hasCloud);
  $('#cloudSub').textContent = state.cfg.servers.length
    ? `${state.cfg.servers.length} 个音源 · ${cloudCount} 首`
    : (cloudOn ? `已连服务端 · ${cloudCount} 首` : '未连接');
  $('#localSub').textContent = state.cfg.folders.length ? `${state.cfg.folders.length} 个文件夹` : '未添加';
}

async function refreshAll() {
  if (state.scanning) { toast('正在扫描中，请稍候'); return; }
  if (!state.cfg.servers.length && !state.cfg.folders.length) {
    // 曲库以服务端为准：没有本地音源就从服务端把索引拉下来
    if (state.cfg.cloud && state.cfg.cloud.token) {
      state.scanning = true;
      $('#btnRefresh').textContent = '…';
      toast('正在从服务端拉取曲库…', 8000);
      const r = await window.api.cloudSyncLibrary();
      state.scanning = false;
      $('#btnRefresh').innerHTML = (window.FNM && window.FNM.icons) ? window.FNM.icons.svg('refresh') : '⟳';
      if (r && r.ok) {
        if (window.loadLibrary) await window.loadLibrary();
        refreshView();
        toast('已从服务端同步 ' + (r.count || 0) + ' 首');
      } else {
        toast((r && r.message) || '同步失败', 3500);
      }
      return;
    }
    toast('还没登录服务端，先去设置里登录');
    setView('settings');
    return;
  }
  state.scanning = true;
  $('#btnRefresh').textContent = '…';
  const all = [];
  for (const sv of state.cfg.servers) {
    toast(`正在扫描 ${sv.name}…`, 8000);
    const r = await window.api.scanServer(sv.id);
    if (r.ok) all.push(...r.songs);
    else toast(r.message, 3500);
  }
  for (const dir of state.cfg.folders) {
    const r = await window.api.scanFolder(dir);
    if (r.ok) all.push(...r.songs);
  }
  state.songs = all;
  state.scanning = false;
  $('#btnRefresh').innerHTML = (window.FNM && window.FNM.icons) ? window.FNM.icons.svg('refresh') : '⟳';
  updateBadges();
  // 扫描完当前页立刻换成新库（设置页的话连「已保存的音源」一起刷新）
  refreshView();
  toast(`扫描完成，共 ${all.length} 首歌曲`);
}

/* ---------------- 本地文件夹：设置页与「本地音乐」页共用同一套逻辑 ---------------- */
function folderTail(dir) {
  return String(dir || '').split(/[\\/]/).filter(Boolean).pop() || dir;
}

async function scanLocalFolder(dir) {
  toast('正在扫描「' + folderTail(dir) + '」…', 4000);
  const r = await window.api.scanFolder(dir);
  if (r.ok) {
    state.songs = state.songs
      .filter((s) => !(s.source === 'local' && String(s.localPath || '').startsWith(dir)))
      .concat(r.songs);
    updateBadges();
    refreshView();
    toast(r.message || '扫描完成');
  } else {
    toast(r.message, 4000);
  }
  return r;
}

async function addLocalFolder() {
  const r = await window.api.pickFolder();
  if (!r.ok) return;
  if (!state.cfg.folders.includes(r.dir)) {
    state.cfg.folders.push(r.dir);
    await window.api.saveConfig({ servers: state.cfg.servers, folders: state.cfg.folders });
  }
  if (typeof renderSaved === 'function') renderSaved();
  renderLocalBar();
  await scanLocalFolder(r.dir);
}

async function removeLocalFolder(dir) {
  state.cfg.folders = state.cfg.folders.filter((d) => d !== dir);
  state.songs = state.songs.filter((s) => !(s.source === 'local' && String(s.localPath || '').startsWith(dir)));
  await window.api.saveConfig({ servers: state.cfg.servers, folders: state.cfg.folders });
  updateBadges();
  if (typeof renderSaved === 'function') renderSaved();
  renderLocalBar();
  toast('已移除文件夹');
}

// 「本地音乐」页：只放已添加的文件夹（重扫/移除）；「选择文件夹」在页头按钮行里
function renderLocalBar() {
  const bar = $('#localBar');
  if (!bar) return;
  const dirs = (state.cfg && state.cfg.folders) || [];
  bar.innerHTML = '';

  if (!dirs.length) {
    // 没有文件夹时只留一句说明，不占一整条卡片
    bar.classList.add('is-empty');
    const info = document.createElement('div');
    info.className = 'lb-info';
    info.textContent = '还没有添加本地文件夹。点右上角「选择文件夹」挑一个装歌的文件夹，扫一遍就会出现在这里';
    bar.appendChild(info);
    return;
  }
  bar.classList.remove('is-empty');

  const chips = document.createElement('div');
  chips.className = 'lb-chips';
  dirs.forEach((dir) => {
    const chip = document.createElement('div');
    chip.className = 'lb-chip';
    const p = document.createElement('span');
    p.className = 'lb-path';
    p.title = dir;
    p.textContent = dir;
    chip.appendChild(p);

    const sc = document.createElement('button');
    sc.className = 'mini-btn';
    sc.textContent = '重新扫描';
    sc.addEventListener('click', () => scanLocalFolder(dir));
    chip.appendChild(sc);

    const rm = document.createElement('button');
    rm.className = 'mini-btn danger';
    rm.textContent = '移除';
    rm.addEventListener('click', () => removeLocalFolder(dir));
    chip.appendChild(rm);

    chips.appendChild(chip);
  });
  bar.appendChild(chips);
}

function renderSaved() {
  const box = $('#savedServers');
  box.innerHTML = '';
  if (!state.cfg.servers.length) {
    box.innerHTML = '<div class="empty" style="padding:12px 0">还没有配置飞牛云音源</div>';
  }
  state.cfg.servers.forEach((sv) => {
    const row = document.createElement('div');
    row.className = 'saved-row';
    row.innerHTML = `<span class="sr-name">${escapeHtml(sv.name)}</span>
      <span class="sr-url">${escapeHtml(sv.baseUrl)}${escapeHtml(sv.musicPath || '/')}</span>
      <button class="mini-btn" data-act="rescan">重新扫描</button>
      <button class="mini-btn danger" data-act="del">删除</button>`;
    row.querySelector('[data-act="rescan"]').addEventListener('click', async () => {
      toast('正在扫描…', 6000);
      const r = await window.api.scanServer(sv.id);
      if (r.ok) {
        state.songs = state.songs.filter((s) => s.sid !== sv.id).concat(r.songs);
        updateBadges();
        toast(r.message);
        refreshView();
      } else toast(r.message, 3500);
    });
    row.querySelector('[data-act="del"]').addEventListener('click', async () => {
      state.cfg.servers = state.cfg.servers.filter((x) => x.id !== sv.id);
      state.songs = state.songs.filter((s) => s.sid !== sv.id);
      await window.api.saveConfig({ servers: state.cfg.servers, folders: state.cfg.folders });
      renderSaved();
      updateBadges();
      toast('已删除音源');
    });
    box.appendChild(row);
  });

  const fbox = $('#savedFolders');
  fbox.innerHTML = '';
  if (!state.cfg.folders.length) {
    fbox.innerHTML = '<div class="empty" style="padding:12px 0">还没有添加本地文件夹</div>';
  }
  state.cfg.folders.forEach((dir) => {
    const row = document.createElement('div');
    row.className = 'saved-row';
    row.innerHTML = `<span class="sr-url">${escapeHtml(dir)}</span>
      <button class="mini-btn" data-act="scan">扫描</button>
      <button class="mini-btn danger" data-act="del">移除</button>`;
    row.querySelector('[data-act="scan"]').addEventListener('click', () => scanLocalFolder(dir));
    row.querySelector('[data-act="del"]').addEventListener('click', () => removeLocalFolder(dir));
    fbox.appendChild(row);
  });
}

function readForm() {
  const baseUrl = $('#edUrl').value.trim().replace(/\/+$/, '');
  return {
    name: $('#edName').value.trim() || '我的飞牛NAS',
    baseUrl,
    musicPath: $('#edPath').value.trim() || '/',
    username: $('#edUser').value.trim(),
    password: $('#edPass').value
  };
}

/* ---- 服务端（fnmusic-server）---- */
async function svcRefresh() {
  const msg = $('#svcMsg');
  if (!msg) return;
  const r = await window.api.cloudStatus();
  if (!r || !r.ok) return;
  if (!$('#svcUrl').value) $('#svcUrl').value = r.baseUrl || '';
  if (!$('#svcUser').value) $('#svcUser').value = r.name || '';
  if (!$('#svcLan').value) $('#svcLan').value = r.lanIp || '';
  msg.className = 'form-msg ' + (r.on ? 'ok' : '');
  msg.textContent = r.on
    ? '已连接 · ' + (r.name || '') + ' @ ' + (r.baseUrl || '')
    : '未连接';
}

$('#btnSvcLogin').addEventListener('click', async () => {
  const msg = $('#svcMsg');
  const baseUrl = $('#svcUrl').value.trim();
  const name = $('#svcUser').value.trim();
  const pass = $('#svcPass').value;
  const lanIp = $('#svcLan').value.trim();
  if (!/^https?:\/\//i.test(baseUrl)) {
    msg.className = 'form-msg err';
    msg.textContent = '地址需以 http:// 或 https:// 开头';
    return;
  }
  if (!name) {
    msg.className = 'form-msg err';
    msg.textContent = '请填写服务端用户名';
    return;
  }
  msg.className = 'form-msg';
  msg.textContent = '正在登录…';
  const r = await window.api.cloudLogin(baseUrl, name, pass, lanIp);
  msg.className = 'form-msg ' + (r.ok ? 'ok' : 'err');
  msg.textContent = r.ok ? ('已启用 · ' + name + ' @ ' + r.baseUrl) : (r.message || '登录失败');
  if (r.ok) $('#svcPass').value = '';
});

$('#btnSvcLogout').addEventListener('click', async () => {
  const msg = $('#svcMsg');
  const r = await window.api.cloudLogout();
  msg.className = 'form-msg ' + (r.ok ? 'ok' : 'err');
  msg.textContent = r.ok ? '已断开，播放回退到 WebDAV' : (r.message || '断开失败');
});
$('#btnSvcSync').addEventListener('click', async () => {
  const msg = $('#svcSyncMsg');
  msg.className = 'form-msg';
  msg.textContent = '正在从服务端拉取曲库…';
  const r = await window.api.cloudSyncLibrary();
  msg.className = 'form-msg ' + (r.ok ? 'ok' : 'err');
  msg.textContent = r.ok
    ? ('已同步 ' + r.count + ' 首' + (r.removed ? '，清理 ' + r.removed + ' 首旧记录' : ''))
    : (r.message || '同步失败');
  if (r.ok) {
    try {
      if (window.fnmLib && window.fnmLib.reload) await window.fnmLib.reload();
    } catch (e) { /* ignore */ }
  }
});

$('#btnWipeStats').addEventListener('click', async () => {
  if (!confirm('清空全部播放数据？听歌次数、累计时长、最近播放都会归零，且不可撤销。')) return;
  const btn = $('#btnWipeStats');
  const msg = $('#wipeMsg');
  btn.disabled = true;
  msg.className = 'form-msg';
  msg.textContent = '正在清零…';
  const r = await window.api.statsWipeAll();
  btn.disabled = false;
  if (!r || !r.ok) {
    msg.className = 'form-msg err';
    msg.textContent = r && (r.message || (r.remote && r.remote.message)) ? (r.message || r.remote.message) : '清零失败';
    return;
  }
  // 本机这份统计也要一起归零，否则下一次心跳就把旧数合并回服务端
  try { if (window.FNM && window.FNM.stats && window.FNM.stats.clear) window.FNM.stats.clear(); } catch (e) {}
  try { if (window.FNM && window.FNM.stats && window.FNM.stats.push) window.FNM.stats.push(); } catch (e) {}
  msg.className = 'form-msg ok';
  msg.textContent = '已清零' + (r.deletedCounts ? '（服务端 ' + r.deletedCounts + ' 条次数）' : '');
  toast('播放数据已清零');
  try { if (window.fnmLib && window.fnmLib.reload) await window.fnmLib.reload(); } catch (e) {}
  refreshView();
});

svcRefresh();

$('#btnTestServer').addEventListener('click', async () => {
  const sv = readForm();
  const msg = $('#serverMsg');
  if (!sv.baseUrl) { msg.className = 'form-msg err'; msg.textContent = '请填写 WebDAV 地址'; return; }
  msg.className = 'form-msg';
  msg.textContent = '正在测试…';
  const r = await window.api.testServer(sv);
  msg.className = 'form-msg ' + (r.ok ? 'ok' : 'err');
  msg.textContent = r.message;
});

$('#btnSaveServer').addEventListener('click', async () => {
  const sv = readForm();
  const msg = $('#serverMsg');
  if (!sv.baseUrl) { msg.className = 'form-msg err'; msg.textContent = '请填写 WebDAV 地址'; return; }
  if (!/^https?:\/\//i.test(sv.baseUrl)) {
    msg.className = 'form-msg err';
    msg.textContent = '地址需以 http:// 或 https:// 开头';
    return;
  }
  sv.id = 'srv_' + Date.now().toString(36);
  msg.className = 'form-msg';
  msg.textContent = '正在连接并扫描…';

  const t = await window.api.testServer(sv);
  if (!t.ok) {
    msg.className = 'form-msg err';
    msg.textContent = t.message;
    return;
  }

  state.cfg.servers = state.cfg.servers.concat([sv]);
  await window.api.saveConfig({ servers: state.cfg.servers, folders: state.cfg.folders });
  renderSaved();

  const r = await window.api.scanServer(sv.id);
  if (r.ok) {
    state.songs = state.songs.filter((s) => s.sid !== sv.id).concat(r.songs);
    msg.className = 'form-msg ok';
    msg.textContent = `连接成功，${r.message}`;
    updateBadges();
    setView('cloud');
  } else {
    msg.className = 'form-msg err';
    msg.textContent = r.message;
  }
});

$('#btnAddFolder').addEventListener('click', addLocalFolder);
$('#btnPickLocal').addEventListener('click', addLocalFolder);

/* ---------------- 对外暴露给扩展模块（播客 / 电台 / 在线搜索 / 情绪地图） ---------------- */
window.FNM = window.FNM || {};
window.FNM.coverFor = coverFor; // 封面统一入口：全屏歌词页复用同一份缓存
// 数据变了就调用它，当前页原地重画（保留滚动位置）
window.FNM.refreshView = refreshView;
window.FNM.ctx = {
  get state() { return state; },
  audio: audio,
  paintIcons: paintIcons,
  togglePlay: togglePlay,
  nextSong: nextSong,
  prevSong: prevSong,
  playAt: playAt,
  queueNext: queueNext,
  queueAppend: queueAppend,
  queueRemoveAt: queueRemoveAt,
  // 播放队列抽屉：next 取自 pickNextIdx，和无缝接歌预载用的是同一份缓存，
  // 所以抽屉里标「下一首」的那首，就是后端已经缓好的那首
  queueState: function () {
    return {
      list: state.queue,
      idx: state.idx,
      mode: state.mode,
      next: pickNextIdx(),
      gapless: window.__fnmGapless !== false,
      gaplessMode: window.__fnmGaplessMode || (window.__fnmGapless === false ? 'off' : 'fade'),
      // 正在跟另一台设备放：随机模式的「下一首」由那台现摇，本机只是猜，别当定论显示
      following: (typeof SYNC !== 'undefined' && SYNC.isFollowing) ? SYNC.isFollowing() : false,
    };
  },
  toggleFavSong: toggleFavSong,
  showFilter: showFilter,
  openCollection: openCollection,
  toast: toast,
  escapeHtml: escapeHtml,
  fmtTime: fmtTime,
  fmtSize: fmtSize,
  songUrl: songUrl,
  coverFor: coverFor,
  downloadSong: null,
  refreshAll: refreshAll,   // 切账号后重画列表
  renderSaved: renderSaved,
  // 切账号后强制重画「当前这一页」：最近播放 / 我喜欢 / 听歌统计这些是按内存数组渲染的，
  // 只刷新曲库不会重画，看起来就像账号数据没换过来
  refreshView: function () {
    try {
      if (state.view === 'home') { renderRecent(); return; }
      refreshView();
    } catch (e) {}
  },
};

// 托盘菜单 / 全局热键 → 播放动作
if (window.FNM.traySettings && typeof window.FNM.traySettings.bind === 'function') {
  window.FNM.traySettings.bind({
    toggle: () => togglePlay(),
    next: () => nextSong(),
    prev: () => prevSong(),
  });
}

/* ---------------- 让页面跟得上外部变化 ---------------- */
// 1) 切回窗口时补一次刷新（别处改了库、登录状态、歌词设置都能立刻看到）
let __lastFocusRefresh = 0;
window.addEventListener('focus', () => {
  const now = Date.now();
  if (now - __lastFocusRefresh < 800) return;
  __lastFocusRefresh = now;
  refreshView();
});

// 2) 桌面歌词小窗那边改了配置，主窗口设置页的开关跟着变
const __T = window.__TAURI__;
if (__T && __T.event && __T.event.listen) {
  __T.event
    .listen('dlyric-cfg-changed', () => {
      if (state.view === 'settings' && window.FNM.traySettings && window.FNM.traySettings.refreshState) {
        try { window.FNM.traySettings.refreshState(); } catch (e) { /* 忽略 */ }
      }
      // 歌词样式改了就推到服务端：本机配置万一丢了（换机/写坏），重开时还能从云端补回来
      try {
        if (window.api && window.api.getConfig) {
          window.api.getConfig().then((c) => {
            if (!c) return;
            state.cfg = state.cfg || {};
            state.cfg.ui = c.ui || {};
            if (window.cloudPrefsPush) window.cloudPrefsPush();
          }).catch(() => {});
        }
      } catch (e) { /* 忽略 */ }
    })
    .catch(() => null);
}

/* ---------------- 启动 ---------------- */
async function init() {
  try {
    state.cfg = await window.api.getConfig();
  } catch (e) {
    state.cfg = { servers: [], folders: [] };
  }
  updateBadges();
  renderSaved();
  // 配置来了才知道冷却窗口值，先拉一次「窗口内听过的歌」，免得开头几首不设防
  refreshRecentBlocked(true);
  setView('home');
  paintIcons();
  if (state.cfg.servers.length || state.cfg.folders.length) {
    refreshAll();
  }
  // 界面偏好以服务端为准：重启后先把 NAS 上那份拉回来，不再复原成默认值
  setTimeout(() => { if (window.cloudPrefsPull) window.cloudPrefsPull(); }, 400);
  // 播放现场也以服务端为准：等曲库到位再恢复（服务端没现场就什么都不做）
  window.__sessPending = true;
  (async () => {
    for (let i = 0; i < 24; i++) {
      if (state.songs.length) break;
      await new Promise((res) => setTimeout(res, 500));
    }
    try { await sessRestore(); } catch (e) { /* ignore */ }
    window.__sessPending = false;
    // 现场同步：等现场恢复完再起 SSE，免得刚连上就被自己刚才那次恢复推翻
    try { await SYNC.init(); } catch (e) { /* ignore */ }
  })();
}

init();

/* 快捷键：空格播放/暂停，左右键切歌 */
document.addEventListener('keydown', (e) => {
  const tag = (e.target.tagName || '').toLowerCase();
  if (tag === 'input' || tag === 'textarea') {
    // 搜索框里按 Esc：清空并退回全部歌曲
    if (e.code === 'Escape' && e.target.id === 'searchInput') {
      e.preventDefault();
      $('#searchClear').click();
    }
    return;
  }
  if (e.code === 'Space') { e.preventDefault(); togglePlay(); }
  else if (e.code === 'ArrowRight' && e.ctrlKey) { e.preventDefault(); nextSong(false); }
  else if (e.code === 'ArrowLeft' && e.ctrlKey) { e.preventDefault(); prevSong(); }
  else if (e.code === 'KeyM') { e.preventDefault(); $('#btnMute').click(); }
  else if (e.code === 'ArrowUp') { e.preventDefault(); audio.volume = Math.min(1, audio.volume + 0.05); audio.muted = false; lastVolume = audio.volume; paintIcons(); }
  else if (e.code === 'ArrowDown') { e.preventDefault(); audio.volume = Math.max(0, audio.volume - 0.05); audio.muted = false; lastVolume = audio.volume || lastVolume; paintIcons(); }
  // 斜杠：聚焦搜索框（用 / 而不是 Ctrl+F，那个已经给了全屏歌词页）
  else if (e.code === 'Slash' && !e.ctrlKey && !e.metaKey) {
    e.preventDefault();
    const si = $('#searchInput');
    if (si) { si.focus(); si.select(); }
  }
});

/* 双击标题栏 = 最大化 / 还原（Windows 无边框窗口的自带行为丢了，这里补回来） */
(function bindTitlebarDblclick() {
  const bar = document.querySelector('.titlebar');
  if (!bar) return;
  bar.addEventListener('dblclick', (e) => {
    const t = e.target;
    if (t && t.closest && t.closest('button, input, select, .searchbox, .acct-avatar, .titlebar-right')) return;
    window.api.winAction('max');
  });
})();

/* ============================================================
   多套配色主题 + 歌词显示
   ============================================================ */
(function () {
  const THEMES = [
    { id: 'green', name: '清新绿', color: '#1ed760' },
    { id: 'blue', name: '星空蓝', color: '#3b82f6' },
    { id: 'purple', name: '薰衣紫', color: '#8b5cf6' },
    { id: 'pink', name: '樱花粉', color: '#ff6fa5' },
    { id: 'orange', name: '落日橙', color: '#f97316' },
    { id: 'teal', name: '薄荷青', color: '#14b8a6' },
    { id: 'red', name: '玫瑰红', color: '#ef4444' },
    { id: 'night', name: '深色玻璃', color: 'linear-gradient(135deg,#2a2140,#7c5cff)' }
  ];
  const LYRIC_COLORS = [
    { id: 'theme', name: '跟随主题', color: 'auto' },
    { id: 'sky', name: '天空蓝', color: '#1677ff' },
    { id: 'pink', name: '樱花粉', color: '#ff6fa5' },
    { id: 'gold', name: '暖金', color: '#f5a623' },
    { id: 'violet', name: '紫罗兰', color: '#8b5cf6' },
    { id: 'ink', name: '墨黑', color: '#1f2126' }
  ];

  // themeLight 记住「上一次用的浅色配色」，这样在 深色玻璃 ↔ 浅色 之间来回切换时
  // 不会把用户选的星空蓝/樱花粉等颜色丢掉（原来切回浅色一律变回清新绿）。
  const ui = { theme: 'green', themeLight: 'green', lyricColor: 'theme' };
  // 歌词状态不再归本闭包私有：直接用显式状态模块里的同一个对象。
  // 本闭包是「定义方」，照旧往里写；桌面歌词等「使用方」从 FNM 读，不再依赖 window.__ 的隐式约定。
  const ly = (window.FNM && window.FNM.state && window.FNM.state.lyric)
    ? window.FNM.state.lyric
    : { songId: '', lines: [], timed: false, active: -1, open: false, seq: 0 };
  window.__fmLy = ly; // 旧通道保留一版，便于回退排查；新代码请用 window.FNM

  const q = (s) => document.querySelector(s);
  const qa = (s, root) => Array.prototype.slice.call((root || document).querySelectorAll(s));

  /* ---------- 配色 ---------- */
  function accentColor() {
    const v = getComputedStyle(document.body).getPropertyValue('--accent-d').trim();
    return v || '#12b552';
  }

  function applyLyricColor(id) {
    const item = LYRIC_COLORS.find((x) => x.id === id);
    const val = !item || item.color === 'auto' ? accentColor() : item.color;
    document.documentElement.style.setProperty('--lyric-active', val);
    qa('.dot-item').forEach((el) => el.classList.toggle('on', el.dataset.id === id));
  }

  function applyTheme(id) {
    const t = THEMES.find((x) => x.id === id) || THEMES[0];
    document.body.dataset.theme = t.id === 'green' ? '' : t.id;
    qa('.theme-item').forEach((el) => el.classList.toggle('on', el.dataset.id === t.id));
    applyLyricColor(ui.lyricColor);
  }

  function renderThemes() {
    const grid = q('#themeGrid');
    if (!grid) return;
    grid.innerHTML = '';
    THEMES.forEach((t) => {
      const el = document.createElement('div');
      el.className = 'theme-item';
      el.dataset.id = t.id;
      el.innerHTML = '<span class="theme-swatch" style="background:' + t.color + '"></span>' +
        '<span class="theme-name">' + t.name + '</span>';
      el.addEventListener('click', () => {
        ui.theme = t.id;
        if (t.id !== 'night') ui.themeLight = t.id;
        applyTheme(t.id);
        saveUi({ theme: t.id, themeLight: ui.themeLight });
        toast('已切换配色：' + t.name);
      });
      grid.appendChild(el);
    });
  }

  function renderLyricColors() {
    const row = q('#lyricColorRow');
    if (!row) return;
    row.innerHTML = '';
    LYRIC_COLORS.forEach((c) => {
      const el = document.createElement('div');
      el.className = 'dot-item';
      el.dataset.id = c.id;
      el.title = c.name;
      el.style.background = c.color === 'auto' ? 'var(--accent)' : c.color;
      el.addEventListener('click', () => {
        ui.lyricColor = c.id;
        applyLyricColor(c.id);
        saveUi({ lyricColor: c.id });
        toast('歌词高亮：' + c.name);
      });
      row.appendChild(el);
    });
  }

  /* 标题栏一键切换：浅色 ↔ 深色玻璃 */
  function bindThemeToggle() {
    const btn = q('#btnTheme');
    if (!btn) return;
    btn.addEventListener('click', () => {
      if (ui.theme === 'night') {
        // 切回浅色时回到上次选中的配色，而不是硬回默认绿
        ui.theme = ui.themeLight || 'green';
        applyTheme(ui.theme);
        saveUi({ theme: ui.theme });
        toast('已切回浅色');
      } else {
        ui.themeLight = ui.theme;
        ui.theme = 'night';
        applyTheme('night');
        saveUi({ theme: ui.theme, themeLight: ui.themeLight });
        toast('已切到深色玻璃');
      }
    });
  }

  async function saveUi(patch) {    Object.assign(ui, patch);
    if (!state.cfg) state.cfg = { servers: [], folders: [], ui: {} };
    // uiAt：外观改动时间戳，账号云同步用它判「谁最后改的」。
    // 后端只会接受比现有值更大的时间戳，旧快照不会把时间拨回去。
    state.cfg.ui = Object.assign({}, state.cfg.ui || {}, patch, { uiAt: Date.now() });
    try {
      const r = await window.api.saveConfig({
        servers: state.cfg.servers || [],
        folders: state.cfg.folders || [],
        ui: state.cfg.ui
      });
      // 后端对 ui 是合并写、且 dlyric/gapless 只认后端：
      // 把返回的权威 ui 收回来，避免本地缓存越用越旧
      if (r && r.cfg && r.cfg.ui) state.cfg.ui = r.cfg.ui;
    } catch (e) { /* 忽略保存失败 */ }
    // 外观改动同时写服务端，换机器/重启都按 NAS 上那份恢复
    try { if (window.cloudPrefsPush) window.cloudPrefsPush(); } catch (e) {}
  }

  // 给账号云同步用：把「应用外观」这一步暴露出去，登录后能把 NAS 上的外观拉到本机
  window.FNM = window.FNM || {};
  window.FNM.appearance = {
    ui: ui,
    applyTheme: applyTheme,
    applyLyricColor: applyLyricColor
  };

  /* ---------- 歌词解析 ---------- */
  function parseLrc(text) {
    if (!text) return [];
    const rows = String(text).replace(/\r/g, '').split('\n');
    const out = [];
    let offset = 0;
    let plain = [];
    for (const raw of rows) {
      const line = raw.trim();
      if (!line) continue;
      const off = /^\[offset:\s*(-?\d+)\s*\]/i.exec(line);
      if (off) { offset = Number(off[1]) || 0; continue; }
      const tagRe = /\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]/g;
      const tags = [];
      let m;
      while ((m = tagRe.exec(line)) !== null) {
        const min = Number(m[1]);
        const sec = Number(m[2]);
        const frac = m[3] ? Number('0.' + m[3]) : 0;
        tags.push(min * 60 + sec + frac + offset / 1000);
      }
      const body = line.replace(/\[[^\]]*\]/g, '').trim();
      if (!tags.length) {
        if (!/^\[[a-z]+:/i.test(line)) plain.push(body);
        continue;
      }
      for (const t of tags) out.push({ t, text: body });
    }
    if (out.length) {
      out.sort((a, b) => a.t - b.t);
      return out;
    }
    // 无时间轴：按纯文本逐行展示
    return plain.filter((s) => s).map((text) => ({ t: null, text }));
  }

  /* ---------- 歌词渲染 ---------- */
  function padLyricBox() {
    const box = q('#lpScroll');
    if (!box) return;
    const pad = Math.max(24, Math.floor(box.clientHeight * 0.4));
    box.style.paddingTop = pad + 'px';
    box.style.paddingBottom = pad + 'px';
  }

  function renderLyricLines() {
    const box = q('#lpScroll');
    if (!box) return;
    if (!ly.lines.length) return;
    box.innerHTML = '';
    ly.lines.forEach((ln, i) => {
      const d = document.createElement('div');
      d.className = 'lp-line' + (ly.timed ? ' clickable' : '');
      d.textContent = ln.text || ' ';
      d.dataset.i = String(i);
      if (ly.timed && ln.t != null) {
        d.addEventListener('click', () => { audio.currentTime = ln.t; });
      }
      box.appendChild(d);
    });
    padLyricBox();
  }

  function setLyricPlaceholder(title, tip) {
    const box = q('#lpScroll');
    if (!box) return;
    box.innerHTML = '<div class="lp-empty">' + title +
      (tip ? '<span class="lp-tip">' + tip + '</span>' : '') + '</div>';
  }

  function syncLyricHeader() {
    const song = state.queue[state.idx];
    q('#lpTitle').textContent = song ? song.title : '未在播放';
    q('#lpArtist').textContent = song ? (song.artist || '未知歌手') : '选择一首歌曲开始';
  }

  const LYRIC_SRC_NAME = {
  lrc: '本地 LRC',
  embedded: '内嵌歌词',
  cache: '已缓存',
  qq: '在线 · QQ音乐',
  '163': '在线 · 网易云'
};

function setLyricSource(from) {
  const el = q('#lpSrc');
  if (!el) return;
  el.textContent = (from && LYRIC_SRC_NAME[from]) ? LYRIC_SRC_NAME[from] : '';
}

function applyNameSwap(song, sw) {
  if (!song || !sw || !sw.title) return;
  song.title = sw.title;
  song.artist = sw.artist || song.artist;
  const inList = state.songs.find((x) => x.id === song.id);
  if (inList) { inList.title = song.title; inList.artist = song.artist; }
  const cur = state.queue[state.idx];
  if (cur && cur.id === song.id) {
    const t = q('#npTitle');
    const a = q('#npArtist');
    if (t) t.textContent = song.title;
    if (a) a.textContent = artistLine(song);
  }
  syncLyricHeader();
  try { renderSongList(); renderRecent(); } catch (e) { /* ignore */ }
  try { window.api.fixName(song.id, song.title, song.artist); } catch (e) { /* ignore */ }
}

async function loadLyricFor(song, force) {
  if (!song) return;
  // 直播电台没有歌词可匹配，别拿台名去在线库乱搜
  if (song.source === 'radio') {
    ly.songId = song.id;
    ly.lines = [];
    ly.timed = false;
    ly.active = -1;
    setLyricSource('');
    setLyricPlaceholder('直播电台没有歌词', '电台是连续直播流，不提供逐句歌词');
    if (window.FNM) window.FNM.setLyric({ songId: ly.songId, seq: ly.seq, lines: [], timed: false, active: -1 });
    return;
  }
  const seq = ++ly.seq;
  ly.songId = song.id;
  ly.lines = [];
  ly.active = -1;
  ly.timed = false;
  setLyricSource('');
  setLyricPlaceholder(force ? '正在重新匹配歌词…' : '正在加载歌词…', '');
  let r = null;
  try {
    r = await window.api.getLyric({
      source: song.source,
      localPath: song.localPath,
      url: song.url,
      sid: song.sid,
      title: song.title,
      artist: song.artist,
      force: !!force
    });
  } catch (e) { r = null; }
  if (seq !== ly.seq) return;
  if (r && r.ok && r.lrc) {
    if (r.swap) applyNameSwap(song, r.swap);
    ly.lines = parseLrc(r.lrc);
    ly.timed = ly.lines.some((x) => x.t != null);
    if (!ly.lines.length) {
      setLyricSource('');
      setLyricPlaceholder('暂无歌词', '歌词文件内容为空');
      return;
    }
    setLyricSource(r.from);
    renderLyricLines();
    tickLyric(true);
    if (window.FNM) window.FNM.setLyric({ songId: ly.songId, seq: ly.seq, lines: ly.lines, timed: ly.timed, active: ly.active });
  } else {
    setLyricSource('');
    setLyricPlaceholder('暂无歌词', (r && r.message) ? r.message : '可在歌曲同目录放一个同名 .lrc 文件');
    if (window.FNM) window.FNM.setLyric({ songId: ly.songId, seq: ly.seq, lines: [], timed: false, active: -1 });
  }
}

function tickLyric(force) {
    if (!ly.lines.length || !ly.timed) return;
    // 手动校准偏移（正数=歌词提前），按歌曲 id 各记各的
    const loff = (window.FNM && window.FNM.lyricOffset) ? (window.FNM.lyricOffset.get(ly.songId) || 0) : 0;
    const t = (audio.currentTime || 0) + loff;
    let idx = -1;
    for (let i = 0; i < ly.lines.length; i++) {
      const lt = ly.lines[i].t;
      if (lt != null && lt <= t + 0.12) idx = i;
      else if (lt != null) break;
    }
    if (idx === ly.active && !force) return;
    ly.active = idx;
    const nodes = qa('.lp-line', q('#lpScroll'));
    nodes.forEach((n, i) => n.classList.toggle('active', i === idx));
    if (idx >= 0) {
      const box = q('#lpScroll');
      const el = nodes[idx];
      const top = el.offsetTop - box.clientHeight / 2 + el.offsetHeight / 2;
      if (box.scrollTo) box.scrollTo({ top: Math.max(0, top), behavior: force ? 'auto' : 'smooth' });
    }
  }

  function openLyric() {
    // 全屏歌词页（双击缩略图那一套）优先，旧的内嵌小面板不再使用
    if (window.fnmLib && window.fnmLib.openFs) { window.fnmLib.openFs(); return; }
    q('#lyricPanel').classList.remove('hidden');
    ly.open = true;
    q('#btnLyric').classList.add('lyric-on');
    syncLyricHeader();
    padLyricBox();
    const song = state.queue[state.idx];
    if (song && ly.songId !== song.id) loadLyricFor(song);
    else if (!song) setLyricPlaceholder('暂无歌词', '先播放一首歌吧');
    tickLyric(true);
  }

  function closeLyric() {
    if (window.fnmLib && window.fnmLib.closeFs) { window.fnmLib.closeFs(); return; }
    q('#lyricPanel').classList.add('hidden');
    ly.open = false;
    q('#btnLyric').classList.remove('lyric-on');
  }

  function toggleLyric() {
    if (window.fnmLib && window.fnmLib.toggleFs) { window.fnmLib.toggleFs(); return; }
    if (ly.open) closeLyric();
    else openLyric();
  }

  /* ---------- 事件绑定 ---------- */
  const btnLyric = q('#btnLyric');
  if (btnLyric) {
    btnLyric.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" ' +
      'stroke-linecap="round" stroke-linejoin="round"><path d="M4 6h11M4 11h11M4 16h7"/>' +
      '<path d="M19.5 9.5v7.2"/><circle cx="17.4" cy="18.1" r="2.1"/></svg>';
    btnLyric.addEventListener('click', toggleLyric);
  }
  q('#btnLyricClose').addEventListener('click', closeLyric);

  function paintSwitch() {
    const el = q('#swLyricOnline');
    if (!el) return;
    el.classList.toggle('on', ui.lyricOnline !== false);
    el.setAttribute('aria-checked', ui.lyricOnline !== false ? 'true' : 'false');
  }
  const btnReload = q('#btnLyricReload');
  if (btnReload) {
    btnReload.addEventListener('click', () => {
      const song = state.queue[state.idx];
      if (!song) { toast('先播放一首歌吧'); return; }
      loadLyricFor(song, true);
    });
  }
  const swOnline = q('#swLyricOnline');
  if (swOnline) {
    swOnline.addEventListener('click', () => {
      ui.lyricOnline = !(ui.lyricOnline !== false);
      paintSwitch();
      saveUi({ lyricOnline: ui.lyricOnline });
      toast(ui.lyricOnline ? '已开启在线匹配歌词' : '已关闭在线匹配歌词');
    });
  }
  // 单击封面：直接进全屏歌词页（和双击缩略图同一个界面），不再弹内嵌小面板
  q('#cover').addEventListener('click', (e) => {
    e.stopPropagation();
    openLyric();
  });

  // 切歌后加载新歌词
  audio.addEventListener('loadstart', () => {
    const song = state.queue[state.idx];
    if (!song) return;
    if (song.id !== ly.songId) {
      syncLyricHeader();
      loadLyricFor(song);
    }
  });

  /* 无缝交接不重设 audio.src，也就不会触发 loadstart —— 上面那个监听在这种路径下永远不响，
     新歌换了名字、歌词还停在上上首，桌面歌词跟着一起错。
     所以把「该换歌词了」注册成显式回调，并加一道派生式兜底：每 150ms 拿播放器当前曲目和
     歌词的 songId 比一次，不一致就重拉。这样不管谁切歌、走哪条路径，歌词都不会掉队。 */
  if (window.FNM && window.FNM.setLyricLoader) {
    window.FNM.setLyricLoader((song) => {
      if (!song || song.id === ly.songId) return;
      syncLyricHeader();
      loadLyricFor(song);
    });
  }

  audio.addEventListener('timeupdate', () => { tickLyric(false); });

  // 面板打开时用更密的节拍驱动滚动；同时兜底检查「歌词是否跟上当前曲目」
  setInterval(() => {
    const cur = state.queue[state.idx];
    if (cur && cur.id !== ly.songId) {
      syncLyricHeader();
      loadLyricFor(cur);
    }
    if (ly.open) tickLyric(false);
  }, 150);

  window.addEventListener('resize', () => {
    if (ly.open) { padLyricBox(); tickLyric(true); }
  });

  document.addEventListener('keydown', (e) => {
    const tag = (e.target.tagName || '').toLowerCase();
    if (tag === 'input' || tag === 'textarea') return;
    if (e.ctrlKey && e.code === 'KeyL') { e.preventDefault(); toggleLyric(); }
    else if (e.code === 'Escape' && ly.open) { e.preventDefault(); closeLyric(); }
  });

  /* ---------- 初始化 ---------- */
  renderThemes();
  renderLyricColors();
  bindThemeToggle();
  (async function boot() {
    let cfgUi = {};
    try {
      const c = await window.api.getConfig();
      cfgUi = (c && c.ui) || {};
    } catch (e) { cfgUi = {}; }
    ui.theme = cfgUi.theme || 'green';
    ui.themeLight = cfgUi.themeLight || (ui.theme !== 'night' ? ui.theme : 'green');
    ui.lyricColor = cfgUi.lyricColor || 'theme';
    ui.lyricOnline = cfgUi.lyricOnline !== false;
    applyTheme(ui.theme);
    paintSwitch();
    const song = state.queue[state.idx];
    if (song) syncLyricHeader();
  })();
})();

/* ---------------- 第 18 / 22 项：曲库分析 / 刮削 ---------------- */
(function () {
  const btnA = document.getElementById('btnAnalyze');
  const btnS = document.getElementById('btnAnalyzeStop');
  const msgA = document.getElementById('analyzeMsg');
  const btnP = document.getElementById('btnScrapeProbe');
  const msgS = document.getElementById('scrapeMsg');
  if (!btnA) return;

  let polling = null;
  let cloudN = null;
  let t0 = 0;
  let done0 = 0;

  function paint(p) {
    const done = p && typeof p.done === 'number' ? p.done : 0;
    const total = p && typeof p.total === 'number' ? p.total : 0;
    const left = p && typeof p.left === 'number' ? p.left : Math.max(0, total - done);
    const pct = total ? Math.round((done / total) * 100) : 0;
    let eta = '';
    if (t0 && done > done0) {
      const mins = (Date.now() - t0) / 60000;
      const rate = (done - done0) / Math.max(0.05, mins);
      if (rate > 0.2 && left > 0) eta = ` · 约剩 ${Math.max(1, Math.round(left / rate))} 分钟`;
    }
    if (msgA) {
      msgA.textContent = total
        ? `已分析 ${done} / ${total}（${pct}%）· 剩 ${left} 首${eta}${cloudN !== null ? ` · 云端 ${cloudN} 首` : ''}`
        : '还没有开始分析';
    }
  }

  async function refresh() {
    try {
      const p = await invoke('analyze_progress');
      paint(p);
      return p;
    } catch (e) { return null; }
  }

  // 云端条数要连 NAS，只在打开页面和跑完时查，不放进轮询
  async function loadCloud() {
    try {
      const s = await invoke('feat_stats');
      if (s && typeof s.cloud === 'number') cloudN = s.cloud;
    } catch (e) { /* 没配 NAS 就不显示 */ }
  }

  async function finish() {
    try {
      const s = await invoke('feat_sync');
      if (s && typeof s.cloud === 'number') cloudN = s.cloud;
      await refresh();
      if (s && s.ok === false && s.pushMsg) toast('上云失败：' + s.pushMsg, 6000);
      else toast('曲库分析完成，已保存到云端');
    } catch (e) { /* ignore */ }
  }

  function startPoll() {
    if (polling) return;
    polling = setInterval(async () => {
      const p = await invoke('analyze_progress').catch(() => null);
      paint(p);
      if (!p || !p.running) {
        clearInterval(polling);
        polling = null;
        await finish();
      }
    }, 1500);
  }

  btnA.addEventListener('click', async () => {
    const cur = await refresh();
    if (cur && cur.running) { toast('已经在分析了，进度见下方'); startPoll(); return; }
    // 先跟云端对一次：别的机器/重装前分析过的就不用再跑了
    if (msgA) msgA.textContent = '正在读取云端已有分析…';
    try {
      const s = await invoke('feat_sync');
      if (s && typeof s.cloud === 'number') cloudN = s.cloud;
      if (s && s.pulled > 0) toast(`云端已有 ${s.pulled} 首分析结果，已直接复用`);
      if (s && !s.ok && s.pushMsg) toast('上云失败：' + s.pushMsg, 5000);
    } catch (e) { /* 没配 NAS 就纯本地跑 */ }
    const p0 = await invoke('analyze_progress').catch(() => null);
    done0 = p0 ? p0.done : 0;
    t0 = Date.now();
    if (msgA) msgA.textContent = '分析中…';
    try { await invoke('analyze_start'); } catch (e) {
      if (msgA) msgA.textContent = '启动分析失败：' + (e.message || e);
      return;
    }
    startPoll();
  });

  if (btnS) {
    btnS.addEventListener('click', async () => {
      try { await invoke('analyze_stop'); } catch (e) { /* ignore */ }
      if (msgA) msgA.textContent += '（已暂停，可再点继续）';
      if (polling) { clearInterval(polling); polling = null; }
      await finish();
    });
  }

  if (btnP) {
    btnP.addEventListener('click', async () => {
      if (msgS) msgS.textContent = '测试中…';
      try {
        const r = await invoke('scrape_probe');
        if (msgS) msgS.textContent = r.msg || '';
      } catch (e) {
        if (msgS) msgS.textContent = '失败：' + (e.message || e);
      }
    });
  }

  loadCloud().then(refresh).then((p) => { if (p && p.running) startPoll(); });
  // 启动时后台正在从 NAS 回灌特征，6 秒后才完成；这里补两次刷新，免得面板停在 0
  setTimeout(() => { loadCloud().then(refresh); }, 9000);
  setTimeout(() => { loadCloud().then(refresh); }, 20000);
})();

/* ---------------- 断点续播（第 23 项）----------------
   启动时把上次听到的曲目和位置恢复出来，但不自动出声，按播放键继续。 */
(function () {
  let resumeApplied = false; // 恢复是一次性动作，执行完立刻置位，任何路径都不会再跑第二遍
  const resumeStart = Date.now();
  async function tryResume() {
    if (resumeApplied) return;
    // 服务端现场（队列级）优先：它还在路上就先等它，别让本机断点抢先占住播放条
    if (window.__sessPending && Date.now() - resumeStart < 9000) {
      setTimeout(tryResume, 400);
      return;
    }
    resumeApplied = true; // 一次性动作先置位，避免异步期间被再次触发
    try {
      if (window.__sessRestoredFromServer) return;
      // 服务端已经有现场（哪怕没人持权）：一律以锚点为准，本机断点是老机制，
      // 再插一脚就会出现「播放条是一首歌、声音是另一首歌」。
      if (window.__FNM_SYNC && window.__FNM_SYNC.hasAnchor && window.__FNM_SYNC.hasAnchor()) return;
      const raw = await invoke('resume_get');
      if (!raw) { resumeApplied = true; return; }
      const r = JSON.parse(raw);
      if (!r || !r.src || !(Number(r.pos) > 3)) { resumeApplied = true; return; }
      // 在线直链带时效签名，重启后必然失效，续播只会拿到 403 和一堆乱码标题
      if (/^https?:/i.test(String(r.src))) {
        resumeApplied = true;
        invoke('resume_clear').catch(function () {});
        try { localStorage.removeItem('fnm.lastPos'); } catch (e) {}
        return;
      }
      if (audio.src) { resumeApplied = true; return; } // 已经有选中曲目，不打扰
      resumeApplied = true; // 先置位再执行，避免异步期间被再次触发
      if (typeof audio.adoptPaused === 'function') audio.adoptPaused(r.src, r.pos);
      await invoke('player_play_paused', { src: r.src, pos: Number(r.pos) });
      // 用完立刻把断点清掉：不然这条记录会在下次启动被再应用一次
      invoke('resume_clear').catch(function () {});
      // 同一份断点在 localStorage 里还有一条（extras.js 的「继续上次」提示用），
      // 两套记录一旦不同步就会出现“播放条是一首歌、提示是另一首歌”。恢复成功就只保留播放条这一份。
      try { localStorage.removeItem('fnm.lastPos'); } catch (e) {}
      const t = document.querySelector('#npTitle');
      const a = document.querySelector('#npArtist');
      if (t) t.textContent = r.title || '上次播放';
      if (a) a.textContent = r.artist || '';
      const ct = document.querySelector('#curTime');
      if (ct) ct.textContent = fmtTime(Number(r.pos));
      const tot = document.querySelector('#totalTime');
      if (tot && r.dur) tot.textContent = fmtTime(Number(r.dur));
      // 关键：把断点这首歌重新"锚"进播放队列。
      // 以前恢复完 state.queue 还是空的、state.idx=-1，界面知道在放什么、播放器却不知道，
      // 自动交接时后端报的 src 在队列里查不到 —— 这就是"声音换了、歌名不动"的另一个来源。
      try {
        if (!state.queue.length) {
          const gi = indexOfSrc(state.songs, r.src);
          if (gi >= 0) {
            state.queue = state.songs.slice();
            state.idx = gi;
            const s0 = state.queue[gi];
            if (t) t.textContent = s0.title || r.title || '上次播放';
            if (a) a.textContent = artistLine(s0) || r.artist || '';
            try { paintCover(s0); } catch (e) {}
            try { $('#btnFav').classList.toggle('on', state.fav.has(s0.id)); } catch (e) {}
            try { markPlayingRow(); } catch (e) {}
            if (window.FNM) window.FNM.setTrack({ song: s0, idx: gi, src: r.src, title: s0.title || r.title, artist: s0.artist || r.artist });
          }
        }
      } catch (e) { /* 定位失败就当没恢复过，不影响播放 */ }
      toast('已回到上次听到 ' + fmtTime(Number(r.pos)) + '，按播放继续', 4500);
    } catch (e) { /* 恢复失败就当没有 */ }
  }
  setTimeout(tryResume, 1500);

  /* ---------------- 桌面歌词推送（独立透明窗口） ----------------
   * 只在歌词窗口存在时才推，关着就一点开销都不花。
   * 歌词行一次性推、进度每 140ms 推一次，窗口内部自己插值滚动。
   */
  let dlOpen = false;
  let dlCheckAt = 0;
  let dlSongKey = '';
  let dlBusy = false;

  async function dlTick() {
    if (dlBusy) return;
    dlBusy = true;
    try {
      const now = performance.now();
      // 歌词只从显式状态模块读；window.__fmLy 仅作旧通道兜底
      const LY = (window.FNM && window.FNM.getLyric && window.FNM.getLyric())
        || window.__fmLy || { seq: 0, lines: [] };
      if (now - dlCheckAt > 1000) {
        dlCheckAt = now;
        try {
          dlOpen = await invoke('dlyric_is_open');
        } catch (e) {
          dlOpen = false;
        }
        if (!dlOpen) dlSongKey = '';

      }
      if (!dlOpen) return;
      // 「当前曲目」以显式状态模块为准，其次才退回队列下标
      const tr = window.FNM && window.FNM.getTrack ? window.FNM.getTrack() : null;
      const song = (tr && tr.song) || state.queue[state.idx];
      if (song) {
        // 歌词是否已经跟上这首歌：没跟上就先推空行，让桌面只显示歌名等词，
        // 绝不能把上一首的歌词当成这一首推过去（歌名新、歌词旧，看着像串台）
        const linesReady = !!LY.songId && LY.songId === song.id;
        const lines = linesReady ? (LY.lines || []) : [];
        const head = lines.length ? String(lines[0].text || '') : '';
        const key = song.id + '|' + (linesReady ? LY.seq : 'wait') + '|' + lines.length + '|' + head;
        if (key !== dlSongKey) {
          dlSongKey = key;
          await invoke('dlyric_push', {
            ev: 'dlyric-song',
            payload: {
              songId: song.id,
              lines: lines,
              title: song.title || '',
              artist: song.artist || '',
              dur: audio.duration || 0
            }
          });
        }
      }
      // 手动校准：主窗按歌曲 id 记住的偏移，桌面歌词也要跟着走，否则两边对不上
      const loff = (window.FNM && window.FNM.lyricOffset)
        ? (window.FNM.lyricOffset.get(LY.songId) || 0) : 0;
      const tl = (typeof SYNC !== 'undefined' && SYNC.timeline) ? SYNC.timeline() : null;
      await invoke('dlyric_push', {
        ev: 'dlyric-tick',
        payload: tl
          ? { pos: tl.pos + loff, playing: tl.playing, sync: true }
          : { pos: (audio.currentTime || 0) + loff, playing: !audio.paused }
      });
    } catch (e) {
      /* 窗口刚关掉时会报错，忽略 */
    } finally {
      dlBusy = false;
    }
  }
  setInterval(dlTick, 140);
  // 手动调歌词偏移后，立刻把新位置推一次给桌面歌词，不用等下一个 tick
  window.__fnmSyncDlyricOffset = function () { try { dlTick(); } catch (e) { /* ignore */ } };

})();
