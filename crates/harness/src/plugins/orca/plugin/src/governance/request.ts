import { errorMessage } from '../protocol'
import { arrayField, nonempty, record } from '../wire/fields'
import { parseGovernance } from './report'

export class HttpError extends Error {
  readonly status: number
  constructor(status: number) {
    super(`skill-issue API request failed (HTTP ${status}).`)
    this.status = status
  }
}

export async function readGovernance(api: (path: string) => Promise<Record<string, unknown>>, root: string) {
  try {
    const scope = new URLSearchParams({ project_root: root })
    const audit = await api('/api/v1/governance?' + scope).catch((error: unknown) => {
      if (error instanceof HttpError && error.status === 404) return null
      throw error
    })
    if (audit === null) return { governance: null, governanceError: null }
    const query = new URLSearchParams({ project_key: root, issues_only: 'true' })
    const issues = await api('/api/v1/skills?' + query)
    return { governance: parseGovernance(audit, issues), governanceError: null }
  } catch (error) {
    return { governance: null, governanceError: errorMessage(error) }
  }
}

function groupValidationIssues(doc: Record<string, unknown>): Record<string, unknown> {
  const bySkill = new Map<string, {
    scope_root_id: string
    path: string
    skill_id: string | null
    validation_issues: Record<string, unknown>[]
  }>()
  for (const raw of arrayField(doc, 'issues')) {
    const issue = record(raw)
    const root = nonempty(issue.scope_root_id)
    const path = nonempty(issue.path)
    if (root === null || path === null) continue
    const skillId = nonempty(issue.skill_id)
    const key = JSON.stringify([root, path, skillId])
    const entry = bySkill.get(key) ?? { scope_root_id: root, path, skill_id: skillId, validation_issues: [] }
    entry.validation_issues.push(issue)
    bySkill.set(key, entry)
  }
  return { skills: [...bySkill.values()] }
}

function hasHygieneWarnings(audit: Record<string, unknown>): boolean {
  const hygiene = audit.hygiene !== undefined ? record(audit.hygiene) : null
  return typeof hygiene?.total_warnings === 'number' && hygiene.total_warnings > 0
}

export async function readCliGovernance(
  runJson: (args: string[]) => Promise<Record<string, unknown>>,
  targetPath: string
) {
  try {
    const [audit, validated] = await Promise.all([
      runJson(['library', 'audit', '--json', '--project-root', targetPath]),
      runJson(['skills', 'validate', '--json'])
        .then((doc) => ({ ok: true as const, doc }))
        .catch((error: unknown) => ({ ok: false as const, error: errorMessage(error) }))
    ])
    if (!validated.ok && hasHygieneWarnings(audit)) {
      return { governance: null, governanceError: `Could not read remote skill validation diagnostics: ${validated.error}` }
    }
    const issues = validated.ok ? groupValidationIssues(validated.doc) : { skills: [] }
    return { governance: parseGovernance(audit, issues), governanceError: null }
  } catch (error) {
    const msg = errorMessage(error)
    if (/unrecognized subcommand|unexpected argument/.test(msg)) {
      return { governance: null, governanceError: null }
    }
    return { governance: null, governanceError: msg }
  }
}
