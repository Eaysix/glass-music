// Glass Music: API para extensiones de metadatos y letras.
// Compatible con el subconjunto síncrono (estilo Goja) que usan las extensiones de
// Mornye/SpotiFLAC. Todo pasa por __glassHost, que valida permisos en Rust.
(function () {
  "use strict";
  const host = globalThis.__glassHost;
  delete globalThis.__glassHost;

  function call(op, args) {
    const out = JSON.parse(
      host(op, JSON.stringify(args === undefined ? null : args)),
    );
    if (out.error !== undefined) throw new Error(out.error);
    return out.ok;
  }

  // --- UTF-8 y base64 -------------------------------------------------------
  function utf8Encode(text) {
    const s = String(text);
    const out = [];
    for (let i = 0; i < s.length; i++) {
      let c = s.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
        const d = s.charCodeAt(i + 1);
        if (d >= 0xdc00 && d <= 0xdfff) {
          c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00);
          i++;
        }
      }
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000)
        out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else
        out.push(
          0xf0 | (c >> 18),
          0x80 | ((c >> 12) & 63),
          0x80 | ((c >> 6) & 63),
          0x80 | (c & 63),
        );
    }
    return new Uint8Array(out);
  }
  function utf8Decode(bytes) {
    const b = toByteArray(bytes);
    let out = "";
    for (let i = 0; i < b.length;) {
      const c = b[i++];
      let code;
      if (c < 0x80) code = c;
      else if (c >= 0xc0 && c < 0xe0) code = ((c & 31) << 6) | (b[i++] & 63);
      else if (c >= 0xe0 && c < 0xf0)
        code = ((c & 15) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63);
      else
        code =
          ((c & 7) << 18) |
          ((b[i++] & 63) << 12) |
          ((b[i++] & 63) << 6) |
          (b[i++] & 63);
      out += String.fromCodePoint(code || 0xfffd);
    }
    return out;
  }
  function toByteArray(value) {
    if (value === undefined || value === null) return [];
    if (typeof value === "string") return Array.from(utf8Encode(value));
    if (value instanceof ArrayBuffer) return Array.from(new Uint8Array(value));
    if (ArrayBuffer.isView(value))
      return Array.from(
        new Uint8Array(value.buffer, value.byteOffset, value.byteLength),
      );
    if (Array.isArray(value)) return value.map((n) => n & 255);
    return Array.from(utf8Encode(String(value)));
  }
  const B64 =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  function base64FromBytes(value) {
    const b = toByteArray(value);
    let out = "";
    for (let i = 0; i < b.length; i += 3) {
      const n = (b[i] << 16) | ((b[i + 1] || 0) << 8) | (b[i + 2] || 0);
      out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
      out += i + 1 < b.length ? B64[(n >> 6) & 63] : "=";
      out += i + 2 < b.length ? B64[n & 63] : "=";
    }
    return out;
  }
  function bytesFromBase64(text) {
    const s = String(text).replace(/[^A-Za-z0-9+/]/g, "");
    const out = [];
    for (let i = 0; i < s.length; i += 4) {
      const n =
        (B64.indexOf(s[i]) << 18) |
        (B64.indexOf(s[i + 1]) << 12) |
        ((B64.indexOf(s[i + 2]) & 63) << 6) |
        (B64.indexOf(s[i + 3]) & 63);
      out.push((n >> 16) & 255);
      if (i + 2 < s.length) out.push((n >> 8) & 255);
      if (i + 3 < s.length) out.push(n & 255);
    }
    return new Uint8Array(out);
  }
  globalThis.btoa = (text) => {
    const s = String(text);
    const bytes = [];
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      if (c > 255) throw new Error("btoa: carácter fuera de Latin-1");
      bytes.push(c);
    }
    return base64FromBytes(bytes);
  };
  globalThis.atob = (text) =>
    Array.from(bytesFromBase64(text), (c) => String.fromCharCode(c)).join("");
  globalThis.TextEncoder = class TextEncoder {
    get encoding() {
      return "utf-8";
    }
    encode(text) {
      return utf8Encode(text === undefined ? "" : text);
    }
  };
  globalThis.TextDecoder = class TextDecoder {
    get encoding() {
      return "utf-8";
    }
    decode(bytes) {
      return utf8Decode(bytes);
    }
  };

  // --- URL y URLSearchParams (subconjunto) ----------------------------------
  const enc = (s) => encodeURIComponent(s).replace(/%20/g, "+");
  const dec = (s) => {
    try {
      return decodeURIComponent(s.replace(/\+/g, " "));
    } catch (e) {
      return s;
    }
  };
  class URLSearchParams {
    constructor(init) {
      this._list = [];
      if (typeof init === "string") {
        for (const part of init.replace(/^\?/, "").split("&")) {
          if (!part) continue;
          const i = part.indexOf("=");
          this._list.push(
            i < 0
              ? [dec(part), ""]
              : [dec(part.slice(0, i)), dec(part.slice(i + 1))],
          );
        }
      } else if (Array.isArray(init)) {
        for (const [k, v] of init) this._list.push([String(k), String(v)]);
      } else if (init && typeof init === "object") {
        for (const k of Object.keys(init))
          this._list.push([k, String(init[k])]);
      }
    }
    append(k, v) {
      this._list.push([String(k), String(v)]);
    }
    set(k, v) {
      this.delete(k);
      this.append(k, v);
    }
    get(k) {
      const e = this._list.find((p) => p[0] === k);
      return e ? e[1] : null;
    }
    getAll(k) {
      return this._list.filter((p) => p[0] === k).map((p) => p[1]);
    }
    has(k) {
      return this._list.some((p) => p[0] === k);
    }
    delete(k) {
      this._list = this._list.filter((p) => p[0] !== k);
    }
    forEach(fn) {
      for (const [k, v] of this._list) fn(v, k, this);
    }
    entries() {
      return this._list.map((p) => [p[0], p[1]])[Symbol.iterator]();
    }
    keys() {
      return this._list.map((p) => p[0])[Symbol.iterator]();
    }
    values() {
      return this._list.map((p) => p[1])[Symbol.iterator]();
    }
    [Symbol.iterator]() {
      return this.entries();
    }
    toString() {
      return this._list.map(([k, v]) => enc(k) + "=" + enc(v)).join("&");
    }
  }
  globalThis.URLSearchParams = URLSearchParams;
  class URL {
    constructor(input, base) {
      let s = String(input);
      if (!/^[a-z][a-z0-9+.-]*:/i.test(s)) {
        if (base === undefined) throw new TypeError("URL inválida: " + s);
        const b = new URL(base);
        s = s.startsWith("//")
          ? b.protocol + s
          : s.startsWith("/")
            ? b.origin + s
            : s.startsWith("?")
              ? b.origin + b.pathname + s
              : b.origin + b.pathname.replace(/[^/]*$/, "") + s;
      }
      const m =
        /^([a-z][a-z0-9+.-]*:)\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/i.exec(s);
      if (!m) throw new TypeError("URL inválida: " + s);
      this.protocol = m[1].toLowerCase();
      this.host = m[2].toLowerCase();
      const hp = /^(.*?)(?::(\d+))?$/.exec(this.host);
      this.hostname = hp[1];
      this.port = hp[2] || "";
      this.pathname = m[3] || "/";
      this.searchParams = new URLSearchParams(m[4] || "");
      this.hash = m[5] || "";
    }
    get origin() {
      return this.protocol + "//" + this.host;
    }
    get search() {
      const q = this.searchParams.toString();
      return q ? "?" + q : "";
    }
    get href() {
      return this.origin + this.pathname + this.search + this.hash;
    }
    toString() {
      return this.href;
    }
    toJSON() {
      return this.href;
    }
  }
  globalThis.URL = URL;

  // --- Registro -------------------------------------------------------------
  function format(value) {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.message;
    try {
      return JSON.stringify(value);
    } catch (e) {
      return String(value);
    }
  }
  const logAt =
    (level) =>
    (...args) =>
      call("log", { level, message: args.map(format).join(" ") });
  const log = {
    debug: logAt("debug"),
    info: logAt("info"),
    warn: logAt("warn"),
    error: logAt("error"),
  };
  globalThis.log = log;
  globalThis.console = {
    log: log.info,
    info: log.info,
    debug: log.debug,
    warn: log.warn,
    error: log.error,
  };

  // --- HTTP síncrono ---------------------------------------------------------
  function requestBody(body) {
    if (body === undefined || body === null) return {};
    if (typeof body === "string") return { body };
    if (
      body instanceof ArrayBuffer ||
      ArrayBuffer.isView(body) ||
      Array.isArray(body)
    )
      return { bodyBase64: base64FromBytes(body) };
    if (body instanceof URLSearchParams) return { body: body.toString() };
    return { body: JSON.stringify(body) };
  }
  function request(url, options) {
    const o = options || {};
    const headers = {};
    const source = o.headers || {};
    if (
      typeof source.forEach === "function" &&
      !Array.isArray(source) &&
      source.constructor !== Object
    )
      source.forEach((v, k) => {
        headers[k] = String(v);
      });
    else for (const k of Object.keys(source)) headers[k] = String(source[k]);
    return call(
      "http",
      Object.assign(
        {
          url: String(url),
          method: String(o.method || "GET").toUpperCase(),
          headers,
          binary: !!o.binary,
        },
        requestBody(o.body),
      ),
    );
  }
  const http = {
    request,
    get: (url, headers) => request(url, { method: "GET", headers }),
    post: (url, body, headers) =>
      request(url, { method: "POST", body, headers }),
    put: (url, body, headers) => request(url, { method: "PUT", body, headers }),
    patch: (url, body, headers) =>
      request(url, { method: "PATCH", body, headers }),
    delete: (url, headers) => request(url, { method: "DELETE", headers }),
    head: (url, headers) => request(url, { method: "HEAD", headers }),
  };
  globalThis.http = http;
  globalThis.fetch = function (url, options) {
    const r = request(url, Object.assign({}, options, { binary: true }));
    const bytes = () => bytesFromBase64(r.bodyBase64 || "");
    return {
      ok: !!r.ok,
      status: r.statusCode,
      statusCode: r.statusCode,
      statusText: r.error || "",
      url: r.url,
      error: r.error,
      headers: {
        get: (name) => (r.headers || {})[String(name).toLowerCase()] ?? null,
        has: (name) => String(name).toLowerCase() in (r.headers || {}),
        forEach: (fn) =>
          Object.keys(r.headers || {}).forEach((k) => fn(r.headers[k], k)),
      },
      text: () => r.body,
      json: () => JSON.parse(r.body),
      arrayBuffer: () => bytes().buffer,
      bytes,
    };
  };

  // --- Almacenamiento, utilidades y coincidencias ----------------------------
  globalThis.storage = {
    get: (key, fallback) => {
      const v = call("storage.get", { key: String(key) });
      return v === null || v === undefined
        ? fallback === undefined
          ? null
          : fallback
        : v;
    },
    set: (key, value) => call("storage.set", { key: String(key), value }),
    remove: (key) => call("storage.remove", { key: String(key) }),
    delete: (key) => call("storage.remove", { key: String(key) }),
  };
  const hash = (alg, data, key, output) =>
    call("hash", {
      alg,
      data: toByteArray(data),
      key: key === undefined ? null : toByteArray(key),
      output: output || "hex",
    });
  const agents = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:142.0) Gecko/20100101 Firefox/142.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.6 Safari/605.1.15",
  ];
  globalThis.utils = {
    randomUserAgent: () => agents[Math.floor(Math.random() * agents.length)],
    sleep: (ms) => call("sleep", { ms: Math.max(0, Number(ms) || 0) }),
    isRequestCancelled: () => false,
    md5: (data) => hash("md5", data),
    sha1: (data) => hash("sha1", data),
    sha256: (data) => hash("sha256", data),
    hmacSHA256: (message, key) => hash("sha256", message, key),
    hmacSHA256Base64: (message, key) => hash("sha256", message, key, "base64"),
    hmacSHA1: (key, message) => hash("sha1", message, key, "bytes"),
    base64Encode: (data) => base64FromBytes(data),
    base64Decode: (text) => utf8Decode(bytesFromBase64(text)),
    encodeURIComponent: (s) => encodeURIComponent(s),
  };
  function normalize(text) {
    return String(text || "")
      .normalize("NFKC")
      .toLowerCase()
      .replace(/\(.*?\)|\[.*?\]/g, " ")
      .replace(/[^\p{L}\p{N}]+/gu, " ")
      .trim();
  }
  function similarity(a, b) {
    const x = normalize(a),
      y = normalize(b);
    if (!x && !y) return 1;
    if (!x || !y) return 0;
    if (x === y) return 1;
    const prev = Array.from({ length: y.length + 1 }, (_, i) => i);
    for (let i = 1; i <= x.length; i++) {
      let diag = prev[0];
      prev[0] = i;
      for (let j = 1; j <= y.length; j++) {
        const tmp = prev[j];
        prev[j] = Math.min(
          prev[j] + 1,
          prev[j - 1] + 1,
          diag + (x[i - 1] === y[j - 1] ? 0 : 1),
        );
        diag = tmp;
      }
    }
    return 1 - prev[y.length] / Math.max(x.length, y.length);
  }
  globalThis.matching = { normalize, compareStrings: similarity, similarity };
  globalThis.gobackend = {
    getLocalTime: () => {
      const d = new Date();
      return {
        timestamp: d.getTime(),
        offsetMinutes: -d.getTimezoneOffset(),
        iso: d.toISOString(),
      };
    },
  };

  // --- Registro de la extensión e invocación --------------------------------
  let registered = null;
  globalThis.registerExtension = function (value) {
    if (!value || typeof value !== "object")
      throw new Error("registerExtension necesita un objeto.");
    registered = value;
  };
  globalThis.__glassInvoke = function (method, payload) {
    try {
      const input = JSON.parse(payload);
      const extension = registered || globalThis.extension;
      if (!extension)
        return JSON.stringify({
          error: "La extensión no llamó a registerExtension.",
        });
      let name = method;
      if (name === "getPlaylist" && typeof extension.getPlaylist !== "function")
        name = "getAlbum";
      if (typeof extension[name] !== "function")
        return JSON.stringify({ ok: null, missing: true });
      if (typeof extension.initialize === "function")
        extension.initialize(input.settings || {});
      let result;
      try {
        result = extension[name].apply(extension, input.args || []);
      } finally {
        if (typeof extension.cleanup === "function") {
          try {
            extension.cleanup();
          } catch (e) {
            log.warn("cleanup:", e);
          }
        }
      }
      if (result && typeof result.then === "function")
        return JSON.stringify({
          error: "Glass Music no admite funciones asíncronas en extensiones.",
        });
      return JSON.stringify({ ok: result === undefined ? null : result });
    } catch (e) {
      return JSON.stringify({ error: (e && e.message) || String(e) });
    }
  };
})();
