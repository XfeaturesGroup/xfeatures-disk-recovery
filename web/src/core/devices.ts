/* Disks of this computer. New ones appear by themselves. */
import { useEffect } from 'react';
import { create } from 'zustand';
import { get } from './api';
import type { Device } from './types';

interface State {
  list: Device[] | null;
}

const useDevicesStore = create<State>(() => ({ list: null }));

let watchers = 0;
let timer = 0;
let known = '';

/** Free space changes all the time and is not news. */
const shape = (l: Device[]) => l.map((d) => [d.path, d.size, d.mounts, d.fs].join()).join(';');

async function look() {
  clearTimeout(timer);
  const old = useDevicesStore.getState().list;
  try {
    const list = await get<Device[]>('/devices?brief=true');
    const now = shape(list);
    if (now !== known) {
      known = now;
      const health = new Map(old?.map((d) => [d.path, d.health]));
      useDevicesStore.setState({ list: list.map((d) => ({ ...d, health: health.get(d.path) ?? null })) });
      // Health takes longer, and is asked for only when a disk appears.
      const full = await get<Device[]>('/devices');
      if (shape(full) === known) useDevicesStore.setState({ list: full });
    }
  } catch {
    // Said by the pulse already.
  }
  clearTimeout(timer);
  if (watchers) timer = window.setTimeout(look, 4000);
}

export const devicesNow = () => useDevicesStore.getState().list;

/** `watch`: keep looking for new disks while this is on the screen. */
export function useDevices(watch = false) {
  useEffect(() => {
    if (!watch) {
      if (!known) void look();
      return;
    }
    watchers++;
    void look();
    return () => {
      if (!--watchers) clearTimeout(timer);
    };
  }, [watch]);
  return useDevicesStore();
}
