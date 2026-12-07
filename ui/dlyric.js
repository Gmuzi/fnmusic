/* 桌面歌词窗口逻辑：只负责显示，不碰播放链路 */
(function () {
  'use strict';

  const T = window.__TAURI__;
  const invoke = (cmd, args) => {
    if (!T || !T.core) return Promise.resolve(null);
    return T.core.invoke(cmd, args || {}).catch(() => null);
  };

  const wrap = document.getElementById('dlWrap');
  const elCur = document.getElementById('dlCur');
  const elNext = document.getElementById('dlNext');
  const elMeta = document.getElementById('dlMeta');
  const btnPin = document.getElementById('dlPin');
  const btnLock = document.getElementById('dlLock');
  const btnClose = document.getElementById('dlClose');

  let cfg = { fontSize: 34, color: '#ffffff', highlight: '#ffffff', karaoke: true, top: true, lock: false, alpha: 1, bgAlpha: 0.34 };
  let lines = [];
  let meta = { title: '', artist: '' };
  let posBase = 0;
  let posAt = performance.now();
  let playing = false;

  let curIdx = -2;
  let charNodes = [];
  let charWeights = [];
  let charGeo = [];   // 每个字的 [左边界, 右边界]（像素），扫光按真实字宽走
  let charTotal = 1;
  let lastOn = -1;
  let elBase = null;
  let elLit = null;
  let lineWidth = 0;
  let sweepMaskW = 0;   // 本行遮罩图片宽度 = 行宽 + 柔边
  let sweepX = -1;      // 上一帧光边位置（亚像素抖动就不重绘了）

  /* ---------- 配置 ---------- */
  function applyCfg(c) {
    if (!c) return;
    cfg = Object.assign(cfg, c);
    document.documentElement.style.setProperty('--dl-size', (cfg.fontSize || 34) + 'px');
    document.documentElement.style.setProperty('--dl-color', cfg.color || '#ffffff');
    document.documentElement.style.setProperty('--dl-hi', cfg.highlight || '#ffffff');
    document.documentElement.style.setProperty('--dl-alpha', String(cfg.alpha == null ? 0.92 : cfg.alpha));
    document.documentElement.style.setProperty('--dl-bg', String(cfg.bgAlpha == null ? 0.34 : cfg.bgAlpha));
    btnPin.classList.toggle('off', !cfg.top);
    btnLock.classList.toggle('off', !cfg.lock);
    document.body.classList.toggle('locked', !!cfg.lock);
    wrap.classList.toggle('locked', !!cfg.lock);
    btnLock.title = cfg.lock
      ? '解锁（当前整窗鼠标穿透，右上角这枚按钮仍可点）'
      : '锁定位置与鼠标穿透（锁定后点到的是下层窗口）';
    btnLock.innerHTML = cfg.lock
      ? '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="4.6" y="10.4" width="14.8" height="9" rx="2.2"/><path d="M8.4 10.4V8a3.6 3.6 0 0 1 7.2 0v2.4"/><path d="M12 16.2v1.6"/></svg>'
      : '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="4.6" y="10.4" width="14.8" height="9" rx="2.2"/><path d="M8.4 10.4V8a3.6 3.6 0 0 1 6.8-1.5"/></svg>';
    curIdx = -2; // 强制重绘（字号变了要重新分配字符宽度）
  }

  /* ---------- 时间轴 ---------- */
  // 光边相对「正在唱的那个字」再往前多带的字数（0.5 = 停在字中央）
  // 可用 __setLead(值) 在运行时微调，改完立即生效、不用重编译
  let LEAD_CHARS = 0.6;
  try { window.__setLead = (v) => { LEAD_CHARS = Number(v) || 0; }; } catch (e) {}

  function nowPos() {
    return posBase + (playing ? (performance.now() - posAt) / 1000 : 0);
  }

  function lineIndexAt(p) {
    let idx = -1;
    for (let i = 0; i < lines.length; i++) {
      const t = lines[i].t;
      if (t == null) continue;
      if (t <= p + 0.12) idx = i;
      else break;
    }
    return idx;
  }

  /* ---------- 渲染 ---------- */
  function renderMeta() {
    const s = [meta.artist, meta.title].filter(Boolean).join(' · ');
    elMeta.textContent = s;
  }

  function clearLine(tip) {
    elCur.classList.remove('solid');
    elCur.innerHTML = '<span class="dl-empty">' + (tip || '') + '</span>';
    charNodes = [];
    charWeights = [];
    charGeo = [];
    elBase = null;
    elLit = null;
    lineWidth = 0;
    sweepMaskW = 0;
    sweepX = -1;
  }

  /* 逐字扫光：同一行文字叠两层，底层压暗、上层亮（柔光），
     上层用一条软边遮罩从左往右揭开，前沿渐隐 —— 就是"光扫过去"的效果。
     比整字跳变细腻，也不会因为按字数均分而越唱越偏。 */
  function makeLayer(text, cls) {
    const d = document.createElement('div');
    d.className = 'dl-layer ' + cls;
    for (let i = 0; i < text.length; i++) {
      const sp = document.createElement('span');
      sp.className = 'ch';
      sp.textContent = text[i];
      d.appendChild(sp);
    }
    return d;
  }

  function buildLine(text) {
    elCur.innerHTML = '';
    charNodes = [];
    charWeights = [];
    charGeo = [];
    elBase = null;
    elLit = null;
    sweepMaskW = 0;
    sweepX = -1;
    const base = makeLayer(text, 'dl-base');
    const lit = makeLayer(text, 'dl-lit');
    // 两层一次性塞进文档：中间不留「空行」那一帧
    const frag = document.createDocumentFragment();
    frag.appendChild(base);
    frag.appendChild(lit);
    elCur.appendChild(frag);
    elBase = base;
    elLit = lit;
    charNodes = Array.prototype.slice.call(lit.children);
    lastOn = -1;
    fitFont();
    measureLine();
    prepareSweep();
  }

  // 量出这一行的实际文字宽度和每个字的左右边界，扫光按像素推进才跟得上唱的速度
  function measureLine() {
    lineWidth = 0;
    charGeo = [];
    if (elBase) lineWidth = elBase.scrollWidth || elBase.offsetWidth || 0;
    if (!lineWidth && elLit) lineWidth = elLit.scrollWidth || 0;
    if (!elBase) return;
    const kids = elBase.children;
    for (let i = 0; i < kids.length; i++) {
      const c = kids[i];
      charGeo.push([c.offsetLeft, c.offsetLeft + c.offsetWidth]);
    }
  }

  // 第 fi 个字（浮点，0.5 = 第二个字正中间）对应的像素位置
  function posAtChar(fi) {
    const n = charGeo.length;
    if (!n) return Math.max(0, Math.min(lineWidth || 0, fi * 20));
    if (fi <= 0) return 0;
    if (fi >= n) return lineWidth || charGeo[n - 1][1];
    const i = Math.floor(fi);
    const sub = fi - i;
    const g = charGeo[i] || [0, lineWidth || 0];
    return g[0] + (g[1] - g[0]) * sub;
  }

  /* 扫光：亮层用一条「软边遮罩」从左往右揭开，前沿是渐隐的，
     不是硬切的直边 —— 字是一个接一个被"点亮"，边缘没有锯齿和方块。

     关键改动：遮罩图片每行只生成一次（尺寸 = 行宽 + 柔边，右侧渐隐），
     之后每帧只平移 mask-position。以前是每帧拼一个新的 linear-gradient 字符串
     写进 mask-image，Chromium 每次都把整层文字重新栅格化 + 重建遮罩纹理，
     在透明分层窗口上就表现为扫光途中偶发闪白、以及掉帧卡一下。 */
  function prepareSweep() {
    if (!elLit) return;
    const W = lineWidth || 0;
    sweepMaskW = 0;
    sweepX = -1;
    if (!(W > 4)) return;
    const fade = Math.max(16, (Number(cfg.fontSize) || 34) * 0.85);
    const L = W + fade;
    sweepMaskW = L;
    const g = 'linear-gradient(to right, #000 0px, #000 ' + W.toFixed(1) +
      'px, rgba(0,0,0,0) ' + L.toFixed(1) + 'px)';
    const st = elLit.style;
    st.webkitMaskImage = g;
    st.maskImage = g;
    st.webkitMaskSize = L.toFixed(1) + 'px 100%';
    st.maskSize = L.toFixed(1) + 'px 100%';
    st.webkitMaskRepeat = 'no-repeat';
    st.maskRepeat = 'no-repeat';
    st.webkitMaskPosition = (-L).toFixed(1) + 'px 0px';
    st.maskPosition = (-L).toFixed(1) + 'px 0px';
  }

  function paintSweep(px) {
    if (!elLit) return;
    if (!sweepMaskW) { prepareSweep(); if (!sweepMaskW) return; }
    const W = lineWidth || 0;
    const x = Math.max(0, Math.min(W, px));
    // 亚像素抖动不重绘：一帧内光边移动不到 0.4px 时重绘没有视觉收益，只是白烧 GPU
    if (Math.abs(x - sweepX) < 0.4) return;
    sweepX = x;
    const pos = (x - sweepMaskW).toFixed(1) + 'px 0px';
    elLit.style.webkitMaskPosition = pos;
    elLit.style.maskPosition = pos;
  }

  // 长句自动缩小字号，避免整行被省略号吃掉
  // 以前是 base-2 / -4 / -6 … 一路试到合适，长句要 30~40 次「写字号→量宽度」，
  // 每一步都强制一次重排，换行那一帧必然卡；现在先按宽度比例估出结果，最多再退两级校准。
  function fitFont() {
    const base = Number(cfg.fontSize) || 34;
    const floor = Math.max(14, Math.round(base * 0.55));
    const setSize = (v) => { elCur.style.fontSize = v + 'px'; }; // 两层继承父级字号，只写一处
    setSize(base);
    const avail = elCur.clientWidth;
    if (!avail || !elBase) return;
    const w0 = elBase.scrollWidth;
    if (w0 <= avail) return;
    let size = Math.max(floor, Math.floor((base * avail) / w0 / 2) * 2 - 2);
    setSize(size);
    let guard = 0;
    while (elBase.scrollWidth > avail && size > floor && guard < 4) {
      size -= 2;
      setSize(size);
      guard++;
    }
    if (elBase.scrollWidth > avail && size > floor) setSize(floor);
  }

  function paintProgress(p) {
    if (!lines.length) return;
    const cur = lines[curIdx];
    if (!cur) return;
    if (!cfg.karaoke) {
      elCur.classList.add('solid');
      paintSweep(lineWidth || 0);
      return;
    }
    elCur.classList.remove('solid');
    if (!charNodes.length) return;
    let nextT = null;
    for (let i = curIdx + 1; i < lines.length; i++) {
      if (lines[i].t != null) { nextT = lines[i].t; break; }
    }
    let dur = nextT != null ? nextT - cur.t : 4.0;
    if (!(dur > 0.6)) dur = 0.6;
    if (dur > 12) dur = 12;
    let frac = (p - cur.t) / dur;
    if (frac < 0) frac = 0;
    if (frac > 1) frac = 1;
    // 按字对齐推进：LRC 的时间戳标的是这句"开口"的时刻，光边如果正好压在
    // 第 i 个字的左沿，看起来就总是少唱一个字。所以整体往前带 LEAD_CHARS 个字。
    const n = charGeo.length || charNodes.length;
    const fi = frac * n + LEAD_CHARS;
    paintSweep(posAtChar(fi));
  }

  let lastFrameAt = 0;
  let lastGapNote = 0;

  function tick() {
    // 掉帧看门狗：单帧超过 80ms 记一条日志（3 秒最多一条）。
    // 下次再反馈"卡"，看日志就知道是渲染掉帧，还是位置同步在跳。
    const fnow = performance.now();
    if (lastFrameAt) {
      const gap = fnow - lastFrameAt;
      if (gap > 80 && fnow - lastGapNote > 3000) {
        lastGapNote = fnow;
        invoke('js_note', { msg: 'DLYRIC gap=' + gap.toFixed(0) + 'ms line=' + curIdx });
      }
    }
    lastFrameAt = fnow;

    const p = nowPos();
    if (!lines.length || document.hidden) {
      requestAnimationFrame(tick);
      return;
    }
    const idx = lineIndexAt(p);
    if (idx !== curIdx) {
      curIdx = idx;
      if (idx < 0) {
        clearLine(meta.title || '等待歌词…');
      } else {
        const ln = lines[idx] || { text: '' };
        buildLine(ln.text || '♪');
        paintProgress(p);
      }
      // 下一行
      let n = null;
      for (let i = idx + 1; i < lines.length; i++) {
        if (lines[i].t != null && lines[i].text) { n = lines[i]; break; }
      }
      if (idx < 0 && lines.length) {
        n = lines.find((x) => x.t != null && x.text) || null;
      }
      elNext.textContent = n ? n.text : '';
    } else {
      paintProgress(p);
    }
    requestAnimationFrame(tick);
  }

  /* ---------- 主通道：轮询快照 ----------
   * 事件通道（Tauri emit_to）在这个第二窗口上一直不生效，界面永远停在初始文案。
   * 所以改成主动拉：每 200ms 向 Rust 要一次「歌曲/歌词 + 进度 + 配置」快照。 */
  let lastSongRaw = '';
  let lastCfgRaw = '';
  let fetchBusy = false;

  // 「词：」「曲：」「编曲：」这类版权头不属于歌词正文，桌面歌词上显示它们很怪
  const CREDIT_RE = /^\s*(作词|作曲|编曲|词|曲|制作人|出品|监制|发行|混音|录音|母带|和声|吉他|贝斯|鼓|键盘|弦乐|OP|SP|ISRC|LRC)\s*[:：]/i;
  function stripCredits(arr) {
    if (!arr.length) return arr;
    const kept = arr.filter((x) => !CREDIT_RE.test(String(x.text || '')));
    // 全被过滤掉就不过滤，宁可显示也别空白
    return kept.length ? kept : arr;
  }

  // 很多 LRC 第一行就是「歌名 - 歌手」，桌面歌词上大字再唱一遍歌名很怪，直接去掉
  function dropTitleLine(arr, title, artist) {
    if (!arr.length || !title) return arr;
    const norm = (s) => String(s || '').replace(/[\s\-—–_·・|/]/g, '').toLowerCase();
    const t = norm(title);
    const a = norm(artist);
    const head = arr[0];
    // 去掉括号里的补充信息（如 (Roger Yang)、(Live)），不然「歌名 - 歌手 (英文名)」判定不出来
    const h = norm(head.text).replace(/[\(（\[【].*?[\)）\]】]/g, '');
    if (!t || !h) return arr;
    // 正文一模一样就是歌名：前 30 秒内都当标题行（不同歌词源把标题标在 0s 或 10s 之后）
    if (h === t && (head.t == null || head.t < 30)) return arr.slice(1);
    const looksTitle = h === t || (!!a && h === t + a) || (!!a && h === a + t)
      || (h.indexOf(t) === 0 && h.length <= t.length + a.length + 4);
    if (looksTitle && (head.t == null || head.t < 8)) return arr.slice(1);
    return arr;
  }

  function applySongPayload(d) {
    if (!d) return;
    lines = Array.isArray(d.lines) ? stripCredits(d.lines.filter((x) => x && x.text)) : [];
    meta = { title: d.title || '', artist: d.artist || '' };
    lines = dropTitleLine(lines, meta.title, meta.artist);
    renderMeta();
    curIdx = -2;
    if (!lines.length) clearLine(meta.title ? '暂无歌词' : '桌面歌词已就绪，播放一首歌试试');
  }

  // 同步校正：后端每 150ms 报一次真实位置。
  // 以前是「落后 0.04s 立刻追平、超前 0.15s 拉回」，快照本身有几十毫秒的采集延迟，
  // 于是每来一帧快照光边就往前/往后硬蹭一下 —— 看着就是扫光偶尔抖一下、闪一下。
  // 现在：只有真跑偏（>0.4s，跳转/换歌/跟随端接管）才硬对齐，小偏差每帧吃掉 35%，平滑收敛。
  function syncPos(rawPos, isPlaying, live) {
    const p = Number(rawPos) || 0;
    const now = performance.now();
    const est = posBase + (playing ? (now - posAt) / 1000 : 0);
    const err = p - est;
    if (!isPlaying) {
      posBase = p;
    } else if (err > 0.4 || err < -0.4) {
      posBase = p;
    } else if (Math.abs(err) > 0.05) {
      posBase = est + err * 0.35;
    } else {
      posBase = est;
    }
    posAt = now;
    playing = !!isPlaying;
  }

  async function poll() {
    if (fetchBusy) return;
    fetchBusy = true;
    try {
      const s = await invoke('dlyric_fetch');
      if (s) {
        if (s.song) {
          const raw = JSON.stringify(s.song);
          if (raw !== lastSongRaw) { lastSongRaw = raw; applySongPayload(s.song); }
        }
        if (s.tick) syncPos(s.tick.pos, s.tick.playing, s.tick.live);
        if (s.cfg) {
          const craw = JSON.stringify(s.cfg);
          if (craw !== lastCfgRaw) { lastCfgRaw = craw; applyCfg(s.cfg); }
        }
      }
    } catch (e) {
      /* 主窗口关掉时会失败，忽略 */
    } finally {
      fetchBusy = false;
    }
  }
  setInterval(poll, 150);

  /* ---------- 事件 ---------- */
  function listen(name, fn) {
    if (!T || !T.event) return;
    T.event.listen(name, (e) => fn(e && e.payload));
  }

  listen('dlyric-song', (d) => {
    if (!d) return;
    lastSongRaw = JSON.stringify(d);
    applySongPayload(d);
  });

  listen('dlyric-tick', (d) => {
    if (!d) return;
    syncPos(d.pos, d.playing, d.live);
  });

  listen('dlyric-cfg', (d) => applyCfg(d));

  btnPin.addEventListener('click', () => {
    cfg.top = !cfg.top;
    invoke('dlyric_set', { patch: { top: cfg.top } });
    btnPin.classList.toggle('off', !cfg.top);
  });

  btnLock.addEventListener('click', () => {
    if (!cfg.lock) {
      // 立即切穿透；只留右上角这枚按钮可点（Rust 热区放行）
      cfg.lock = true;
      applyCfg({ lock: true });
      invoke('dlyric_set', { patch: { lock: true } });
    } else {
      cfg.lock = false;
      applyCfg({ lock: false });
      invoke('dlyric_set', { patch: { lock: false } });
    }
  });

  btnClose.addEventListener('click', () => {
    invoke('dlyric_close');
  });

  /* ---------- 拖动 ----------
   * 主路径：交给 Windows 原生拖动（Rust 里 start_dragging），窗口由系统直接搬，
   *   不经 JS、不经 IPC，鼠标甩多远都跟手，也不用逐帧 set_position。
   * 兜底：原生拖动万一不可用，退回老办法——鼠标位移报给 Rust，一帧最多一次。
   */
  const elGrip = document.getElementById('dlGrip');
  if (wrap) {
    let dragging = false;
    let legacy = false;
    let sx = 0;
    let sy = 0;
    let raf = 0;
    let pendingDx = 0;
    let pendingDy = 0;

    const endDrag = () => {
      if (!dragging) return;
      dragging = false;
      legacy = false;
      wrap.classList.remove('dragging');
      invoke('dlyric_drag_end');
    };

    // 整个歌词面板都能拖，只有按钮自己响应点击
    wrap.addEventListener('pointerdown', (e) => {
      if (cfg.lock) return;
      if (e.button !== 0) return;
      if (e.target && e.target.closest && e.target.closest('.dl-tools')) return;
      e.preventDefault();
      dragging = true;
      legacy = false;
      wrap.classList.add('dragging');
      // 原生拖动优先；失败再自己算坐标。
      // Windows 下 start_dragging 会一直占着直到松手，所以它的 Promise 是在
      // 拖动结束后才回来的——正好用来收尾（去掉 dragging 类、落盘位置）。
      invoke('dlyric_drag_native')
        .then((ok) => {
          if (ok) { window.__dlDragMode = 'native'; endDrag(); return; }
          if (!dragging) return;
          window.__dlDragMode = 'legacy';
          legacy = true;
          sx = e.screenX;
          sy = e.screenY;
          try { wrap.setPointerCapture(e.pointerId); } catch (err) { /* ignore */ }
          invoke('dlyric_drag_begin');
        })
        .catch(() => {
          if (!dragging) return;
          window.__dlDragMode = 'legacy';
          legacy = true;
          sx = e.screenX;
          sy = e.screenY;
          invoke('dlyric_drag_begin');
        });
    });

    wrap.addEventListener('pointermove', (e) => {
      if (!dragging || !legacy) return;
      pendingDx = e.screenX - sx;
      pendingDy = e.screenY - sy;
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        if (legacy) invoke('dlyric_drag_to', { dx: pendingDx, dy: pendingDy });
      });
    });

    wrap.addEventListener('pointerup', endDrag);
    wrap.addEventListener('pointercancel', endDrag);
    wrap.addEventListener('lostpointercapture', endDrag);
    window.addEventListener('mouseup', endDrag);
    window.addEventListener('blur', endDrag);
    if (elGrip) elGrip.addEventListener('dblclick', (e) => e.preventDefault());
  }

  /* ---------- 启动 ---------- */
  invoke('dlyric_cfg').then((c) => applyCfg(c));
  renderMeta();
  requestAnimationFrame(tick);
})();
