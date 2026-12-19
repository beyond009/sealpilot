// The document of every sandbox frame. No imports: the smoke test and the server-side CSP
// tooling read BOOTSTRAP from this file directly.

/**
 * The frame's own policy. Scripts only from inline (the bootstrap) and blob: (the runtime and the
 * plugin bundle, which arrive as text over postMessage); no network of any kind.
 * Stricter than RFC 0001 §9 in four places: worker-src (would otherwise fall back to script-src
 * and allow blob: workers), font-src data: (the bundled Archivo face), form-action and base-uri.
 */
export const SANDBOX_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline' blob:",
  "style-src 'unsafe-inline'",
  "img-src data: blob:",
  "connect-src 'none'",
  "font-src data:",
  "worker-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
].join("; ");

/** sandbox attribute: scripts only. No allow-same-origin (opaque origin), no popups, forms, top navigation, modals or downloads. */
export const SANDBOX_FLAGS = "allow-scripts";

/**
 * Runs first in the frame: hides WebRTC (connect-src does not cover it), says hello, loads the
 * runtime it gets back as a blob: script, and hands it the init value.
 */
export const BOOTSTRAP = `(function () {
  "use strict";
  var P = window.parent;
  ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel", "RTCRtpSender", "RTCRtpReceiver", "RTCRtpTransceiver"].forEach(function (k) {
    try { Object.defineProperty(window, k, { value: undefined, writable: false, configurable: false }); } catch (e) {}
  });
  function onInit(e) {
    if (e.source !== P) return;
    var d = e.data;
    if (!d || d.v !== 1 || d.id !== 0 || typeof d.ok !== "boolean") return;
    removeEventListener("message", onInit);
    if (!d.ok) return;
    var init = d.value;
    var st = document.createElement("style");
    st.textContent = String(init.css);
    document.head.appendChild(st);
    Object.defineProperty(window, "__sealpilotInit", { value: init, configurable: true });
    var s = document.createElement("script");
    s.src = URL.createObjectURL(new Blob([String(init.runtime)], { type: "text/javascript" }));
    s.onerror = function () { P.postMessage({ v: 1, id: 1, op: "frame.error", args: { phase: "boot", message: "runtime did not load" } }, "*"); };
    document.head.appendChild(s);
  }
  addEventListener("message", onInit);
  P.postMessage({ v: 1, id: 0, op: "frame.hello", args: {} }, "*");
})();`;

/**
 * 'sha256-...' of BOOTSTRAP. The srcdoc frame inherits the host page's CSP as well as its own, so
 * the host's script-src must allow this hash and blob: (see README, "Host page CSP").
 * A unit test keeps it in step with BOOTSTRAP.
 */
export const BOOTSTRAP_SHA256 = "sha256-xl18r3Hg2ckfyG9x1BFPmIeJKgJOmeRrPvA5mwojkZA=";

export function buildSrcdoc(): string {
  return (
    "<!doctype html><html><head><meta charset=\"utf-8\">" +
    `<meta http-equiv="Content-Security-Policy" content="${SANDBOX_CSP}">` +
    '<meta name="color-scheme" content="light dark">' +
    "<style>html,body{margin:0;background:transparent}#root{display:flow-root}</style>" +
    `</head><body class="sp-frame"><div id="root"></div><script>${BOOTSTRAP}</script></body></html>`
  );
}
