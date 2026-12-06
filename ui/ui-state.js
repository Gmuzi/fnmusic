/* ============================================================
   FnMusic 显式共享状态（跨 IIFE 唯一真相源）
   ------------------------------------------------------------
   历史教训：当前曲目 / 歌词 / 播放进度 以前散在各个 IIFE 的闭包里，
   靠 window.__xxx 这种隐式约定互相访问，谁先执行、谁覆盖谁全靠运气。
   同类 bug 已经出现过三次（歌词切歌不刷新、桌面歌词空白、ly 跨 IIFE 不可见）。

   约定：
     - 定义方（renderer.js 的播放/歌词流程）只往里写：FNM.setTrack / setLyric / setProgress
     - 使用方（桌面歌词、全屏歌词、面板）只往外读：FNM.getTrack / getLyric / getProgress
     - 同窗口内需要即时响应的地方用 FNM.on('lyric', fn) 订阅，不要各写一个轮询
     - 跨窗口（桌面歌词是独立 WebView2 窗口，上下文不共享）仍由 Rust 快照中转，
       但两端读写的是同一套字段名，字段定义只在这里出现一次
   ============================================================ */
(function () {
  const state = {
    // 当前曲目：谁在放（后端 src 是权威，song/idx 是它在队列里的位置）
    track: { song: null, idx: -1, src: '', title: '', artist: '' },
    // 歌词：seq 每换一次曲目 +1，使用方靠 seq 判断是否需要整体重建
    lyric: { songId: '', seq: 0, lines: [], timed: false, active: -1, open: false },
    // 播放进度（秒）
    progress: { pos: 0, dur: 0, playing: false }
  };

  const subs = { track: [], lyric: [], progress: [] };
  let lyricLoader = null;
  function emit(key) {
    const list = subs[key];
    if (!list || !list.length) return;
    list.slice().forEach(function (fn) {
      try { fn(state[key]); } catch (e) { /* 订阅方自己出错不能影响广播 */ }
    });
  }

  /* ---------------- 歌词时间轴偏移 ----------------
     有些 LRC 的时间戳天生对不上（前奏长度不同版本、现场版、ape 抓轨偏移），
     允许每首歌单独调 ±0.5s。约定：offset > 0 = 歌词提前显示。
     存一份内存表 + 一份 localStorage，读的时候不碰磁盘（tick 每 200ms 调一次）。
     存的是「按歌曲 id」，换歌自动各用各的，不会串。 */
  var LO_KEY = 'fnm.lyricOffset.v1';
  var loCache = null;
  function loLoad() {
    if (loCache) return loCache;
    loCache = {};
    try {
      var raw = localStorage.getItem(LO_KEY);
      var obj = raw ? JSON.parse(raw) : {};
      if (obj && typeof obj === 'object') {
        Object.keys(obj).forEach(function (k) {
          var v = Number(obj[k]);
          if (isFinite(v) && Math.abs(v) >= 0.05) loCache[k] = Math.round(v * 10) / 10;
        });
      }
    } catch (e) { loCache = {}; }
    return loCache;
  }
  function loSave() {
    try { localStorage.setItem(LO_KEY, JSON.stringify(loCache || {})); } catch (e) { /* 隐私模式写不进去就算了 */ }
  }
  var lyricOffset = {
    LIMIT: 10, // 最多 ±10 秒，再多就没意义了，也能防手滑一直点
    get: function (songId) {
      if (!songId) return 0;
      var m = loLoad();
      return m[songId] || 0;
    },
    set: function (songId, v) {
      if (!songId) return 0;
      var m = loLoad();
      var x = Math.round(Number(v) * 10) / 10;
      if (!isFinite(x)) x = 0;
      x = Math.max(-lyricOffset.LIMIT, Math.min(lyricOffset.LIMIT, x));
      if (Math.abs(x) < 0.05) delete m[songId];
      else m[songId] = x;
      loSave();
      return Math.abs(x) < 0.05 ? 0 : x;
    },
    add: function (songId, delta) {
      return lyricOffset.set(songId, lyricOffset.get(songId) + (Number(delta) || 0));
    }
  };

  window.FNM = {
    state: state,
    lyricOffset: lyricOffset,
    setTrack: function (patch) { Object.assign(state.track, patch || {}); emit('track'); },
    setLyric: function (patch) { Object.assign(state.lyric, patch || {}); emit('lyric'); },
    setProgress: function (patch) { Object.assign(state.progress, patch || {}); emit('progress'); },
    getTrack: function () { return state.track; },
    getLyric: function () { return state.lyric; },
    getProgress: function () { return state.progress; },
    /* 「这首歌该换歌词了」由播放流程发起，具体怎么加载由歌词模块自己注册实现。
       以前是播放流程直接去碰歌词模块的闭包（跨 IIFE，拿不到），
       无缝交接又不会触发 audio 的 loadstart，于是新歌换了名字、歌词还停在上上首。 */
    setLyricLoader: function (fn) { lyricLoader = fn; },
    requestLyric: function (song) {
      if (!song || !lyricLoader) return;
      try { lyricLoader(song); } catch (e) { /* 加载失败不影响播放 */ }
    },
    on: function (key, fn) {
      if (!subs[key]) return function () {};
      subs[key].push(fn);
      return function () {
        const i = subs[key].indexOf(fn);
        if (i >= 0) subs[key].splice(i, 1);
      };
    }
  };
})();
