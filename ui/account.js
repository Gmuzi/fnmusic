/* ============ 账号与云端歌单（NAS 存储）============
   - 启动即弹出登录框，登录后把该账号的收藏 / 歌单 / 最近播放同步进本地库
   - 之后每 90 秒自动把本地改动写回 NAS，也可手动「立即同步」
   - 密码只在本进程内存里，不写 localStorage；账号名可选记住
   ================================================= */
(function () {
  'use strict';

  var T = window.__TAURI__;
  if (!T || !T.core) return;
  var invoke = function (c, a) { return T.core.invoke(c, a || {}); };
  var $ = function (s) { return document.querySelector(s); };

  var NAME_KEY = 'fnm.acct.name';
  var SKIP_KEY = 'fnm.acct.skip'; // 用户选过「先不登录」就不再每次启动弹窗
  var UI_SYNC_KEY = 'fnm.uiSync'; // '0' = 本机外观不上传、也不被云端覆盖
  var session = null; // { name, pass, token }  token 是重启免登录凭证；自动登录时 pass 为空
  var lastSig = '';
  var syncing = false;
  var mode = 'login';

  function uiSyncOn() {
    try { return localStorage.getItem(UI_SYNC_KEY) !== '0'; } catch (e) { return true; }
  }

  function paintUiSync() {
    var sw = $('#amUiSync');
    if (!sw) return;
    var on = uiSyncOn();
    sw.classList.toggle('on', on);
    sw.setAttribute('aria-checked', on ? 'true' : 'false');
  }

  function toast(msg, ms) {
    if (window.FNM && window.FNM.ctx && window.FNM.ctx.toast) window.FNM.ctx.toast(msg, ms);
  }

  /* ---------------- UI ---------------- */
  function buildUI() {
    var mask = document.createElement('div');
    mask.className = 'acct-mask hidden';
    mask.id = 'acctMask';
    mask.innerHTML =
      '<form class="acct-card" id="acctForm" autocomplete="on">' +
      '<div class="acct-logo">♪</div>' +
      '<div class="acct-h" id="acctTitle">登录飞牛音乐</div>' +
      '<div class="acct-sub">登录后歌单、收藏、播放记录会存到本地音乐文件夹，并同步到飞牛 NAS（两边各一份）</div>' +
      '<div class="acct-tabs">' +
      '<button type="button" class="on" data-tab="login">登录</button>' +
      '<button type="button" data-tab="reg">注册新账号</button>' +
      '</div>' +
      '<input id="acctName" class="acct-input" type="text" placeholder="账号名" autocomplete="username" spellcheck="false" />' +
      '<input id="acctPass" class="acct-input" type="password" placeholder="密码" autocomplete="current-password" />' +
      '<label class="acct-rem"><input type="checkbox" id="acctRemember" checked /> 记住账号名（密码不保存）</label>' +
      '<button type="submit" class="acct-go" id="acctGo">登录</button>' +
      '<div class="acct-msg" id="acctMsg"></div>' +
      '<div class="acct-later"><button type="button" id="acctSkip">先不登录，用本地库</button></div>' +
      '</form>';
    document.body.appendChild(mask);

    var avatar = document.createElement('button');
    avatar.className = 'acct-avatar hidden';
    avatar.id = 'acctAvatar';
    avatar.title = '账号';
    var right = document.querySelector('.titlebar-right');
    if (right) {
      var anchor = document.querySelector('#btnStats') || document.querySelector('#btnRefresh');
      right.insertBefore(avatar, anchor || right.firstChild);
    }

    var menu = document.createElement('div');
    menu.className = 'acct-menu hidden';
    menu.id = 'acctMenu';
    menu.innerHTML =
      '<div class="am-who">已登录 · <b id="amName"></b></div>' +
      '<div class="am-hint" id="amHint">歌单与收藏会自动存到 NAS</div>' +
      '<button class="am-btn" data-a="sync">立即同步到 NAS</button>' +
      '<div class="am-row"><span>同步外观设置<em>主题 / 歌词配色 / 桌面歌词样式</em></span>' +
      '<button class="am-sw on" id="amUiSync" role="switch" aria-checked="true"><i></i></button></div>' +
      '<button class="am-btn" data-a="out">退出登录</button>';
    document.body.appendChild(menu);

    /* 事件 */
    mask.addEventListener('click', function (e) {
      var t = e.target;
      if (t.dataset && t.dataset.tab) {
        mode = t.dataset.tab;
        mask.querySelectorAll('.acct-tabs button').forEach(function (b) {
          b.classList.toggle('on', b.dataset.tab === mode);
        });
        $('#acctTitle').textContent = mode === 'login' ? '登录飞牛音乐' : '注册新账号';
        $('#acctGo').textContent = mode === 'login' ? '登录' : '注册并登录';
        $('#acctMsg').textContent = '';
        return;
      }
      if (t.id === 'acctGo') return; // 交给表单原生 submit，避免重复提交
      if (t.id === 'acctSkip') {
        try { localStorage.setItem(SKIP_KEY, '1'); } catch (e) {}
        hideMask();
        toast('未登录，歌单暂时只存在本机', 2600);
      }
    });

    // 回车提交：走表单原生 submit（输入法激活时也可靠），keydown 只做兜底
    var form = $('#acctForm');
    if (form) form.addEventListener('submit', function (e) {
      e.preventDefault();
      submit(mode);
    });

    ['#acctName', '#acctPass'].forEach(function (sel) {
      var el = $(sel);
      if (!el) return;
      el.addEventListener('keydown', function (e) {
        if (e.isComposing || e.keyCode === 229) return; // 输入法正在上屏，别抢
        if (e.key === 'Enter' || e.code === 'Enter' || e.code === 'NumpadEnter') {
          e.preventDefault();
          submit(mode);
        }
      });
    });

    avatar.addEventListener('click', function (e) {
      e.stopPropagation();
      // 没登录时这个按钮就是「登录入口」，点了直接弹登录框
      if (!session) {
        showLogin(localStorage.getItem(NAME_KEY) || '');
        return;
      }
      menu.classList.toggle('hidden');
      if (!menu.classList.contains('hidden')) paintUiSync();
    });
    menu.addEventListener('click', function (e) {
      var a = e.target.dataset && e.target.dataset.a;
      if (a === 'sync') push(true);
      if (a === 'out') logout();
      // 外观同步开关：只影响本机行为，不进云（否则一台机器关掉会把所有设备都关掉）
      if (e.target.closest && e.target.closest('#amUiSync')) {
        var on = !uiSyncOn();
        try { localStorage.setItem(UI_SYNC_KEY, on ? '1' : '0'); } catch (err) {}
        paintUiSync();
        toast(on ? '已开启外观同步（主题、歌词配色、桌面歌词样式）' : '已关闭外观同步，本机外观不再上传/覆盖', 2600);
      }
    });
    document.addEventListener('mousedown', function (e) {
      if (e.target.closest && (e.target.closest('#acctMenu') || e.target.closest('#acctAvatar'))) return;
      menu.classList.add('hidden');
    });
  }

  function hideMask() {
    var m = $('#acctMask');
    if (m) m.classList.add('hidden');
  }

  function showLogin(name) {
    var m = $('#acctMask');
    if (!m) return;
    // 每次打开都回到「登录」标签，清掉上一次的提示
    mode = 'login';
    m.querySelectorAll('.acct-tabs button').forEach(function (b) {
      b.classList.toggle('on', b.dataset.tab === 'login');
    });
    var title = $('#acctTitle');
    if (title) title.textContent = '登录飞牛音乐';
    var go = $('#acctGo');
    if (go) { go.textContent = '登录'; go.disabled = false; }
    setMsg('');
    m.classList.remove('hidden');
    var n = $('#acctName');
    var p = $('#acctPass');
    if (n) n.value = name || '';
    if (p) p.value = '';
    setTimeout(function () {
      if (name && n && n.value) { if (p) p.focus(); } else if (n) n.focus();
    }, 60);
  }

  function setMsg(text, kind) {
    var el = $('#acctMsg');
    if (!el) return;
    el.textContent = text || '';
    el.className = 'acct-msg' + (kind ? ' ' + kind : '');
  }

  /* ---------------- 登录 / 注册 ---------------- */
  var submitBusy = false;
  async function submit(mode) {
    if (submitBusy) return;
    var name = ($('#acctName').value || '').trim();
    var pass = $('#acctPass').value || '';
    if (!name) return setMsg('请填账号名', 'bad');
    if (!pass) return setMsg('请填密码', 'bad');
    submitBusy = true;
    setMsg(mode === 'login' ? '正在登录…' : '正在创建…');
    $('#acctGo').disabled = true;
    try {
      var r = mode === 'login'
        ? await invoke('acct_login', { name: name, pass: pass })
        : await invoke('acct_register', { name: name, pass: pass });
      if (!r || !r.ok) {
        setMsg((r && r.message) || '操作失败', 'bad');
        return;
      }
      if (mode === 'reg') {
        var r2 = await invoke('acct_login', { name: name, pass: pass });
        if (!r2 || !r2.ok) { setMsg((r2 && r2.message) || '创建成功但登录失败', 'bad'); return; }
        r = r2;
      }
      session = { name: name, pass: pass, token: (r.data && r.data.token) || '' };
      try { localStorage.removeItem(SKIP_KEY); } catch (e) {}
      if ($('#acctRemember').checked) localStorage.setItem(NAME_KEY, name);
      else localStorage.removeItem(NAME_KEY);
      hideMask();
      paintAvatar();
      var data = (r.data && r.data.data) || (r.data || {});
      toast('已登录：' + name, 1800);
      // 本地数据跟着切到这个账号：先清空本机那份，再灌入该账号的数据
      await switchToSpace(name, data);
    } catch (e) {
      setMsg('出错：' + (e && e.message ? e.message : e), 'bad');
    } finally {
      submitBusy = false;
      var go = $('#acctGo');
      if (go) go.disabled = false;
    }
  }

  var PERSON_ICON = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">' +
    '<circle cx="12" cy="8.6" r="3.6"/><path d="M4.8 20c1.3-3.6 4-5.4 7.2-5.4s5.9 1.8 7.2 5.4"/></svg>';

  function paintAvatar() {
    var av = $('#acctAvatar');
    var menu = $('#acctMenu');
    if (!av) return;
    if (session) {
      av.textContent = session.name.slice(0, 1).toUpperCase();
      av.classList.remove('off');
      av.classList.remove('hidden');
      av.title = '账号：' + session.name;
      if (menu) {
        var n = $('#amName');
        if (n) n.textContent = session.name;
      }
    } else {
      // 未登录也要留着入口：以前这里直接 hidden，退出登录后整个账号按钮消失，
      // 想重新登录只能重启软件，等于把用户锁在外面。
      av.innerHTML = PERSON_ICON;
      av.classList.add('off');
      av.classList.remove('hidden');
      av.title = '未登录 · 点这里登录账号';
      if (menu) menu.classList.add('hidden');
    }
  }

  /* ---------------- 把账号数据灌进本地库 ---------------- */
  async function applySnapshot(data) {
    if (!data) return;
    var addedFav = 0, newLists = 0, newSongs = 0;
    try {
      // 收藏
      var cur = await window.api.favIds();
      var have = new Set((cur && (cur.ids || cur.data)) || []);
      var want = new Set(data.fav || []);
      for (var id of want) {
        if (!have.has(id)) { await window.api.favToggle(id); addedFav++; }
      }
      // 歌单
      var pl = await window.api.plList();
      var list = (pl && (pl.playlists || pl.data)) || [];
      for (var L of (data.lists || [])) {
        if (!L || !L.name) continue;
        var hit = null;
        for (var i = 0; i < list.length; i++) if (list[i].name === L.name) { hit = list[i]; break; }
        var pid;
        if (hit) pid = hit.id;
        else {
          var c = await window.api.plCreate(L.name);
          if (!c || !c.ok) continue;
          pid = c.id;
          newLists++;
        }
        var q = await window.api.plSongs(pid);
        var haveS = new Set((((q && (q.songs || q.data)) || [])).map(function (s) { return typeof s === 'string' ? s : s.id; }));
        for (var sid of (L.songs || [])) {
          if (!haveS.has(sid)) { await window.api.plAdd(pid, sid); newSongs++; }
        }
      }
      // 最近播放
      if (data.recent && data.recent.length) {
        var st = window.FNM.ctx.state;
        var merged = [];
        var seen = {};
        data.recent.concat(st.recent || []).forEach(function (x) {
          if (!seen[x]) { seen[x] = 1; merged.push(x); }
        });
        st.recent = merged.slice(0, 100);
        localStorage.setItem('fnm.recent', JSON.stringify(st.recent));
      }
      // 让收藏心形立刻反映出来
      var st2 = window.FNM.ctx.state;
      (data.fav || []).forEach(function (x) { st2.fav.add(x); });
      // 听歌统计：云端与本机合并（同键取大，不会翻倍）
      var statAdded = 0;
      if (data.stats && window.FNM && window.FNM.stats) {
        statAdded = window.FNM.stats.merge(data.stats) || 0;
      }
      // 播放次数与播放历史明细：同键取大 / 同时间戳去重，重复灌入不会翻倍
      if (data.counts && data.counts.length) {
        try { await window.api.libCountsPut(data.counts); } catch (e) {}
      }
      if (data.history && data.history.length) {
        try { await window.api.libHistPut(data.history); } catch (e) {}
      }
      if (addedFav || newLists || newSongs || statAdded) {
        toast('账号数据已载入：收藏 +' + addedFav + '，歌单 +' + newLists + '，歌曲 +' + newSongs + (statAdded ? ('，统计 +' + statAdded + ' 项') : ''), 3000);
      }
      // 外观设置：本机这份旧、云端那份新，才把云端的外观拉下来
      if (data.uiProfile && uiSyncOn()) {
        try {
          if (await applyUiProfile(data.uiProfile)) {
            toast('已套用账号里的外观设置（主题 / 歌词配色）', 2600);
          }
        } catch (e) { /* 外观同步失败不影响数据同步 */ }
      }
    } catch (e) {
      toast('载入账号数据出错：' + (e && e.message ? e.message : e), 3200);
    }
  }

  /* ---------------- 外观设置：账号级同步 ----------------
     只同步「观感」：主题、歌词配色、在线歌词、桌面歌词的样式（字号/高亮色/透明度/跟唱/置顶/锁定）、无缝切歌。
     不同步：桌面歌词的具体坐标和窗口尺寸（换屏就是负优化，会飘到屏幕外）、音量、播放模式。
     合并策略：最后修改者优先（config.ui.uiAt 时间戳），比本机旧的就丢弃。 */
  function localUiProfile(cu) {
    var d = (cu && cu.dlyric) || {};
    return {
      theme: cu && cu.theme,
      themeLight: cu && cu.themeLight,
      lyricColor: cu && cu.lyricColor,
      lyricOnline: cu && cu.lyricOnline,
      gapless: cu && cu.gapless,
      dlyricStyle: {
        fontSize: d.fontSize,
        highlight: d.highlight,
        bgAlpha: d.bgAlpha,
        karaoke: d.karaoke,
        top: d.top,
        lock: d.lock
      },
      at: Number(cu && cu.uiAt) || 0
    };
  }

  async function readCfg() {
    try { return (await invoke('cfg_get')) || {}; } catch (e) { return {}; }
  }

  /// 把云端外观灌进本机；返回 true 表示真的应用了
  async function applyUiProfile(p) {
    if (!p || typeof p !== 'object') return false;
    var cfg = await readCfg();
    cfg.ui = cfg.ui || {};
    var remoteAt = Number(p.at) || 0;
    var localAt = Number(cfg.ui.uiAt) || 0;
    if (!remoteAt || remoteAt <= localAt) return false; // 本机这份更新，不倒退
    ['theme', 'themeLight', 'lyricColor', 'lyricOnline'].forEach(function (k) {
      if (p[k] !== undefined && p[k] !== null) cfg.ui[k] = p[k];
    });
    cfg.ui.uiAt = remoteAt;
    try { await invoke('cfg_save', { payload: cfg }); } catch (e) { return false; }
    // 运行时立刻生效（标题栏主题按钮 + 设置页的高亮选中态都要跟着变）
    var A = window.FNM && window.FNM.appearance;
    if (A) {
      if (p.theme) A.ui.theme = p.theme;
      if (p.themeLight) A.ui.themeLight = p.themeLight;
      if (p.lyricColor) A.ui.lyricColor = p.lyricColor;
      try { A.applyTheme(A.ui.theme || 'green'); } catch (e) {}
    }
    if (p.dlyricStyle && typeof p.dlyricStyle === 'object') {
      var clean = {};
      Object.keys(p.dlyricStyle).forEach(function (k) {
        if (p.dlyricStyle[k] !== undefined && p.dlyricStyle[k] !== null) clean[k] = p.dlyricStyle[k];
      });
      if (Object.keys(clean).length) {
        try { await invoke('dlyric_set', { patch: clean }); } catch (e) {}
      }
    }
    // 云端的 gapless 是两态布尔：本机选了「硬接」时不拿它覆盖，否则一切换账号就被改回淡化
    if (p.gapless !== undefined && p.gapless !== null && window.__fnmGaplessMode !== 'hard') {
      try { await invoke('player_gapless', { on: !!p.gapless }); } catch (e) {}
    }
    if (p.noRepeatHours !== undefined && p.noRepeatHours !== null) {
      // 设置页那个按钮自己不轮询配置，通知它重画一次
      try {
        if (typeof window.__fnmPaintNoRepeat === 'function') window.__fnmPaintNoRepeat();
        if (typeof window.__refreshRecentBlocked === 'function') window.__refreshRecentBlocked();
      } catch (e) {}
    }
    return true;
  }

  /* ---------------- 收集并上传 ---------------- */
  async function collect() {
    var fav = await window.api.favIds();
    var pl = await window.api.plList();
    var lists = [];
    var arr = (pl && (pl.playlists || pl.data)) || [];
    for (var i = 0; i < arr.length; i++) {
      var L = arr[i];
      var r = await window.api.plSongs(L.id);
      var ids = (((r && (r.songs || r.data)) || [])).map(function (s) { return typeof s === 'string' ? s : s.id; });
      lists.push({ name: L.name, songs: ids });
    }
    var st = window.FNM.ctx.state;
    var stats = (window.FNM && window.FNM.stats) ? window.FNM.stats.get() : null;
    // 播放次数（歌曲×日期）与播放历史明细也归账号所有
    var counts = null, history = null;
    try { var cd = await window.api.libCountsDump(20000); counts = (cd && cd.rows) || []; } catch (e) { counts = null; }
    try { var hd = await window.api.libHistDump(1000); history = (hd && hd.rows) || []; } catch (e) { history = null; }
    return {
      fav: ((fav && (fav.ids || fav.data)) || []),
      lists: lists,
      recent: (st.recent || []).slice(0, 100),
      stats: stats,
      counts: counts,
      history: history,
      // 外观设置只在开关打开时上传；关掉就传 null，让云端保留上一次的值不被动
      uiProfile: uiSyncOn() ? localUiProfile((await readCfg()).ui) : null
    };
  }

  /* ---------------- 本地数据空间：本机 ↔ 各账号 ----------------
     本地库只有一份，所以切换时「清空 + 灌入目标空间的数据」：
     - 进账号前，先把当前本机那份归档到 LOCAL_SPACE，退出登录时再还回来
     - 账号之间切换时，上一个账号的数据已经由 logout 的 push(true) 存到 NAS
     ---------------------------------------------------------- */
  var BOUND_KEY = 'fnm.acct.bound';       // 当前本地数据属于哪个空间：'' = 本机
  var LOCAL_SPACE = 'fnm.acct.localSpace'; // 本机空间的数据快照

  function boundSpace() {
    try { return localStorage.getItem(BOUND_KEY) || ''; } catch (e) { return ''; }
  }

  function setBound(name) {
    try {
      if (name) localStorage.setItem(BOUND_KEY, name);
      else localStorage.removeItem(BOUND_KEY);
    } catch (e) {}
  }

  function waitStats(ms) {
    return new Promise(function (res) {
      var t0 = Date.now();
      (function tick() {
        if (window.FNM && window.FNM.stats) return res(true);
        if (Date.now() - t0 > (ms || 4000)) return res(false);
        setTimeout(tick, 100);
      })();
    });
  }

  function repaint() {
    try {
      var C = window.FNM && window.FNM.ctx;
      if (!C) return;
      if (C.renderSaved) C.renderSaved();
      if (C.refreshAll) C.refreshAll();
      if (C.refreshView) C.refreshView();
    } catch (e) {}
  }

  /// 老版本账号档案（users-local.json，迁移后改名 .legacy-bak）里存着完整时长明细。
  /// 本机统计比它少就合回来 —— 只增不减，重复执行无副作用。
  async function restoreStatsFromArchive() {
    if (!window.FNM || !window.FNM.stats || !window.FNM.stats.merge) return 0;
    var local = window.FNM.stats.get() || {};
    var lt = Number(local.total) || 0;
    var r = await invoke('stats_legacy_read');
    if (!r || !r.ok || !r.stats) return 0;
    if ((Number(r.total) || 0) <= lt) return 0;
    var n = window.FNM.stats.merge(r.stats);
    if (n) {
      toast('已从本机档案恢复听歌统计：' + Math.round(r.total / 3600 * 10) / 10 + ' 小时', 3200);
      repaint();
      // 立刻把恢复出来的这份写进服务端，往后换机/重装都不再依赖本机档案
      try { if (window.FNM.stats.push) window.FNM.stats.push(); } catch (e) {}
    }
    return n;
  }

  /// 清本机镜像缓存（收藏/歌单/次数的本地副本）。
  /// 铁律：服务端才是源，这里只丢缓存，绝不能用「逐个取消收藏」那种写法，
  /// 那等于把服务端的收藏一起删掉。outbox 里的未上传操作也不动。
  async function wipeLocal(opts) {
    opts = opts || {};
    try { await window.api.libClearCache(); } catch (e) {}
    try {
      var st = window.FNM.ctx.state;
      if (st && st.fav) st.fav.clear();
      st.recent = [];
      if (window.FNM.ctx.lib) window.FNM.ctx.lib.playlists = [];
    } catch (e) {}
    try { localStorage.setItem('fnm.recent', '[]'); } catch (e) {}
    // 听歌统计（秒数）默认不清：服务端有备份，但不是每次启动都拉得到（离线/未登录时就是 0），
    // 以前这里无条件 clear 造成「每次开播放器时长归零」。只有退出登录才清。
    if (opts.stats) {
      try { if (window.FNM && window.FNM.stats) window.FNM.stats.clear(); } catch (e) {}
    }
  }

  /// 老版本留下的本机快照没有播放次数/历史：用当前本地数据补齐，免得退出登录时丢这两项
  async function upgradeLocalArchive() {
    try {
      var raw = localStorage.getItem(LOCAL_SPACE);
      if (!raw) return;
      var o = JSON.parse(raw);
      if (!o || o.counts) return;
      var snap = await collect();
      o.counts = snap.counts;
      o.history = snap.history;
      localStorage.setItem(LOCAL_SPACE, JSON.stringify(o));
    } catch (e) {}
  }

  /// 切到某个空间（name 为空 = 本机）。
  /// 铁律：收藏/歌单/统计都在服务端，本地只是缓存 —— 切账号绝不能"清空"业务数据，
  /// 那样会把服务端的收藏一并删掉。正确做法是切 token，再让服务端数据重新灌进缓存。
  async function switchToSpace(name, cloudData) {
    var prev = boundSpace();
    if (prev === name) {
      lastSig = JSON.stringify(await collect());
      return;
    }
    setBound(name);
    // 用新账号的 token 拉一次服务端口径，本地缓存随服务端刷新
    try {
      if (window.api && window.api.cloudSyncState) await window.api.cloudSyncState();
    } catch (e) {}
    try { if (window.lib && window.lib.reload) await window.lib.reload(); } catch (e) {}
    try { if (window.cloudPrefsPull) await window.cloudPrefsPull(); } catch (e) {}
    // 账号档案里的旧快照（收藏/歌单/次数/历史/统计）也合一次：同键取大，重复灌不会翻倍
    if (cloudData) { try { await applySnapshot(cloudData); } catch (e) {} }
    // 服务端那份「时长明细」：换机/重装/本机被清过时的唯一兜底
    try { if (window.FNM && window.FNM.stats && window.FNM.stats.pull) await window.FNM.stats.pull(); } catch (e) {}
    lastSig = JSON.stringify(await collect());
    repaint();
  }

  async function push(manual) {    if (!session || syncing) return;
    syncing = true;
    var hint = $('#amHint');
    if (hint && manual) hint.textContent = '正在同步…';
    try {
      var data = await collect();
      var sig = JSON.stringify(data);
      if (!manual && sig === lastSig) { if (hint) hint.textContent = '歌单与收藏会自动存到 NAS'; return; }
      var r = await invoke('acct_save', {
        name: session.name,
        pass: session.pass || '',
        token: session.token || '',
        data: data
      });
      if (r && r.ok) {
        lastSig = sig;
        if (hint) hint.textContent = '上次同步：' + new Date().toLocaleTimeString();
        if (manual) toast(r.message || '已同步到 NAS');
      } else {
        if (hint) hint.textContent = (r && r.message) || '同步失败';
        if (manual) toast((r && r.message) || '同步失败', 3000);
      }
    } catch (e) {
      if (hint) hint.textContent = '同步出错：' + (e && e.message ? e.message : e);
    } finally {
      syncing = false;
    }
  }

  async function logout() {
    if (!session) return;
    // 退出前先把 outbox 推干净（离线时的收藏/歌单改动不能因为登出就丢）
    try { await window.api.cloudOutboxFlush(); } catch (e) {}
    try { await invoke('acct_forget', { token: session.token || '' }); } catch (e) {}
    session = null;
    paintAvatar();
    // 退出登录 = 本机不留这个账号的任何痕迹：收藏、歌单、最近播放、统计、次数、历史一起清空。
    // 数据都在 NAS 上，重新登录会原样灌回来，所以这里清干净不会丢东西。
    try {
      // 先停播：不停的话正在放的歌会继续给「听歌统计/播放次数」加数，清完立刻又冒出几条
      try { await invoke('player_stop'); } catch (e) {}
      try {
        var S = window.FNM.ctx.state;
        S.playing = false; S.paused = true;
      } catch (e) {}
      await wipeLocal({ stats: true });
      setBound('');
      try { localStorage.removeItem(LOCAL_SPACE); } catch (e) {}
      lastSig = '';
      repaint();
      // 停播瞬间可能还有一笔计数在路上，稍后再清一遍
      setTimeout(function () {
        try { window.api.libCountsClear(); } catch (e) {}
        try { window.api.libHistClear(); } catch (e) {}
      }, 900);
    } catch (e) {}
    var m = $('#acctMenu');
    if (m) m.classList.add('hidden');
    toast('已退出登录，本机记录已清空（数据在 NAS 上）', 2600);
    showLogin(localStorage.getItem(NAME_KEY) || '');
  }

  /* ---------------- 启动 ---------------- */
  function boot() {
    if (!window.FNM || !window.FNM.ctx || !window.api) return setTimeout(boot, 200);
    buildUI();
    // 先把「未登录」形态画出来：有存凭证的话下面 acct_boot 成功后会自动再刷成头像
    paintAvatar();
    var remembered = localStorage.getItem(NAME_KEY);
    var skipped = null;
    try { skipped = localStorage.getItem(SKIP_KEY); } catch (e) {}
    // 之前点过「先不登录，用本地库」：启动时别再弹，想登录从右上角头像进
    // 每次启动先清「镜像类」缓存（收藏/歌单/最近播放/次数/历史），统计不算镜像、不清。
    // 自动登录成功后由 switchToSpace 从 NAS 原样灌回；没登录就保持干净。
    (async function () {
      try { await wipeLocal(); } catch (e) {}
      setBound('');
      try { localStorage.removeItem(LOCAL_SPACE); } catch (e) {}
      repaint();
      // 本机统计若比老档案少（迁移账号时档案被改成 .legacy-bak，界面读不到），补回来
      try {
        var _n = await restoreStatsFromArchive();
        try { invoke('js_note', { msg: 'STATS-BOOT restore=' + _n + ' total=' + ((window.FNM.stats.get() || {}).total || 0) }); } catch (e) {}
      } catch (e) {}
      // 再看本机有没有上次登录留下的凭证：有就直接进，不再弹登录框
      invoke('acct_boot').then(function (r) {
        if (r && r.ok && r.data && r.data.name) {
          session = { name: r.data.name, pass: '', token: r.data.token || '' };
          try { localStorage.removeItem(SKIP_KEY); } catch (e) {}
          paintAvatar();
          toast('已自动登录：' + session.name, 1600);
          switchToSpace(r.data.name, r.data.data || {}).then(function () {
            collect().then(function (d) { lastSig = JSON.stringify(d); }).catch(function () {});
          });
        } else if (skipped !== '1') {
          showLogin(remembered || '');
        }
      }).catch(function () {
        if (skipped !== '1') showLogin(remembered || '');
      });
    })();
    // 记住的账号如果已经不在了（被删或被换库），清掉预填，避免登录时报「没有这个账号」
    if (remembered) {
      invoke('acct_list').then(function (r) {
        var users = (r && r.data && r.data.users) || [];
        var exists = users.some(function (u) { return u.name === remembered; });
        if (!exists) {
          localStorage.removeItem(NAME_KEY);
          var n = $('#acctName');
          if (n) n.value = '';
        }
      }).catch(function () {});
    }
    setInterval(function () { push(false); }, 90000);
    window.addEventListener('beforeunload', function () {
      // 关窗前把统计的最后一段秒数推上去，否则「今天听到最后一刻」会丢
      try { if (window.FNM && window.FNM.stats && window.FNM.stats.push) window.FNM.stats.push(); } catch (e) {}
      if (session) {
        try {
          collect().then(function (data) {
            invoke('acct_save', {
              name: session.name,
              pass: session.pass || '',
              token: session.token || '',
              data: data
            });
          });
        } catch (e) {}
      }
    });
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();

  // 给其他模块用：判断当前是否有账号在线。未登录时收藏/歌单只存在内存，
  // 重启就会被清掉，所以点收藏时要先提醒去登录，免得用户以为存下来了。
  window.FNM = window.FNM || {};
  window.FNM.acct = {
    active: function () { return !!session; },
    name: function () { return session ? session.name : ''; },
    // 外观同步（也被 debug / 排障用）：手动灌一份 profile、看看本机会传什么上去
    applyUiProfile: applyUiProfile,
    localUiProfile: function () { return readCfg().then(function (c) { return localUiProfile(c.ui); }); },
    uiSyncOn: uiSyncOn
  };
})();