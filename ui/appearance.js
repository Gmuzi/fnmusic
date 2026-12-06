/* ============ 视觉统一：把文字符号换成同规格线性 SVG ============
   只做“换图标”，不改任何交互逻辑；找不到对应键时保留原样。
   ============================================================ */
(function () {
  'use strict';

  var P = {
    home: '<path d="M3.8 10.8 12 3.8l8.2 7"/><path d="M6.2 9.6v9.6h11.6V9.6"/><path d="M10.2 19.2v-4.6h3.6v4.6"/>',
    all: '<path d="M8.4 6.4h11.2"/><path d="M8.4 12h11.2"/><path d="M8.4 17.6h11.2"/><circle cx="4.6" cy="6.4" r="1.15" fill="currentColor" stroke="none"/><circle cx="4.6" cy="12" r="1.15" fill="currentColor" stroke="none"/><circle cx="4.6" cy="17.6" r="1.15" fill="currentColor" stroke="none"/>',
    favorite: '<path d="M12 19.6s-6.9-3.9-6.9-8.4a3.9 3.9 0 0 1 6.9-2.5 3.9 3.9 0 0 1 6.9 2.5c0 4.5-6.9 8.4-6.9 8.4z"/>',
    recent: '<circle cx="12" cy="12" r="8.2"/><path d="M12 7.4V12l3.2 2"/>',
    podcast: '<rect x="9.3" y="3.4" width="5.4" height="9.2" rx="2.7"/><path d="M6.2 11.2a5.8 5.8 0 0 0 11.6 0"/><path d="M12 17v3.4"/><path d="M9.2 20.4h5.6"/>',
    radio: '<rect x="3.6" y="9.2" width="16.8" height="10.2" rx="2.2"/><path d="M7.6 9.2 17.4 4"/><circle cx="7.8" cy="14.2" r="1.7"/>',
    online: '<circle cx="10.6" cy="10.6" r="6.1"/><path d="M15.2 15.2 20.2 20.2"/>',
    mood: '<path d="M3.4 12.4h3.4l2.2-6.6 3 12.6 2.4-8 1.7 3.8h4.5"/>',
    cloud: '<path d="M7.6 18.6h9.2a3.9 3.9 0 0 0 .3-7.8 5.5 5.5 0 0 0-10.5-1A4.3 4.3 0 0 0 7.6 18.6z"/>',
    local: '<path d="M3.6 7.6h5.2l1.8 2.2h9.8v8.2a1.8 1.8 0 0 1-1.8 1.8H5.4a1.8 1.8 0 0 1-1.8-1.8z"/>',
    settings: '<circle cx="12" cy="12" r="3.1"/><path d="M12 3.4v2.3"/><path d="M12 18.3v2.3"/><path d="M3.4 12h2.3"/><path d="M18.3 12h2.3"/><path d="M6.1 6.1l1.6 1.6"/><path d="M16.3 16.3l1.6 1.6"/><path d="M17.9 6.1l-1.6 1.6"/><path d="M7.7 16.3l-1.6 1.6"/>',
    back: '<path d="M14.6 5.2 7.8 12l6.8 6.8"/>',
    forward: '<path d="M9.4 5.2 16.2 12l-6.8 6.8"/>',
    refresh: '<path d="M20.2 12a8.2 8.2 0 1 1-2.5-5.9"/><path d="M20.2 4.4v4.9h-4.9"/>',
    search: '<circle cx="10.8" cy="10.8" r="5.8"/><path d="M15.2 15.2 19.8 19.8"/>',
    close: '<path d="M7.2 7.2 16.8 16.8"/><path d="M16.8 7.2 7.2 16.8"/>',
    min: '<path d="M6.5 12h11"/>',
    max: '<rect x="6.6" y="6.6" width="10.8" height="10.8" rx="1.7"/>',
    note: '<path d="M9.2 18.2V6.6l8.6-1.9v10.6"/><circle cx="7.1" cy="18.2" r="2.1"/><circle cx="15.7" cy="15.3" r="2.1"/>',
    locate: '<circle cx="12" cy="12" r="7.2"/><circle cx="12" cy="12" r="2.4" fill="currentColor" stroke="none"/><path d="M12 2.6v3.2"/><path d="M12 18.2v3.2"/><path d="M2.6 12h3.2"/><path d="M18.2 12h3.2"/>',
    trash: '<path d="M4.8 7.4h14.4"/><path d="M9.4 7.4V5.2h5.2v2.2"/><path d="M6.6 7.4l.9 11.4h9l.9-11.4"/><path d="M10.4 10.8v5.6"/><path d="M13.6 10.8v5.6"/>',
    eye: '<path d="M2.6 12S6 6.4 12 6.4 21.4 12 21.4 12 18 17.6 12 17.6 2.6 12 2.6 12z"/><circle cx="12" cy="12" r="2.8"/>'
  };

  function svg(key) {
    var d = P[key];
    if (!d) return '';
    return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' + d + '</svg>';
  }

  function setIf(el, key) {
    if (el && P[key]) el.innerHTML = svg(key);
  }

  function boot() {
    // 侧栏
    Array.prototype.forEach.call(document.querySelectorAll('.side-item'), function (it) {
      var v = it.dataset && it.dataset.view;
      var ico = it.querySelector('.si-ico');
      if (v && ico) { var s = svg(v); if (s) ico.innerHTML = s; }
    });
    // 品牌标志
    var logo = document.querySelector('.brand-logo');
    if (logo) logo.innerHTML = svg('note');
    // 标题栏
    setIf(document.querySelector('#btnRefresh'), 'refresh');
    setIf(document.querySelector('#btnMin'), 'min');
    setIf(document.querySelector('#btnMax'), 'max');
    setIf(document.querySelector('#btnClose'), 'close');
    var si = document.querySelector('.search-ico');
    if (si) si.innerHTML = svg('search');
    setIf(document.querySelector('#searchClear'), 'close');
  }

  window.FNM = window.FNM || {};
  window.FNM.icons = { svg: svg };

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();

  /* 列表头部滚出后加一条分隔阴影，提示这是吸附状态 */
  function watchHead() {
    var main = document.getElementById('main');
    var head = document.querySelector('#view-list .list-head');
    if (!main || !head) { setTimeout(watchHead, 600); return; }
    main.addEventListener('scroll', function () {
      head.classList.toggle('stuck', main.scrollTop > 4 && !document.getElementById('view-list').classList.contains('hidden'));
    }, { passive: true });
  }
  watchHead();
})();
/* ============ 开发热更新：每秒读 %APPDATA%\fn-music\dev.css 并注入 ============
   改了样式只要覆盖 dev.css，界面 1 秒内生效，不用重新编译 exe。
   dev.css 不存在时什么也不做，正式版完全不受影响。
   ============================================================ */
(function () {
  'use strict';
  var T = window.__TAURI__;
  if (!T || !T.core || typeof T.core.invoke !== 'function') return;
  var last = null;
  function apply(css) {
    var el = document.getElementById('devCssStyle');
    if (!el) {
      el = document.createElement('style');
      el.id = 'devCssStyle';
      (document.head || document.documentElement).appendChild(el);
    }
    el.textContent = css;
  }
  async function tick() {
    try {
      var css = await T.core.invoke('dev_css');
      if (css && css !== last) { last = css; apply(css); }
    } catch (e) { /* 正式环境没有该能力时静默 */ }
  }
  tick();
  setInterval(tick, 1000);
})();
