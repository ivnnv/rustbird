// Records WebGPU queue submits and pointer events, to time first frame and click-to-redraw.
(() => {
  if (typeof GPUQueue === "undefined") return;
  const P = (globalThis.__rb = { n: 0, first: null, last: null, downs: [], subs: [] });
  const orig = GPUQueue.prototype.submit;
  GPUQueue.prototype.submit = function (...a) {
    const t = performance.now();
    if (P.first === null) P.first = t;
    P.last = t;
    P.n++;
    if (P.subs.length < 20000) P.subs.push(t);
    return orig.apply(this, a);
  };
  addEventListener("pointerdown", () => P.downs.push(performance.now()), true);
  // First submit after the latest pointerdown.
  P.clickLatency = () => {
    const d = P.downs[P.downs.length - 1];
    const s = P.subs.find((t) => t > d);
    return s === undefined ? null : Math.round(s - d);
  };
  // Submit intervals in [a, b] ms: median and p95, a proxy for frame pacing while scrolling.
  P.pacing = (a, b) => {
    const s = P.subs.filter((t) => t >= a && t <= b);
    const d = s.slice(1).map((t, i) => t - s[i]).sort((x, y) => x - y);
    if (!d.length) return null;
    return { frames: s.length, median: Math.round(d[d.length >> 1]), p95: Math.round(d[Math.floor(d.length * 0.95)]) };
  };
})();
