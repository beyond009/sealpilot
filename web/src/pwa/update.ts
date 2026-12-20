// "A new version is available": the build's service worker carries the build id (a hash of every built file), so a
// new build is a new worker; the browser installs it next to the running one and it waits. The page then offers a
// reload, which lets it take over. Works on any registration-like object, so update.test.ts drives it with fakes.

export interface WorkerLike {
  state: string;
  postMessage(message: unknown): void;
  addEventListener(type: "statechange", listener: () => void): void;
  removeEventListener?(type: "statechange", listener: () => void): void;
}

export interface RegistrationLike {
  waiting: WorkerLike | null;
  installing: WorkerLike | null;
  addEventListener(type: "updatefound", listener: () => void): void;
  removeEventListener?(type: "updatefound", listener: () => void): void;
  update(): Promise<unknown>;
}

/**
 * Calls `onUpdate` with a worker that is installed and waiting while another one controls the page: a new build.
 * The very first install (nothing controls the page yet) is not an update. Returns a function that stops watching.
 */
export function watchForUpdate(reg: RegistrationLike, hasController: () => boolean, onUpdate: (w: WorkerLike) => void): () => void {
  let done = false;
  const fire = (w: WorkerLike) => {
    if (done || !hasController()) return;
    done = true;
    onUpdate(w);
  };
  if (reg.waiting) fire(reg.waiting);
  const tracked: { w: WorkerLike; l: () => void }[] = [];
  const onFound = () => {
    const w = reg.installing;
    if (!w) return;
    const l = () => {
      if (w.state === "installed") fire(w);
    };
    tracked.push({ w, l });
    w.addEventListener("statechange", l);
  };
  reg.addEventListener("updatefound", onFound);
  return () => {
    done = true;
    reg.removeEventListener?.("updatefound", onFound);
    for (const { w, l } of tracked) w.removeEventListener?.("statechange", l);
  };
}

/** Tells the waiting worker to take over; the page reloads when it does (reloadOnTakeover). */
export function applyUpdate(w: WorkerLike) {
  w.postMessage({ type: "SKIP_WAITING" });
}

/**
 * Reloads the page once when a new worker takes control, but only after the person asked for it (`asked()`):
 * the first install claiming an open page must not reload it under them.
 */
export function reloadOnTakeover(container: { addEventListener(type: "controllerchange", l: () => void): void }, asked: () => boolean, reload: () => void) {
  let reloading = false;
  container.addEventListener("controllerchange", () => {
    if (reloading || !asked()) return;
    reloading = true;
    reload();
  });
}

/** How often an open app asks the server for a new worker, besides each time it comes back to the front. */
export const UPDATE_CHECK_MS = 30 * 60_000;

/** Whether a check is due: on return to the front, at most once a minute; otherwise every UPDATE_CHECK_MS. */
export function updateCheckDue(lastCheck: number, now: number, becameVisible: boolean): boolean {
  return now - lastCheck >= (becameVisible ? 60_000 : UPDATE_CHECK_MS);
}
