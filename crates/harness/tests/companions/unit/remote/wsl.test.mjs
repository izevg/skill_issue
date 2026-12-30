import { expect, test, vi } from 'vitest';
import {
  listWslWorktrees,
  matchWslWorktree,
  normalizePosixRoot,
  parseServerWorktrees,
  parseWslMapping,
  pickWslDistro,
  resolveWslDistro,
  verifyRootMatch,
  wslCandidates,
  wslExec,
} from '../../../../src/plugins/orca/plugin/src/wsl/bridge.ts';

test('parseWslMapping accepts empty, bare distro, and hostId=Distro mappings', () => {
  // Arrange / Act
  const empty = parseWslMapping('   ');
  const bare = parseWslMapping('Ubuntu-24.04');
  const mapped = parseWslMapping('wsl:box=Ubuntu, env:dev=Debian_12; Ubuntu');

  // Assert
  expect(empty).toEqual({ defaultDistro: null, byHost: {}, error: null });
  expect(bare).toEqual({ defaultDistro: 'Ubuntu-24.04', byHost: {}, error: null });
  expect(mapped).toEqual({
    defaultDistro: 'Ubuntu',
    byHost: { 'wsl:box': 'Ubuntu', 'env:dev': 'Debian_12' },
    error: null,
  });
});

test.each([
  ['control char', 'Ubuntu\nDebian', /control characters/],
  ['local host mapping', 'local=Ubuntu', /Invalid host mapping/],
  ['empty host mapping', '=Ubuntu', /Invalid host mapping/],
  ['whitespace in host', 'bad host=Ubuntu', /Invalid host mapping/],
  ['leading dash distro', '-Ubuntu', /Invalid WSL distribution name/],
  ['shell metachar distro', 'Ubuntu$(id)', /Invalid WSL distribution name/],
  ['duplicate bare distros', 'Ubuntu, Debian', /one default WSL distribution/],
])('parseWslMapping rejects %s', (_label, raw, pattern) => {
  // Arrange / Act
  const parsed = parseWslMapping(raw);

  // Assert
  expect(parsed.error).toMatch(pattern);
  expect(parsed.defaultDistro).toBeNull();
  expect(parsed.byHost).toEqual({});
});

test('resolveWslDistro and pickWslDistro honor host overrides, local exclusion, and ssh skipping', () => {
  // Arrange
  const mapping = parseWslMapping('Ubuntu; wsl:a=Debian');
  const invalid = parseWslMapping('local=Ubuntu');

  // Act / Assert
  expect(resolveWslDistro(mapping, 'local')).toBeNull();
  expect(resolveWslDistro(invalid, 'wsl:a')).toBeNull();
  expect(resolveWslDistro(mapping, 'wsl:a')).toBe('Debian');
  expect(resolveWslDistro(mapping, 'env:other')).toBe('Ubuntu');
  expect(pickWslDistro(mapping, 'ssh:prod')).toBeNull();
  expect(pickWslDistro(mapping, 'wsl:a')).toEqual({ distro: 'Debian', explicit: true });
  expect(pickWslDistro(mapping, 'env:other')).toEqual({ distro: 'Ubuntu', explicit: false });
});

test('normalizePosixRoot and verifyRootMatch normalize separators and trailing slashes', () => {
  // Arrange / Act / Assert
  expect(normalizePosixRoot('/')).toBe('/');
  expect(normalizePosixRoot('///')).toBe('/');
  expect(normalizePosixRoot('  /home/dev/repo///  ')).toBe('/home/dev/repo');
  expect(normalizePosixRoot('\\home\\dev\\repo\\')).toBe('/home/dev/repo');
  expect(verifyRootMatch('/home/dev/repo/', '/home/dev/repo')).toBe(true);
  expect(verifyRootMatch('/home/dev/repo', '/home/dev/other')).toBe(false);
  expect(verifyRootMatch('/home/dev/repo', null)).toBe(false);
});

test('parseServerWorktrees and matchWslWorktree filter local server rows and group siblings', () => {
  // Arrange
  const payload = JSON.stringify({
    ok: true,
    worktrees: [
      { id: 'wt-1', repoId: 'repo-a', name: 'main', branch: 'refs/heads/main', path: '/home/dev/repo/' },
      { id: 'wt-2', repoId: 'repo-a', displayName: 'feat', branch: 'feat/wsl', path: '/home/dev/repo-feat' },
      { id: 'wt-remote', repoId: 'repo-a', name: 'remote-row', path: '/remote', isRemote: true },
      { id: 'wt-win', repoId: 'repo-a', name: 'win-row', path: 'C:\\repo' },
    ],
  });

  // Act
  const entries = parseServerWorktrees(payload);
  const byId = matchWslWorktree(entries, 'wt-1');
  const byComposite = matchWslWorktree(entries, 'repo-a::/home/dev/repo-feat');

  // Assert
  expect(entries).toHaveLength(2);
  expect(byId?.focus).toMatchObject({ id: 'wt-1', branch: 'main', path: '/home/dev/repo' });
  expect(byId?.siblings.map((s) => s.id)).toEqual(['wt-2']);
  expect(byComposite?.focus.id).toBe('wt-2');
});

test('wslExec passes untrusted arguments strictly through argv without shell interpolation', async () => {
  // Arrange
  const exec = vi.fn(async () => ({ code: 0, stdout: 'ok', stderr: '', failed: null }));
  const run = wslExec(exec, 'Ubuntu-24.04');
  const untrustedArg = '$(touch /tmp/pwn); rm -rf / "quoted"';

  // Act
  await run('skill-issue', ['skills', 'lookup', '--', untrustedArg], { cwd: '/home/dev/my repo', timeoutMs: 9_000 });

  // Assert
  expect(exec).toHaveBeenCalledWith(
    'wsl.exe',
    [
      '-d', 'Ubuntu-24.04',
      '--cd', '/home/dev/my repo',
      '--exec', 'sh', '-lc', 'PATH="$HOME/.local/bin:$PATH"; exec "$@"', '_',
      'skill-issue', 'skills', 'lookup', '--', untrustedArg,
    ],
    { cwd: '.', timeoutMs: 9_000 },
  );
});

test('listWslWorktrees invokes wsl.exe with orca worktree list --json', async () => {
  // Arrange
  const exec = vi.fn(async () => ({
    code: 0,
    stdout: JSON.stringify({ result: { worktrees: [{ id: 'w1', path: '/home/dev/app', name: 'app' }] } }),
    stderr: '',
    failed: null,
  }));

  // Act
  const worktrees = await listWslWorktrees(exec, 'Ubuntu');

  // Assert
  expect(worktrees).toHaveLength(1);
  expect(worktrees[0].path).toBe('/home/dev/app');
  expect(exec.mock.calls[0][0]).toBe('wsl.exe');
  expect(exec.mock.calls[0][1].slice(-4)).toEqual(['orca', 'worktree', 'list', '--json']);
});

test('wslCandidates ignores Windows paths and .exe executables inside WSL', () => {
  // Arrange / Act / Assert
  expect(wslCandidates('')).toEqual(['skill-issue']);
  expect(wslCandidates('skill-issue')).toEqual(['skill-issue']);
  expect(wslCandidates('C:\\Users\\dev\\skill-issue.exe')).toEqual(['skill-issue']);
  expect(wslCandidates('\\\\server\\share\\skill-issue')).toEqual(['skill-issue']);
  expect(wslCandidates('skill-issue.exe')).toEqual(['skill-issue']);
  expect(wslCandidates('/opt/bin/skill-issue')).toEqual(['/opt/bin/skill-issue', 'skill-issue']);
});
