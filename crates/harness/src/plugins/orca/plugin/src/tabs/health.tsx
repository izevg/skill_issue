import { Badge, Box, Card, Code, Grid, Row, Separator, Stack, Text, type OrcaNode } from 'orca'
import { GovernanceView } from '../governance/health'
import { circuitInfo, KpiTile } from '../metrics/cards'
import { dot, formatCompactCount, formatLatencyPair, savingsRatio, savingsTone } from '../metrics/format'
import { RateRing } from '../metrics/ring'
import type { Dashboard } from '../protocol'

function TokenSavingsBody({ stats, ratio }: { stats: Dashboard['tokenStats']; ratio: number | null }) {
  if (ratio !== null) {
    const suffix = stats.saved !== null && stats.saved < 0 ? ' (overrun)' : ''
    return (
      <Row align="center" gap="sm">
        <RateRing fraction={ratio} tone={savingsTone(ratio)} />
        <Stack gap="xs">
          <Text size="xs" weight="semibold">{`Saved ${formatCompactCount(stats.saved)}${suffix}`}</Text>
          <Text size="xs" muted>{`Baseline ${formatCompactCount(stats.baseline)}`}</Text>
          <Text size="xs" muted>{`Recs ${formatCompactCount(stats.recommendations)}${dot}Loads ${formatCompactCount(stats.loads)}`}</Text>
        </Stack>
      </Row>
    )
  }
  const savedTone = stats.saved !== null && stats.saved < 0 ? 'danger' : (stats.saved ?? 0) > 0 ? 'success' : 'neutral'
  return (
    <Grid columns={2} gap="xs">
      <KpiTile label="Saved" value={formatCompactCount(stats.saved)} tone={savedTone} />
      <KpiTile label="Baseline" value={formatCompactCount(stats.baseline)} />
    </Grid>
  )
}

function TokenEconomics({ stats }: { stats: Dashboard['tokenStats'] }) {
  const hasSession = [stats.saved, stats.baseline, stats.recommendations, stats.loads].some(value => value !== null)
  const ratio = savingsRatio(stats.saved, stats.baseline)
  return (
    <Stack gap="xs">
      {hasSession
        ? <TokenSavingsBody stats={stats} ratio={ratio} />
        : <Text muted size="xs">No completed session accounting yet</Text>}
      {stats.scorer !== null && (
        <Row align="center" justify="between" gap="xs">
          <Text size="xs" muted>Scorer tokens</Text>
          <Text size="xs" weight="semibold">{formatCompactCount(stats.scorer)}</Text>
        </Row>
      )}
    </Stack>
  )
}

function ScorerMetrics({ info }: { info: Dashboard['healthInfo'] }) {
  const status = circuitInfo(info.circuitBreaker)
  const hasIssues = info.issueCount !== null && info.issueCount > 0
  return (
    <Stack gap="xs">
      <Grid columns={2} gap="xs">
        <Box background="card" border radius="sm" padding="xs" gap="xs">
          <Text size="xs" muted>Latency</Text>
          <Text size="sm" weight="semibold">{formatLatencyPair(info.p50Ms, info.p95Ms)}</Text>
        </Box>
        <Box background="card" border={status.tone} radius="sm" padding="xs" gap="xs">
          <Text size="xs" muted>Circuit</Text>
          <Row align="start"><Badge tone={status.tone}>{status.health}</Badge></Row>
        </Box>
      </Grid>
      <Grid columns={2} gap="xs">
        <KpiTile label="Indexed skills" value={formatCompactCount(info.indexedSkills)} />
        <KpiTile label="Library issues" value={formatCompactCount(info.issueCount)} tone={hasIssues ? 'warning' : 'success'} />
      </Grid>
      <Stack gap="xs">
        <Text size="xs" muted>Model pin</Text>
        {info.modelPin ? <Code>{info.modelPin}</Code> : <Text size="xs" muted>Unavailable</Text>}
      </Stack>
    </Stack>
  )
}

export function HealthView({ data, diagnostics, onOpenWebUi }: {
  data: Dashboard
  diagnostics: OrcaNode
  onOpenWebUi?: () => Promise<void>
}) {
  return (
    <Stack gap="sm">
      <GovernanceView data={data} onOpenWebUi={onOpenWebUi} />
      <Card title="Token Economics & Scorer">
        <Stack gap="sm">
          <TokenEconomics stats={data.tokenStats} />
          <Separator />
          <ScorerMetrics info={data.healthInfo} />
        </Stack>
      </Card>
      {diagnostics}
    </Stack>
  )
}
