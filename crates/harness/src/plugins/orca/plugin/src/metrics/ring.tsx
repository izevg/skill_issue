import { Box, Stack, Text } from 'orca'

type RingTone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger'
type Band = 'none' | 'muted' | RingTone
type Span = { band: Band; cells: number }

const size = 9
const pixel = 5
const center = (size - 1) / 2
const turn = Math.PI * 2
const points = Array.from({ length: size }, (_, index) => index - center)

function bandAt(x: number, y: number, fraction: number, tone: RingTone): Band {
  const radius = Math.hypot(x, y)
  if (radius < 2.75 || radius > 4.5) return 'none'
  const angle = (Math.atan2(x, -y) + turn) % turn
  return angle < fraction * turn ? tone : 'muted'
}

function rowSpans(y: number, fraction: number, tone: RingTone): Span[] {
  const spans: Span[] = []
  for (const x of points) {
    const band = bandAt(x, y, fraction, tone)
    const previous = spans.at(-1)
    if (previous?.band === band) previous.cells += 1
    else spans.push({ band, cells: 1 })
  }
  return spans
}

function pixelBorder(band: Band): RingTone | boolean {
  if (band === 'none') return false
  return band === 'muted' ? true : band
}

export function RateRing({ fraction, label, tone = 'accent' }: {
  fraction: number | null; label?: string; tone?: RingTone
}) {
  if (fraction === null || !Number.isFinite(fraction)) return <Text size="xs" muted>N/A</Text>
  const clamped = Math.max(0, Math.min(1, fraction))
  const textTone = fraction < 0 ? 'danger' : tone
  return (
    <Stack gap="xs" align="center">
      <Box width={size * pixel} height={size * pixel} gap="none">
        {points.map(y => (
          <Box key={y} direction="row" height={pixel} gap="none">
            {rowSpans(y, clamped, textTone).map(({ band, cells }, index) => (
              <Box key={index} width={cells * pixel} height={pixel} background={band} border={pixelBorder(band)} />
            ))}
          </Box>
        ))}
      </Box>
      <Text size="xs" weight="semibold" tone={textTone}>{`${(fraction * 100).toFixed(1)}%`}</Text>
      {label && <Text size="xs" muted>{label}</Text>}
    </Stack>
  )
}
