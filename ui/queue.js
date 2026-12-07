/* 播放队列抽屉（播放条右侧「≡」按钮）
 * ------------------------------------------------------------------
 * 「下一首」只有一份真相源：renderer 里的 pickNextIdx()。
 * 它和无缝接歌的预载用的是同一个缓存（pickFor/pickTag），
 * 所以这里显示的那首，就是后端已经缓好的那首，不会说的和放的不一样。
 *
 * 随机模式下再往后还没摇出来，所以只显示「下一首」一行 + 一句说明，
 * 不铺假列表。顺序模式下铺当前之后最多 30 首，冷却期内的会被运行时跳过。
 */
(function () {
  const FNM = (window.FNM = window.FNM || {});
  const CAP = 30;
  const MODE_NAME = { 'loop-list': '列表循环', 'loop-one': '单曲循环', shuffle: '随机' };

  let opened = false;
  let timer = null;
  let lastSig = '';

  function ctx() { return window.FNM.ctx || {}; }
  function st() { const c = ctx(); return c.state || {}; }
  function q(sel) { return document.querySelector(sel); }

  function el(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }

  function dur(song) {
    const d = Number(song && (song.dur || song.duration));
    if (!isFinite(d) || d <= 0) return '';
    const c = ctx();
    if (c.fmtTime) { try { return c.fmtTime(d); } catch (e) { /* ignore */ } }
    return '';
  }

  function signature(info) {
    const list = info.list || [];
    const cur = list[info.idx] ? list[info.idx].id : '';
    const nxt = info.next >= 0 && list[info.next] ? list[info.next].id : '';
    const head = list.length ? list[0].id : '';
    return [info.idx, list.length, info.mode, cur, nxt, head, info.gapless ? 1 : 0, info.gaplessMode || '', info.following ? 1 : 0].join('|');
  }

  function row(song, index, kind) {
    const r = el('div', 'qp-row' + (kind === 'playing' ? ' on' : ''));
    const tag = el('div', 'qp-tag');
    if (kind === 'playing') tag.textContent = '正在播';
    else if (kind === 'next') tag.textContent = '下一首';
    else tag.textContent = String(index + 1);
    if (kind === 'next') tag.classList.add('is-next');

    const main = el('div', 'qp-main');
    main.appendChild(el('div', 'qp-title', song.title || song.fileName || '未知歌曲'));
    const sub = [song.artist || '', dur(song)].filter(Boolean).join(' · ');
    main.appendChild(el('div', 'qp-sub', sub || '—'));
    r.append(tag, main);

    if (kind !== 'playing') {
      const del = el('button', 'qp-del', '✕');
      del.type = 'button';
      del.title = '从队列移除';
      del.addEventListener('click', (e) => {
        e.stopPropagation();
        const c = ctx();
        const res = c.queueRemoveAt ? c.queueRemoveAt(index) : null;
        if (res && res.ok) render(true);
        else if (res && res.message && c.toast) c.toast(res.message);
      });
      r.appendChild(del);
      r.addEventListener('click', () => {
        const c = ctx();
        if (c.playAt) c.playAt(index, (c.state && c.state.queue) || []);
        render(true);
      });
    }
    return r;
  }

  function render(force) {
    const panel = q('#queuePanel');
    if (!panel || !opened) return;
    const c = ctx();
    if (!c.queueState) return;
    const info = c.queueState();
    const list = info.list || [];
    const i = info.idx;
    const sig = signature(info);
    if (!force && sig === lastSig) return;
    lastSig = sig;

    const meta = q('#qpMeta');
    if (meta) {
      meta.textContent = list.length
        ? (i >= 0 ? (i + 1) : '-') + ' / ' + list.length + ' · ' + (MODE_NAME[info.mode] || info.mode || '')
        : '空队列';
    }

    const note = q('#qpNote');
    if (note) {
      let text = '';
      if (!list.length) text = '';
      else if (info.mode === 'shuffle' && info.following) text = '随机由「另一台设备」现摇，本机只跟当前这首，看不到确定的下一首';
      else if (info.mode === 'shuffle') text = '随机：只有「下一首」是定死的，再往后每次切歌时才摇';
      else if (info.mode === 'loop-one') text = '单曲循环：这一首放完会重头再放，不会往下走';
      else text = info.gaplessMode === 'off'
        ? '列表循环：按队列顺序走；无缝接歌已关，切歌会有一小段空隙'
        : info.gaplessMode === 'hard'
          ? '列表循环：按队列顺序走，尾部一静音就硬接下一首（不叠音、不留空）'
          : '列表循环：按队列顺序走，5 小时内听过的会自动跳过';
      note.textContent = text;
      note.classList.toggle('hidden', !text);
    }

    const box = q('#qpList');
    if (!box) return;
    box.innerHTML = '';
    if (!list.length) {
      box.appendChild(el('div', 'qp-empty', '还没有队列：点任意列表里的歌开始播'));
      return;
    }
    if (i >= 0 && list[i]) box.appendChild(row(list[i], i, 'playing'));

    if (info.mode === 'shuffle' && info.following) {
      // 随机由对方现摇，本机算出来的「下一首」不作数，宁可空着
    } else if (info.mode === 'shuffle' || info.mode === 'loop-one') {
      if (info.next >= 0 && info.next !== i && list[info.next]) {
        box.appendChild(row(list[info.next], info.next, 'next'));
      }
    } else {
      let shown = 0;
      for (let k = 1; k < list.length && shown < CAP; k++) {
        const j = (i + k) % list.length;
        if (j === i) break;
        box.appendChild(row(list[j], j, j === info.next ? 'next' : ''));
        shown++;
      }
    }
  }

  function open() {
    const panel = q('#queuePanel');
    if (!panel) return;
    opened = true;
    panel.classList.remove('hidden');
    const btn = q('#btnQueue');
    if (btn) btn.classList.add('on');
    render(true);
    if (timer) clearInterval(timer);
    timer = setInterval(() => render(false), 600);
    document.addEventListener('keydown', onKey);
  }

  function close() {
    const panel = q('#queuePanel');
    opened = false;
    if (panel) panel.classList.add('hidden');
    const btn = q('#btnQueue');
    if (btn) btn.classList.remove('on');
    if (timer) { clearInterval(timer); timer = null; }
    document.removeEventListener('keydown', onKey);
  }

  function toggle() { if (opened) close(); else open(); }

  function onKey(e) { if (e.key === 'Escape') close(); }

  function bind() {
    const btn = q('#btnQueue');
    if (btn) btn.addEventListener('click', (e) => { e.stopPropagation(); toggle(); });
    const x = q('#qpClose');
    if (x) x.addEventListener('click', close);
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', bind);
  else bind();

  FNM.queue = { open: open, close: close, toggle: toggle, refresh: function () { render(true); } };
})();
