import { action, element, emptyState, panel, pill, table } from '/dashboard.js';

function setting(session, field, skill) {
  return !!session?.[field]?.some(([root, id]) => root === skill.scope_root_id && id === skill.skill_id);
}

function matchesFilter(skill, session, filter) {
  switch (filter) {
    case 'issues': return skill.validation_issues.length > 0;
    case 'pinned': return setting(session, 'pinned_skills', skill);
    case 'muted': return setting(session, 'muted_skills', skill);
    default: return true;
  }
}

function matchesSearch(skill, query) {
  return [skill.name, skill.skill_id, skill.scope_root_id, skill.path]
    .some(value => value?.toLowerCase().includes(query));
}

function skillAction(skill, label, run, disabled = false, key = label) {
  return action(label, run, disabled, JSON.stringify([skill.scope_root_id, skill.path, key]));
}

function libraryActions(skill, { session }, client) {
  const available = skill.available && !!skill.skill_id;
  const pinned = setting(session, 'pinned_skills', skill);
  const muted = setting(session, 'muted_skills', skill);
  const disabled = !available || !session;
  const actions = element('div', undefined, 'row-actions');
  actions.append(
    skillAction(skill, 'Preview', event => client.inspect('preview', skill, event.currentTarget), !available),
    skillAction(skill, pinned ? 'Unpin' : 'Pin', () => client.toggle(session, skill, 'pin', !pinned),
      disabled, 'pin'),
    skillAction(skill, muted ? 'Unmute' : 'Mute', () => client.toggle(session, skill, 'mute', !muted),
      disabled, 'mute'),
  );
  if (skill.validation_issues.length && skill.skill_id) {
    actions.append(skillAction(skill, 'Repair plan', event => client.inspect('repair', skill, event.currentTarget)));
  }
  return actions;
}

function source(skill) {
  const details = element('details', undefined, 'skill-source');
  const key = JSON.stringify([skill.scope_root_id, skill.path, 'source']);
  const summary = element('summary', 'Source');
  details.dataset.disclosure = key;
  summary.dataset.focusKey = key;
  details.append(summary, element('p', skill.path, 'code'));
  if (skill.content_fingerprint) details.append(element('p', skill.content_fingerprint, 'code'));
  return details;
}

function skillCell(skill) {
  const info = element('div');
  const metadata = element('div', undefined, 'skill-description');
  const name = skill.name || skill.skill_id || skill.path;
  info.append(element('p', name, 'skill-name'));
  if (skill.skill_id && skill.skill_id !== name) info.append(element('p', skill.skill_id, 'code muted'));
  metadata.append(pill(skill.scope_root_id));
  for (const issue of skill.validation_issues) {
    metadata.append(pill(`${issue.code} (${issue.severity})`, 'issue'));
  }
  info.append(metadata, source(skill));
  return info;
}

function noMatches(state, query, filter) {
  if (state.loading) return emptyState('Loading skills', 'Reading the indexed library.');
  if ((filter === 'pinned' || filter === 'muted') && !state.session) {
    return emptyState('Choose a session', 'Pin and mute settings apply to the selected session.');
  }
  if (query || filter !== 'all') return emptyState('No matching skills', 'Change the search or select All.');
  return emptyState('No indexed skills', 'Refresh the skill index to make skills available here.');
}

export function library(state, client) {
  const query = state.search.trim().toLowerCase();
  const shown = state.skills.filter(skill =>
    matchesFilter(skill, state.session, state.filter) && matchesSearch(skill, query));
  const columns = [['Skill', skillCell], ['Actions', skill => libraryActions(skill, state, client)]];
  const content = shown.length ? table('Indexed skills', columns, shown, 'library') :
    noMatches(state, query, state.filter);
  const count = state.loading ? 'Loading…' : `${shown.length} of ${state.skills.length}`;
  const countLabel = element('span', count, 'muted');
  countLabel.setAttribute('role', 'status');
  return [panel('Indexed skills', content, countLabel)];
}
