/* =========================================================================
 * 第 12 项：搜索过滤（拼音全拼 / 首字母 / 多关键词 / 相关度排序）
 * 导出 window.FNM.search = { filter(songs, keyword), buildIndex(songs), clear(), bind(...) }
 * 拼音数据来自 ui/pinyin-dict.js（自动生成的数据文件，不是第三方库）；
 * 没有该文件时退回「GB2312 拼音顺序推首字母」，仍支持首字母匹配。
 * ========================================================================= */
(function () {
  'use strict';

  window.FNM = window.FNM || {};

  /* ---- 拼音字典：惰性构建 char -> 全拼 ---- */
  let PY = null;
  let GBK_INIT = null;      // char -> 首字母（兜底用）
  let GBK_TRIED = false;

  function pinyinMap() {
    if (PY) return PY;
    PY = new Map();
    const d = window.FNM.pinyinDict;
    if (d && typeof d.chars === 'string' && typeof d.pinyins === 'string') {
      const chars = d.chars;
      const list = d.pinyins.split(',');
      const n = Math.min(chars.length, list.length);
      for (let i = 0; i < n; i++) PY.set(chars[i], list[i]);
    }
    return PY;
  }

  /// 兜底：用 GB2312 的拼音排序 + 声母边界字推首字母
  function gbkInitials() {
    if (GBK_INIT || GBK_TRIED) return GBK_INIT;
    GBK_TRIED = true;
    const map = new Map();
    try {
      if (typeof TextDecoder !== 'function') return null;
      const dec = new TextDecoder('gbk');
      const seq = [];
      for (let hi = 0xB0; hi <= 0xD7; hi++) {
        for (let lo = 0xA1; lo <= 0xFE; lo++) {
          const ch = dec.decode(new Uint8Array([hi, lo]));
          if (ch && ch.length === 1 && ch >= '\u4e00' && ch <= '\u9fa5') seq.push(ch);
        }
      }
      const bounds = [
        ['a', '啊'], ['b', '芭'], ['c', '擦'], ['d', '搭'], ['e', '蛾'], ['f', '发'],
        ['g', '噶'], ['h', '哈'], ['j', '击'], ['k', '喀'], ['l', '垃'], ['m', '妈'],
        ['n', '拿'], ['o', '哦'], ['p', '啪'], ['q', '期'], ['r', '然'], ['s', '撒'],
        ['t', '塌'], ['w', '挖'], ['x', '昔'], ['y', '压'], ['z', '匝']
      ];
      const marks = bounds
        .map((b) => ({ letter: b[0], idx: seq.indexOf(b[1]) }))
        .filter((m) => m.idx >= 0);
      if (!marks.length) return null;
      for (let i = 0; i < seq.length; i++) {
        let letter = '';
        for (let k = 0; k < marks.length; k++) {
          if (i >= marks[k].idx) letter = marks[k].letter;
          else break;
        }
        if (letter) map.set(seq[i], letter);
      }
      GBK_INIT = map;
      return map;
    } catch (e) {
      return null;
    }
  }

  const isHan = (c) => c >= '\u4e00' && c <= '\u9fa5';

  /// 把一段文本转成「全拼串 + 首字母串」
  function toPinyin(text) {
    const s = String(text || '');
    if (!s) return { py: '', ini: '' };
    const py = pinyinMap();
    const gi = gbkInitials();
    let full = '';
    let ini = '';
    for (let i = 0; i < s.length; i++) {
      const c = s[i];
      if (isHan(c)) {
        const p = py.get(c);
        if (p) {
          full += p;
          ini += p[0];
        } else if (gi && gi.get(c)) {
          ini += gi.get(c);
        }
      } else if (/[0-9a-zA-Z]/.test(c)) {
        const low = c.toLowerCase();
        full += low;
        ini += low;
      } else {
        // 空格、标点：全拼串里断开，避免跨词误命中
        full += ' ';
        ini += ' ';
      }
    }
    return { py: full.replace(/\s+/g, ' ').trim(), ini: ini.replace(/\s+/g, ' ').trim() };
  }

  /* ---- 索引 ---- */
  let indexList = null;             // [{song, keys...}]
  let indexMap = null;              // id -> entry
  let indexedSource = null;

  function makeEntry(song) {
    const title = String(song.title || '');
    const artist = String(song.artist || '');
    const album = String(song.album || '');
    const fileName = String(song.fileName || '');
    const pTitle = toPinyin(title);
    const pArtist = toPinyin(artist);
    const pAlbum = toPinyin(album);
    return {
      song: song,
      id: song.id,
      title: title.toLowerCase(),
      artist: artist.toLowerCase(),
      album: album.toLowerCase(),
      fileName: fileName.toLowerCase(),
      tPy: pTitle.py,
      tIni: pTitle.ini,
      aPy: pArtist.py,
      aIni: pArtist.ini,
      bPy: pAlbum.py,
      bIni: pAlbum.ini,
      // 合并串：支持跨字段的模糊匹配
      allPy: (pTitle.py + ' ' + pArtist.py + ' ' + pAlbum.py).trim(),
      allIni: (pTitle.ini + ' ' + pArtist.ini + ' ' + pAlbum.ini).trim()
    };
  }

  /// 建立索引（切换曲库时调用一次）
  function buildIndex(songs) {
    const list = Array.isArray(songs) ? songs : [];
    indexList = list.map(makeEntry);
    indexMap = new Map();
    indexList.forEach((e) => indexMap.set(e.id, e));
    indexedSource = list;
    return indexList.length;
  }

  /// 清空
  function clear() {
    indexList = null;
    indexMap = null;
    indexedSource = null;
  }

  /* ---- 匹配与打分 ---- */
  const SCORE = {
    titleEq: 120,
    titleStart: 90,
    titleHas: 70,
    tPyStart: 64,
    tPyHas: 54,
    tIniStart: 60,
    tIniHas: 50,
    artistEq: 46,
    artistStart: 42,
    artistHas: 36,
    albumHas: 24,
    fileHas: 18,
    anyPyHas: 28,
    anyIniHas: 26
  };

  /// 首字母串容错：把连续重复字母折叠（ywdxx -> ywdx），照顾用户敲重的手感
  function loose(s) {
    return String(s || '').replace(/([a-z0-9])\1+/g, '$1');
  }

  function scoreToken(e, tok) {
    let best = 0;
    const t = tok;
    if (e.title === t) best = SCORE.titleEq;
    else if (e.title.indexOf(t) === 0) best = SCORE.titleStart;
    else if (e.title.indexOf(t) > 0) best = SCORE.titleHas;

    if (best < SCORE.titleHas) {
      if (e.tPy && e.tPy.indexOf(t) === 0) best = Math.max(best, SCORE.tPyStart);
      else if (e.tPy && e.tPy.indexOf(t) >= 0) best = Math.max(best, SCORE.tPyHas);
      if (e.tIni && e.tIni.indexOf(t) === 0) best = Math.max(best, SCORE.tIniStart);
      else if (e.tIni && e.tIni.indexOf(t) >= 0) best = Math.max(best, SCORE.tIniHas);
    }

    if (e.artist === t) best = Math.max(best, SCORE.artistEq);
    else if (e.artist.indexOf(t) === 0) best = Math.max(best, SCORE.artistStart);
    else if (e.artist.indexOf(t) > 0) best = Math.max(best, SCORE.artistHas);

    if (e.album.indexOf(t) >= 0) best = Math.max(best, SCORE.albumHas);
    if (e.fileName.indexOf(t) >= 0) best = Math.max(best, SCORE.fileHas);
    if (e.allPy.indexOf(t) >= 0) best = Math.max(best, SCORE.anyPyHas);
    if (e.allIni.indexOf(t) >= 0) best = Math.max(best, SCORE.anyIniHas);
    return best;
  }

  /// 单条记录对整串关键词打分，返回 0 表示不命中
  function scoreEntry(e, tokens) {
    let total = 0;
    for (let i = 0; i < tokens.length; i++) {
      const tok = tokens[i];
      let sc = scoreToken(e, tok);
      if (sc <= 0) {
        // 容错再试一次：折叠重复字母 / 去空格
        const alt = loose(tok);
        if (alt && alt !== tok) sc = scoreToken(e, alt);
      }
      if (sc <= 0) return 0;
      total += sc;
    }
    return total;
  }

  /* ---- 对外主函数 ---- */
  /// 传全量歌曲 + 关键词，返回过滤并排序后的数组
  function filter(songs, keyword) {
    const list = Array.isArray(songs) ? songs : [];
    const kw = String(keyword == null ? '' : keyword).trim();
    if (!kw) return list.slice();

    // 关键词按空格拆分，多个词是 AND 关系
    const tokens = kw.toLowerCase().split(/\s+/).filter(Boolean);
    if (!tokens.length) return list.slice();

    // 索引不匹配当前数组时重建（Marvis 切换曲库会调 buildIndex，这里再兜一层）
    if (!indexMap || indexedSource !== list) buildIndex(list);

    const hits = [];
    for (let i = 0; i < indexList.length; i++) {
      const e = indexList[i];
      // 快速路径：所有词都明显不沾边就跳过，先做一次廉价的字符预筛
      const sc = scoreEntry(e, tokens);
      if (sc > 0) hits.push({ e: e, sc: sc, i: i });
    }
    hits.sort((a, b) => (b.sc - a.sc) || (a.i - b.i));
    return hits.map((h) => h.e.song);
  }

  /* ---- 输入防抖绑定（150ms） ---- */
  /// bind(inputEl, () => songs, (result, keyword) => void)
  function bind(inputEl, getSongs, onResult, delay) {
    if (!inputEl) return function () {};
    let timer = null;
    const run = () => {
      const kw = inputEl.value || '';
      const songs = typeof getSongs === 'function' ? getSongs() : [];
      const out = filter(songs, kw);
      if (typeof onResult === 'function') onResult(out, kw);
    };
    const handler = () => {
      clearTimeout(timer);
      timer = setTimeout(run, typeof delay === 'number' ? delay : 150);
    };
    inputEl.addEventListener('input', handler);
    return function unbind() {
      clearTimeout(timer);
      inputEl.removeEventListener('input', handler);
    };
  }

  window.FNM.search = {
    filter: filter,
    buildIndex: buildIndex,
    clear: clear,
    bind: bind,
    // 便于调试
    _pinyin: toPinyin
  };
})();