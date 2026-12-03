// Windows keeps each chapter in its own reader document. The neighboring documents show
// the actual text on either side of the seam while native switches the active chapter.
import { post } from './bridge';
import type { Settings } from './settings';

type Preview = { path: string; box: HTMLElement; frame: HTMLIFrameElement; loaded: boolean };

let chapter: HTMLElement | null = null;
let previous: Preview | null = null;
let next: Preview | null = null;
let crossing = false;
let bridgeSettings: Settings = {};

export const isPreview = window.parent !== window && new URLSearchParams(location.search).has('yy-preview');

function preview(path: string, tail: boolean): Preview {
  const box = document.createElement('div');
  box.className = 'yy-continuous-preview';
  box.setAttribute('aria-hidden', 'true');
  const frame = document.createElement('iframe');
  frame.tabIndex = -1;
  frame.src = path;
  box.append(frame);
  const item = { path, box, frame, loaded: false };
  frame.addEventListener('load', () => {
    item.loaded = !!frame.contentWindow?.yy;
    syncPreview(item, tail);
    if (tail && item.loaded && frame.contentDocument) {
      const observer = new ResizeObserver(() => positionTail(item));
      observer.observe(frame.contentDocument.body);
    }
  });
  return item;
}

function syncPreview(item: Preview | null, tail: boolean): void {
  if (!item?.loaded) return;
  const win = item.frame.contentWindow;
  if (!win?.yy) return;
  win.yy.applySettings({ ...bridgeSettings, mode: 'scrolled' });
  win.postMessage({ command: 'preview-settings', value: bridgeSettings }, location.origin);
  if (tail) positionTail(item);
}

function positionTail(item: Preview): void {
  const win = item.frame.contentWindow;
  if (!win || !item.box.isConnected) return;
  const height = win.document.body.getBoundingClientRect().height;
  item.frame.style.transform = 'translateY(' + Math.max(0, window.innerHeight - height) + 'px)';
  win.scrollTo(0, height);
}

export function applySettings(settings: Settings): void {
  bridgeSettings = { ...bridgeSettings, ...settings };
  syncPreview(previous, true);
  syncPreview(next, false);
}

export function configure(content: HTMLElement, prevPath: string | null, nextPath: string | null): boolean {
  if (isPreview || (prevPath === (previous?.path ?? null) && nextPath === (next?.path ?? null))) return false;
  const offset = window.scrollY - start();
  const oldPrevious = previous;
  const oldNext = next;
  if (prevPath !== (previous?.path ?? null)) {
    previous?.box.remove();
    previous = prevPath ? preview(prevPath, true) : null;
  }
  if (nextPath !== (next?.path ?? null)) {
    next?.box.remove();
    next = nextPath ? preview(nextPath, false) : null;
  }
  crossing = false;
  if (previous || next) {
    if (!chapter) {
      chapter = document.createElement('div');
      chapter.id = 'yy-continuous-chapter';
      content.before(chapter);
      chapter.append(content);
    }
    if (previous && previous !== oldPrevious) chapter.before(previous.box);
    if (next && next !== oldNext) chapter.after(next.box);
    document.documentElement.setAttribute('data-yy-continuous', '');
    chapter.classList.toggle('yy-continuous-last', next === null);
  } else if (chapter) {
    chapter.before(content);
    chapter.remove();
    chapter = null;
    document.documentElement.removeAttribute('data-yy-continuous');
  }
  window.scrollTo(0, start() + offset);
  return true;
}

export function start(): number {
  return chapter ? chapter.offsetTop : 0;
}

export function end(): number {
  return chapter ? start() + chapter.offsetHeight : document.scrollingElement?.scrollHeight ?? 0;
}

export function join(edge: 'start' | 'end', offset: number): void {
  crossing = true;
  window.scrollTo(0, edge === 'start' ? start() + offset : end() - offset);
  requestAnimationFrame(() => { crossing = false; });
}

export function onScroll(): void {
  if (!chapter || crossing) return;
  const y = window.scrollY;
  const forward = !!next && y >= end() - 1;
  const backward = !!previous && y < start() - 1;
  if (!forward && !backward) return;
  crossing = true;
  post({ type: 'continuousEdge', deltaY: forward ? 1 : -1, offset: Math.max(0, Math.round(forward ? y - end() : start() - y)) });
}
