// SealPilot service worker: shows push messages as notifications. It caches nothing.
self.addEventListener("push", (event) => {
  let data = { title: "SealPilot", body: "" };
  try {
    data = { ...data, ...event.data.json() };
  } catch {
    if (event.data) data.body = event.data.text();
  }
  // A link to this app in the text (a trade to write notes on, a position to plan) opens on click.
  const link = (String(data.body).match(/https?:\/\/\S+/) || [])[0];
  const url = link && link.startsWith(self.location.origin + "/") ? link : "/";
  event.waitUntil(
    self.registration.showNotification(data.title, { body: data.body, icon: "/icon-192.png", badge: "/icon-192.png", tag: undefined, renotify: false, data: { url } }),
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((list) => {
      const url = (event.notification.data && event.notification.data.url) || "/";
      for (const c of list) {
        if ("focus" in c) {
          if (url !== "/" && "navigate" in c) return c.navigate(url).then((w) => (w || c).focus());
          return c.focus();
        }
      }
      return self.clients.openWindow(url);
    }),
  );
});
