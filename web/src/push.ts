import { api } from "./api";
import { swRegistration } from "./pwa/register";

export type PushDevice = { id: number; label: string; created_at: number };

export function pushSupported(): boolean {
  return "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
}

function keyBytes(b64url: string): Uint8Array {
  const b64 = b64url.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (b64url.length % 4)) % 4);
  return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
}

function deviceLabel(): string {
  const ua = navigator.userAgent;
  const os = /iPhone|iPad/.test(ua) ? "iOS" : /Android/.test(ua) ? "Android" : /Mac/.test(ua) ? "macOS" : /Windows/.test(ua) ? "Windows" : /Linux/.test(ua) ? "Linux" : "";
  const br = /Edg\//.test(ua) ? "Edge" : /Firefox\//.test(ua) ? "Firefox" : /Chrome\//.test(ua) ? "Chrome" : /Safari\//.test(ua) ? "Safari" : "Browser";
  return [br, os].filter(Boolean).join(" · ");
}

/**
 * Ask for permission, subscribe this browser and register it with the server. Call it straight from a tap: iOS
 * (and Safari) only show the permission prompt for a user gesture, so nothing may be awaited before asking.
 */
export async function enablePush(): Promise<number> {
  const perm = await Notification.requestPermission();
  if (perm !== "granted") throw new Error("permission");
  const reg = await swRegistration();
  await navigator.serviceWorker.ready;
  const { public_key } = await api<{ public_key: string }>("GET", "/push/key");
  let sub = await reg.pushManager.getSubscription();
  if (!sub) sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: keyBytes(public_key) as BufferSource });
  const r = await api<{ id: number }>("POST", "/push", { subscription: sub.toJSON(), label: deviceLabel() });
  return r.id;
}

/** Whether this browser already has a push subscription (it may belong to a device listed on the Channels page). */
export async function pushSubscribed(): Promise<boolean> {
  if (!pushSupported() || Notification.permission !== "granted") return false;
  const reg = await navigator.serviceWorker.getRegistration();
  return !!(await reg?.pushManager.getSubscription());
}

/** A notification shown by this device itself, without the server: checks that the device can show them. */
export async function localTestNotification(title: string, body: string): Promise<void> {
  const reg = await swRegistration();
  await navigator.serviceWorker.ready;
  await reg.showNotification(title, { body, icon: "/icon-192.png", badge: "/icons/badge-96.png", data: { url: "/#live/alerts" } });
}
