import { errorMessage } from '../protocol'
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
