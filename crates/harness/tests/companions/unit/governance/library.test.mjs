// @vitest-environment happy-dom

import { expect, test } from 'vitest';
import { groupedSkills, matchesFacets } from '../../../../../cli/src/ui/assets/views/governance/facets.js';
import fixture from '../../fixtures/governance/report.json';

const skills = fixture.governance.facets.skills.map(row => {
  const issue = fixture.issues.skills.find(skill => skill.skill_id === row.skill_id);
  return { ...row, validation_issues: issue?.validation_issues ?? [] };
});

test('Library groups quarantined and warning skills at their highest severity', () => {
  const columns = [['Skill', 'skill_id']];

  const content = groupedSkills(skills, 'severity', columns);
  const groups = Array.from(content.querySelectorAll('table'), table =>
    [table.getAttribute('aria-label'), table.querySelector('tbody td').textContent]);

  expect(groups).toEqual([
    ['Blockers', 'pdf-tables'], ['Warnings', 'lint-notes'], ['Healthy', 'pdf-extract'],
  ]);
});

test('Library intersects overlay state, tier and role with alias search', () => {
  const filters = { scope_tier: 'global', role: 'reviewer', overlay_status: 'active' };

  const matches = skills.filter(skill => matchesFacets(skill, filters, 'extractpdf'));

  expect(matches.map(skill => skill.skill_id)).toEqual(['pdf-extract']);
});
