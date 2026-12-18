// The demo has no push notifications. A browser that registered the real app's service worker on
// this address before it became the demo gets this one instead: it removes itself and shows nothing.
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => {
  event.waitUntil(self.registration.unregister());
});
