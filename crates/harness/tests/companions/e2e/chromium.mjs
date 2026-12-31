import { existsSync } from 'node:fs';
import { chromium } from 'playwright-core';
import { beforeAll, onTestFinished } from 'vitest';
import { seederBinary } from '../support/session.mjs';

// Every journey uses the Rust fixture. Keep a cold build outside individual test timeouts.
beforeAll(async () => { await seederBinary(); }, 150_000);

export function cleanupStack() {
  const stack = [];
  onTestFinished(async () => {
    const errors = [];
    for (const close of stack.reverse()) {
      try { await close(); } catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, 'Companion fixture cleanup failed.');
  });
  return close => stack.push(close);
}

export async function browserPage(cleanup) {
  const macChrome = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  const installed = process.platform === 'darwin' && existsSync(macChrome) ? macChrome : undefined;
  const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || installed });
  cleanup(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const diagnostics = [];
  page.on('console', message => {
    if (['warning', 'error'].includes(message.type())) diagnostics.push([message.type(), message.text()]);
  });
  page.on('pageerror', error => diagnostics.push(['pageerror', error.message]));
  return { page, diagnostics };
}
