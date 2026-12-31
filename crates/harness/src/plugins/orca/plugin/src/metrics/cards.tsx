import { Badge, Box, Progress, Text, type Tone } from 'orca'

export type CircuitStatus = { tone: Tone; header: string; health: string }

const circuitMap = new Map<string, CircuitStatus>([
  ['closed', { tone: 'success', header: 'Scorer OK', health: 'Closed' }],
  ['open', { tone: 'danger', header: 'Circuit open', health: 'Open' }],
  ['half_open', { tone: 'warning', header: 'Scorer degraded', health: 'Half-open' }]
])
const unavailableCircuit: CircuitStatus = { tone: 'neutral', header: 'Scorer unavailable', health: 'Unavailable' }

export function circuitInfo(circuit: string): CircuitStatus {
  return circuitMap.get(circuit) ?? unavailableCircuit
}

export function ScorerBadge({ circuit }: { circuit: string }) {
  const status = circuitInfo(circuit)
  return <Badge tone={status.tone}>{status.header}</Badge>
}

export function KpiTile({ label, value, detail, tone = 'neutral' }: {
  label: string; value: string; detail?: string; tone?: Tone
}) {
  return (
    <Box background="card" border={tone === 'neutral' ? true : tone} radius="md" padding="xs" gap="xs">
      <Text muted size="xs">{label}</Text>
      <Text size="md" weight="semibold" tone={tone}>{value}</Text>
      {detail && <Text muted size="xs">{detail}</Text>}
    </Box>
  )
}

export function Gauge({ label, caption = label, count, value, tone = 'accent' }: {
  label: string; caption?: string; count: string; value: number; tone?: Tone
}) {
  return (
    <Box border={tone} radius="sm" padding="xs" gap="xs">
      <Text size="xs" tone={tone}>{caption}</Text>
      <Text weight="semibold" size="sm">{count}</Text>
      <Progress label={label} labelHidden value={Math.max(0, Math.min(100, value))} />
    </Box>
  )
}
