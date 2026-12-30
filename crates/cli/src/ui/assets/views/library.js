import { action, element, emptyState, panel, pill } from '../dashboard.js';
import { groupedSkills, matchesFacets, skillBadges } from './governance/facets.js';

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

function skillAction(skill, label, run, disabled = false, key = label) {
  return action(label, run, disabled, JSON.stringify([skill.scope_root_id, skill.path, key]));
}

const issueLabels = {
  INVALID_FRONTMATTER: 'Invalid frontmatter',
  DUPLICATE_KEY: 'Duplicate frontmatter key',
  DUPLICATE_SKILL_ID: 'Duplicate skill ID',
  MISSING_NAME: 'Missing name',
  MISSING_DESCRIPTION: 'Missing description',
  DESCRIPTION_TOO_LONG: 'Description too long',
  INVALID_SKILL_ID: 'Invalid skill ID',
  MISSING_KEYWORDS: 'Missing keywords',
  OVERSIZED_BODY: 'Oversized SKILL.md',
  MIXED_LINE_ENDINGS: 'Mixed line endings',
  MISSING_SKILL_MD: 'Missing SKILL.md',
  RESOURCE_MISSING_REF: 'Missing file reference',
};

const repairableCodes = new Set(['MISSING_NAME', 'MISSING_DESCRIPTION', 'INVALID_FRONTMATTER']);

function isRepairable(skill) {
  if (typeof skill.repairable === 'boolean') return skill.repairable;
  return skill.validation_issues.some(issue => repairableCodes.has(issue.code));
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
  if (skill.skill_id && (available || isRepairable(skill))) {
    actions.append(skillAction(skill, 'Repair plan', event => client.inspect('repair', skill, event.currentTarget)));
  }
  return actions;
}

function issueList(issues) {
  if (!issues.length) return null;
  const list = element('ul', undefined, 'issue-list');
  for (const issue of issues) {
    const item = element('li', undefined, 'issue-item');
    const title = issueLabels[issue.code] ?? issue.code;
    const tone = issue.severity === 'error' ? 'issue' : '';
    item.append(pill(`${title} (${issue.severity})`, tone));
    if (issue.message) item.append(element('span', issue.message, 'muted'));
    list.append(item);
  }
  return list;
}

function source(skill) {
  const details = element('details', undefined, 'skill-source');
  const key = JSON.stringify([skill.scope_root_id, skill.path, 'source']);
  const summary = element('summary', 'Source');
  details.dataset.disclosure = key;
  summary.dataset.focusKey = key;
  details.append(summary, element('p', skill.scope_root_id, 'code'), element('p', skill.path, 'code'));
  if (skill.content_fingerprint) details.append(element('p', skill.content_fingerprint, 'code'));
  return details;
}

function skillCell(skill) {
  const info = element('div');
  const metadata = element('div', undefined, 'skill-description');
  const name = skill.name || skill.skill_id || skill.path;
  info.append(element('p', name, 'skill-name'));
  if (skill.skill_id && skill.skill_id !== name) info.append(element('p', skill.skill_id, 'code muted'));
  if (skill.description) info.append(element('p', skill.description, 'muted skill-summary'));
  metadata.append(...skillBadges(skill));
  info.append(metadata);
  const issues = issueList(skill.validation_issues);
  if (issues) info.append(issues);
  info.append(source(skill));
  return info;
}

function noMatches(state, query, filter) {
  if (state.loadError) return emptyState('Library unavailable', state.loadError);
  if (state.loading) return emptyState('Loading skills', 'Reading the indexed library.');
  if ((filter === 'pinned' || filter === 'muted') && !state.session) {
    return emptyState('Choose a session', 'Pin and mute settings apply to the selected session.');
  }
  if (query || filter !== 'all' || Object.values(state.facets).some(Boolean)) {
    return emptyState('No matching skills', 'Change the search or filters.');
  }
  return emptyState('No indexed skills', 'Refresh the skill index to make skills available here.');
}

export function filterSkills(state) {
  const query = (state.search ?? '').trim().toLowerCase();
  return (state.skills ?? []).filter(skill =>
    matchesFilter(skill, state.session, state.filter) && matchesFacets(skill, state.facets ?? {}, query));
}

export function library(state, client) {
  const query = state.search.trim().toLowerCase();
  const shown = filterSkills(state);
  const columns = [['Skill', skillCell], ['Actions', skill => libraryActions(skill, state, client)]];
  const content = shown.length ? groupedSkills(shown, state.grouping, columns) :
    noMatches(state, query, state.filter);
  const count = state.loading ? 'Loading…' : `${shown.length} of ${state.skills.length}`;
  const countLabel = element('span', count, 'muted');
  countLabel.setAttribute('role', 'status');
  return [panel('Indexed skills', content, countLabel)];
}
