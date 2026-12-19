import type { ComponentType } from "react";
import type { PluginRuntime } from "../ctx";
import type { Dispose } from "../types";

export interface Contribution {
  /** `${pluginId}/${name}/${key}` */
  id: string;
  pluginId: string;
  name: string;
  key: string;
  order: number;
  /** In-page contributions: the component and the plugin runtime it renders under. */
  component?: ComponentType<any>;
  runtime?: PluginRuntime;
  /** Sandboxed contributions render in their own frame. */
  sandbox?: boolean;
}

const EMPTY: readonly Contribution[] = Object.freeze([]);

export function compareContributions(a: Contribution, b: Contribution): number {
  return a.order - b.order || (a.pluginId < b.pluginId ? -1 : a.pluginId > b.pluginId ? 1 : 0) || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0);
}

/**
 * Slot name -> ordered contributions. Order: `order` ascending, then plugin id, then key, so the
 * result does not depend on which plugin happened to start first. A (plugin, slot, key) is unique.
 */
export class SlotRegistry {
  private slots = new Map<string, readonly Contribution[]>();
  private listeners = new Map<string, Set<() => void>>();

  add(c: Omit<Contribution, "id">): Dispose {
    const id = `${c.pluginId}/${c.name}/${c.key}`;
    const list = this.slots.get(c.name) ?? EMPTY;
    if (list.some((x) => x.id === id)) throw new Error(`slot ${c.name} already has key ${c.key} from ${c.pluginId}`);
    const entry: Contribution = Object.freeze({ ...c, id });
    this.set(c.name, [...list, entry].sort(compareContributions));
    let done = false;
    return () => {
      if (done) return;
      done = true;
      const cur = this.slots.get(c.name) ?? EMPTY;
      this.set(
        c.name,
        cur.filter((x) => x !== entry),
      );
    };
  }

  list = (name: string): readonly Contribution[] => this.slots.get(name) ?? EMPTY;

  /** Every contribution of one plugin (for the plugin manager page). */
  ofPlugin(pluginId: string): Contribution[] {
    return [...this.slots.values()].flat().filter((c) => c.pluginId === pluginId);
  }

  subscribe(name: string, l: () => void): Dispose {
    let set = this.listeners.get(name);
    if (!set) this.listeners.set(name, (set = new Set()));
    set.add(l);
    return () => set!.delete(l);
  }

  private set(name: string, list: readonly Contribution[]) {
    this.slots.set(name, list.length ? Object.freeze(list) : EMPTY);
    for (const l of [...(this.listeners.get(name) ?? [])]) l();
  }
}
