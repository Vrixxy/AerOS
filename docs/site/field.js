/* The leaf and the cell pattern around it, drawn with WebGL 2. Exposes window.leafField(canvas), or null. */
window.leafField = (canvas) => {
  const gl = canvas.getContext("webgl2", { alpha: true, premultipliedAlpha: true, antialias: false });
  if (!gl) return null;
  const W = 420, H = 280;

  const vert = `#version 300 es
  in vec2 a; void main() { gl_Position = vec4(a, 0., 1.); }`;
  const frag = `#version 300 es
  precision highp float;
  uniform sampler2D shape; uniform vec2 size; uniform float time, wipe, ring, fill, shown, open; uniform vec4 leaf; uniform vec2 tilt; uniform vec3 ink, blue;
  out vec4 color;
  float hash(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
  float noise(vec2 p) { vec2 i = floor(p), f = fract(p); f = f * f * f * (f * (f * 6. - 15.) + 10.);
    return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + 1.), f.x), f.y); }
  float cells(vec2 p) { return noise(p) * .68 + noise(p * 2.1 + 7.) * .32; }
  vec3 metal(vec3 n) {
    vec3 r = reflect(vec3(0, 0, -1), n);
    float y = r.y + .22 * sin(r.x * 3.1 + 1.);
    float v = mix(.07, .80, smoothstep(-.30, .02, y)); v = mix(v, .30, smoothstep(.10, .34, y)); v = mix(v, .97, smoothstep(.42, .70, y));
    vec3 c = v * vec3(1., .985, .95);
    c = mix(c, blue * 1.1, .72 * smoothstep(.25, .75, r.x) * smoothstep(.5, -.35, r.y));
    return c + pow(max(dot(r, normalize(vec3(-.5, .75, .55))), 0.), 42.) * .7;
  }
  vec3 clay(vec3 n) {
    float d = max(dot(n, normalize(vec3(-.45, .75, .62))), 0.);
    return mix(vec3(.50, .51, .53), vec3(.955, .955, .95), smoothstep(-.05, .95, d)) + .10 * pow(max(n.z, 0.), 4.) - .06 * smoothstep(0., .8, n.x);
  }
  void main() {
    vec2 px = gl_FragCoord.xy, q = (px - size * .5) / min(size.x, size.y);
    vec4 out4 = vec4(0.);

    /* cells: closed islands inside a ring, thinner towards its edge */
    float d = length(q), edge = max(fwidth(d), 1e-5);
    float field = cells(q * 6.4 + vec2(time * .05, -time * .035)) - .45;
    float wall = max(smoothstep(ring * .74, ring, d) * .7, smoothstep(.27, .10, d) * .5 * (1. - open));
    float v = field - wall + open * .07;
    float w = max(fwidth(v), 1e-5);
    float inside = smoothstep(-w, w, v) * step(d, ring);
    float line = 1. - smoothstep(.6, 1.5, abs(v) / w);
    float angle = atan(q.y, q.x), many = 46., slot = floor((angle + 3.14159) / 6.28318 * many);
    float pick = hash(vec2(slot, 3.)), at = (slot + .5) / many * 6.28318 - 3.14159, far = ring * (1.03 + .06 * pick);
    vec2 e = q - far * vec2(cos(at), sin(at)); e = mat2(cos(at), -sin(at), sin(at), cos(at)) * e;
    float dot1 = length(e / vec2(.55, 1.2)) - ring * .021 * pick;
    line = max(line, 1. - smoothstep(.6, 1.5, abs(dot1) / edge)); inside = max(inside, smoothstep(edge, -edge, dot1));
    float rim = (1. - smoothstep(.5, 1.5, abs(d - ring * 1.13) / edge)) * fill;
    out4 = vec4(ink, 1.) * max(line * (1. - fill), rim) * shown;
    out4 = mix(out4, vec4(blue, 1.), inside * fill * shown);

    /* leaf */
    vec2 l = (px - leaf.xy) / leaf.z; float s = sin(leaf.w), c = cos(leaf.w); l = mat2(c, -s, s, c) * l;
    l.x /= cos(tilt.x); l.y /= cos(tilt.y);
    vec2 uv = l * vec2(1., 1.5) + .5;
    if (all(greaterThan(uv, vec2(0.))) && all(lessThan(uv, vec2(1.)))) {
      float h = texture(shape, uv).z; uv += vec2(sin(tilt.x), sin(tilt.y)) * h * .055;
      vec4 t = texture(shape, uv); float a = smoothstep(.5 - max(fwidth(t.w), .02), .5 + max(fwidth(t.w), .02), t.w);
      vec3 n = vec3(t.xy, sqrt(max(1. - dot(t.xy, t.xy), .02)));
      n.xy = mat2(c, s, -s, c) * n.xy; n.xz += vec2(tilt.x, 0.) * n.z; n.y += tilt.y * n.z; n = normalize(n);
      float front = (l.x * .45 - l.y) * .9 + noise(l * 9.) * .16;
      float m = smoothstep(-.02, .02, front - mix(-.62, .85, 1. - wipe));
      vec3 col = mix(metal(n), clay(n), m); col += (hash(px) - .5) * .05; col *= mix(.55, 1., smoothstep(0., .22, t.z));
      out4 = mix(out4, vec4(clamp(col, 0., 1.), 1.), a);
    }
    color = out4;
  }`;
  const make = (type, src) => { const s = gl.createShader(type); gl.shaderSource(s, src); gl.compileShader(s); if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s)); return s; };
  const prog = gl.createProgram();
  try { gl.attachShader(prog, make(gl.VERTEX_SHADER, vert)); gl.attachShader(prog, make(gl.FRAGMENT_SHADER, frag)); } catch (e) { console.warn(e); return null; }
  gl.linkProgram(prog); if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return null;
  gl.useProgram(prog);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer()); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.bindAttribLocation(prog, 0, "a"); gl.vertexAttribPointer(gl.getAttribLocation(prog, "a"), 2, gl.FLOAT, false, 0, 0);
  const at = {}; const u = (n) => (at[n] ??= gl.getUniformLocation(prog, n));

  /* Distance to the leaf's outline, turned into a rounded height and its slopes */
  const distance = (solid) => {
    const INF = 1e9, g = new Float64Array(W * H), line = (n, get, set) => {
      const f = new Float64Array(n), v = new Int32Array(n), z = new Float64Array(n + 1); let k = 0;
      for (let i = 0; i < n; i++) f[i] = get(i);
      z[0] = -INF; z[1] = INF;
      for (let i = 1; i < n; i++) { let s; do { const r = v[k]; s = (f[i] + i * i - f[r] - r * r) / (2 * i - 2 * r); } while (s <= z[k] && --k > -1); k++; v[k] = i; z[k] = s; z[k + 1] = INF; }
      k = 0; for (let i = 0; i < n; i++) { while (z[k + 1] < i) k++; const r = i - v[k]; set(i, r * r + f[v[k]]); }
    };
    for (let i = 0; i < g.length; i++) g[i] = solid[i] ? 1e7 : 0;
    for (let x = 0; x < W; x++) line(H, (y) => g[y * W + x], (y, d) => (g[y * W + x] = d));
    for (let y = 0; y < H; y++) line(W, (x) => g[y * W + x], (x, d) => (g[y * W + x] = d));
    return g.map(Math.sqrt);
  };
  const blur = (src, r) => {
    let a = Float32Array.from(src), b = new Float32Array(W * H);
    for (let pass = 0; pass < 2; pass++) {
      for (let y = 0; y < H; y++) for (let x = 0, sum = 0; x < W + r; x++) { if (x < W) sum += a[y * W + x]; if (x > 2 * r) sum -= a[y * W + x - 2 * r - 1]; if (x >= r) b[y * W + x - r] = sum / (2 * r + 1); }
      for (let x = 0; x < W; x++) for (let y = 0, sum = 0; y < H + r; y++) { if (y < H) sum += b[y * W + x]; if (y > 2 * r) sum -= b[(y - 2 * r - 1) * W + x]; if (y >= r) a[(y - r) * W + x] = sum / (2 * r + 1); }
    }
    return a;
  };
  const load = new Promise((done) => {
    const img = new Image();
    img.onload = () => {
      const c = document.createElement("canvas"); c.width = W; c.height = H; const g = c.getContext("2d");
      g.drawImage(img, 10, 7, W - 20, H - 14); const d = g.getImageData(0, 0, W, H).data, cover = new Float32Array(W * H), solid = new Uint8Array(W * H);
      for (let i = 0; i < cover.length; i++) { cover[i] = d[i * 4 + 3] / 255; solid[i] = cover[i] > .5 ? 1 : 0; }
      const dist = distance(solid), R = 34; let h = new Float32Array(W * H);
      for (let i = 0; i < h.length; i++) { const t = Math.min(dist[i] / R, 1); h[i] = Math.sqrt(1 - (1 - t) * (1 - t)); }
      const fine = blur(h, 2), big = blur(h, 9); h = h.map((_, i) => solid[i] ? fine[i] * .62 + big[i] * .55 : fine[i] * .62 + big[i] * .55);
      const soft = blur(cover, 1), out = new Float32Array(W * H * 4), k = 24;
      for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
        const i = y * W + x, L = h[y * W + Math.max(x - 1, 0)], Rr = h[y * W + Math.min(x + 1, W - 1)], T = h[Math.max(y - 1, 0) * W + x], B = h[Math.min(y + 1, H - 1) * W + x];
        const nx = (L - Rr) * k * .5, ny = (B - T) * k * .5, m = 1 / Math.hypot(nx, ny, 1), o = ((H - 1 - y) * W + x) * 4;
        out[o] = nx * m; out[o + 1] = ny * m; out[o + 2] = h[i]; out[o + 3] = soft[i];
      }
      gl.bindTexture(gl.TEXTURE_2D, gl.createTexture()); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, W, H, 0, gl.RGBA, gl.FLOAT, out);
      for (const [p, v] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]) gl.texParameteri(gl.TEXTURE_2D, p, v);
      done(true);
    };
    img.onerror = () => done(false); img.src = "site/logo.svg";
  });
  const rgb = (name) => { const c = document.createElement("canvas").getContext("2d", { willReadFrequently: true }); c.fillStyle = getComputedStyle(document.documentElement).getPropertyValue(name); c.fillRect(0, 0, 1, 1); return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3).map((v) => v / 255); };
  let ink = rgb("--line"), blue = rgb("--blue"), ready = false;
  load.then((ok) => (ready = ok));
  return {
    load,
    colors() { ink = rgb("--line"); blue = rgb("--blue"); },
    draw(s) {
      const ratio = Math.min(devicePixelRatio || 1, 1.5), w = Math.round(canvas.clientWidth * ratio), h = Math.round(canvas.clientHeight * ratio);
      if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
      gl.viewport(0, 0, w, h); gl.uniform2f(u("size"), w, h);
      for (const k of ["time", "wipe", "ring", "fill", "shown", "open"]) gl.uniform1f(u(k), s[k]);
      gl.uniform4f(u("leaf"), s.x * ratio, h - s.y * ratio, (ready ? s.width : .01) * ratio, s.turn); gl.uniform2f(u("tilt"), s.tiltX, s.tiltY);
      gl.uniform3fv(u("ink"), ink); gl.uniform3fv(u("blue"), blue); gl.drawArrays(gl.TRIANGLES, 0, 3);
    },
  };
};
