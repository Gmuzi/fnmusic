/* =========================================================================
 * Tauri 桥接层
 * 1) 还原原 Electron preload 暴露的 window.api 契约
 * 2) 用 Rust 侧音频引擎接管 HTMLAudioElement 接口，前端逻辑零改动
 * ========================================================================= */
(function () {
  const T = window.__TAURI__;
  if (!T || !T.core) {
    document.addEventListener('DOMContentLoaded', function () {
      const t = document.getElementById('toast');
      if (t) { t.textContent = 'Tauri 运行时未就绪'; t.classList.add('show'); }
    });
    return;
  }
  const invoke = (cmd, args) => T.core.invoke(cmd, args || {});

  // 前端异常上报：出错时写进 %APPDATA%\fn-music\player.log，不用开控制台也能查
  window.addEventListener('error', (e) => {
    try { invoke('ui_log', { msg: (e.message || '') + ' @ ' + (e.filename || '') + ':' + (e.lineno || '') }); } catch (x) {}
  });
  window.addEventListener('unhandledrejection', (e) => {
    try { invoke('ui_log', { msg: 'promise: ' + String(e.reason) }); } catch (x) {}
  });

  // Windows 系统媒体按键（键盘多媒体键 / 蓝牙耳机 / 锁屏 / 音量悬浮面板）
  // Rust 侧 SMTC 收到按键后发 smtc-control 事件，这里统一转成前端按钮点击，
  // 保证与界面按钮、托盘菜单走同一条路径，状态不会分叉。
  try {
    if (T.event && T.event.listen) {
      T.event.listen('smtc-control', (ev) => {
        const act = ev && ev.payload;
        const id = act === 'next' ? 'btnNext' : act === 'prev' ? 'btnPrev' : 'btnPlay';
        const b = document.getElementById(id);
        if (b) b.click();
      });
    }
  } catch (e) {}
  window.api = {
    getConfig: () => invoke('cfg_get'),
    saveConfig: (cfg) => invoke('cfg_save', { payload: cfg }),
    testServer: (server) => invoke('dav_test', { server }),
    scanServer: (id) => invoke('dav_scan', { id }),
    cloudStatus: () => invoke('cloud_status'),
    cloudLogin: (baseUrl, name, pass, lanIp) => invoke('cloud_login', { baseUrl, name, pass, lanIp: lanIp || '' }),
    cloudLogout: () => invoke('cloud_logout'),
    cloudSyncLibrary: () => invoke('cloud_sync_library'),
    statsWipeAll: () => invoke('stats_wipe_all'),
    cloudPrefsGet: () => invoke('cloud_prefs_get'),
    cloudPrefsPut: (prefs, at) => invoke('cloud_prefs_put', { prefs, at }),
    cloudSessionGet: () => invoke('cloud_session_get'),
    cloudSessionPut: (session, clientTs, device) => invoke('cloud_session_put', { session, clientTs, device }),
    /* ---- 播放现场同步（锚点模型） ---- */
    syncNow: () => invoke('sync_now'),
    syncAnchor: () => invoke('sync_anchor'),
    syncClaim: (a) => invoke('sync_claim', a),
    syncAck: (epoch, posMs, playing) => invoke('sync_ack', { epoch, posMs, playing: !!playing }),
    syncBeat: (epoch, posMs, playing, songId, qi, durMs) => invoke('sync_beat', {
      epoch, posMs, playing: !!playing,
      songId: songId || null,
      qi: (qi === null || qi === undefined) ? null : qi,
      durMs: (durMs === null || durMs === undefined) ? null : durMs
    }),
    syncRelease: (epoch) => invoke('sync_release', { epoch }),
    syncStreamStart: () => invoke('sync_stream_start'),
    syncStreamStop: () => invoke('sync_stream_stop'),
    playerPlayAt: (src, pos) => invoke('player_play_at', { src, pos }),
    playerDuck: (on) => invoke('player_duck', { on: !!on }),
    dlyricSet: (patch) => invoke('dlyric_set', { patch }),
    pickFolder: () => invoke('local_pick'),
    scanFolder: (dir) => invoke('local_scan', { dir }),
    getLyric: (song) => invoke('lyric_get', { song }),
    fixName: (id, title, artist) => invoke('name_fix', { id, title, artist }),
    identifyUrl: () => invoke('net_identify'),
    winAction: (action) => { invoke('win_action', { action }); },
    /* ---- library (1-6) ---- */
    libAll: () => invoke('lib_all'),
    libStats: () => invoke('lib_stats'),
    libSyncSource: (id, songs) => invoke('lib_sync_source', { sid: id, songs: songs || [] }),
    libSyncFolder: (dir, songs) => invoke('lib_sync_folder', { dir: dir, songs: songs || [] }),
    libForgetSource: (id) => invoke('lib_forget_source', { sid: id }),
    libForgetFolder: (dir) => invoke('lib_forget_folder', { dir: dir }),
    libTagSave: (id, title, artist, album) => invoke('lib_tag_save', { id: id, title: title || '', artist: artist || '', album: album || '' }),
    libPlay: (id, finished) => invoke('lib_play', { id: id, finished: !!finished }),
    libClearCache: () => invoke('lib_clear_cache'),
    libRecent: (limit) => invoke('lib_recent', { limit: limit || null }),
    libHistAdd: (songId, at) => invoke('lib_hist_add', { songId: songId, at: at || null }),
    songCoverCloud: (id) => invoke('song_cover_cloud', { id: id }),
    libCountsDump: (rows) => invoke('lib_counts_dump', { limitRows: rows || null }),
    libCountsClear: () => invoke('lib_counts_clear'),
    libCountsPut: (rows) => invoke('lib_counts_put', { rows: rows || [] }),
    libHistDump: (limit) => invoke('lib_hist_dump', { limit: limit || null }),
    libHistClear: () => invoke('lib_hist_clear'),
    libHistPut: (rows) => invoke('lib_hist_put', { rows: rows || [] }),
    libRecommend: (limit) => invoke('lib_recommend', { limit: limit || null }),
    libDupes: (limit) => invoke('lib_dupes', { limit: limit || null }),
    libRemove: (id) => invoke('lib_remove', { id: id }),
    libOrganizePlan: (by) => invoke('lib_organize_plan', { by: by || 'artist' }),
    libOrganizeRun: (by, root, dryRun) => invoke('lib_organize_run', { by: by || 'artist', root: root || '', dryRun: !!dryRun }),
    plList: () => invoke('pl_list'),
    plCreate: (name) => invoke('pl_create', { name: name }),
    plRename: (id, name) => invoke('pl_rename', { id: id, name: name }),
    plDelete: (id) => invoke('pl_delete', { id: id }),
    plAdd: (id, songId) => invoke('pl_add', { id: id, songId: songId }),
    plRemove: (id, songId) => invoke('pl_remove', { id: id, songId: songId }),
    plSongs: (id) => invoke('pl_songs', { id: id }),
    favSongs: () => invoke('fav_songs'),
    favIds: () => invoke('fav_ids'),
    favToggle: (songId) => invoke('fav_toggle', { songId: songId }),
    /* ---- 跨端同步（桌面端 ↔ 网页端） ---- */
    cloudSyncState: () => invoke('cloud_sync_state'),
    cloudPushFav: (songId, on) => invoke('cloud_push_fav', { songId: songId, on: !!on }),
    cloudPushProgress: (songId, posMs) => invoke('cloud_push_progress', { songId: songId, posMs: posMs || 0 }),
    cloudOutboxFlush: () => invoke('cloud_outbox_flush'),
    cloudOutboxCount: () => invoke('cloud_outbox_count'),
    revealPath: (path) => invoke('reveal_path', { path: path }),
    onScanProgress: (cb) => {
      T.event.listen('scan-progress', (e) => {
        try { cb(e.payload); } catch (err) { /* ignore */ }
      });
    }
  };

  window.createEngineAudio = function (opts) {
    opts = opts || {};
    const L = Object.create(null);
    const st = {
      src: '',
      paused: true,
      position: 0,
      duration: 0,
      volume: typeof opts.volume === 'number' ? opts.volume : 0.7,
      muted: !!opts.muted,
      ready: false,
      ended: false,
      fresh: false,
      waitSrc: '',
      waitT0: 0,
      lastSrc: '',
      lastError: '',
      heard: 0
    };

    // 跟随态用的虚拟时钟：别的设备在放时本机不出声，但进度条/歌词要跟着走。
    // 一旦挂上 virtFn，currentTime / paused / duration 全部改由它回答，
    // 后端状态回报（player_state）暂时不参与，避免两边抢着写同一个数字。
    let virtFn = null;
    let virtDur = 0;
    let virtTimer = 0;

    const target = {
      get currentTime() { return virtFn ? virtFn() : st.position; },
      get duration() { return virtFn ? virtDur : st.duration; },
      get paused() { return virtFn ? false : st.paused; },
      get volume() { return st.volume; },
      get muted() { return st.muted; },
      get src() { return st.src || st.lastSrc; },
      get lastSrc() { return st.lastSrc; }
    };

    function on(type, fn) {
      if (typeof fn !== 'function') return;
      (L[type] || (L[type] = [])).push(fn);
    }
    function off(type, fn) {
      const a = L[type];
      if (!a) return;
      const i = a.indexOf(fn);
      if (i >= 0) a.splice(i, 1);
    }
    function emit(type) {
      const a = L[type];
      if (!a) return;
      for (const fn of a.slice()) {
        try { fn({ type: type, target: target }); } catch (e) { /* ignore */ }
      }
    }

    invoke('player_volume', { v: st.volume }).catch(function () {});
    invoke('player_mute', { m: st.muted }).catch(function () {});

    const audio = {
      preload: 'auto',
      addEventListener: on,
      removeEventListener: off,
      get src() { return st.src; },
      set src(v) {
        st.src = (v == null) ? '' : String(v);
        st.paused = true;
        st.position = 0;
        st.duration = 0;
        st.ready = false;
        st.ended = false;
        st.fresh = true; // 换源了，下一次 play() 必须从头开始
        st.waitSrc = st.src; // 等后端的状态切换过来再采信它报的位置
        st.waitT0 = Date.now();
        st.lastError = '';
        emit('loadstart');
      },
      get paused() { return virtFn ? false : st.paused; },
      get ended() { return st.ended; },
      get duration() { return virtFn ? virtDur : st.duration; },
      get currentTime() { return virtFn ? virtFn() : st.position; },
      set currentTime(v) {
        const p = Math.max(0, Number(v) || 0);
        st.position = p;
        st.ended = false;
        try { invoke('js_note', { msg: 'SEEK-JS pos=' + p.toFixed(2) + ' @ ' + (new Error().stack || '').split('\n').slice(1, 5).join(' | ') }); } catch (e) {}
        invoke('player_seek', { pos: p }).catch(function () {});
        emit('timeupdate');
      },
      get volume() { return st.volume; },
      set volume(v) {
        st.volume = Math.min(1, Math.max(0, Number(v) || 0));
        invoke('player_volume', { v: st.volume }).catch(function () {});
      },
      get muted() { return st.muted; },
      set muted(m) {
        st.muted = !!m;
        invoke('player_mute', { m: st.muted }).catch(function () {});
      },
      play() {
        if (!st.src) return Promise.resolve();
        // fresh = 刚刚换过曲目源（点歌 / 上一首下一首 / 恢复），必须从 0 开始；
        // 否则是暂停后再播，走 player_resume 接着放，绝不能重新 open 一遍。
        const fresh = st.fresh === true;
        st.fresh = false;
        st.paused = false;
        st.ended = false;
        emit('play');
        invoke('player_volume', { v: st.volume }).catch(function () {});
        invoke('player_mute', { m: st.muted }).catch(function () {});
        if (!fresh && st.position > 0.3) {
          invoke('player_resume').catch(function () {});
        } else {
          invoke('player_play', { src: st.src }).catch(function () {});
        }
        return Promise.resolve();
      },
      pause() {
        st.paused = true;
        emit('pause');
        invoke('player_pause').catch(function () {});
      },
      load() {},
      // 后端无缝交接后，让前端记住"现在播的是哪首"，避免暂停再播时从头重放
      adopt(url) {
        st.src = (url == null) ? '' : String(url);
        st.paused = false;
        st.ended = false;
        st.position = 0;
        // 换歌必须把时长/就绪状态清掉：否则新歌的 duration 虽然更新了，
        // loadedmetadata 却因为 ready 还是 true 而不再发出，播放条总时长会一直停在上一首
        st.duration = 0;
        st.ready = false;
        st.fresh = false; // 后端已经在放了，别再去 open 一遍
      },
      // 恢复上次位置但不播放
      adoptPaused(url, pos) {
        st.src = (url == null) ? '' : String(url);
        st.paused = true;
        st.ended = false;
        st.position = Number(pos) || 0;
        st.duration = 0;
        st.ready = false;
        st.fresh = false; // 后端已按这个位置准备好，点播放走 resume
      },
      // 接管现场：后端已经按 pos 起了声，UI 这边直接认账（不能再触发 player_play）
      markPlaying(url, pos) {
        st.src = (url == null) ? '' : String(url);
        st.paused = false;
        st.ended = false;
        st.position = Number(pos) || 0;
        st.heard = Number(pos) || 0;
        st.ready = true;
        st.fresh = false;
        emit('timeupdate');
      },
      removeAttribute() {},
      canPlayType() { return 'probably'; },
      /* 跟随态：换成「按锚点自己走」的虚拟时钟，不发声也不拉流 */
      virtual(fn, dur) {
        virtFn = fn;
        virtDur = Math.max(0, Number(dur) || 0);
        if (!virtTimer) {
          virtTimer = setInterval(() => {
            if (!virtFn) return;
            emit('timeupdate');
          }, 250);
        }
        emit('loadedmetadata');
        emit('timeupdate');
        emit('play');
      },
      unvirtual() {
        virtFn = null;
        virtDur = 0;
        if (virtTimer) { clearInterval(virtTimer); virtTimer = 0; }
      },
      isVirtual() { return !!virtFn; },
      /* 真正听到的位置（毫秒）：优先用后端报的 Sink 已消费位置，没有就退回墙钟位置 */
      heardMs() {
        const h = Number(st.heard) || 0;
        const p = h > 0.05 ? h : (st.position || 0);
        return Math.max(0, Math.round(p * 1000));
      }
    };

    function applyState(s) {
      if (!s || typeof s !== 'object') return;
      // 跟随态由虚拟时钟说了算，后端状态只用来更新音量/静音，别抢位置
      if (virtFn) {
        if (typeof s.volume === 'number') st.volume = s.volume;
        if (typeof s.muted === 'boolean') st.muted = s.muted;
        return;
      }
      if (typeof s.heard === 'number') st.heard = s.heard;
      // 刚点了新歌：后端这会儿还在放上一首，它报回来的位置、时长全是上一首的。
      // 以前这些数字会直接盖到界面上，进度条先从 0 跳到旧歌的 3 分多钟再跳回来。
      // 现在等后端真正切到这首歌（src 对上了）才开始采信它的状态。
      if (st.waitSrc) {
        if (s.error) {
          st.waitSrc = '';
        } else if (s.src && s.src === st.waitSrc) {
          st.waitSrc = '';
        } else if (Date.now() - st.waitT0 < 4000) {
          return;
        } else {
          st.waitSrc = '';
        }
      }
      const dur = Number(s.duration) || 0;
      if (dur > 0.01 && Math.abs(dur - st.duration) > 0.05) {
        st.duration = dur;
        // 时长一变就通知（不再只看首次）：无缝交接换歌时也要刷新播放条总时长
        st.ready = true;
        emit('loadedmetadata');
      }
      const pos = Number(s.position) || 0;
      if (Math.abs(pos - st.position) > 0.08) {
        st.position = pos;
        emit('timeupdate');
      }
      const playing = !!s.playing && !s.paused;
      if (playing && st.paused) {
        st.paused = false;
        emit('play');
      } else if (!playing && !st.paused) {
        st.paused = true;
        emit('pause');
      }
      if (s.ended && !st.ended) {
        st.ended = true;
        st.paused = true;
        emit('ended');
      }
      const err = (s.error == null) ? '' : String(s.error);
      if (err && err !== st.lastError) {
        st.lastError = err;
        emit('error');
      }
      // 后端实际在放的源：无缝交接后界面要靠它反查"现在到底是哪首歌"，
      // 只认后端报的 src，不再依赖前端猜的 preloadIdx（猜错就会歌名和声音对不上）
      if (s.src) st.lastSrc = String(s.src);
      if (typeof s.volume === 'number' && Math.abs(s.volume - st.volume) > 0.001) {
        st.volume = s.volume;
      }
      if (typeof s.muted === 'boolean' && s.muted !== st.muted) {
        st.muted = s.muted;
      }
      // 后端无缝交接（第 18 项）：handoff 计数一变，说明已经切到下一首了
      if (typeof s.handoff === 'number') {
        if (st.handoff === undefined) st.handoff = s.handoff;
        else if (s.handoff !== st.handoff) {
          st.handoff = s.handoff;
          st.position = 0;
          st.ended = false;
          emit('handoff');
        }
      }
    }

    let busy = false;
    function tick() {
      if (!busy) {
        busy = true;
        const done = function () { busy = false; setTimeout(tick, 220); };
        if (!st.src) { done(); return; }
        invoke('player_state').then(function (s) {
          try { applyState(s); } catch (e) { /* ignore */ }
          done();
        }).catch(done);
      } else {
        setTimeout(tick, 120);
      }
    }
    tick();

    return audio;
  };
})();
