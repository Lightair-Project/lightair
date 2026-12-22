// Lightair's composition runtime. The local server puts it first in a composition's <head>, after
// `window.__lightairInit` (the values, the frame rate, the epoch). It makes the page a pure
// function of film time: time is faked, randomness seeded, every animation seeked, media fed by
// Lightair, and a frame is only taken once everything it shows has loaded.
//
// Entry point: `window.__lightair.seek(time_s, n, done)`. Everything the seek changes is done
// before it returns when nothing has to load (`done(null)` is called inside it, and it returns
// true); otherwise `done(error or null)` comes later, once the gates open (or 30 s pass).
(function () {
  'use strict';
  if (window.__lightair) return;
  var W = window, D = document;
  var init = W.__lightairInit || {};
  var PREFIX = '\u0001lightair:';
  var GATE_LIMIT_MS = 30000;

  var native = {
    setTimeout: W.setTimeout.bind(W),
    clearTimeout: W.clearTimeout.bind(W),
    setInterval: W.setInterval.bind(W),
    clearInterval: W.clearInterval.bind(W),
    raf: W.requestAnimationFrame.bind(W),
    log: console.log.bind(console),
    fetch: W.fetch.bind(W),
    Date: W.Date,
  };

  function send(m) {
    native.log(PREFIX + m);
  }
  function warn(m) {
    send('warn:' + m);
  }

  // ---------------------------------------------------------------- film time

  var film = 0; // ms
  // a widget from a raw take (see "recorded widgets" below): film time is its page's own clock
  var widget = init.widget || null;
  var epoch = typeof init.epoch_ms === 'number' ? init.epoch_ms : Date.UTC(2026, 0, 1);
  if (widget) epoch = widget.epoch_ms + widget.start;
  var fps = init.fps > 0 ? init.fps : 30;

  try {
    Object.defineProperty(performance, 'now', { value: function () { return film; }, configurable: true, writable: true });
  } catch (e) {
    performance.now = function () { return film; };
  }

  var RealDate = native.Date;
  class FakeDate extends RealDate {
    constructor() {
      if (arguments.length === 0) super(epoch + film);
      else super(...arguments);
    }
    static now() {
      return epoch + film;
    }
  }
  W.Date = new Proxy(FakeDate, {
    apply: function () {
      return new RealDate(epoch + film).toString();
    },
  });

  // requestAnimationFrame: callbacks wait for the next seek and run then, at film time
  var rafQueue = [];
  var rafNext = 1;
  W.requestAnimationFrame = function (cb) {
    var id = rafNext++;
    rafQueue.push([id, cb]);
    return id;
  };
  W.cancelAnimationFrame = function (id) {
    for (var i = 0; i < rafQueue.length; i++) {
      if (rafQueue[i][0] === id) {
        rafQueue.splice(i, 1);
        return;
      }
    }
  };
  function runRaf() {
    var q = rafQueue;
    rafQueue = [];
    for (var i = 0; i < q.length; i++) {
      try {
        q[i][1](film);
      } catch (e) {
        warn('a requestAnimationFrame callback failed: ' + e);
      }
    }
  }

  // Timers run on the wall clock while the page sets up; from the first seek after it's ready
  // they follow film time (a timer fires during the seek that passes its time).
  var virtualTimers = !!widget;
  var VIRTUAL_BASE = 1000000000;
  var timers = new Map(); // id -> {due, delay, fn, args, repeat}
  var timerNext = VIRTUAL_BASE;
  var nativeTimers = new Map(); // native id -> {fn, args, delay, repeat}

  function addVirtual(fn, delay, args, repeat) {
    var id = timerNext++;
    timers.set(id, { due: film + Math.max(0, +delay || 0), delay: Math.max(0, +delay || 0), fn: fn, args: args, repeat: repeat });
    return id;
  }
  function timerFn(fn) {
    return typeof fn === 'function' ? fn : function () { (0, eval)(String(fn)); };
  }
  W.setTimeout = function (fn, delay) {
    var args = Array.prototype.slice.call(arguments, 2);
    if (virtualTimers) return addVirtual(timerFn(fn), delay, args, false);
    var f = timerFn(fn);
    var id = native.setTimeout(function () {
      nativeTimers.delete(id);
      f.apply(W, args);
    }, delay);
    nativeTimers.set(id, { fn: f, args: args, delay: +delay || 0, repeat: false });
    return id;
  };
  W.setInterval = function (fn, delay) {
    var args = Array.prototype.slice.call(arguments, 2);
    if (virtualTimers) return addVirtual(timerFn(fn), delay, args, true);
    var f = timerFn(fn);
    var id = native.setInterval(function () {
      f.apply(W, args);
    }, delay);
    nativeTimers.set(id, { fn: f, args: args, delay: +delay || 0, repeat: true });
    return id;
  };
  W.clearTimeout = W.clearInterval = function (id) {
    if (id >= VIRTUAL_BASE) {
      timers.delete(id);
    } else {
      nativeTimers.delete(id);
      native.clearTimeout(id);
      native.clearInterval(id);
    }
  };
  // the page's own timers still waiting move to film time (from film time 0)
  function switchTimers() {
    virtualTimers = true;
    nativeTimers.forEach(function (t, id) {
      native.clearTimeout(id);
      native.clearInterval(id);
      timers.set(id, { due: t.delay, delay: t.delay, fn: t.fn, args: t.args, repeat: t.repeat });
    });
    nativeTimers.clear();
  }
  function fireTimers(until) {
    for (var fired = 0; fired < 10000; fired++) {
      var best = null, bestId = 0;
      timers.forEach(function (t, id) {
        if (t.due <= until && (best === null || t.due < best.due || (t.due === best.due && id < bestId))) {
          best = t;
          bestId = id;
        }
      });
      if (!best) return;
      film = best.due;
      if (best.repeat) best.due += Math.max(1, best.delay);
      else timers.delete(bestId);
      try {
        best.fn.apply(W, best.args);
      } catch (e) {
        warn('a timer failed: ' + e);
      }
    }
  }

  // ---------------------------------------------------------------- seeded randomness

  var rng = 1;
  function random() {
    var t = (rng = (rng + 0x6d2b79f5) | 0);
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }
  function seed(timeS) {
    // from the frame's time in microseconds, so any order of seeks draws the same numbers
    var us = Math.round(timeS * 1e6);
    var h = 0x811c9dc5 ^ (us & 0xffffffff);
    h = Math.imul(h ^ Math.floor(us / 4294967296), 0x01000193);
    h = Math.imul(h ^ (h >>> 13), 0x5bd1e995);
    rng = (h ^ (h >>> 15)) | 0;
  }
  seed(0);
  // (a recorded widget draws the numbers it drew on air, one after another)
  if (widget) rng = widget.seed | 0;
  Math.random = random;
  if (W.crypto) {
    try {
      W.crypto.getRandomValues = function (a) {
        var b = new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
        for (var i = 0; i < b.length; i++) b[i] = (random() * 256) | 0;
        return a;
      };
      W.crypto.randomUUID = function () {
        var h = '';
        for (var i = 0; i < 32; i++) {
          var v = (random() * 16) | 0;
          if (i === 12) v = 4;
          if (i === 16) v = (v & 3) | 8;
          h += v.toString(16);
          if (i === 7 || i === 11 || i === 15 || i === 19) h += '-';
        }
        return h;
      };
    } catch (e) {}
  }

  // ---------------------------------------------------------------- media: muted, never played

  var MP = HTMLMediaElement.prototype;
  MP.play = function () {
    this.muted = true;
    return Promise.resolve();
  };
  function quiet(m) {
    m.muted = true;
    m.autoplay = false;
    try {
      m.pause();
    } catch (e) {}
  }

  // ---------------------------------------------------------------- variables

  // Each composition has its own variables: the page's (declared on <html> or its root, filled
  // with Lightair's values), and each nested composition's (declared in its own file, filled with
  // its host's data-variable-values). Neither sees the other's: a nested composition's values
  // never reach its host, and the host's reach it only through data-variable-values.
  var declared = [];
  var values = {};
  function parseDeclared(attr) {
    if (!attr) return null;
    try {
      var list = JSON.parse(attr);
      if (Array.isArray(list)) return list;
    } catch (e) {
      warn('data-composition-variables is not JSON: ' + e);
    }
    return null;
  }
  function readDeclared() {
    var attr = D.documentElement.getAttribute('data-composition-variables');
    if (!attr) {
      // the page's own root: not one inside a nested composition
      var all = D.querySelectorAll('[data-composition-variables]');
      for (var i = 0; i < all.length && !attr; i++) {
        if (!(all[i].parentElement && all[i].parentElement.closest('[data-composition-src]'))) {
          attr = all[i].getAttribute('data-composition-variables');
        }
      }
    }
    var list = parseDeclared(attr);
    if (list) declared = list;
  }
  function defaultsOf(list) {
    var out = {};
    (list || []).forEach(function (v) {
      if (v && v.id !== undefined && v.default !== undefined) out[v.id] = v.default;
    });
    return out;
  }
  function mergeValues() {
    values = defaultsOf(declared);
    var given = init.values || {};
    Object.keys(given).forEach(function (k) {
      values[k] = given[k];
    });
  }
  // values as CSS custom properties (`var(--name)`): the page's on <html>, a nested
  // composition's on its host (so they hold inside it, over the page's)
  function cssVars(el, vs) {
    var st = (el || D.documentElement).style;
    vs = vs || values;
    Object.keys(vs).forEach(function (k) {
      var v = vs[k];
      if (typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') st.setProperty('--' + k, String(v));
    });
  }
  // a value naming a media file: a path inside the composition, an address, or a file Lightair
  // registered for this page (absolute paths)
  function mediaUrl(v) {
    var s = String(v);
    if (/^(https?:|blob:|data:)/i.test(s)) return s;
    if (s.charAt(0) === '/' || /^[A-Za-z]:[\\/]/.test(s)) return (init.base || '') + '__lightair/file?path=' + encodeURIComponent(s);
    return s;
  }
  // the values an element sees: those of the composition it's in
  function scopeValues(el) {
    var host = el.closest && el.closest('[data-composition-src],[data-variable-values]');
    if (!host) return values;
    if (host.__lightairValues === undefined) host.__lightairValues = hostValues(host);
    return host.__lightairValues;
  }
  function hostValues(host) {
    var given = {};
    var attr = host.getAttribute('data-variable-values');
    if (attr) {
      try {
        given = JSON.parse(attr) || {};
      } catch (e) {
        warn('data-variable-values on ' + describe(host) + ' is not JSON: ' + e);
      }
    }
    // a nested composition from its own file: its own defaults, then its host's values; one
    // written inline in the page: what's around it, then its host's values
    var base;
    if (host.hasAttribute('data-composition-src')) base = defaultsOf(host.__lightairDeclared);
    else base = Object.assign({}, host.parentElement ? scopeValues(host.parentElement) : values);
    return Object.assign(base, given);
  }
  function bind(el) {
    var name = el.getAttribute('data-var-text');
    if (name !== null) {
      var vs = scopeValues(el);
      if (vs[name] !== undefined) el.textContent = String(vs[name]);
    }
    name = el.getAttribute('data-var-src');
    if (name !== null && /^(IMG|VIDEO|AUDIO|SOURCE)$/.test(el.tagName)) {
      var vs2 = scopeValues(el);
      if (vs2[name] !== undefined && vs2[name] !== '') el.setAttribute('src', mediaUrl(vs2[name]));
    }
  }

  // ---------------------------------------------------------------- videos: canvases fed by Lightair

  var videos = []; // {canvas, source (the <video>), info, cache: Map}
  var SKIP_ATTRS = { src: 1, autoplay: 1, controls: 1, muted: 1, playsinline: 1, preload: 1, poster: 1, loop: 1 };
  function swapVideo(v) {
    if (v.__lightairSwapped || !v.parentNode) return;
    v.__lightairSwapped = true;
    quiet(v);
    var c = D.createElement('canvas');
    for (var i = 0; i < v.attributes.length; i++) {
      var a = v.attributes[i];
      if (!SKIP_ATTRS[a.name]) c.setAttribute(a.name, a.value);
    }
    c.setAttribute('data-lightair-video', '');
    if (!c.style.objectFit) c.style.objectFit = 'contain';
    if (widget) {
      // it began as it was put on the page, and stays on its last picture
      c.setAttribute('data-start', String(film / 1000));
      c.setAttribute('data-duration', '1e9');
    }
    c.width = 2;
    c.height = 2;
    v.parentNode.replaceChild(c, v);
    // (the parser goes on filling the <video>'s <source> children: read at first use)
    videos.push({ canvas: c, source: v, loop: v.hasAttribute('loop') || v.getAttribute('data-loop') === 'true', info: null, cache: new Map(), drawn: -1 });
  }
  function videoSrc(rec) {
    var v = rec.source;
    var s = v.getAttribute('src');
    if (!s) {
      var src = v.querySelector('source[src]');
      if (src) s = src.getAttribute('src');
    }
    if (!s) return null;
    return new URL(s, D.baseURI).href;
  }
  // `video` selectors in style sheets apply to its canvas too
  function restyleVideoRules() {
    for (var i = 0; i < D.styleSheets.length; i++) {
      var sheet = D.styleSheets[i];
      var rules;
      try {
        rules = sheet.cssRules;
      } catch (e) {
        continue;
      }
      var add = [];
      for (var j = 0; j < rules.length; j++) {
        var r = rules[j];
        if (r.selectorText && /(^|[\s>+~,(])video\b/i.test(r.selectorText)) {
          add.push(r.selectorText.replace(/(^|[\s>+~,(])video\b/gi, '$1canvas[data-lightair-video]') + '{' + r.style.cssText + '}');
        }
      }
      add.forEach(function (t) {
        try {
          sheet.insertRule(t, sheet.cssRules.length);
        } catch (e) {}
      });
    }
  }
  function loadVideoInfo(rec) {
    var src = videoSrc(rec);
    if (!src) return Promise.resolve();
    rec.src = src;
    return native
      .fetch((init.base || '') + '__lightair/video-info?src=' + encodeURIComponent(src))
      .then(function (r) {
        if (!r.ok) throw new Error(r.status + ' ' + r.statusText);
        return r.json();
      })
      .then(function (info) {
        rec.info = info;
        var w = info.width, h = info.height;
        var cap = 3840;
        if (w > cap) {
          h = Math.round((h * cap) / w);
          w = cap;
        }
        rec.size = [Math.max(2, w & ~1), Math.max(2, h & ~1)];
        rec.canvas.width = rec.size[0];
        rec.canvas.height = rec.size[1];
      })
      .catch(function (e) {
        warn('video ' + describe(rec.canvas) + ' (' + src + '): ' + e);
      });
  }
  // the frame index a video shows at its composition's local time `t`, or -1 (not on screen)
  function videoFrameIndex(rec, t, times) {
    if (!rec.info) return -1;
    var tm = times.get(rec.canvas);
    var start = tm ? tm.start : 0;
    var dur = tm ? tm.duration : Infinity;
    if (t < start || t >= start + dur) return -1;
    var rate = num(rec.canvas.getAttribute('data-playback-rate'), 1);
    var mediaStart = num(rec.canvas.getAttribute('data-media-start'), num(rec.canvas.getAttribute('data-playback-start'), 0));
    var m = mediaStart + (t - start) * rate;
    var len = rec.info.duration_s;
    if (rec.loop && len > 0) m = mediaStart + ((m - mediaStart) % Math.max(1e-6, len - mediaStart));
    if (len > 0) m = Math.min(m, len - 1e-6);
    var vf = rec.info.fps > 0 ? rec.info.fps : 30;
    return Math.max(0, Math.floor(m * vf + 1e-6));
  }
  function fetchFrame(rec, index) {
    var have = rec.cache.get(index);
    if (have) return have.promise;
    var url =
      (init.base || '') +
      '__lightair/video?src=' + encodeURIComponent(rec.src) +
      '&i=' + index + '&w=' + rec.size[0] + '&h=' + rec.size[1];
    var entry = { image: null, promise: null };
    entry.promise = native
      .fetch(url)
      .then(function (r) {
        if (!r.ok) throw new Error('frame ' + index + ': ' + r.status);
        return r.arrayBuffer();
      })
      .then(function (buf) {
        entry.image = new ImageData(new Uint8ClampedArray(buf), rec.size[0], rec.size[1]);
      });
    rec.cache.set(index, entry);
    // keep the last few
    if (rec.cache.size > 12) {
      var oldest = rec.cache.keys().next().value;
      rec.cache.delete(oldest);
    }
    return entry.promise;
  }
  function drawVideo(rec, index) {
    if (rec.drawn === index) return true;
    var e = rec.cache.get(index);
    if (!e || !e.image) return false;
    rec.canvas.getContext('2d').putImageData(e.image, 0, 0);
    rec.drawn = index;
    return true;
  }

  // ---------------------------------------------------------------- timing

  function num(v, d) {
    if (v === null || v === undefined || v === '') return d;
    var n = parseFloat(v);
    return isFinite(n) ? n : d;
  }
  function describe(el) {
    if (!el || !el.tagName) return String(el);
    var s = el.tagName.toLowerCase();
    if (el.id) s += '#' + el.id;
    var src = el.getAttribute && (el.getAttribute('src') || el.getAttribute('data-composition-src'));
    if (src) s += ' (' + src + ')';
    return s;
  }
  function scopeOf(el) {
    var p = el.parentElement;
    return p ? p.closest('[data-composition-id]') : null;
  }
  // every timed element's start and length in its composition's own time, starts relative to
  // other elements resolved (`intro + 2`: two seconds after intro ends)
  function resolveTimes() {
    var times = new Map();
    var els = D.querySelectorAll('[data-start],[data-composition-id],canvas[data-lightair-video]');
    var byId = new Map();
    for (var i = 0; i < els.length; i++) if (els[i].id) byId.set(els[i].id, els[i]);
    var visiting = new Set();
    function durationOf(el) {
      var d = el.getAttribute('data-duration');
      if (d !== null && d !== '') return num(d, Infinity);
      if (el.tagName === 'IMG') return 3;
      if (el.hasAttribute('data-lightair-video')) {
        var rec = videos.find(function (r) { return r.canvas === el; });
        if (rec && rec.info && rec.info.duration_s > 0 && !rec.loop) {
          var ms = num(el.getAttribute('data-media-start'), 0);
          return Math.max(0, rec.info.duration_s - ms) / num(el.getAttribute('data-playback-rate'), 1);
        }
      }
      if (el.hasAttribute('data-composition-src') || (el.hasAttribute('data-composition-id') && el.__lightairInner)) {
        var inner = el.__lightairInner;
        if (inner) return num(inner.getAttribute('data-duration'), Infinity);
      }
      return Infinity;
    }
    function resolve(el) {
      var have = times.get(el);
      if (have) return have;
      if (visiting.has(el)) throw new Error('timing refers to itself: ' + describe(el));
      visiting.add(el);
      var s = (el.getAttribute('data-start') || '0').trim();
      var start;
      var m = /^([A-Za-z_][\w-]*)\s*(?:([+-])\s*([\d.]+))?$/.exec(s);
      if (m && !/^\d/.test(s)) {
        var ref = byId.get(m[1]) || D.getElementById(m[1]);
        if (!ref) throw new Error(describe(el) + ' starts after "' + m[1] + '", which no element is');
        var r = resolve(ref);
        if (!isFinite(r.duration)) throw new Error(describe(el) + ' starts after "' + m[1] + '", whose length is unknown');
        start = r.start + r.duration + (m[2] ? (m[2] === '-' ? -1 : 1) * parseFloat(m[3]) : 0);
      } else {
        start = num(s, 0);
      }
      var t = { start: start, duration: durationOf(el), scope: scopeOf(el) };
      visiting.delete(el);
      times.set(el, t);
      return t;
    }
    for (var j = 0; j < els.length; j++) resolve(els[j]);
    return times;
  }
  // a composition element's own time when its parent's is `t` (the root: `t` itself)
  function localTime(host, t, times) {
    var tm = times.get(host);
    if (!tm || !tm.scope) return t;
    var parentT = localTime(tm.scope, t, times);
    var rate = num(host.getAttribute('data-playback-rate'), 1);
    var lt = (parentT - tm.start) * rate + num(host.getAttribute('data-playback-start'), 0);
    var inner = host.__lightairInner;
    var len = inner ? num(inner.getAttribute('data-duration'), Infinity) : Infinity;
    return Math.max(0, Math.min(lt, len));
  }
  function timeIn(el, t, times) {
    var tm = times.get(el);
    var scope = tm ? tm.scope : scopeOf(el);
    return scope ? localTime(scope, t, times) : t;
  }

  // ---------------------------------------------------------------- nested compositions

  function runScripts(container) {
    var scripts = Array.prototype.slice.call(container.querySelectorAll('script'));
    return scripts.reduce(function (p, old) {
      return p.then(function () {
        return new Promise(function (resolve) {
          var s = D.createElement('script');
          for (var i = 0; i < old.attributes.length; i++) s.setAttribute(old.attributes[i].name, old.attributes[i].value);
          if (old.src) {
            s.onload = s.onerror = function () { resolve(); };
            old.parentNode.replaceChild(s, old);
          } else {
            s.textContent = old.textContent;
            old.parentNode.replaceChild(s, old);
            resolve();
          }
        });
      });
    }, Promise.resolve());
  }
  function loadNested(depth) {
    if (depth > 8) return Promise.resolve();
    var hosts = Array.prototype.slice.call(D.querySelectorAll('[data-composition-src]')).filter(function (h) {
      return !h.__lightairLoaded;
    });
    if (!hosts.length) return Promise.resolve();
    return Promise.all(
      hosts.map(function (host) {
        host.__lightairLoaded = true;
        var src = new URL(host.getAttribute('data-composition-src'), D.baseURI).href;
        return native
          .fetch(src)
          .then(function (r) {
            if (!r.ok) throw new Error(r.status + ' ' + r.statusText);
            return r.text();
          })
          .then(function (html) {
            var doc = new DOMParser().parseFromString(html, 'text/html');
            var tpl = doc.querySelector('template');
            var frag = tpl ? D.importNode(tpl.content, true) : null;
            if (!frag) {
              frag = D.createDocumentFragment();
              doc.head.querySelectorAll('style,link[rel=stylesheet]').forEach(function (n) { frag.appendChild(D.importNode(n, true)); });
              Array.prototype.forEach.call(doc.body.childNodes, function (n) { frag.appendChild(D.importNode(n, true)); });
            }
            // relative addresses inside it are from its own file
            frag.querySelectorAll('[src],[href]').forEach(function (n) {
              ['src', 'href'].forEach(function (a) {
                var v = n.getAttribute(a);
                if (v && !/^([a-z]+:|#|\/)/i.test(v)) n.setAttribute(a, new URL(v, src).href);
              });
            });
            var id = host.getAttribute('data-composition-id');
            var inner = (id && frag.querySelector('[data-composition-id="' + CSS.escape(id) + '"]')) || frag.querySelector('[data-composition-id]');
            // its own variables, declared in its file (on its <html> or its root)
            var declaredIn = doc.documentElement.getAttribute('data-composition-variables') ||
              (inner && inner.getAttribute('data-composition-variables'));
            host.__lightairDeclared = parseDeclared(declaredIn) || [];
            host.__lightairValues = undefined;
            host.textContent = '';
            host.appendChild(frag);
            host.__lightairInner = inner || host;
            cssVars(host, scopeValues(host));
            host.querySelectorAll('[data-var-text],[data-var-src]').forEach(bind);
            return runScripts(host);
          })
          .catch(function (e) {
            warn('nested composition ' + describe(host) + ': ' + e);
          });
      })
    ).then(function () {
      return loadNested(depth + 1);
    });
  }

  // ---------------------------------------------------------------- frame sources and adapters

  var sources = [];
  var adapters = [];
  var holds = new Map();
  var holdNext = 1;
  var hyperframes = W.__hyperframes || {};
  hyperframes.registerFrameSource = function (s) {
    var rec = { s: s, ready: Promise.resolve(s.ready), controller: null, pending: null };
    sources.push(rec);
    return function () {
      var i = sources.indexOf(rec);
      if (i >= 0) sources.splice(i, 1);
      if (rec.controller) rec.controller.abort();
      try {
        if (s.dispose) s.dispose();
      } catch (e) {}
    };
  };
  hyperframes.registerFrameAdapter = function (a) {
    adapters.push({ a: a, inited: null });
  };
  // the page's values, or those of the composition `el` (an element, or a composition's id)
  // is in
  function variablesOf(el) {
    if (typeof el === 'string') el = D.querySelector('[data-composition-id="' + CSS.escape(el) + '"]');
    if (el && el.nodeType === 1) return Object.assign({}, scopeValues(el));
    // a nested composition's own script, as it runs
    var cur = D.currentScript;
    if (cur && cur.closest && cur.closest('[data-composition-src],[data-variable-values]')) return Object.assign({}, scopeValues(cur));
    return Object.assign({}, values);
  }
  hyperframes.getVariables = variablesOf;
  W.__hyperframes = hyperframes;

  // ---------------------------------------------------------------- seeking

  function seekTimelines(times, t) {
    var tls = W.__timelines;
    if (!tls) return;
    Object.keys(tls).forEach(function (id) {
      var tl = tls[id];
      if (!tl) return;
      var el = D.querySelector('[data-composition-id="' + CSS.escape(id) + '"]');
      var host = el;
      // a nested composition's timeline follows its host's time
      if (el && !el.hasAttribute('data-composition-src')) {
        var outer = el.parentElement && el.parentElement.closest('[data-composition-src]');
        if (outer && outer.__lightairInner === el) host = outer;
      }
      var lt = host ? localTime(host, t, times) : t;
      try {
        if (tl.paused && !tl.paused()) tl.pause();
        if (typeof tl.totalTime === 'function') tl.totalTime(lt, false);
        else if (typeof tl.seek === 'function') tl.seek(lt, false);
      } catch (e) {
        warn('timeline "' + id + '": ' + e);
      }
    });
  }
  // Every animation ever seen, paused at once: document.getAnimations() leaves out those that
  // have ended without a fill, which a seek back must find again.
  var known = new Set();
  function collectAnimations() {
    if (widget) return;
    var list;
    try {
      list = D.getAnimations();
    } catch (e) {
      return;
    }
    for (var i = 0; i < list.length; i++) {
      var a = list[i];
      if (known.has(a)) continue;
      known.add(a);
      try {
        if (W.CSSTransition && a instanceof W.CSSTransition) a.finish();
        else a.pause();
      } catch (e) {}
    }
  }
  function seekAnimations(times, t) {
    collectAnimations();
    known.forEach(function (a) {
      try {
        // cancelled (its CSS no longer applies, or the page cancelled it) or its element gone
        var target = a.effect && a.effect.target;
        if (a.playState === 'idle' || (target && !target.isConnected)) {
          known.delete(a);
          return;
        }
        if (W.CSSTransition && a instanceof W.CSSTransition) {
          a.finish();
          return;
        }
        var lt = target ? timeIn(target, t, times) : t;
        a.pause();
        a.currentTime = lt * 1000;
      } catch (e) {}
    });
  }
  function seekLottie(t) {
    [W.lottie, W.bodymovin].forEach(function (lib) {
      if (!lib || typeof lib.getRegisteredAnimations !== 'function') return;
      lib.getRegisteredAnimations().forEach(function (anim) {
        try {
          anim.goToAndStop(t * 1000, false);
        } catch (e) {}
      });
    });
    D.querySelectorAll('lottie-player,dotlottie-player').forEach(function (p) {
      try {
        var total = p.getLottie && p.getLottie();
        if (total && total.goToAndStop) total.goToAndStop(t * 1000, false);
        else if (p.seek) p.seek(Math.floor(t * fps));
      } catch (e) {}
    });
  }
  function applyVisibility(times, t) {
    times.forEach(function (tm, el) {
      if (!tm.scope) return; // the root is always on
      var lt = localTime(tm.scope, t, times);
      var on = lt >= tm.start && lt < tm.start + tm.duration;
      if (on) {
        if (el.hasAttribute('data-lightair-off')) el.removeAttribute('data-lightair-off');
      } else if (!el.hasAttribute('data-lightair-off')) {
        el.setAttribute('data-lightair-off', '');
      }
    });
  }
  function sourceTime(rec, t, times) {
    var el = rec.s.element;
    var host = el && el.closest ? el.closest('[data-composition-id]') : null;
    var st = t;
    if (host) {
      var tm = times.get(host);
      var parentT = tm && tm.scope ? localTime(tm.scope, t, times) : t;
      var start = tm && tm.scope ? tm.start : 0;
      st = num(host.getAttribute('data-playback-start'), 0) + (parentT - start) * num(host.getAttribute('data-playback-rate'), 1);
    }
    var r = rec.s.sourceRange;
    if (r) {
      st += r.start || 0;
      var last = (r.start || 0) + (r.duration || Infinity) - (r.fps ? 1 / r.fps : 0);
      st = Math.max(r.start || 0, Math.min(st, last));
    }
    return st;
  }

  // ---------------------------------------------------------------- gates

  // CSS background images (`background-image: url(…)`), loaded and decoded once each: a frame
  // waits for those its shown elements use
  var backgrounds = new Map(); // address -> {done, wait}
  var URL_RE = /url\(\s*(['"]?)(.*?)\1\s*\)/g;
  function background(url) {
    var b = backgrounds.get(url);
    if (b) return b;
    b = { done: false, wait: null };
    var im = new Image();
    var end = function () { b.done = true; };
    b.wait = new Promise(function (resolve) {
      im.onload = function () {
        // decoded too, so the paint that uses it has it
        (im.decode ? im.decode() : Promise.resolve()).then(end, end).then(resolve);
      };
      im.onerror = function () {
        end();
        warn('background image ' + url + " didn't load");
        resolve();
      };
    });
    im.src = url;
    backgrounds.set(url, b);
    return b;
  }
  function backgroundBlocking() {
    var els = D.body ? D.body.getElementsByTagName('*') : [];
    for (var i = 0; i < els.length; i++) {
      var el = els[i];
      var cs = W.getComputedStyle(el);
      // (an element off at this time is hidden, and so is all it holds)
      if (cs.visibility === 'hidden' || cs.display === 'none') continue;
      var bg = cs.backgroundImage;
      if (!bg || bg.indexOf('url(') < 0) continue;
      URL_RE.lastIndex = 0;
      var m;
      while ((m = URL_RE.exec(bg))) {
        var b = background(m[2]);
        if (!b.done) return { what: 'background image of ' + describe(el) + ' (' + m[2] + ')', wait: b.wait };
      }
    }
    return null;
  }

  function blocking() {
    // what holds the frame: images not loaded, background images, fonts loading, the page's own
    // flags and holds
    var imgs = D.images;
    for (var i = 0; i < imgs.length; i++) {
      var im = imgs[i];
      if (!im.complete && !im.closest('[data-lightair-off]')) return { what: describe(im), wait: imgEvent(im) };
    }
    var bgb = backgroundBlocking();
    if (bgb) return bgb;
    void D.documentElement.offsetWidth; // layout now: it asks for the fonts it uses
    if (D.fonts && D.fonts.status === 'loading') return { what: 'fonts loading', wait: D.fonts.ready };
    if (W.__renderReady === false) return { what: 'window.__renderReady', wait: null };
    if (W.__playerReady === false) return { what: 'window.__playerReady', wait: null };
    if (holds.size) return { what: 'lightair.hold(' + JSON.stringify(holds.values().next().value) + ')', wait: null };
    return null;
  }
  function imgEvent(im) {
    return new Promise(function (resolve) {
      im.addEventListener('load', resolve, { once: true });
      im.addEventListener('error', resolve, { once: true });
    });
  }
  function delay(ms) {
    return new Promise(function (r) { native.setTimeout(r, ms); });
  }
  // waits for every promise in `pending` and every gate, at most 30 s: null or what blocked
  function settle(pending, started) {
    var deadline = started + GATE_LIMIT_MS;
    var waiting = pending.slice();
    function round() {
      var all = Promise.all(waiting.map(function (p) {
        return Promise.resolve(p.wait).then(function () { p.done = true; }, function (e) { p.done = true; warn(p.what + ': ' + e); });
      }));
      waiting = waiting.filter(function (p) { return !p.done; });
      return Promise.race([all, delay(Math.max(0, deadline - RealDate.now()))]).then(function () {
        var open = waiting.filter(function (p) { return !p.done; });
        if (open.length) return 'waited 30 s for ' + open.map(function (p) { return p.what; }).join(', ');
        // what loaded may have asked for more (a font its text needs)
        var b = blocking();
        if (b) {
          if (RealDate.now() > deadline) return 'waited 30 s for ' + b.what;
          waiting = [{ what: b.what, wait: b.wait || delay(10) }];
          return round();
        }
        return null;
      });
    }
    return round();
  }

  // ---------------------------------------------------------------- loading

  var ready = false;
  var loadError = null;

  function info() {
    var root = D.querySelector('[data-composition-id]') || D.documentElement;
    var times;
    try {
      times = resolveTimes();
    } catch (e) {
      times = new Map();
    }
    var end = 0;
    times.forEach(function (tm) {
      if (tm.scope === root && isFinite(tm.duration)) end = Math.max(end, tm.start + tm.duration);
    });
    var tls = W.__timelines || {};
    Object.keys(tls).forEach(function (k) {
      try {
        var d = tls[k].totalDuration ? tls[k].totalDuration() : tls[k].duration();
        if (isFinite(d)) end = Math.max(end, d);
      } catch (e) {}
    });
    return {
      id: root.getAttribute('data-composition-id') || '',
      width: num(root.getAttribute('data-width'), 0),
      height: num(root.getAttribute('data-height'), 0),
      duration: num(root.getAttribute('data-duration'), end),
      fps: num(root.getAttribute('data-fps'), 0),
      timelines: Object.keys(tls),
      videos: videos.length,
      variables: declared,
    };
  }

  var loaded = new Promise(function (resolve) {
    function go() {
      collectAnimations();
      var started = RealDate.now();
      restyleVideoRules();
      loadNested(0)
        .then(function () {
          D.querySelectorAll('video').forEach(swapVideo);
          var gates = videos.map(function (r) { return { what: 'video ' + describe(r.canvas), wait: loadVideoInfo(r) }; });
          sources.forEach(function (r) { gates.push({ what: 'frame source on ' + describe(r.s.element), wait: r.ready }); });
          adapters.forEach(function (r) {
            gates.push({
              what: 'frame adapter ' + (r.a.id || ''),
              wait: Promise.resolve(r.a.init && r.a.init({ compositionId: info().id, fps: fps, width: init.width, height: init.height, root: D.querySelector('[data-composition-id]') })),
            });
          });
          if (D.fonts) gates.push({ what: 'fonts', wait: D.fonts.ready });
          return settle(gates, started);
        })
        .then(function (blocked) {
          if (blocked) loadError = blocked;
          ready = true;
          resolve(info());
        });
    }
    if (D.readyState === 'complete') native.setTimeout(go, 0);
    else W.addEventListener('load', function () { native.setTimeout(go, 0); });
  });

  // nodes as the parser adds them: bindings filled and videos swapped before the page's own
  // scripts look for them
  readDeclared();
  mergeValues();
  cssVars();
  var style = D.createElement('style');
  style.textContent = '[data-lightair-off]{visibility:hidden!important}';
  var fonts = D.createElement('link');
  fonts.rel = 'stylesheet';
  fonts.href = (init.base || '') + '__lightair/fonts.css';
  var head = D.head || D.documentElement;
  // (a recorded widget has the fonts it had on air)
  if (!widget) head.insertBefore(fonts, head.firstChild);
  head.appendChild(style);
  function visit(n) {
    if (n.nodeType !== 1) return;
    if (n.hasAttribute('data-var-text') || n.hasAttribute('data-var-src')) bind(n);
    if (n.tagName === 'AUDIO' || n.tagName === 'VIDEO') quiet(n);
    if (n.tagName === 'VIDEO' && n.parentNode && !n.hasAttribute('data-lightair-keep')) swapVideo(n);
    var kids = n.querySelectorAll ? n.querySelectorAll('[data-var-text],[data-var-src],audio,video') : [];
    for (var i = 0; i < kids.length; i++) visit(kids[i]);
  }
  new MutationObserver(function (records) {
    records.forEach(function (r) {
      for (var i = 0; i < r.addedNodes.length; i++) visit(r.addedNodes[i]);
    });
    if (ready) {
      videos.forEach(function (rec) {
        if (!rec.info && !rec.loading) rec.loading = loadVideoInfo(rec);
      });
    }
  }).observe(D.documentElement, { childList: true, subtree: true });
  D.addEventListener('animationstart', collectAnimations, true);
  W.addEventListener('DOMContentLoaded', function () {
    collectAnimations();
    readDeclared();
    mergeValues();
    cssVars();
    // compositions written inline with values of their own: theirs, inside them
    var inline = D.querySelectorAll('[data-variable-values]:not([data-composition-src])');
    inline.forEach(function (h) { h.__lightairValues = undefined; });
    inline.forEach(function (h) { cssVars(h, scopeValues(h)); });
    D.querySelectorAll('[data-var-text],[data-var-src]').forEach(bind);
  });

  // ---------------------------------------------------------------- recorded widgets

  // A widget from a raw take: its own page, handed the messages it was handed on air. What it
  // shows depends on all that came before, so its page is run as a browser ran it, sixty frames a
  // second of its own clock: each frame, the timers and messages due since the last one in order,
  // then the animation-frame callbacks, then the animations its styles started. A seek forwards
  // runs the frames up to its time; one backwards loads the page again (`needs`) and runs from
  // its segment's start. Nothing depends on which times were asked for, so any order of seeks
  // gives the same frames.
  var FRAME = 1000 / 60;
  var frameNo = 0; // frames run
  var receive = null, waitingMessages = [], nextMessage = 0;
  var moving = new Map(); // animation -> {origin, end, ended}
  var pictures = new Map(); // address of a moving picture -> {origin, ready, frames, total, loops}
  var changes = null, changed = []; // the page's changes not looked at yet
  var latestReplies = {};

  function animationEvent(a, end) {
    var target = a.effect && a.effect.target;
    if (!target || a.effect.pseudoElement) return null;
    if (W.CSSTransition && a instanceof W.CSSTransition) {
      return [target, new TransitionEvent('transitionend', { bubbles: true, propertyName: a.transitionProperty, elapsedTime: end / 1000 })];
    }
    if (W.CSSAnimation && a instanceof W.CSSAnimation) {
      return [target, new AnimationEvent('animationend', { bubbles: true, animationName: a.animationName, elapsedTime: end / 1000 })];
    }
    return null;
  }
  // every running animation at `t`; at a frame (`say`), those that ended say so
  function sampleMoving(t, say) {
    var ended = [];
    moving.forEach(function (m, a) {
      if (m.ended) return;
      var target = a.effect && a.effect.target;
      if (target && !target.isConnected) {
        moving.delete(a);
        return;
      }
      var at = t - m.origin;
      try {
        a.currentTime = Math.min(at, m.end);
        if (say && at >= m.end) {
          m.ended = true;
          var ev = animationEvent(a, m.end);
          if (ev) ended.push(ev);
          // (a transition done is gone; an animation keeps what its fill says)
          if (W.CSSTransition && a instanceof W.CSSTransition) {
            moving.delete(a);
            a.cancel();
          } else if (!ev) a.finish();
        }
      } catch (e) {}
    });
    ended.forEach(function (e) { e[0].dispatchEvent(e[1]); });
  }
  // the page's styles settled: the animations they started begin now, those they ended are gone
  function settleStyles() {
    var list = [];
    try {
      list = D.getAnimations();
    } catch (e) {}
    var now = new Set(list);
    moving.forEach(function (m, a) {
      if (!m.ended && !now.has(a)) moving.delete(a);
    });
    for (var i = 0; i < list.length; i++) {
      var a = list[i];
      if (moving.has(a)) continue;
      try {
        // (one the page began further in: from there)
        var ahead = +a.currentTime || 0;
        a.pause();
        var end = a.effect ? +a.effect.getComputedTiming().endTime : 0;
        moving.set(a, { origin: film - (ahead > 100 ? ahead : 0), end: end, ended: false });
        a.currentTime = ahead > 100 ? ahead : 0;
      } catch (e) {}
    }
  }
  function pageChanged() {
    var records = changed.concat(changes.takeRecords());
    changed = [];
    if (!records.length) return false;
    for (var i = 0; i < records.length; i++) {
      var r = records[i];
      for (var j = 0; j < r.addedNodes.length; j++) visit(r.addedNodes[j]);
      if (r.type === 'attributes' && r.attributeName === 'src' && r.target.tagName === 'VIDEO') visit(r.target);
    }
    // Moving pictures begin when they're put on the page, and again when nothing showed them
    // since (Chromium starts one over once no element shows it: as when the only one that did is
    // given its address again).
    var imgs = D.images, shown = new Map(), given = new Set();
    records.forEach(function (r) {
      if (r.attributeName === 'src' && MOVING.test(r.target.getAttribute('src') || '')) given.add(r.target);
    });
    for (var k = 0; k < imgs.length; k++) {
      var src = movingOf(imgs[k]);
      if (!src) continue;
      if (!pictures.has(src)) pictures.set(src, loadMoving(src, film));
      if (!shown.has(src)) shown.set(src, false);
      if (!given.has(imgs[k])) shown.set(src, true);
    }
    pictures.forEach(function (p, src) {
      if (!shown.has(src)) p.gone = true;
      else if (p.gone || (!shown.get(src) && given.size)) {
        p.gone = false;
        p.origin = film;
      }
    });
    return true;
  }
  var MOVING = /^files\/[0-9a-f]+-moving\./;
  // the moving picture an element shows (its own frame may be in its place)
  function movingOf(im) {
    var src = im.getAttribute('src') || '';
    if (src.lastIndexOf('blob:', 0) === 0) return im.__lightairMoving || '';
    return MOVING.test(src) ? src : '';
  }
  // a canvas as a picture an <img> can show: an uncompressed bitmap with its transparency
  // (encoding one is work Chromium puts off until a page is idle, which a stepped one never is)
  async function still(canvas, until) {
    var w = canvas.width, h = canvas.height;
    var px = canvas.getContext('2d').getImageData(0, 0, w, h).data;
    var head = new DataView(new ArrayBuffer(122));
    head.setUint16(0, 0x424d);
    head.setUint32(2, 122 + px.length, true);
    head.setUint32(10, 122, true);
    head.setUint32(14, 108, true); // BITMAPV4HEADER, its rows from the top
    head.setInt32(18, w, true);
    head.setInt32(22, -h, true);
    head.setUint16(26, 1, true);
    head.setUint16(28, 32, true);
    head.setUint32(30, 3, true); // each channel where its mask says
    head.setUint32(34, px.length, true);
    [0xff, 0xff00, 0xff0000, 0xff000000].forEach(function (m, i) { head.setUint32(54 + i * 4, m, true); });
    head.setUint32(70, 0x73524742, true); // sRGB
    var im = new Image();
    im.src = URL.createObjectURL(new Blob([head.buffer, px], { type: 'image/bmp' }));
    await im.decode();
    return { until: until, image: im };
  }
  function loadMoving(src, origin) {
    var p = { origin: origin, ready: null, done: false, frames: [], total: 0, loops: Infinity };
    p.ready = native
      .fetch(new URL(src, D.baseURI).href)
      .then(function (r) { return r.arrayBuffer().then(function (b) { return [b, r.headers.get('content-type') || 'image/gif']; }); })
      .then(async function (got) {
        var dec = new ImageDecoder({ data: got[0], type: got[1].split(';')[0] });
        await dec.tracks.ready;
        await dec.completed;
        var track = dec.tracks.selectedTrack;
        if (isFinite(track.repetitionCount)) p.loops = track.repetitionCount + 1;
        var made = [];
        for (var i = 0; i < track.frameCount; i++) {
          var f = (await dec.decode({ frameIndex: i })).image;
          var c = new OffscreenCanvas(f.displayWidth, f.displayHeight);
          c.getContext('2d', { willReadFrequently: true }).drawImage(f, 0, 0);
          p.total += Math.max(10, (f.duration || 100000) / 1000);
          f.close();
          // (all at once: a page is loaded again for a seek back)
          made.push(still(c, p.total));
        }
        dec.close();
        p.frames = await Promise.all(made);
      })
      .catch(function (e) { warn('a moving picture (' + src + '): ' + e); })
      .then(function () { p.done = true; });
    return p;
  }
  // each moving picture's own frame at `t`
  function showMoving(t) {
    var imgs = D.images;
    for (var i = 0; i < imgs.length; i++) {
      var im = imgs[i];
      var src = movingOf(im);
      var p = pictures.get(src);
      if (!p || !p.frames.length) continue;
      im.__lightairMoving = src;
      var at = Math.max(0, t - p.origin);
      at = at >= p.total * p.loops ? p.total - 1e-3 : at % p.total;
      var f = p.frames.find(function (x) { return at < x.until; }) || p.frames[p.frames.length - 1];
      if (im.src !== f.image.src) im.src = f.image.src;
    }
  }
  function dueTimer() {
    var id = 0, best = null;
    timers.forEach(function (t, i) {
      if (best === null || t.due < best.due || (t.due === best.due && i < id)) {
        best = t;
        id = i;
      }
    });
    return best && { at: best.due, id: id, timer: best };
  }
  function dueMessage() {
    if (!receive) return null;
    var m = waitingMessages[nextMessage];
    return m ? { at: m[0], message: m[1] } : null;
  }
  function deliver(m) {
    if (m.type === 'fetched') latestReplies[m.url] = m;
    receive(m);
  }
  // the frames up to page time `until`, giving way after each task (its promises' turn)
  function* run(until) {
    for (;;) {
      var next = Infinity;
      if (rafQueue.length) next = frameNo + 1;
      else {
        var t = dueTimer(), m = dueMessage();
        var due = Math.min(t ? t.at : Infinity, m ? m.at : Infinity);
        moving.forEach(function (x) { if (!x.ended) due = Math.min(due, x.origin + x.end); });
        next = Math.max(frameNo + 1, Math.ceil(due / FRAME - 1e-6));
      }
      if (!(next * FRAME <= until + 1e-6)) return;
      frameNo = next;
      var at = next * FRAME;
      film = Math.max(film, at - FRAME);
      sampleMoving(at, true);
      for (var n = 0; n < 10000; n++) {
        var timer = dueTimer(), msg = dueMessage();
        var first = msg && (!timer || msg.at <= timer.at) ? msg : timer;
        if (!first || first.at > at) break;
        film = Math.max(film, first.at);
        try {
          if (first === msg) {
            nextMessage++;
            deliver(msg.message);
          } else {
            var x = timer.timer;
            if (x.repeat) x.due += Math.max(1, x.delay);
            else timers.delete(timer.id);
            x.fn.apply(W, x.args);
          }
        } catch (e) {
          warn('the widget: ' + e);
        }
        yield;
      }
      film = at;
      if (rafQueue.length) {
        runRaf();
        yield;
      }
      if (pageChanged()) settleStyles();
    }
  }
  function wallOf(timeS) {
    // (what was on air then had been handed over a moment before)
    var ms = timeS * 1000, out = ms - widget.on_air_ms;
    widget.pauses.forEach(function (p) { if (p.at_ms <= ms) out += p.len_ms; });
    return out;
  }
  function segmentAt(wall) {
    for (var i = widget.segments.length - 1; i >= 0; i--) {
      if (wall >= widget.segments[i][0] && wall < widget.segments[i][1]) return i;
    }
    return -1;
  }
  // the segment to load before the frame at `timeS` can be drawn (`null`: this page can)
  function needs(timeS) {
    if (!widget) return null;
    var wall = wallOf(timeS), k = segmentAt(wall);
    if (k < 0) return null;
    return k !== widget.segment || wall - widget.start < frameNo * FRAME - 1e-6 ? k : null;
  }
  function seekWidget(timeS, finish, later) {
    var wall = wallOf(timeS);
    var open = segmentAt(wall) === widget.segment;
    D.documentElement.toggleAttribute('data-lightair-off', !open);
    var at = wall - widget.start;
    var show = function () {
      film = Math.max(film, at);
      sampleMoving(at, false);
      var pending = [];
      pictures.forEach(function (p, src) {
        if (!p.done) pending.push({ what: 'the moving picture ' + src, wait: p.ready.then(function () { showMoving(at); }) });
      });
      showMoving(at);
      videos = videos.filter(function (r) { return r.canvas.isConnected; });
      videos.forEach(function (rec) {
        var draw = function () {
          if (!rec.info) return;
          var i = videoFrameIndex(rec, at / 1000, resolveTimes());
          if (i >= 0 && !drawVideo(rec, i)) return fetchFrame(rec, i).then(function () { drawVideo(rec, i); });
        };
        if (rec.info) {
          var w = draw();
          if (w) pending.push({ what: 'video ' + describe(rec.canvas), wait: w });
        } else {
          rec.loading = rec.loading || loadVideoInfo(rec);
          pending.push({ what: 'video ' + describe(rec.canvas), wait: rec.loading.then(draw) });
        }
      });
      var b = pending.length ? null : blocking();
      if (!pending.length && !b) return finish(null);
      if (b) pending.push({ what: b.what, wait: b.wait || delay(10) });
      later();
      settle(pending, RealDate.now()).then(finish);
    };
    if (!open) return show();
    var steps = run(at);
    if (!widget.async) {
      while (!steps.next().done);
      return show();
    }
    // promises run between tasks, as in a browser: each task in one of its own
    later();
    var channel = new MessageChannel();
    channel.port1.onmessage = function () {
      if (steps.next().done) {
        channel.port1.close();
        show();
      } else channel.port2.postMessage(0);
    };
    channel.port2.postMessage(0);
  }
  if (widget) {
    waitingMessages = widget.messages.map(function (m) { return [m[0] - widget.start, m[1]]; });
    // which answers are still to come, by the number the page asked with
    var answers = new Set();
    waitingMessages.forEach(function (m) { if (m[1].type === 'fetched') answers.add(m[1].ref); });
    W.__lightairReplay = {
      // its bridge runs: the page's random numbers are drawn from the seed from here, as on air
      begin: function () { rng = widget.seed | 0; },
      connect: function (fn) { receive = fn; },
      // an address asked for that wasn't on air (a setting changed): its latest answer
      fetch: function (url, ref) {
        if (answers.has(ref)) return;
        W.setTimeout(function () {
          var have = latestReplies[url];
          receive(have ? Object.assign({}, have, { ref: ref }) : { type: 'fetched', ref: ref, ok: false, error: 'not in the recording' });
        }, 0);
      },
      file: mediaUrl,
    };
    // it stays on its page: one leaving would stop its frames (the harness alone loads it again)
    if (W.navigation) {
      W.navigation.addEventListener('navigate', function (e) {
        if (!W.__lightairLoading && e.cancelable && !e.hashChange) e.preventDefault();
      });
    }
    changes = new MutationObserver(function (records) { changed = changed.concat(records); });
    changes.observe(D, { childList: true, subtree: true, attributes: true, characterData: true });
    // animations are stepped here, so what they really do says nothing
    ['animationstart', 'animationiteration', 'animationend', 'animationcancel', 'transitionrun', 'transitionstart', 'transitionend', 'transitioncancel'].forEach(function (n) {
      W.addEventListener(n, function (e) { if (e.isTrusted) e.stopImmediatePropagation(); }, true);
    });
  }

  // ---------------------------------------------------------------- the entry point

  function seek(timeS, n, done) {
    var sync = true;
    var pending = [];
    var warnings = [];
    var finish = function (err) {
      if (sync) {
        done(err || null);
      } else {
        send((err ? 'error:' + n + ':' + err : 'ready:' + n));
        done(err || null);
      }
    };
    if (!ready) {
      sync = false;
      loaded.then(function () { seek(timeS, n, done); });
      return false;
    }
    if (widget) {
      seekWidget(timeS, finish, function () { sync = false; });
      return sync;
    }
    try {
      if (!virtualTimers && W.__renderReady !== false) switchTimers();
      seed(timeS);
      var ms = timeS * 1000;
      if (virtualTimers) fireTimers(ms);
      film = ms;
      var times = resolveTimes();
      applyVisibility(times, timeS);
      seekTimelines(times, timeS);
      seekAnimations(times, timeS);
      seekLottie(timeS);
      // animation-frame callbacks (render loops) once, after everything else is seeked
      runRaf();
      sources.forEach(function (rec) {
        var st = sourceTime(rec, timeS, times);
        if (rec.controller) rec.controller.abort();
        rec.controller = new AbortController();
        var r;
        try {
          r = rec.s.render(st, rec.controller.signal);
        } catch (e) {
          warnings.push('frame source: ' + e);
        }
        if (r && typeof r.then === 'function') pending.push({ what: 'frame source on ' + describe(rec.s.element), wait: r });
      });
      adapters.forEach(function (rec) {
        var r = rec.a.seekFrame(Math.round(timeS * fps));
        if (r && typeof r.then === 'function') pending.push({ what: 'frame adapter ' + (rec.a.id || ''), wait: r });
      });
      if (W.__hf && typeof W.__hf.seek === 'function') {
        var h = W.__hf.seek(timeS);
        if (h && typeof h.then === 'function') pending.push({ what: 'window.__hf.seek', wait: h });
      }
      videos.forEach(function (rec) {
        if (!rec.info) return;
        var vt = timeIn(rec.canvas, timeS, times);
        var idx = videoFrameIndex(rec, vt, times);
        if (idx < 0) return;
        if (!drawVideo(rec, idx)) {
          pending.push({ what: 'video ' + describe(rec.canvas) + ' frame ' + idx, wait: fetchFrame(rec, idx).then(function () { drawVideo(rec, idx); }) });
        }
        // the next frames an export asks for, fetched while this one is taken
        for (var k = 1; k <= 3; k++) {
          var ni = videoFrameIndex(rec, vt + k / fps, times);
          if (ni >= 0 && ni !== idx) fetchFrame(rec, ni).catch(function () {});
        }
      });
    } catch (e) {
      warnings.push(String(e && e.stack ? e.stack.split('\n')[0] : e));
    }
    warnings.forEach(warn);
    var b = pending.length ? null : blocking();
    if (!pending.length && !b) {
      finish(null);
      return true;
    }
    if (b) pending.push({ what: b.what, wait: b.wait || delay(10) });
    sync = false;
    settle(pending, RealDate.now()).then(function (blocked) {
      finish(blocked);
    });
    return false;
  }

  // `lightair render --check`: the timed element that probably changed where two renders of a
  // frame differ (`box`: left, top, right, bottom, in the composition's CSS pixels), at `timeS`:
  // the topmost one shown there, found by looking at points across the box, else the last (the
  // innermost, painted over the rest) of those whose box meets it. `done(found or null)`.
  function which(timeS, box, done) {
    seek(timeS, 0, function () {
      var root = D.querySelector('[data-composition-id]');
      var timed = function (el) {
        var t = el && el.closest ? el.closest('[data-start],[data-composition-src]') : null;
        return t && t !== root && !t.closest('[data-lightair-off]') ? t : null;
      };
      var x0 = box[0], y0 = box[1], x1 = box[2], y1 = box[3];
      var votes = new Map();
      var inner = null;
      var N = 5;
      for (var i = 0; i < N; i++) {
        for (var j = 0; j < N; j++) {
          var x = x0 + ((x1 - x0) * (i + 0.5)) / N, y = y0 + ((y1 - y0) * (j + 0.5)) / N;
          var hits = D.elementsFromPoint(x, y);
          for (var k = 0; k < hits.length; k++) {
            var t = timed(hits[k]);
            if (t) {
              votes.set(t, (votes.get(t) || 0) + 1);
              if (!inner && i === 2 && j === 2) inner = hits[k];
              break;
            }
          }
        }
      }
      var meets = [];
      var all = D.querySelectorAll('[data-start],[data-composition-src]');
      for (var a = 0; a < all.length; a++) {
        var el = all[a];
        if (!timed(el) || timed(el) !== el) continue;
        var r = el.getBoundingClientRect();
        if (r.width > 0 && r.height > 0 && r.left <= x1 && r.right >= x0 && r.top <= y1 && r.bottom >= y0) meets.push(el);
      }
      var best = null, most = 0;
      votes.forEach(function (n, el) {
        if (n > most) { best = el; most = n; }
      });
      if (!best && meets.length) best = meets[meets.length - 1];
      if (!best) return done(null);
      var rb = best.getBoundingClientRect();
      var times;
      try {
        times = resolveTimes();
      } catch (e) {
        times = new Map();
      }
      var tm = times.get(best);
      done({
        element: describe(best),
        id: best.id || null,
        box: [Math.round(rb.left), Math.round(rb.top), Math.round(rb.right), Math.round(rb.bottom)],
        start: tm ? tm.start : null,
        duration: tm && isFinite(tm.duration) ? tm.duration : null,
        inside: inner && inner !== best ? describe(inner) : null,
        others: meets.filter(function (e) { return e !== best; }).map(describe).slice(0, 5),
      });
    });
  }

  W.__lightair = {
    seek: seek,
    needs: needs,
    which: which,
    loaded: loaded,
    info: info,
    loadError: function () { return loadError; },
    values: function () { return Object.assign({}, values); },
    getVariables: variablesOf,
    // holds frames until released (a page's own loading): `var done = __lightair.hold('data')`
    hold: function (label) {
      var id = holdNext++;
      holds.set(id, label || 'hold ' + id);
      return function () { holds.delete(id); };
    },
    release: function (handle) {
      if (typeof handle === 'function') handle();
      else holds.delete(handle);
    },
  };
  W.lightair = W.lightair || W.__lightair;
})();
