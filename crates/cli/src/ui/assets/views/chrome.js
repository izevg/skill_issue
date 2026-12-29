import { action, element } from '/dashboard.js';

const themeButton = document.querySelector('#theme');
const themePreference = matchMedia('(prefers-color-scheme: dark)');
const themeKey = 'skill-issue.theme';
const inspection = document.querySelector('#inspection');
const feedback = document.querySelector('#feedback');
const status = document.querySelector('#status');
let returnFocusKey;
let feedbackTimer;

function storedTheme() {
  try {
    const value = localStorage.getItem(themeKey);
    return value === 'dark' || value === 'light' ? value : null;
  } catch {
    themeButton.title = 'Theme storage is unavailable in this browser.';
    return null;
  }
}

export function initTheme() {
  const root = document.documentElement;
  let choice = storedTheme();
  const update = () => {
    themeButton.setAttribute('aria-pressed', String(choice ? choice === 'dark' : themePreference.matches));
  };
  if (choice) root.dataset.theme = choice;
  update();
  themePreference.addEventListener('change', update);
  themeButton.addEventListener('click', () => {
    choice = themeButton.getAttribute('aria-pressed') === 'true' ? 'light' : 'dark';
    root.dataset.theme = choice;
    update();
    try {
      localStorage.setItem(themeKey, choice);
    } catch {
      themeButton.title = 'The current theme could not be saved in this browser.';
    }
  });
}

export function notify(message) {
  clearTimeout(feedbackTimer);
  feedback.textContent = message;
  if (message) feedbackTimer = setTimeout(() => { feedback.textContent = ''; }, 6500);
}

export function connection(label) {
  if (status.textContent === label) return;
  status.textContent = label;
  status.dataset.state = label.toLowerCase();
}

export function focusedControl(root, key) {
  return key ? root.querySelector(`[data-focus-key="${CSS.escape(key)}"]`) : null;
}

export function closePanel(restoreFocus = false) {
  inspection.hidden = true;
  inspection.replaceChildren();
  if (restoreFocus) {
    const trigger = focusedControl(document, returnFocusKey) ?? document.querySelector('#skill-search');
    trigger.focus({ preventScroll: true });
  }
  returnFocusKey = undefined;
}

export function openPanel(title, children, trigger, close) {
  returnFocusKey = trigger?.dataset?.focusKey;
  const header = element('div', undefined, 'panel-header');
  const dismiss = action('Close', () => close(true));
  header.append(element('h3', title), dismiss);
  const body = element('div', undefined, 'panel-body');
  body.append(...children);
  inspection.replaceChildren(header, body);
  inspection.hidden = false;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
  inspection.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth', block: 'nearest' });
  dismiss.focus({ preventScroll: true });
}

export function onPanelEscape(close) {
  inspection.addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    close(true);
  });
}

export function renderDetails(container, nodes) {
  const focusKey = container.contains(document.activeElement) ? document.activeElement.dataset.focusKey : null;
  const expanded = new Set([...container.querySelectorAll('details[open]')].map(item => item.dataset.disclosure));
  const scroll = new Map([...container.querySelectorAll('[data-wide]')].map(frame =>
    [frame.dataset.focusKey, frame.scrollLeft]));
  container.replaceChildren(...nodes);
  container.querySelectorAll('details[data-disclosure]').forEach(item => {
    item.open = expanded.has(item.dataset.disclosure);
  });
  container.querySelectorAll('[data-wide]').forEach(frame => {
    frame.scrollLeft = scroll.get(frame.dataset.focusKey) ?? 0;
  });
  focusedControl(container, focusKey)?.focus({ preventScroll: true });
}

function feedEntry(frame) {
  const id = /^id: (\d+)$/m.exec(frame)?.[1];
  if (!id) return [];
  const type = /^event: (\w+)$/m.exec(frame)?.[1];
  const body = /^data: (.+)$/m.exec(frame)?.[1];
  const data = JSON.parse(body);
  return [{ id, type, skill: data.skill_id, delivery: data.delivery_state }];
}

export function frames(chunk) {
  const parts = chunk.split('\n\n');
  const rest = parts.pop();
  return {
    rest,
    events: parts.flatMap(feedEntry),
    resync: parts.some(frame => frame.startsWith('event: resync_required\n')),
  };
}
