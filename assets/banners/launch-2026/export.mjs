import { chromium } from '@playwright/test';
import { mkdir, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import assert from 'node:assert/strict';

const directory = path.dirname(fileURLToPath(import.meta.url));
const formats = { square: [1080, 1080], landscape: [1200, 630], story: [1080, 1920] };
const concepts = ['portal', 'ticket', 'control'];
const browser = await chromium.launch({ headless: true });
try {
  await mkdir(path.join(directory, 'png'), { recursive: true });
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('requestfailed', request => errors.push(`${request.url()}: ${request.failure()?.errorText}`));
  // The artwork uses only local fonts and repository assets, never live app data.
  await page.route(/^https?:/, route => route.abort());
  for (const concept of concepts) {
    for (const [format, [width, height]] of Object.entries(formats)) {
      await page.setViewportSize({ width, height });
      const url = new URL('./creative.html', import.meta.url);
      url.search = new URLSearchParams({ concept, format }).toString();
      await page.goto(url.href);
      await page.evaluate(async () => {
        await document.fonts.ready;
        await Promise.all([...document.images].map(image => image.decode()));
      });
      const issues = await page.evaluate(() => {
        const frame = document.querySelector('.ad').getBoundingClientRect();
        return [...document.querySelectorAll('[data-safe]')].flatMap(element => {
          const box = element.getBoundingClientRect();
          return box.left < 0 || box.top < 0 || box.right > frame.right || box.bottom > frame.bottom
            ? [`Out of bounds: ${element.textContent}`] : [];
        });
      });
      assert.deepEqual(issues, [], `${concept}/${format} content must fit`);
      assert.deepEqual(errors, [], 'All artwork assets must load without browser errors');
      const filename = `${concept}-${width}x${height}.png`;
      await page.locator('.ad').screenshot({ path: path.join(directory, 'png', filename) });
      const file = await stat(path.join(directory, 'png', filename));
      assert(file.size < 5 * 1024 * 1024, `${filename} must stay below 5 MB`);
      console.log(`${filename}: ${Math.round(file.size / 1024)} KB / verified ${width}x${height}`);
    }
  }
  await page.setViewportSize({ width: 1800, height: 810 });
  await page.goto(new URL('./index.html?contact=1', import.meta.url).href);
  await page.evaluate(async () => {
    await document.fonts.ready;
    await Promise.all([...document.images].map(image => image.decode()));
  });
  await page.screenshot({ path: path.join(directory, 'contact-sheet.png') });
  assert.deepEqual(errors, [], 'Gallery must render without errors');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(new URL('./index.html', import.meta.url).href);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'Gallery must fit mobile screens');
  console.log('Contact sheet exported. Gallery checked at 390px. No browser errors.');
} finally {
  await browser.close();
}
