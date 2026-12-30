const SVG_NS = 'http://www.w3.org/2000/svg';

function svgNode(tag, attrs = {}) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [key, value] of Object.entries(attrs)) {
    node.setAttribute(key, String(value));
  }
  return node;
}

function ringDisplay(fraction, tone) {
  if (typeof fraction !== 'number' || !Number.isFinite(fraction)) {
    return { textValue: 'N/A', offset: '100', readoutText: 'N/A', readoutClass: 'ring-readout', tone };
  }
  const rawPct = fraction * 100;
  const arcPct = Math.max(0, Math.min(1, fraction)) * 100;
  const rounded = Math.round(rawPct);
  return {
    textValue: `${rawPct.toFixed(1)}%`,
    offset: (100 - arcPct).toFixed(2),
    readoutText: `${rounded}%`,
    readoutClass: Math.abs(rounded) >= 100 ? 'ring-readout ring-readout-compact' : 'ring-readout',
    tone: fraction < 0 ? 'danger' : tone,
  };
}

export function ringGauge({ fraction, label, caption, tone = 'accent' }) {
  const display = ringDisplay(fraction, tone);
  const wrapper = document.createElement('div');
  wrapper.className = `ring-gauge tone-${display.tone}`;

  const svg = svgNode('svg', {
    viewBox: '0 0 44 44',
    width: '56',
    height: '56',
    role: 'img',
    'aria-label': `${label}: ${display.textValue}`,
    class: 'ring-svg',
  });

  const track = svgNode('circle', {
    cx: '22',
    cy: '22',
    r: '17',
    fill: 'none',
    'stroke-width': '4.5',
    class: 'ring-track',
  });

  const arc = svgNode('circle', {
    cx: '22',
    cy: '22',
    r: '17',
    fill: 'none',
    'stroke-width': '4.5',
    'stroke-linecap': 'round',
    pathLength: '100',
    'stroke-dasharray': '100',
    'stroke-dashoffset': display.offset,
    transform: 'rotate(-90 22 22)',
    class: 'ring-arc',
  });

  const readout = svgNode('text', {
    x: '22',
    y: '23',
    'text-anchor': 'middle',
    'dominant-baseline': 'middle',
    class: display.readoutClass,
  });
  readout.textContent = display.readoutText;

  svg.append(track, arc, readout);

  const meta = document.createElement('div');
  meta.className = 'ring-meta';
  const headline = document.createElement('p');
  headline.className = 'ring-value metric-number';
  headline.textContent = display.textValue;
  const detail = document.createElement('p');
  detail.className = 'ring-caption muted';
  detail.textContent = caption;
  meta.append(headline, detail);

  wrapper.append(svg, meta);
  return wrapper;
}
