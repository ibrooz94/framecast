/*! Framecast plugin: confetti. Shipped plugins are injected with the runtime.
 *  Use: <div data-confetti="1.2"></div>  (burst at 1.2 s; data-count-pieces, data-len, data-colors)
 *  Shows how to write a plugin: build once, return a pure function of lt. */
Framecast.plugin("confetti", (el, c) => {
  const at = +c.value || 0, len = c.num("len", 3), n = c.num("pieces", 90);
  const colors = (c.d.colors || "var(--accent),#ffb703,#fb5607,#8338ec,#06d6a0").split(",");
  const r = c.rng(7);
  el.style.cssText += ";position:absolute;inset:0;pointer-events:none;overflow:hidden";
  const bits = Array.from({ length: n }, (_, i) => {
    const b = document.createElement("i");
    b.style.cssText = `position:absolute;left:50%;top:40%;width:${14 + r() * 12}px;height:${8 + r() * 8}px;` +
      `background:${colors[i % colors.length]};border-radius:2px;opacity:0`;
    el.appendChild(b);
    const a = r() * Math.PI * 2, v = 600 + r() * 900; // px/s
    return { b, vx: Math.cos(a) * v, vy: Math.sin(a) * v - 700, spin: (r() - 0.5) * 1440 };
  });
  return (lt) => {
    const s = lt - at;
    for (const p of bits) {
      if (s < 0 || s > len) { p.b.style.opacity = 0; continue; }
      const x = p.vx * s, y = p.vy * s + 1400 * s * s; // gravity
      p.b.style.opacity = c.clamp((len - s) / 0.5);
      p.b.style.transform = `translate(${x}px,${y}px) rotate(${p.spin * s}deg)`;
    }
  };
});
