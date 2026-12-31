import { join } from 'node:path';
import { write } from '../../support/runtime.mjs';

export const authorSource = '---\n# author comment\nname: lint-notes\ndescription: Review changelog punctuation.\n---\n\nPreserve the body.\n';
const extractSource = id => `---\nname: ${id}\ndescription: Extract PDF tables into CSV for reports.\nkeywords: [pdf, tables]\nroles: [reviewer, author]\ndomain: data\n---\n# Extract PDF tables into CSV\n`;

function entry(skill, digest, alias) {
  return [
    '[[entries]]', 'namespace = "global"', `skill_id = "${skill}"`,
    `expected_text_digest = "${digest}"`, `aliases = ["${alias}"]`,
    'evidence_status = "operator_reviewed_untested"', 'approved_at_ms = 900', '',
  ].join('\n');
}

export async function seedGovernance(fixture) {
  const skillRoot = join(fixture.home, '.agents', 'skills');
  const authorPath = join(skillRoot, 'lint-notes', 'SKILL.md');
  const config = join(fixture.home, 'config', 'skill-issue');
  const sibling = join(fixture.home, 'sibling worktree');
  const projectSkills = join(sibling, 'skills');
  await write(authorPath, authorSource);
  await write(join(skillRoot, 'pdf-extract', 'SKILL.md'), extractSource('pdf-extract'));
  await write(join(skillRoot, 'pdf-tables', 'SKILL.md'), extractSource('pdf-tables'));
  await write(join(projectSkills, 'invalid-doc', 'SKILL.md'), '---\nname: invalid-doc\n[broken YAML\n---\nBody\n');
  await write(join(config, 'config.toml'), [
    '[aliases]', 'enabled = true', `[[projects."${sibling}".roots]]`,
    `path = "${projectSkills}"`, 'scope_kind = "project"', '',
  ].join('\n'));
  await fixture.run(['index', 'refresh', '--json']);
  const { stdout } = await fixture.run(['library', 'audit', '--json']);
  const digest = JSON.parse(stdout).facets.skills.find(skill => skill.skill_id === 'pdf-extract').text_digest;
  const active = entry('pdf-extract', digest, 'extractpdf');
  const quarantined = entry('pdf-tables', 'sha256:' + '0'.repeat(64), 'pdftable');
  const aliases = join(config, 'aliases.toml');
  const overlay = ['schema_version = 1', active, quarantined].join('\n');
  await write(aliases, overlay);
  await fixture.run(['index', 'refresh', '--json']);
  await write(aliases, overlay.replace('extractpdf', 'exportpdf'));
  return { authorPath, sibling };
}
