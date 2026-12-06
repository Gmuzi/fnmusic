/* ============ 飞牛音乐 · 增强模块 ============
   1. 睡眠定时器（15/30/45/60/90 分钟，最后 15 秒淡出；也可「播完这首歌就停」）
   2. 音量记忆（记住上次音量与静音状态）
   3. 断点续播（重启后一键回到上次那首歌的那个位置）
   4. 听歌统计（今日 / 近 7 天 / 累计时长、Top 歌手与歌曲，纯本地）
   5. 快捷键增强（←/→ 快退快进 5 秒、S 睡眠、T 统计、Esc 收起面板）
   全部为新增文件，不改动 renderer.js / library.js 等既有实现。
   ============================================ */
(function () {
  'use strict';

  var VOL_KEY = 'fnm.vol';
  var POS_KEY = 'fnm.lastPos';
  var STAT_KEY = 'fnm.stats.v1';

  var ICON_SLEEP =
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">' +
    '<path d="M20.4 14.6A8.6 8.6 0 0 1 9.4 3.6a8.6 8.6 0 1 0 11 11z"/></svg>';
  var ICON_STAT =
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">' +
    '<path d="M4 20V10"/><path d="M10 20V4"/><path d="M16 20v-7"/><path d="M22 20H2"/></svg>';

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
    });
  }

  function boot() {
    var C = window.FNM && window.FNM.ctx;
    if (!C || !C.audio || !C.state) return setTimeout(boot, 150);
    start(C);
  }

  function start(C) {
    var audio = C.audio;
    var state = C.state;
    var toast = C.toast || function () {};
    var fmt = C.fmtTime || function () { return '00:00'; };
    var $ = function (s) { return document.querySelector(s); };

    /* ---------------- 音量记忆：先恢复，再每 1 秒对比保存 ---------------- */
    var lastVolSig = '';
    (function restoreVol() {
      try {
        var o = JSON.parse(localStorage.getItem(VOL_KEY) || 'null');
        if (o && typeof o.v === 'number') {
          audio.volume = Math.max(0, Math.min(1, o.v));
          audio.muted = !!o.m;
          var f = $('#volumeFill');
          if (f) f.style.width = (o.m ? 0 : audio.volume * 100) + '%';
          lastVolSig = (o.m ? 1 : 0) + '_' + audio.volume.toFixed(2);
        }
      } catch (e) {}
    })();

    function saveVol() {
      var sig = (audio.muted ? 1 : 0) + '_' + (audio.volume || 0).toFixed(2);
      if (sig === lastVolSig) return;
      lastVolSig = sig;
      try {
        localStorage.setItem(VOL_KEY, JSON.stringify({ v: audio.volume, m: audio.muted ? 1 : 0 }));
      } catch (e) {}
    }

    /* ---------------- 听歌统计 ---------------- */
    function loadStats() {
      try {
        var o = JSON.parse(localStorage.getItem(STAT_KEY) || 'null');
        if (o && o.days && o.songs) {
          // 累计口径兜底：不许小于各天之和（老数据有过 total 偏小）
          var sum = 0;
          Object.keys(o.days).forEach(function (k) { sum += Number(o.days[k]) || 0; });
          if (sum > (Number(o.total) || 0)) o.total = sum;
          return o;
        }
      } catch (e) {}
      return { days: {}, songs: {}, artists: {}, total: 0 };
    }
    var stats = loadStats();
    var statsDirty = false;

    function dayKey(d) {
      d = d || new Date();
      return d.getFullYear() + '-' + String(d.getMonth() + 1).padStart(2, '0') + '-' + String(d.getDate()).padStart(2, '0');
    }

    function saveStats() {
      if (!statsDirty) return;
      statsDirty = false;
      try {
        // 控制体积：歌曲明细只留最常听的 300 条
        var keys = Object.keys(stats.songs);
        if (keys.length > 600) {
          keys.sort(function (a, b) { return stats.songs[b] - stats.songs[a]; });
          keys.slice(300).forEach(function (k) { delete stats.songs[k]; });
        }
        localStorage.setItem(STAT_KEY, JSON.stringify(stats));
      } catch (e) {}
    }

    function accumulate() {
      if (audio.paused || !audio.src) return;
      var k = dayKey();
      stats.days[k] = (stats.days[k] || 0) + 1;
      stats.total = (stats.total || 0) + 1;
      var s = state.queue[state.idx];
      if (s) {
        var key = (s.title || '未知') + '|' + (s.artist || '');
        stats.songs[key] = (stats.songs[key] || 0) + 1;
        var a = s.artist || '未知歌手';
        stats.artists[a] = (stats.artists[a] || 0) + 1;
      }
      statsDirty = true;
      if (stats.total % 20 === 0) saveStats();
      // 每听满 60 秒往服务端回写一次（防抖 30 秒），换机/重装也不再丢时长
      if (stats.total % 60 === 0) pushSoon(0);
      else pushSoon(30000);
    }

    /* ---------------- 统计上云 ----------------
       铁律：服务端是唯一数据源。时长（今日/近7天/累计、歌手榜、歌曲榜）
       以前只在本机 localStorage，启动一清就永久丢，所以每 60 秒回写一份到服务端。 */
    var pushT = 0;
    function tauriInvoke(cmd, args) {
      try {
        if (window.__TAURI__ && window.__TAURI__.core) return window.__TAURI__.core.invoke(cmd, args || {});
      } catch (e) {}
      return null;
    }
    function pushSoon(ms) {
      if (pushT) return;
      pushT = setTimeout(function () {
        pushT = 0;
        saveStats();
        var p = tauriInvoke('cloud_stats_put', { stats: JSON.parse(JSON.stringify(stats)) });
        if (p && p.catch) p.catch(function () {});
      }, ms || 30000);
    }

    function fmtDur(sec) {
      if (!sec) return '0 分钟';
      if (sec >= 3600) return (sec / 3600).toFixed(1) + ' 小时';
      return Math.max(1, Math.round(sec / 60)) + ' 分钟';
    }

    /* 给账号模块用：把统计读出去 / 把云端统计合进来（同键取大，避免重复上传把数翻倍） */
    window.FNM = window.FNM || {};
    window.FNM.stats = {
      get: function () {
        return JSON.parse(JSON.stringify(stats));
      },
      merge: function (remote) {
        if (!remote || typeof remote !== 'object') return 0;
        var changed = 0;
        ['days', 'songs', 'artists'].forEach(function (k) {
          var src = remote[k];
          if (!src || typeof src !== 'object') return;
          var local = stats[k] || (stats[k] = {});
          Object.keys(src).forEach(function (key) {
            var v = Number(src[key]) || 0;
            if (v > (local[key] || 0)) { local[key] = v; changed++; }
          });
        });
        var rt = Number(remote.total) || 0;
        if (rt > (stats.total || 0)) { stats.total = rt; changed++; }
        // 累计不能小于「近 7 天」：老档案的 total 有过偏小的情况（days 求和更大），
        // 这里以 days 求和兜底，避免出现「累计 17.5 小时 < 近 7 天 18.3 小时」这种怪数
        var daySum = 0;
        Object.keys(stats.days || {}).forEach(function (k) { daySum += Number(stats.days[k]) || 0; });
        if (daySum > (stats.total || 0)) { stats.total = daySum; changed++; }
        if (changed) {
          statsDirty = true;
          saveStats();
        }
        return changed;
      },
      /* 切换账号/本机空间时用：清空统计 */
      clear: function () {
        stats = { days: {}, songs: {}, artists: {}, total: 0 };
        statsDirty = true;
        saveStats();
      },
      /* 立刻回写服务端（登录成功后、关窗前调用） */
      push: function () {
        saveStats();
        var p = tauriInvoke('cloud_stats_put', { stats: JSON.parse(JSON.stringify(stats)) });
        if (p && p.catch) p.catch(function () {});
        return p;
      },
      /* 从服务端拉一份合并进来：返回 Promise<合并条数> */
      pull: function () {
        var p = tauriInvoke('cloud_stats_get');
        if (!p || !p.then) return Promise.resolve(0);
        return p.then(function (r) {
          if (!r || !r.ok) return 0;
          return window.FNM.stats.merge(r.stats);
        }).catch(function () { return 0; });
      }
    };

    /* ---------------- 排行榜本地记账：同一首连续听满 20 秒记 1 次 ---------------- */
    var rankKey = '';
    var rankSec = 0;
    var rankDone = false;
    function rankTick() {
      if (audio.paused || !audio.src) { rankSec = 0; return; }
      var s = state.queue[state.idx];
      if (!s || !s.id) { rankSec = 0; return; }
      var key = s.id + '@' + (audio.src || '');
      if (key !== rankKey) { rankKey = key; rankSec = 0; rankDone = false; }
      if (rankDone) return;
      // 拖动进度条不算听歌：进度突然跳变就把计时清零
      var ct = audio.currentTime || 0;
      if (Math.abs(ct - (rankTick._last || ct)) > 3) rankSec = 0;
      rankTick._last = ct;
      rankSec++;
      if (rankSec < 20) return;
      rankDone = true;
      try {
        var d = new Date();
        var day = d.getFullYear() + '-' + String(d.getMonth() + 1).padStart(2, '0') + '-' + String(d.getDate()).padStart(2, '0');
        if (window.__TAURI__ && window.__TAURI__.core) window.__TAURI__.core.invoke('rank_inc', { songId: s.id, day: day }).catch(function () {});
      } catch (e) { /* ignore */ }
    }

    /* ---------------- 断点续播 ---------------- */
    function savePos() {
      var s = state.queue[state.idx];
      if (!s || audio.paused || !audio.duration || audio.duration < 10) return;
      if (/^https?:/i.test(audio.src || '')) return; // 电台 / 播客不记
      if (!audio.currentTime || audio.currentTime < 20) return;
      try {
        localStorage.setItem(POS_KEY, JSON.stringify({ id: s.id, pos: Math.floor(audio.currentTime), at: Date.now() }));
      } catch (e) {}
    }

    /* ---------------- 建 UI ---------------- */
    var sleepBtn = document.createElement('button');
    sleepBtn.className = 'ctrl small';
    sleepBtn.id = 'btnSleep';
    sleepBtn.title = '睡眠定时器（S）';
    sleepBtn.innerHTML = ICON_SLEEP;
    var pright = document.querySelector('.player-right');
    if (pright) pright.insertBefore(sleepBtn, pright.firstChild);

    // 听歌统计已合并进侧栏「听歌统计」页，这里不再单独放标题栏按钮
    var statBtn = { addEventListener: function () {}, classList: { add: function () {}, remove: function () {} } };


    var sleepChip = document.createElement('div');
    sleepChip.id = 'sleepChip';
    document.body.appendChild(sleepChip);

    var sleepPanel = document.createElement('div');
    sleepPanel.className = 'extra-pop hidden';
    sleepPanel.id = 'sleepPanel';
    sleepPanel.innerHTML =
      '<div class="ep-head"><span class="ep-title">睡眠定时器</span><button class="ep-x" data-close>×</button></div>' +
      '<div class="ep-durs">' +
      '<button class="ep-dur" data-min="15">15 分钟</button>' +
      '<button class="ep-dur" data-min="30">30 分钟</button>' +
      '<button class="ep-dur" data-min="45">45 分钟</button>' +
      '<button class="ep-dur" data-min="60">60 分钟</button>' +
      '<button class="ep-dur" data-min="90">90 分钟</button>' +
      '</div>' +
      '<div class="ep-row"><span>播完当前这首就停</span><button class="ep-link" data-mode="song">启用</button></div>' +
      '<div class="ep-row"><span id="sleepState">未启用</span><button class="ep-link" data-mode="off">取消定时</button></div>';
    document.body.appendChild(sleepPanel);

    var statPanel = document.createElement('div');
    statPanel.className = 'extra-pop hidden';
    statPanel.id = 'statPanel';
    statPanel.style.width = '322px';
    statPanel.innerHTML =
      '<div class="ep-head"><span class="ep-title">听歌统计</span><button class="ep-x" data-close>×</button></div>' +
      '<div class="ep-kpis">' +
      '<div class="ep-kpi"><span>今日</span><b id="stToday">0</b></div>' +
      '<div class="ep-kpi"><span>近 7 天</span><b id="stWeek">0</b></div>' +
      '<div class="ep-kpi"><span>累计</span><b id="stAll">0</b></div>' +
      '</div>' +
      '<div class="ep-sec-t">近 7 天</div>' +
      '<div class="ep-days" id="stDays"></div>' +
      '<div class="ep-sec-t">最常听的歌手</div>' +
      '<div class="ep-list" id="stArtists"></div>' +
      '<div class="ep-sec-t">最常听的歌</div>' +
      '<div class="ep-list" id="stSongs"></div>';
    document.body.appendChild(statPanel);

    /* ---------------- 面板开合 ---------------- */
    function hideAll() {
      sleepPanel.classList.add('hidden');
      statPanel.classList.add('hidden');
    }
    function togglePanel(el, after) {
      var willOpen = el.classList.contains('hidden');
      hideAll();
      if (willOpen) {
        el.classList.remove('hidden');
        if (after) after();
      }
    }

    /* ---------------- 睡眠定时逻辑 ---------------- */
    var sleepEnd = 0;
    var sleepAfterSong = false;
    var fadeFrom = null;

    function clearSleep(silent) {
      sleepEnd = 0;
      sleepAfterSong = false;
      fadeFrom = null;
      sleepChip.classList.remove('on');
      sleepBtn.classList.remove('on');
      sleepBtn.title = '睡眠定时器（S）';
      sleepPanel.querySelectorAll('.ep-dur').forEach(function (b) { b.classList.remove('on'); });
      var st = sleepPanel.querySelector('#sleepState');
      if (st) st.textContent = '未启用';
      if (!silent) toast('已取消睡眠定时');
    }

    function startSleep(min) {
      sleepEnd = Date.now() + min * 60000;
      sleepAfterSong = false;
      fadeFrom = null;
      sleepBtn.classList.add('on');
      sleepPanel.querySelectorAll('.ep-dur').forEach(function (b) {
        b.classList.toggle('on', Number(b.dataset.min) === min);
      });
      var st = sleepPanel.querySelector('#sleepState');
      if (st) st.textContent = '将在 ' + min + ' 分钟后停止';
      toast('睡眠定时：' + min + ' 分钟后停止播放');
    }

    function sleepStop() {
      var base = fadeFrom == null ? (audio.volume || 1) : fadeFrom;
      audio.pause();
      if (fadeFrom != null) audio.volume = base;
      clearSleep(true);
      toast('睡眠定时到点，已暂停播放');
    }

    audio.addEventListener('ended', function () {
      if (sleepAfterSong) {
        sleepAfterSong = false;
        audio.pause();
        clearSleep(true);
        toast('这一首播完，已按睡眠定时停止');
      }
    });

    sleepBtn.addEventListener('click', function () { togglePanel(sleepPanel); });
    

    sleepPanel.addEventListener('click', function (e) {
      var t = e.target;
      if (t.hasAttribute('data-close')) return hideAll();
      if (t.dataset && t.dataset.min) return startSleep(Number(t.dataset.min));
      if (t.dataset && t.dataset.mode === 'song') {
        sleepEnd = 0;
        fadeFrom = null;
        sleepAfterSong = true;
        sleepBtn.classList.add('on');
        var st = sleepPanel.querySelector('#sleepState');
        if (st) st.textContent = '播完当前这首后停止';
        toast('将在当前歌曲结束后停止');
        return;
      }
      if (t.dataset && t.dataset.mode === 'off') return clearSleep();
    });

    statPanel.addEventListener('click', function (e) {
      var t = e.target;
      if (t.hasAttribute('data-close')) return hideAll();
      // 「清空听歌次数」这个按钮已去掉：次数是 song+day+device 的累加表，
      // 多端各自离线计数，清了会被各端重新上报复活，语义上不可能一致。
      // 要清的是「最近播放」，那走服务端 POST /api/history/clear。
    });

    document.addEventListener('mousedown', function (e) {
      if (e.target.closest && (e.target.closest('.extra-pop') || e.target.closest('#btnSleep') || e.target.closest('#btnStats'))) return;
      hideAll();
    });

    /* ---------------- 统计渲染 ---------------- */
    function topOf(obj, n) {
      return Object.keys(obj || {})
        .map(function (k) { return { k: k, v: obj[k] }; })
        .sort(function (a, b) { return b.v - a.v; })
        .slice(0, n);
    }

    function renderStats() {
      var today = stats.days[dayKey()] || 0;
      var week = 0;
      for (var i = 0; i < 7; i++) {
        var d = new Date();
        d.setDate(d.getDate() - i);
        week += stats.days[dayKey(d)] || 0;
      }
      var set = function (id, txt) { var el = statPanel.querySelector('#' + id); if (el) el.textContent = txt; };
      set('stToday', fmtDur(today));
      set('stWeek', fmtDur(week));
      set('stAll', fmtDur(stats.total));

      var max = 1;
      var arr = [];
      for (var j = 6; j >= 0; j--) {
        var dd = new Date();
        dd.setDate(dd.getDate() - j);
        var v = stats.days[dayKey(dd)] || 0;
        if (v > max) max = v;
        arr.push({ v: v, label: (dd.getMonth() + 1) + '/' + dd.getDate() });
      }
      var daysBox = statPanel.querySelector('#stDays');
      if (daysBox) {
        daysBox.innerHTML = arr
          .map(function (x) {
            var h = Math.max(2, Math.round((x.v / max) * 46));
            return '<div class="ep-day"><div class="bar' + (x.v ? '' : ' zero') + '" style="height:' + (x.v ? h : 2) + 'px" title="' +
              fmtDur(x.v) + '"></div><i>' + x.label + '</i></div>';
          })
          .join('');
      }

      var aBox = statPanel.querySelector('#stArtists');
      var aTop = topOf(stats.artists, 5);
      aBox.innerHTML = aTop.length
        ? aTop.map(function (x) {
            return '<div class="ep-item"><span class="nm">' + esc(x.k) + '</span><span class="vv">' + fmtDur(x.v) + '</span></div>';
          }).join('')
        : '<div class="ep-item"><span class="nm" style="color:var(--text-3)">还没有数据，先放几首歌吧</span></div>';

      var sBox = statPanel.querySelector('#stSongs');
      var sTop = topOf(stats.songs, 5);
      sBox.innerHTML = sTop.length
        ? sTop.map(function (x) {
            var p = x.k.split('|');
            return '<div class="ep-item"><span class="nm">' + esc(p[0]) + ' <i>' + esc(p[1] || '') + '</i></span><span class="vv">' + fmtDur(x.v) + '</span></div>';
          }).join('')
        : '<div class="ep-item"><span class="nm" style="color:var(--text-3)">暂无记录</span></div>';
    }

    /* ---------------- 断点续播提示 ---------------- */
    var resumeChip = document.createElement('div');
    resumeChip.id = 'resumeChip';
    resumeChip.innerHTML =
      '<div><div class="rc-t">继续上次播放</div><div class="rc-sub"></div></div>' +
      '<button class="rc-go">继续</button><button class="rc-x">×</button>';
    document.body.appendChild(resumeChip);

    function offerResume() {
      if (!state.songs || !state.songs.length) return setTimeout(offerResume, 2000);
      // 后端断点（resume.json）在启动 1.5s 后会把上次曲目恢复进播放条。
      // 这里等它跑完再决定要不要弹提示：如果播放条已经有曲目，就以播放条为准，
      // 绝不再拿 localStorage 里的旧记录弹一个不同步的「继续上次」。
      setTimeout(showResumeChip, 3200);
    }

    function showResumeChip() {
      if (audio && audio.src) return; // 播放条已恢复上次曲目，保持同步，不弹提示
      var raw = null;
      try { raw = JSON.parse(localStorage.getItem(POS_KEY) || 'null'); } catch (e) {}
      if (!raw || !raw.id || !raw.pos || raw.pos < 20) return;
      var song = null;
      for (var i = 0; i < state.songs.length; i++) {
        if (state.songs[i].id === raw.id) { song = state.songs[i]; break; }
      }
      if (!song) return;
      resumeChip.querySelector('.rc-t').innerHTML = '继续上次：<b>' + esc(song.title) + '</b>';
      resumeChip.querySelector('.rc-sub').textContent = '停在 ' + fmt(raw.pos) + (song.artist ? ' · ' + song.artist : '');
      resumeChip.classList.add('on');
      var pos = raw.pos;
      resumeChip.querySelector('.rc-go').onclick = function () {
        resumeChip.classList.remove('on');
        if (typeof C.playAt !== 'function') return;
        // 以前这里只把这一首塞成队列（queue 长度 1），放完就没有下一首，
        // ended 只能回到自己，于是同一首反复从头开始。改成接整张曲库，续播后能正常接歌。
        var list = (state.songs && state.songs.length) ? state.songs : [song];
        var idx = 0;
        for (var k = 0; k < list.length; k++) {
          if (list[k].id === song.id) { idx = k; break; }
        }
        try { localStorage.removeItem(POS_KEY); } catch (e) {}
        C.playAt(idx, list);
        seekWhenReady(pos);
      };
      resumeChip.querySelector('.rc-x').onclick = function () {
        resumeChip.classList.remove('on');
      };
    }

    function seekWhenReady(pos) {
      // play 与 seek 是两条独立命令：刚切源时 Rust 侧可能还没装载完毕，seek 会落在旧位置或被丢掉。
      // 以前这里每 350ms 无条件重设一次 currentTime，连设 14 次；每次重设都会让后端重开音频流，
      // 于是断点附近来回跳（04:21 ↔ 04:26）根本走不动。现在最多补两次，定不上就收手，交给正常播放。
      var tries = 0;
      var done = false;
      var apply = function () {
        if (done || !audio.src || !(audio.duration > 1)) return;
        // 断点离结尾太近，续播只剩几秒没意义，直接从 0 开始（用户要的是"从头开始"而不是在尾巴上跳）
        if (pos > audio.duration - 12) {
          done = true;
          audio.currentTime = 0;
          if (typeof toast === 'function') toast('上次停在结尾，已从头播放', 1800);
          return;
        }
        tries++;
        audio.currentTime = Math.min(pos, audio.duration - 0.5);
      };
      audio.addEventListener('loadedmetadata', apply);
      apply();
      var iv = setInterval(function () {
        if (done) { clearInterval(iv); return; }
        var near = audio.duration > 1 && Math.abs((audio.currentTime || 0) - pos) < 3;
        if (near) {
          done = true;
          clearInterval(iv);
          if (typeof toast === 'function') toast('已从 ' + fmt(pos) + ' 继续播放', 1600);
          return;
        }
        if (tries >= 2) { done = true; clearInterval(iv); return; } // 两次都定位不上就放弃，绝不反复拉回
        apply();
      }, 800);
    }

    /* ---------------- 每秒节拍：统计 / 音量 / 断点 / 睡眠倒计时 ---------------- */
    var ticking = false;
    setInterval(function () {
      if (ticking) return;
      ticking = true;
      try {
        accumulate();
        rankTick();
        saveVol();
        savePos();
        if (sleepEnd) {
          var left = sleepEnd - Date.now();
          if (left <= 0) {
            sleepStop();
          } else {
            if (left <= 15000) {
              if (fadeFrom == null) fadeFrom = audio.muted ? 0 : audio.volume;
              audio.volume = Math.max(0, fadeFrom * (left / 15000));
            }
            var mm = Math.floor(left / 60000);
            var ss = Math.floor((left % 60000) / 1000);
            sleepChip.textContent = '睡眠 · ' + mm + ':' + String(ss).padStart(2, '0');
            sleepChip.classList.add('on');
            sleepBtn.title = '睡眠定时器 · 还剩 ' + mm + ' 分 ' + ss + ' 秒';
          }
        }
      } finally {
        ticking = false;
      }
    }, 1000);

    window.addEventListener('beforeunload', function () {
      saveStats();
      savePos();
    });
    audio.addEventListener('pause', saveStats);

    /* ---------------- 快捷键增强 ---------------- */
    function nudge(delta) {
      if (!audio.duration) { toast('还没有在播放'); return; }
      var t = Math.max(0, Math.min(audio.duration - 0.5, (audio.currentTime || 0) + delta));
      audio.currentTime = t;
      toast(delta > 0 ? '快进 5 秒' : '后退 5 秒', 900);
    }

    document.addEventListener('keydown', function (e) {
      var tag = (e.target.tagName || '').toLowerCase();
      if (tag === 'input' || tag === 'textarea' || e.target.isContentEditable) return;
      if (e.code === 'Escape') return hideAll();
      if (e.ctrlKey || e.altKey || e.metaKey) return; // 避免与既有 Ctrl 组合键冲突
      if (e.code === 'ArrowRight') { e.preventDefault(); nudge(5); }
      else if (e.code === 'ArrowLeft') { e.preventDefault(); nudge(-5); }
      else if (e.code === 'KeyS') { e.preventDefault(); togglePanel(sleepPanel); }
      else if (e.code === 'KeyT') { e.preventDefault(); var it = document.querySelector(".side-item[data-view='rank']"); if (it) it.click(); }
      else if (e.code === 'KeyL') { e.preventDefault(); if (typeof locateNow === 'function') locateNow(); }
    });

    /* ---------------- 定位播放 + 歌曲右键菜单 ---------------- */
    var T = window.__TAURI__;
    var invoke = T && T.core ? function (c, a) { return T.core.invoke(c, a || {}); } : function () { return Promise.resolve(null); };
    var ico = function (k) { return (window.FNM && window.FNM.icons) ? window.FNM.icons.svg(k) : ''; };

    function currentSong() {
      return (state.queue && state.queue[state.idx]) || null;
    }

    function rowOf(songId) {
      var rows = document.querySelectorAll('#songList .song-row');
      for (var i = 0; i < rows.length; i++) if (rows[i].dataset.id === songId) return rows[i];
      return null;
    }

    function flashRow(row) {
      if (!row) return;
      row.scrollIntoView({ block: 'center', behavior: 'smooth' });
      row.classList.add('flash');
      setTimeout(function () { row.classList.remove('flash'); }, 1900);
      // 吸附的列表头可能把目标行压在下面，滚完再校正一次
      setTimeout(function () {
        var main = document.getElementById('main');
        if (!main) return;
        var head = document.querySelector('#view-list .list-head');
        var pad = (head ? head.offsetHeight : 56) + 10;
        var r = row.getBoundingClientRect();
        var mr = main.getBoundingClientRect();
        if (r.top < mr.top + pad) main.scrollTop -= (mr.top + pad - r.top);
        else if (r.bottom > mr.bottom - 8) main.scrollTop += (r.bottom - mr.bottom + 14);
      }, 420);
    }

    function locateInCurrentView(songId) {
      // 全部歌曲现在是虚拟列表，DOM 里只有可视区那十几行，找 DOM 必然失败，
      // 所以优先交给 library 的数据层去定位（它知道下标和行高）。
      if (state.view === 'all' && typeof window.libraryLocate === 'function') {
        if (window.libraryLocate(songId)) return true;
      }
      var row = rowOf(songId);
      if (row) { flashRow(row); return true; }
      return false;
    }

    function locateNow() {
      var s = currentSong();
      if (!s) { toast('还没有在播放的歌曲'); return; }
      if (locateInCurrentView(s.id)) return;

      // 不在当前列表：切到「全部歌曲」，等它渲染完再定位（可能要多等两拍）
      var side = document.querySelector('.side-item[data-view="all"]');
      if (side && state.view !== 'all') side.click();
      var tries = 0;
      var timer = setInterval(function () {
        tries++;
        if (locateInCurrentView(s.id)) { clearInterval(timer); return; }
        if (tries < 15) return;
        clearInterval(timer);
        // 曲库被搜索词筛掉了就顺手清掉过滤再试一次
        if (state.filter) {
          var inp = document.querySelector('#searchInput');
          if (inp) {
            inp.value = '';
            inp.dispatchEvent(new Event('input', { bubbles: true }));
          } else {
            state.filter = '';
            try { if (typeof setView === 'function') setView('all'); } catch (e) { /* ignore */ }
          }
          setTimeout(function () {
            if (!locateInCurrentView(s.id)) toast('这首歌现在不在曲库里，可能音源刚被移除');
          }, 500);
        } else {
          toast('这首歌现在不在「全部歌曲」里，可能音源刚被移除');
        }
      }, 120);
    }

    function addLocateBtn() {
      var act = document.querySelector('#view-list .list-actions');
      if (!act || document.getElementById('btnLocate')) return;
      var b = document.createElement('button');
      b.className = 'locate-btn';
      b.id = 'btnLocate';
      b.title = '定位到正在播放的歌曲（L）';
      b.innerHTML = ico('locate') + '<span>定位播放</span>';
      act.insertBefore(b, act.firstChild);
      b.addEventListener('click', locateNow);
    }
    addLocateBtn();

    /* 右键菜单：不另起一套，挂到 library.js 已有的 .ctx-menu 里（见 renderer 注入项） */
    function songById(id) {
      for (var i = 0; i < state.songs.length; i++) if (state.songs[i].id === id) return state.songs[i];
      return null;
    }

    async function deleteNasFile(song) {
      var ok = window.confirm(
        '确认从飞牛 NAS 上永久删除这个文件？\n\n' + song.title + (song.artist ? ' · ' + song.artist : '') +
        '\n路径：' + (song.url || '') + '\n\n删除后不可恢复，也不进回收站。'
      );
      if (!ok) return;
      toast('正在删除…', 1400);
      try {
        var r = await invoke('file_delete', { sid: song.sid, path: song.url });
        if (!r || !r.ok) { toast((r && r.message) || '删除失败', 3200); return; }
        // 物理文件没了，顺手把它从本地曲库里摘掉，避免留一条点不开的记录
        try { await window.api.libRemove(song.id); } catch (e) {}
        var rows = document.querySelectorAll('#songList .song-row');
        for (var i = 0; i < rows.length; i++) if (rows[i].dataset.id === song.id) rows[i].remove();
        var idx = state.songs.findIndex(function (x) { return x.id === song.id; });
        if (idx >= 0) state.songs.splice(idx, 1);
        var queueIdx = state.queue.findIndex(function (x) { return x.id === song.id; });
        if (queueIdx >= 0) state.queue.splice(queueIdx, 1);
        toast('已从 NAS 删除：' + song.title, 2600);
      } catch (e) {
        toast('删除出错：' + (e && e.message ? e.message : e), 3200);
      }
    }

    window.FNM = window.FNM || {};
    window.FNM.locateNow = locateNow;
    window.FNM.delNasFile = deleteNasFile;
    window.FNM.flashRow = flashRow;

    offerResume();
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();