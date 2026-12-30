import { execFile } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const exec = promisify(execFile);
const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '../../../../..');
let seederPromise;

export async function seederBinary() {
  if (!seederPromise) {
    seederPromise = (async () => {
      await exec('cargo', [
        'build', '--locked', '--quiet', '-p', 'skill-issue-adapters', '--example', 'seed_scored_session',
      ], { cwd: repoRoot, timeout: 120000 });
      const { stdout } = await exec('cargo', ['metadata', '--no-deps', '--format-version', '1'], {
        cwd: repoRoot, timeout: 15000,
      });
      const targetDir = JSON.parse(stdout).target_directory;
      const ext = process.platform === 'win32' ? '.exe' : '';
      return join(targetDir, 'debug', 'examples', 'seed_scored_session' + ext);
    })();
  }
  return seederPromise;
}

// Produce a real scored recommendation via the compiled Rust hook/scoring/persistence
// pipeline against the fixture loopback scorer and migrated SQLite store.
export async function seedSession(
  fixture,
  { host = 'browser-session', child = '', cwd = fixture.project, prompt = 'Extract PDF tables into CSV.' } = {},
) {
  const bin = await seederBinary();
  const { stdout } = await exec(bin, [cwd, host, child, prompt], {
    cwd, env: fixture.env, timeout: 15000,
  });
  return stdout.trim();
}
