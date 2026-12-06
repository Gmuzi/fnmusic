/* =========================================================================
 * 第 7 项前端：设置页「启动与托盘」面板
 * 导出 window.FNM.traySettings = { render(container), destroy(), bind(handlers) }
 * 只新增文件，不改 renderer.js / style.css
 * ========================================================================= */
(function () {
  'use strict';

  window.FNM = window.FNM || {};

  /* ---- 小工具：优先用 Marvis 暴露的 ctx，缺失时自己兜底 ---- */
  const ctx = () => window.FNM.ctx || {};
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
  function invoke(cmd, args) {
    const t = window.__TAURI__;
    if (t && t.core && typeof t.core.invoke === 'function') return t.core.invoke(cmd, args || {});
    if (window.api && window.api.invoke) return window.api.invoke(cmd, args || {});
    return Promise.reject(new Error('Tauri 未就绪'));
  }

  /* ---- 状态 ---- */
  let root = null;
  let autostartOn = false;
  let unlisten = [];
  let bound = false;
  let stateRefresh = null;   // 只重绘开关/滑块当前值，不重建面板

  /* ---- 图标（内联 SVG，无 Emoji） ---- */
  const ICON_HOTKEY = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.6" y="6.4" width="18.8" height="11.2" rx="2.4"/><path d="M6.4 10.2h.01M9.6 10.2h.01M12.8 10.2h.01M16 10.2h.01M6.4 13.6h.01M9.6 13.6h.01M16 13.6h.01"/><path d="M11.4 13.6h2.2"/></svg>';
  const ICON_TRAY = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14.4h4.2l1.6 2.4h6.4l1.6-2.4H21"/><path d="M5.4 5.2h13.2l2.4 9.2v3.4a1.6 1.6 0 0 1-1.6 1.6H4.6A1.6 1.6 0 0 1 3 17.8v-3.4z"/></svg>';
  const ICON_POWER = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.4v8.2"/><path d="M7.2 6.6a7.6 7.6 0 1 0 9.6 0"/></svg>';
  const ICON_LYRIC = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7.4h11M4 12h16M4 16.6h9"/></svg>';
  const ICON_FONT = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M5 18.4L11 5.6l6 12.8"/><path d="M7.6 13.6h7"/></svg>';
  const ICON_COLOR = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8"/><path d="M12 4a8 8 0 0 1 0 16z" fill="currentColor" stroke="none"/></svg>';
  const ICON_KARAOKE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 15.2v-3a8 8 0 0 1 16 0v3"/><rect x="3" y="14" width="3.6" height="6" rx="1.4"/><rect x="17.4" y="14" width="3.6" height="6" rx="1.4"/></svg>';
  const ICON_PIN = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M9 4.6h6l-.7 5.2 3.2 3.1H6.5l3.2-3.1z"/><path d="M12 12.9V20"/></svg>';
  const ICON_LOCK = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="4.6" y="10.4" width="14.8" height="9" rx="2.2"/><path d="M8.4 10.4V8a3.6 3.6 0 0 1 7.2 0v2.4"/></svg>';
  const ICON_UPDATE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M20.4 12a8.4 8.4 0 1 1-2.6-6"/><path d="M20.6 4.4v4.8h-4.8"/></svg>';

  /* ---- 渲染 ---- */
  function render(container) {
    if (!container) return;
    root = container;
    root.innerHTML = `
      <div class="tray-panel">
        <div class="tray-row">
          <span class="tray-ico">${ICON_TRAY}</span>
          <div class="tray-text">
            <div class="tray-name">关闭窗口时最小化到托盘</div>
            <div class="tray-desc">点右上角关闭不会退出程序，音乐继续播放，托盘图标常驻</div>
          </div>
          <button class="tray-switch on" id="traySwHide" role="switch" aria-checked="true"><i></i></button>
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_POWER}</span>
          <div class="tray-text">
            <div class="tray-name">开机自动启动</div>
            <div class="tray-desc">登录 Windows 后自动在托盘启动，不弹窗口</div>
          </div>
          <button class="tray-switch" id="traySwAuto" role="switch" aria-checked="false"><i></i></button>
        </div>

        <div class="tray-row tray-row-readonly">
          <span class="tray-ico">${ICON_HOTKEY}</span>
          <div class="tray-text">
            <div class="tray-name">全局快捷键（只读）</div>
            <div class="tray-desc">Ctrl+Alt+Space 播放 / 暂停 &nbsp;·&nbsp; Ctrl+Alt+← / → 切换上一首、下一首，任何程序前台都生效</div>
          </div>
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_LYRIC}</span>
          <div class="tray-text">
            <div class="tray-name">桌面歌词</div>
            <div class="tray-desc">独立小窗浮在桌面上，透明背景，可拖动；托盘菜单里也能开关</div>
          </div>
          <button class="tray-switch" id="dlSwOn" role="switch" aria-checked="false"><i></i></button>
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_FONT}</span>
          <div class="tray-text">
            <div class="tray-name">歌词字号</div>
            <div class="tray-desc">拖动即时生效，<b id="dlSizeVal">34</b> px</div>
          </div>
          <input type="range" id="dlSize" class="tray-range" min="20" max="56" step="1" value="34" />
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_COLOR}</span>
          <div class="tray-text">
            <div class="tray-name">歌词背景透明度</div>
            <div class="tray-desc">拖动即时生效，<b id="dlBgVal">34</b>%（0 = 完全透明只有字）</div>
          </div>
          <input type="range" id="dlBg" class="tray-range" min="0" max="100" step="2" value="34" />
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_COLOR}</span>
          <div class="tray-text">
            <div class="tray-name">跟唱高亮色</div>
            <div class="tray-desc">已唱过的字用这个颜色推进</div>
          </div>
          <input type="color" id="dlColor" class="tray-color" value="#ffffff" />
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_KARAOKE}</span>
          <div class="tray-text">
            <div class="tray-name">逐字跟唱</div>
            <div class="tray-desc">按这一句的时长把字一个个点亮；关掉则整句变色</div>
          </div>
          <button class="tray-switch on" id="dlSwKara" role="switch" aria-checked="true"><i></i></button>
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_PIN}</span>
          <div class="tray-text">
            <div class="tray-name">窗口置顶</div>
            <div class="tray-desc">始终盖在其他窗口上面，不被播放器挡住</div>
          </div>
          <button class="tray-switch on" id="dlSwTop" role="switch" aria-checked="true"><i></i></button>
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_LOCK}</span>
          <div class="tray-text">
            <div class="tray-name">锁定歌词（鼠标穿透）</div>
            <div class="tray-desc">锁定后鼠标穿透，只留歌词右上角锁图标可点，也可回这里关闭</div>
          </div>
          <button class="tray-switch" id="dlSwLock" role="switch" aria-checked="false"><i></i></button>
        </div>

        <div class="tray-row">
          <span class="tray-ico">${ICON_UPDATE}</span>
          <div class="tray-text">
            <div class="tray-name">检查更新</div>
            <div class="tray-desc" id="upDesc">当前版本 <b id="upVer">…</b></div>
            <input class="tray-input" id="upUrl" placeholder="更新源地址（latest.json 的 https 链接）" />
          </div>
          <button class="tray-btn" id="upBtn">检查</button>
        </div>
      </div>`;

    const swHide = root.querySelector('#traySwHide');
    const swAuto = root.querySelector('#traySwAuto');

    // 关闭即最小化：开关状态存后端配置（cfg.ui.trayHideOnClose），Rust 关闭窗口时直接读
    let hideOn = true;
    swHide.addEventListener('click', async () => {
      const next = !hideOn;
      swHide.classList.add('busy');
      try {
        const r = await invoke('tray_set_close_behavior', { enable: next });
        if (r && r.ok) {
          hideOn = next;
          paintSwitch(swHide, next);
          toast(r.message || '设置已保存');
        } else {
          toast((r && r.message) || '设置失败');
        }
      } catch (e) {
        toast('设置失败：' + (e.message || e));
      } finally {
        swHide.classList.remove('busy');
      }
    });
    invoke('tray_get_close_behavior')
      .then((v) => { hideOn = v !== false; paintSwitch(swHide, hideOn); })
      .catch(() => { paintSwitch(swHide, hideOn); });

    swAuto.addEventListener('click', async () => {
      const next = !autostartOn;
      swAuto.classList.add('busy');
      try {
        const r = await invoke('tray_set_autostart', { enable: next });
        if (r && r.ok) {
          autostartOn = next;
          paintSwitch(swAuto, next);
          toast(r.message || '设置已保存');
        } else {
          toast((r && r.message) || '设置失败');
        }
      } catch (e) {
        toast('设置失败：' + (e.message || e));
      } finally {
        swAuto.classList.remove('busy');
      }
    });

    // 读一次真实状态
    invoke('tray_get_autostart')
      .then((v) => { autostartOn = !!v; paintSwitch(swAuto, autostartOn); })
      .catch(() => {});

    /* ---------- 桌面歌词 ---------- */
    const swOn = root.querySelector('#dlSwOn');
    const swKara = root.querySelector('#dlSwKara');
    const swTop = root.querySelector('#dlSwTop');
    const swLock = root.querySelector('#dlSwLock');
    const rng = root.querySelector('#dlSize');
    const valEl = root.querySelector('#dlSizeVal');
    const bgRng = root.querySelector('#dlBg');
    const bgValEl = root.querySelector('#dlBgVal');
    const colorEl = root.querySelector('#dlColor');
    let dlOn = false;
    let sizeTimer = null;
    let bgTimer = null;
    let colorTimer = null;

    const dlPatch = (patch) => invoke('dlyric_set', { patch }).catch(() => null);
    const dlRefresh = async () => {
      try {
        const c = await invoke('dlyric_cfg');
        if (!c) return;
        dlOn = !!c.on;
        paintSwitch(swOn, dlOn);
        paintSwitch(swKara, c.karaoke !== false);
        paintSwitch(swTop, c.top !== false);
        paintSwitch(swLock, !!c.lock);
        const size = Number(c.fontSize) || 34;
        rng.value = String(size);
        valEl.textContent = String(size);
        const bg = Math.round((c.bgAlpha == null ? 0.34 : Number(c.bgAlpha)) * 100);
        bgRng.value = String(bg);
        bgValEl.textContent = String(bg);
        if (c.highlight) colorEl.value = c.highlight;
      } catch (e) { /* 忽略 */ }
    };
    dlRefresh();
    // 主窗口收到「歌词小窗那边改了设置」时，用这个只更新状态、不重建 DOM
    stateRefresh = dlRefresh;

    swOn.addEventListener('click', async () => {
      swOn.classList.add('busy');
      try {
        const r = await invoke('dlyric_toggle');
        if (r && r.ok) {
          dlOn = !!r.on;
          paintSwitch(swOn, dlOn);
          toast(dlOn ? '桌面歌词已打开，拖动可换位置' : '桌面歌词已关闭');
        } else {
          toast((r && r.message) || '打开失败');
        }
      } catch (e) {
        toast('打开失败：' + (e.message || e));
      } finally {
        swOn.classList.remove('busy');
      }
    });

    swKara.addEventListener('click', () => {
      const next = !swKara.classList.contains('on');
      paintSwitch(swKara, next);
      dlPatch({ karaoke: next });
    });

    swTop.addEventListener('click', () => {
      const next = !swTop.classList.contains('on');
      paintSwitch(swTop, next);
      dlPatch({ top: next });
      toast(next ? '歌词窗口已置顶' : '已取消置顶');
    });

    swLock.addEventListener('click', () => {
      const next = !swLock.classList.contains('on');
      paintSwitch(swLock, next);
      dlPatch({ lock: next });
      toast(next ? '已锁定，歌词窗鼠标穿透（右上角锁图标可解锁）' : '已解锁，可以拖动歌词窗');
    });

    rng.addEventListener('input', () => {
      const v = Number(rng.value) || 34;
      valEl.textContent = String(v);
      clearTimeout(sizeTimer);
      sizeTimer = setTimeout(() => dlPatch({ fontSize: v }), 120);
    });

    bgRng.addEventListener('input', () => {
      const v = Number(bgRng.value);
      bgValEl.textContent = String(v);
      clearTimeout(bgTimer);
      bgTimer = setTimeout(() => dlPatch({ bgAlpha: v / 100 }), 100);
    });

    colorEl.addEventListener('input', () => {
      // 以前这里复用 sizeTimer，会把还没发出的字号写入一并发掉，
      // 于是「刚拖字号、紧接着挑颜色」时字号永远存不上
      clearTimeout(colorTimer);
      colorTimer = setTimeout(() => dlPatch({ highlight: colorEl.value }), 120);
    });

    /* ---------- 检查更新 ---------- */
    const upBtn = root.querySelector('#upBtn');
    const upDesc = root.querySelector('#upDesc');
    const upVer = root.querySelector('#upVer');
    const upUrl = root.querySelector('#upUrl');

    const verNum = (s) => String(s || '').replace(/^v/i, '').split(/[.\-+]/).map((x) => parseInt(x, 10) || 0);
    const verGt = (a, b) => {
      const x = verNum(a);
      const y = verNum(b);
      for (let i = 0; i < Math.max(x.length, y.length); i++) {
        const m = x[i] || 0;
        const n = y[i] || 0;
        if (m > n) return true;
        if (m < n) return false;
      }
      return false;
    };

    invoke('app_version').then((v) => { if (upVer && v) upVer.textContent = 'v' + v; }).catch(() => {});

    // 读一次已保存的更新源地址
    invoke('cfg_get')
      .then((cfg) => {
        const u = cfg && cfg.ui && cfg.ui.updateUrl ? String(cfg.ui.updateUrl) : '';
        if (u && upUrl) upUrl.value = u;
      })
      .catch(() => {});

    upUrl.addEventListener('change', async () => {
      const url = upUrl.value.trim();
      try {
        const cfg = (await invoke('cfg_get')) || {};
        cfg.ui = cfg.ui || {};
        cfg.ui.updateUrl = url;
        await invoke('cfg_save', { payload: cfg });
        toast(url ? '更新源已保存' : '已清空更新源');
      } catch (e) {
        toast('保存失败：' + (e.message || e));
      }
    });

    let checking = false;
    upBtn.addEventListener('click', async () => {
      if (checking) return;
      const url = upUrl.value.trim();
      if (!url) {
        toast('先在上面填一个更新源地址（latest.json）');
        return;
      }
      checking = true;
      upBtn.classList.add('busy');
      upBtn.textContent = '检查中';
      try {
        const cur = await invoke('app_version');
        const r = await invoke('http_fetch', { url: url, method: 'GET' });
        if (!r || !r.ok) {
          upDesc.innerHTML = '连不上更新源：' + escapeHtml((r && r.message) || '未知错误');
          return;
        }
        let man = null;
        try {
          man = JSON.parse(r.body || r.text || '');
        } catch (e) {
          upDesc.innerHTML = '更新源返回的不是有效 JSON';
          return;
        }
        const latest = man.version || (man.latest && man.latest.version) || '';
        const link =
          man.url ||
          (man.platforms && (man.platforms['windows-x86_64'] || {}).url) ||
          man.downloadUrl ||
          '';
        if (!latest) {
          upDesc.innerHTML = '更新源里没有 version 字段';
          return;
        }
        if (verGt(latest, cur)) {
          upDesc.innerHTML = '发现新版本 <b>v' + escapeHtml(latest) + '</b>（当前 v' + escapeHtml(cur) + '）';
          if (link) {
            const open = await invoke('open_url', { url: link });
            if (!open || !open.ok) toast('打开下载页失败');
          } else {
            toast('有新版但没有下载链接');
          }
        } else {
          upDesc.innerHTML = '已是最新版本 <b>v' + escapeHtml(cur) + '</b>';
        }
      } catch (e) {
        upDesc.innerHTML = '检查失败：' + escapeHtml(e.message || String(e));
      } finally {
        checking = false;
        upBtn.classList.remove('busy');
        upBtn.textContent = '检查';
      }
    });
  }

  function paintSwitch(el, on) {
    if (!el) return;
    el.classList.toggle('on', !!on);
    el.setAttribute('aria-checked', on ? 'true' : 'false');
  }

  /* ---- 托盘 / 热键事件转播放动作 ---- */
  /// handlers = { toggle(), next(), prev() }
  function bind(handlers) {
    if (bound) return;
    bound = true;
    const T = window.__TAURI__;
    if (!T || !T.event || !T.event.listen) return;
    const h = handlers || {};
    const onAction = (act) => {
      try {
        if (act === 'play-pause' && typeof h.toggle === 'function') h.toggle();
        else if (act === 'next' && typeof h.next === 'function') h.next();
        else if (act === 'prev' && typeof h.prev === 'function') h.prev();
      } catch (e) { /* 忽略播放异常 */ }
    };
    T.event.listen('tray-action', (e) => onAction(e.payload)).then((fn) => unlisten.push(fn));
    T.event.listen('global-hotkey', (e) => onAction(e.payload)).then((fn) => unlisten.push(fn));
  }

  /* ---- 销毁 ---- */
  function destroy() {
    unlisten.forEach((fn) => { try { fn(); } catch (e) {} });
    unlisten = [];
    if (root) root.innerHTML = '';
    root = null;
    bound = false;
  }

  window.FNM.traySettings = {
    render: render,
    destroy: destroy,
    bind: bind,
    refreshState: () => { if (stateRefresh) { try { stateRefresh(); } catch (e) {} } },
  };
})();