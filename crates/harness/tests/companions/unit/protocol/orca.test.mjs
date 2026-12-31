import { expect, test } from 'vitest';
import { parseGovernance } from '../../../../src/plugins/orca/plugin/src/governance/report.ts';
import { doctorReport, origin, parseSession, parseSkills, previewPath, skillPath } from '../../../../src/plugins/orca/plugin/src/protocol.ts';
import { producerFixture } from '../../fixtures/capture.mjs';
import auditFixture from '../../fixtures/governance/report.json';

const { http: fixture, cli } = await producerFixture();
const child = fixture.sessions.sessions.find(row => row.child_id_opt === 'agent');
const detail = 'sessions/' + child.session_pk;

test('Orca retains a malformed quarantine diagnostic with no target identity', () => {
  const { governance, issues } = auditFixture;
  const entry = {
    namespace: '', scope_root_id: null, skill_id: '',
    reason_code: 'MALFORMED_ENTRY', message: 'overlay entry must be a table/object',
  };
  const overlay = {
    ...governance.overlay,
    quarantined_count: governance.overlay.quarantined_count + 1,
    quarantined: [...governance.overlay.quarantined, entry],
  };

  const report = parseGovernance({ ...governance, overlay }, issues);

  expect(report.overlay.entries.at(-1)).toEqual({
    namespace: 'Unmapped namespace', skill: 'Unknown target',
    code: 'MALFORMED_ENTRY', message: 'overlay entry must be a table/object',
  });
});

test.each(['https://127.0.0.1:8123', 'http://localhost:8123', 'http://127.0.0.1:65536',
  'http://127.0.0.1:8123/', 'http://127.0.0.1:8123@remote.example'])('Orca rejects discovery origin %s', value => {
  const resolve = () => origin(value);

  expect(resolve).toThrow('Expected a local skill-issue UI address.');
});

test.each(['project:' + 'a'.repeat(64), 'extra:' + 'b'.repeat(64)])('Orca preserves scoped skill paths %s', root => {
  const session = parseSession(child);
  const [skill] = parseSkills({ skills: [{ ...fixture.detail.skills[0], scope_root_id: root }] });

  const paths = [skillPath(session, skill), previewPath(skill)];

  expect(paths).toEqual(['/api/v1/' + detail + '/skills/' + root + '/pdf-extract',
    '/api/v1/skills/' + root + '/pdf-extract/preview']);
});

test.each(['.', '..', 'x/y', 'x\\y', 'x%3Ay', 'x?y', 'x#y', 'x\ny'])('Orca rejects invalid scope %j', root => {
  const payload = { skills: [{ ...fixture.detail.skills[0], scope_root_id: root }] };

  const decode = () => parseSkills(payload);

  expect(decode).toThrow('Invalid skill-issue scope identifier.');
});

test.each([{ host_session_id: '' }, { session_pk: '..' }])('Orca rejects an incomplete or unsafe identity %j', change => {
  const row = { ...child, ...change };

  const decode = () => parseSession(row);

  expect(decode).toThrow(/Incomplete skill-issue session identity|Invalid skill-issue API identifier/);
});

test.each([
  ['ok', 'ok · noul'],
  ['skipped', 'skipped · scorer_disabled'],
  ['degraded', 'degraded · noul_unsupported'],
])('Orca formats captured Doctor %s with readiness', (name, probe) => {
  const envelope = cli[name];

  const result = doctorReport(envelope);

  expect(result).toContain('Scorer probe: ' + probe + '.');
  expect(result).toContain('Global skill root: available.');
  expect(result).toContain('/fixture/.codex/skills');
  expect(result).toContain(envelope.remediation_hints[0]);
});

test('Orca reports the code from a Doctor error envelope', () => {
  const envelope = { schema_version: '1', error: { code: 'internal_error' } };

  const report = () => doctorReport(envelope);

  expect(report).toThrow(new Error('Doctor reported internal_error.'));
});
