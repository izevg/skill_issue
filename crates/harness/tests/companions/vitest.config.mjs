import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

const require = createRequire(import.meta.url);

export default defineConfig({
  resolve: { alias: {
    orca: fileURLToPath(new URL('./unit/panel-host.jsx', import.meta.url)),
    'react/jsx-runtime': require.resolve('react/jsx-runtime'),
    'react/jsx-dev-runtime': require.resolve('react/jsx-dev-runtime'),
  } },
  oxc: { tsconfig: false, jsx: { runtime: 'automatic' } },
  test: {
    include: ['unit/**/*.test.*', 'e2e/**/*.test.*'],
    passWithNoTests: false,
    maxWorkers: 2,
    retry: 0,
    testTimeout: 8000,
  },
});
