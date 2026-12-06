/* ==========================================================================
   device.js — 设备形态判断（桌面 / 手机）
   目的：手机端（尤其 iOS）不显示窗口按钮、桌面歌词、托盘自启等桌面专有入口，
        并修正 iOS 100vh / 双击缩放 / 长按选择等 WebView 行为。
   ========================================================================== */
(function () {
  'use strict';

  var ua = navigator.userAgent || '';
  var isIOS = /iPhone|iPad|iPod/i.test(ua) ||
    (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
  var isAndroid = /Android/i.test(ua);
  var coarse = window.matchMedia && window.matchMedia('(pointer: coarse)').matches;
  var narrow = Math.min(window.innerWidth, window.innerHeight) <= 760;
  var isMobile = isIOS || isAndroid || (coarse && narrow);

  var root = document.documentElement;
  if (isMobile) root.classList.add('is-mobile');
  if (isIOS) root.classList.add('is-ios');

  window.FNM = window.FNM || {};
  window.FNM.device = { mobile: isMobile, ios: isIOS, android: isAndroid };

  // iOS 的 100vh 包含地址栏，用实际高度兜住
  var setVH = function () {
    root.style.setProperty('--vh', (window.innerHeight * 0.01) + 'px');
  };
  setVH();
  window.addEventListener('resize', setVH);
  window.addEventListener('orientationchange', function () { setTimeout(setVH, 120); });

  if (!isMobile) return;

  // 双击缩放、长按选中、右键菜单，在触屏上都是干扰
  document.addEventListener('dblclick', function (e) { e.preventDefault(); }, { passive: false });
  document.addEventListener('contextmenu', function (e) {
    // 输入框保留原生菜单（粘贴/全选）
    var t = e.target;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA')) return;
    e.preventDefault();
  });
  document.addEventListener('gesturestart', function (e) { e.preventDefault(); });

  // 隐藏桌面专有设置块：托盘/自启、桌面歌词
  var hideDesktopBlocks = function () {
    var tray = document.getElementById('trayPanel');
    if (tray) {
      var blk = tray.closest('.setting-block');
      if (blk) blk.style.display = 'none';
    }
    var dl = document.getElementById('btnDlyric');
    if (dl) dl.style.display = 'none';
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', hideDesktopBlocks);
  } else {
    hideDesktopBlocks();
  }

  // 触屏点击后主动失焦，避免键盘挡住底栏
  document.addEventListener('click', function (e) {
    var t = e.target;
    if (t && t.tagName === 'INPUT' && t.type !== 'text' && t.type !== 'password') t.blur();
  }, true);
})();
