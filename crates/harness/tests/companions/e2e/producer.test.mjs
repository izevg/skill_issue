import { expect, test } from 'vitest';
import { capture, producerFixture } from '../fixtures/capture.mjs';
import { cleanupStack } from './chromium.mjs';

test('versioned companion fixture matches the compiled CLI and loopback API', async () => {
  const expected = await producerFixture();
  const cleanup = cleanupStack();

  const live = await capture(cleanup);

  expect(live).toEqual(expected);
});
