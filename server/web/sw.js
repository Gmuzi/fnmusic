/* 飞牛音乐 Service Worker
   目标只有两个：让「添加到主屏幕」成立、没网时至少能打开壳。
   不做音频缓存——808 首 FLAC 动辄 30MB，缓存会瞬间把手机空间吃光。 */
const CACHE = 'fnm-shell-v1';
const SHELL = ['/', '/manifest.webmanifest', '/favicon.svg', '/icon-192.png'];

self.addEventListener('install', (e) => {
  // 逐个 add 并吞掉单个失败：某个图标暂时拿不到也不该让整个 SW 装不上
  e.waitUntil(
    caches.open(CACHE)
      .then((c) => Promise.all(SHELL.map((u) => c.add(u).catch(() => {}))))
      .then(() => self.skipWaiting())
  );
});

self.addEventListener('activate', (e) => {
  e.waitUntil(
    caches.keys().then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim())
  );
});

self.addEventListener('fetch', (e) => {
  const req = e.request;
  if (req.method !== 'GET') return;
  const u = new URL(req.url);
  // 接口、音频、封面一律走网络：这些内容必须实时，缓存了反而误导
  if (u.pathname.startsWith('/api/')) return;
  // 页面壳：网络优先，断了用缓存
  if (req.mode === 'navigate') {
    e.respondWith(
      fetch(req).then((r) => {
        const copy = r.clone();
        caches.open(CACHE).then((c) => c.put('/', copy)).catch(() => {});
        return r;
      }).catch(() => caches.match('/'))
    );
    return;
  }
  // 静态图标/manifest：缓存优先
  if (SHELL.includes(u.pathname)) {
    e.respondWith(caches.match(req).then((hit) => hit || fetch(req)));
  }
});
