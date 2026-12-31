/*
 * The window of the program itself, where the page is shown in one and not in
 * a browser. See `crates/xfdr/src/web/window.rs`.
 */
interface Host {
  postMessage(text: string): void;
}

const host = (window as { chrome?: { webview?: Host } }).chrome?.webview;

export const inWindow = host !== undefined;

/**
 * `ask`: what to ask before the window is closed; empty when nothing is lost by it.
 * `home`: where to open the page again if the window has to be filled anew.
 */
export function tell(news: { light?: boolean; ask?: string; home?: string; close?: boolean }) {
  host?.postMessage(JSON.stringify(news));
}
