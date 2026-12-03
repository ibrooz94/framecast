/*! Framecast plugin: confetti. Shipped plugins are injected with the runtime.
 *  Use: data-confetti="1.2" on any element: a burst from that element at 1.2 s.
 *  On an empty element it bursts from the upper centre of the scene.
 *  Options: data-pieces, data-len, data-colors.
 *  The pieces live in their own layer over the scene, so the element keeps its layout.
 *  Shows how to write a plugin: build once, return a pure function of lt. */
Framecast.plugin("confetti", (el, c) => {
  const at = +c.value || 0, len = c.num("len", 3), n = c.num("pieces", 90);
  const colors = (c.d.colors || "var(--accent),#ffb703,#fb5607,#8338ec,#06d6a0").split(",");
  const r = c.rng(7);
  const scene = el.closest(".scene") || el.parentElement;
  const empty = !el.children.length && !el.textContent.trim();
  const layer = document.createElement("div");
  layer.style.cssText = "position:absolute;inset:0;pointer-events:none;overflow:hidden;z-index:5";
  scene.appendChild(layer);
  const bits = Array.from({ length: n }, (_, i) => {
    const b = document.createElement("i");
    b.style.cssText = `position:absolute;left:0;top:0;width:${14 + r() * 12}px;height:${8 + r() * 8}px;` +
      `background:${colors[i % colors.length]};border-radius:2px;opacity:0`;
    layer.appendChild(b);
    const a = r() * Math.PI * 2, v = 600 + r() * 900; // px/s
    return { b, vx: Math.cos(a) * v, vy: Math.sin(a) * v - 700, spin: (r() - 0.5) * 1440 };
  });
  // Burst origin in scene pixels (the canvas may be scaled, so undo the scale).
  const origin = () => {
    const sr = scene.getBoundingClientRect(), k = scene.offsetWidth / (sr.width || 1);
    if (empty) return [scene.offsetWidth / 2, scene.offsetHeight * 0.4];
    const er = el.getBoundingClientRect();
    return [(er.left + er.width / 2 - sr.left) * k, (er.top + er.height / 2 - sr.top) * k];
  };
  return (lt) => {
    const s = lt - at;
    const live = s >= 0 && s <= len;
    const [ox, oy] = live ? origin() : [0, 0];
    for (const p of bits) {
      if (!live) { p.b.style.opacity = 0; continue; }
      const x = ox + p.vx * s, y = oy + p.vy * s + 1400 * s * s; // gravity
      p.b.style.opacity = c.clamp((len - s) / 0.5);
      p.b.style.transform = `translate(${x}px,${y}px) rotate(${p.spin * s}deg)`;
    }
  };
});
