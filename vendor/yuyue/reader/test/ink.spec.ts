import { test, expect, open } from './util';

test('word timing survives seeks and reflow and stays with its sentence', async ({ page }) => {
  await page.route('**/book/timing/s/0.html', (route) => route.fulfill({
    contentType: 'text/html',
    body: `<!DOCTYPE html><meta charset="utf-8"><link rel="stylesheet" href="/app/reader.css">
      <main id="yy-content"><p><span class="s" data-s="0">A<b>😀</b></span><i>#</i><span class="s" data-s="0">𝄞<em>月</em>X</span></p>
      <p><span class="s" data-s="1">Hello</span></p></main><script src="/app/reader.js"></script>`,
  }));
  await open(page, 'timing/s/0.html');
  const result = await page.evaluate(() => {
    const y = (window as any).yy;
    const timing = [0, 0, 2, 200, 4, 400];
    const set = (s: number, elapsedMs: number, words?: number[] | null) =>
      y.setActive(s, { durationMs: 500, playing: false, elapsedMs, words });
    const current = () => Array.from(CSS.highlights.get('yy-word') ?? [])[0] as Range | undefined;
    set(0, 0, timing);
    const first = current();
    set(0, 200, timing.slice());
    const second = current()?.toString();
    set(0, 450);
    const last = current()?.toString();
    set(0, 0, timing.slice());
    const reused = first === current();
    set(0, 300, [0, 0, 2, 300]);
    y.relayout();
    const afterLayout = current()?.toString();
    set(1, 0);
    const nextHasWord = !!current();
    set(0, 0, timing);
    set(0, 0, null);
    y.relayout();
    return { first: first?.toString(), second, last, reused, afterLayout, nextHasWord,
      cleared: !current() && !document.querySelector('.yy-ink-lite') };
  });
  expect(result).toEqual({ first: 'A😀', second: '𝄞月', last: 'X', reused: true, afterLayout: '𝄞月X',
    nextHasWord: false, cleared: true });
});
