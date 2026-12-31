import { expect, test, vi } from 'vitest';
import {
  buildRemoteCommand,
  createConcurrencyLimiter,
  defaultControlPath,
  isValidSshTarget,
  lookupRemoteHost,
  parseRemoteHostMapping,
  quotePosix,
  remoteCandidates,
  sshExec,
} from '../../../../src/plugins/orca/plugin/src/remote/ssh.ts';

test.each([
  ['bare host', 'mybox', true],
  ['user and fqdn', 'dev_1@box-01.internal', true],
  ['user, host, and port', 'dev@mybox.internal:2222', true],
  ['max valid port', 'mybox:65535', true],
  ['option injection', '-oProxyCommand=evil', false],
  ['double dash option', '--version', false],
  ['whitespace', 'dev@my box', false],
  ['shell command injection', 'mybox;id', false],
  ['backticks', 'mybox`id`', false],
  ['port zero', 'mybox:0', false],
  ['port above 65535', 'mybox:65536', false],
  ['non-numeric port', 'mybox:ssh', false],
  ['nul byte', 'mybox\0evil', false],
  ['empty string', '', false],
])('isValidSshTarget handles %s (%s -> %s)', (_label, target, expected) => {
  // Arrange / Act / Assert
  expect(isValidSshTarget(target)).toBe(expected);
});

test('parseRemoteHostMapping and lookupRemoteHost parse valid pairs and reject malformed input', () => {
  // Arrange
  const parsed = parseRemoteHostMapping('ssh:box=dev@box.internal:2222; env:prod=ops@prod.example');
  const badControl = parseRemoteHostMapping('ssh:box=dev@box\n');
  const badLocal = parseRemoteHostMapping('local=dev@box');
  const badTarget = parseRemoteHostMapping('ssh:box=-oProxyCommand=evil');
  const missingEq = parseRemoteHostMapping('dev@box');

  // Act / Assert
  expect(parsed).toEqual({
    byHost: { 'ssh:box': 'dev@box.internal:2222', 'env:prod': 'ops@prod.example' },
    error: null,
  });
  expect(lookupRemoteHost(parsed, ['local', 'missing', 'ssh:box', 'env:prod'])).toBe('dev@box.internal:2222');
  expect(lookupRemoteHost(badTarget, ['ssh:box'])).toBeNull();
  expect(badControl.error).toMatch(/control characters/);
  expect(badLocal.error).toMatch(/Invalid host ID/);
  expect(badTarget.error).toMatch(/Invalid SSH target/);
  expect(missingEq.error).toMatch(/hostId=sshTarget/);
});

test('quotePosix escapes single quotes and rejects NUL bytes', () => {
  // Arrange / Act / Assert
  expect(quotePosix("it's $(safe) && true")).toBe("'it'\\''s $(safe) && true'");
  expect(() => quotePosix('bad\0arg')).toThrow(/NUL bytes/);
});

test('buildRemoteCommand single-quotes cwd, executable, and every argument', () => {
  // Arrange / Act
  const cmd = buildRemoteCommand("/home/dev/o'reilly", 'skill-issue', ['skills', 'lookup', '--', '$(id)']);

  // Assert
  expect(cmd).toContain("cd '/home/dev/o'\\''reilly' && PATH=\"");
  expect(cmd).toContain("exec 'skill-issue' 'skills' 'lookup' '--' '$(id)'");
});

test('defaultControlPath respects preference order and macOS 96-byte sun_path budget', () => {
  // Arrange
  const longPath = '/' + 'a'.repeat(80);

  // Act
  const fromXdg = defaultControlPath({ XDG_RUNTIME_DIR: '/run/user/1000', HOME: '/home/dev' }, 1000);
  const fromHome = defaultControlPath({ XDG_RUNTIME_DIR: longPath, HOME: '/Users/dev' }, 501);
  const fromTmp = defaultControlPath({ XDG_RUNTIME_DIR: longPath, HOME: longPath }, 501);
  const none = defaultControlPath({ XDG_RUNTIME_DIR: longPath, HOME: longPath }, null);

  // Assert
  expect(fromXdg).toBe('/run/user/1000/si-%C');
  expect(fromHome).toBe('/Users/dev/.cache/si-ssh/%C');
  expect(fromTmp).toBe('/tmp/si-501/%C');
  expect(none).toBeNull();
});

test('createConcurrencyLimiter caps active tasks in FIFO order and releases on failure', async () => {
  // Arrange
  const limit = createConcurrencyLimiter(2);
  const started = [];
  const gates = [Promise.withResolvers(), Promise.withResolvers(), Promise.withResolvers()];
  let active = 0;
  let peak = 0;
  const run = (index, fail = false) => limit(async () => {
    started.push(index);
    active++;
    peak = Math.max(peak, active);
    try {
      await gates[index].promise;
      if (fail) throw new Error('boom');
      return index;
    } finally {
      active--;
    }
  });

  // Act
  const p0 = run(0, true);
  const p1 = run(1);
  const p2 = run(2);
  await Promise.resolve();
  const initialStarted = [...started];
  gates[0].resolve();
  await expect(p0).rejects.toThrow('boom');
  gates[1].resolve();
  gates[2].resolve();
  const settled = await Promise.all([p1, p2]);

  // Assert
  expect(initialStarted).toEqual([0, 1]);
  expect(started).toEqual([0, 1, 2]);
  expect(peak).toBe(2);
  expect(settled).toEqual([1, 2]);
});

test('sshExec builds non-interactive argv with ControlPath on POSIX, omits it on win32, and rejects unsafe targets', async () => {
  // Arrange
  const posixExec = vi.fn(async () => ({ code: 0, stdout: '', stderr: '', failed: null }));
  const winExec = vi.fn(async () => ({ code: 0, stdout: '', stderr: '', failed: null }));
  const runPosix = sshExec(posixExec, 'dev@mybox.internal:2222', {
    platform: 'darwin',
    controlPath: '/tmp/si-501/%C',
  });
  const runWin = sshExec(winExec, 'dev@mybox.internal', { platform: 'win32', controlPath: '/tmp/si-501/%C' });

  // Act
  await runPosix('skill-issue', ['--version'], { cwd: '/srv/app', timeoutMs: 5_000 });
  await runWin('skill-issue', ['--version'], { cwd: '/srv/app', timeoutMs: 5_000 });

  // Assert
  expect(() => sshExec(posixExec, '-oProxyCommand=evil')).toThrow(/Invalid SSH target/);
  expect(posixExec).toHaveBeenCalledWith(
    'ssh',
    [
      '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10',
      '-o', 'ControlMaster=auto', '-o', 'ControlPath=/tmp/si-501/%C', '-o', 'ControlPersist=60',
      '-T', '-p', '2222', '--', 'dev@mybox.internal',
      buildRemoteCommand('/srv/app', 'skill-issue', ['--version']),
    ],
    { cwd: '.', timeoutMs: 5_000 },
  );
  const winArgs = winExec.mock.calls[0][1];
  expect(winArgs).not.toContain('ControlMaster=auto');
  expect(winArgs).toContain('--');
});

test('remoteCandidates strips Windows executable paths and preserves POSIX overrides', () => {
  // Arrange / Act / Assert
  expect(remoteCandidates('C:\\bin\\skill-issue.exe')).toEqual(['skill-issue']);
  expect(remoteCandidates('skill-issue')).toEqual(['skill-issue']);
  expect(remoteCandidates('/usr/local/bin/skill-issue')).toEqual(['/usr/local/bin/skill-issue', 'skill-issue']);
});
