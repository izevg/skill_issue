import { action, element, pill, table } from '../../dashboard.js';

export const evidenceLabels = {
  operator_reviewed_untested: 'Reviewed (untested)',
  local_replay_verified: 'Replay verified',
  stale_unverified: 'Stale',
};

const dimensions = {
  domain: skill => [skill.domain || 'Unassigned'],
  role: skill => skill.roles?.length ? skill.roles : ['Unassigned'],
  scope_tier: skill => [skill.scope_tier || 'Unknown'],
  overlay_status: skill => [skill.overlay_status ?? 'none'],
  severity: skill => [severity(skill)],
};

const groupChoices = [
  ['domain', 'Domain'],
  ['role', 'Role'],
  ['scope_tier', 'Scope tier'],
  ['severity', 'Severity'],
  ['flat', 'Flat'],
];

function severity(skill) {
  if (skill.overlay_status === 'quarantined' ||
      skill.validation_issues.some(issue => issue.severity === 'error')) return 'Blockers';
  return skill.validation_issues.length ? 'Warnings' : 'Healthy';
}

export function evidenceBadge(status) {
  const label = evidenceLabels[status];
  const tone = { local_replay_verified: 'ready', stale_unverified: 'issue' };
  return pill(label ?? 'No evidence', tone[status]);
}

export function skillBadges(skill) {
  const aliases = skill.effective_aliases ?? [];
  const badges = [
    pill(dimensions.scope_tier(skill)[0]),
    pill(dimensions.domain(skill)[0]),
    ...(skill.roles ?? []).map(role => pill(role)),
  ];
  if (skill.overlay_status === 'quarantined') badges.push(pill('Quarantined', 'issue'));
  if (skill.evidence_status) badges.push(evidenceBadge(skill.evidence_status));
  if (skill.overlay_status === 'active') {
    badges.push(pill(`Active aliases ${aliases.length}`, 'ready'));
    badges.push(...aliases.map(alias => pill(alias)));
  }
  return badges;
}

export function matchesFacets(skill, filters, query) {
  const matches = Object.entries(filters).every(([key, value]) =>
    !value || dimensions[key](skill).includes(value));
  const searchable = [skill.name, skill.skill_id, skill.scope_root_id, skill.path,
    ...dimensions.domain(skill), ...dimensions.role(skill), ...dimensions.scope_tier(skill),
    ...dimensions.overlay_status(skill), ...(skill.effective_aliases ?? [])];
  return matches && searchable.some(value => value?.toLowerCase().includes(query));
}

export function updateFacetOptions(selects, skills) {
  for (const select of selects) {
    const { facet } = select.dataset;
    const label = select.options[0].text;
    const selected = select.value;
    const values = new Set(skills.flatMap(dimensions[facet]));
    if (selected) values.add(selected);
    const options = [...values].sort().map(value => new Option(value === 'none' ? 'None' : value, value));
    select.replaceChildren(new Option(label, ''), ...options);
    select.value = selected;
  }
}

function bucketCount(skills, key) {
  if (key === 'flat') return skills.length;
  return new Set(skills.flatMap(dimensions[key])).size;
}

const groupHandlers = new WeakMap();

function ensureGroupButtons(container) {
  const existing = [...container.querySelectorAll('button[data-group-key]')];
  if (existing.length === groupChoices.length) return existing;
  const buttons = groupChoices.map(([key, label]) => {
    const button = action(label, () => groupHandlers.get(container)?.(key), false, `group:${key}`);
    button.dataset.groupKey = key;
    return button;
  });
  container.replaceChildren(...buttons);
  return buttons;
}

export function renderGroupBar(container, select, skills, current, onChange) {
  if (!container) return;
  groupHandlers.set(container, onChange);
  const buttons = ensureGroupButtons(container);
  for (let index = 0; index < groupChoices.length; index += 1) {
    const [key, label] = groupChoices[index];
    const button = buttons[index];
    const text = `${label} (${bucketCount(skills, key)})`;
    if (button.textContent !== text) button.textContent = text;
    button.setAttribute('aria-pressed', String(current === key));
  }
  if (select && select.value !== current) select.value = current;
}

function groupTable(group, rows, columns) {
  const area = element('section', undefined, 'library-group');
  const grid = table(group, columns, rows, 'library');
  for (const node of grid.querySelectorAll('[data-focus-key], [data-disclosure]')) {
    for (const key of ['focusKey', 'disclosure']) {
      if (node.dataset[key]) node.dataset[key] = JSON.stringify([group, node.dataset[key]]);
    }
  }
  area.append(element('h4', `${group} (${rows.length})`), grid);
  return area;
}

export function groupedSkills(skills, grouping, columns) {
  if (grouping === 'flat') return table('Indexed skills', columns, skills, 'library');
  const groups = new Map();
  for (const skill of skills) {
    for (const name of new Set(dimensions[grouping](skill))) {
      if (!groups.has(name)) groups.set(name, []);
      groups.get(name).push(skill);
    }
  }
  const body = element('div');
  const order = grouping === 'severity'
    ? ['Blockers', 'Warnings', 'Healthy'].filter(name => groups.has(name))
    : [...groups.keys()].sort((left, right) => {
        if (left === 'Unassigned') return 1;
        if (right === 'Unassigned') return -1;
        const diff = (groups.get(right)?.length ?? 0) - (groups.get(left)?.length ?? 0);
        return diff !== 0 ? diff : left.localeCompare(right);
      });
  body.append(...order.map(name => groupTable(name, groups.get(name), columns)));
  return body;
}
