// @vitest-environment happy-dom

import { act, cleanup, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test } from 'vitest';
import Panel, { setup } from '../../../src/plugins/orca/plugin/src/panel.tsx';
import { parseSessions, parseSkills } from '../../../src/plugins/orca/plugin/src/protocol.ts';
import producer from '../fixtures/producer-v1.json';
import { Host, mountRequests } from './panel-host.jsx';

const { http: fixture } = producer;
afterEach(cleanup);

test('Orca panel renders live session counts and pins the explicitly selected child', async () => {
  const sessions = parseSessions(fixture.sessions);
  const child = sessions.findIndex(session => session.child === 'agent');
  const requests = [];
  mountRequests({
    'skill-issue.dashboard': () => ({ workspaceId: 'workspace', name: 'Fixture', sessions,
      worktrees: [], health: 'Scorer closed', metrics: 'Session metrics' }),
    'skill-issue.settings': () => ({ binary: 'skill-issue', setup: 'suggest' }),
    'skill-issue.session': () => parseSkills(fixture.detail),
    'skill-issue.control': payload => { requests.push(payload); return 'Session skill updated.'; },
  });
  render(<Host Panel={Panel} />);
  await act(async () => setup({ subscriptions: [] }));
  const user = userEvent.setup();
  const picker = screen.getByRole('combobox', { name: 'Session' });
  const before = screen.queryByRole('button', { name: 'Pin', exact: true });

  await user.selectOptions(picker, 'session-' + child);
  await user.click(await screen.findByRole('button', { name: 'Pin', exact: true }));

  const expectedSaved = 'Session tokens saved: ' + sessions[child].saved;
  expect(before).toBeNull();
  expect(screen.getByText(expectedSaved).textContent).toBe(expectedSaved);
  expect(screen.getByText(/Delivered 0 · Recommended 1/).textContent).toContain('Stale 0');
  expect(requests).toEqual([{ workspaceId: 'workspace', key: sessions[child].key, generation: 1,
    root: 'global', skill: 'pdf-extract', action: 'pin', enabled: true }]);
});
