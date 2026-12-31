import { action, element } from '/dashboard.js';

function formFor(skill) {
  const form = element('form', undefined, 'repair-form');
  const label = element('label', 'Keywords');
  label.htmlFor = 'repair-keywords';
  const input = element('input');
  input.id = label.htmlFor;
  input.type = 'text';
  input.autocomplete = 'off';
  input.placeholder = skill.keywords?.join(', ') ?? '';
  input.setAttribute('aria-describedby', 'repair-keywords-help');
  const hint = element('p', 'Enter the full comma-separated list. Leave blank to keep current keywords.', 'muted');
  hint.id = 'repair-keywords-help';
  const submit = element('button', 'Preview plan');
  submit.type = 'submit';
  form.append(label, input, hint, submit);
  return { form, input, submit };
}

function preview(plan, apply) {
  if (!plan.target) return [element('p', 'No frontmatter changes are needed for this plan.')];
  const diff = element('pre', plan.frontmatter_diff);
  diff.tabIndex = 0;
  const button = action('Apply repair (creates backup)', apply);
  button.classList.add('primary');
  return [
    element('p', plan.target.canonical_path, 'code'),
    element('p', `Plan ID ${plan.plan_id}`, 'code'),
    element('p', `Pre-image ${plan.pre_image_sha256}`, 'code'),
    element('p', `Post-image ${plan.post_image_sha256}`, 'code'),
    diff, button,
  ];
}

function operationBody(plan, payload) {
  return {
    ...payload,
    plan_id: plan.plan_id, expect_sha256: plan.pre_image_sha256, confirm_maintenance: true,
  };
}

export function repairPanel(skill, { read, completed, refresh, signal }) {
  const target = { scope_root_id: skill.scope_root_id, skill_id: skill.skill_id };
  const { form, input, submit } = formFor(skill);
  const status = element('p');
  status.setAttribute('role', 'status');
  const output = element('div', undefined, 'repair-preview');

  function setBusy(busy) {
    input.disabled = busy;
    submit.disabled = busy;
    for (const button of output.querySelectorAll('button')) button.disabled = busy;
  }

  async function write(kind, body, saved) {
    setBusy(true);
    status.textContent = kind === 'apply' ? 'Applying repair…' : 'Restoring backup…';
    try {
      const accepted = await read(`skills/repair/${kind}`, { body });
      const operation = await completed(accepted.operation_id);
      if (operation.status !== 'succeeded') {
        throw new Error(operation.result?.error?.message ?? 'Repair operation failed');
      }
      saved(operation.result);
      await refresh();
    } catch (error) {
      status.textContent = error.message;
    } finally {
      setBusy(false);
    }
  }

  function offerRollback({ backup_id: backup }) {
    status.textContent = `Repair applied. Backup ${backup} saved.`;
    const rollback = action('Restore backup', () => {
      write('rollback', { ...target, backup_id: backup, confirm_maintenance: true }, () => {
        status.textContent = 'Backup restored.';
        output.replaceChildren();
        form.hidden = false;
        input.focus();
      });
    });
    form.hidden = true;
    output.replaceChildren(rollback);
    if (!signal.aborted) {
      rollback.disabled = false;
      rollback.focus();
    }
  }

  async function plan(event) {
    event.preventDefault();
    const keywords = input.value.split(',').map(value => value.trim()).filter(Boolean);
    const body = { ...target, ...(keywords.length && { keywords }) };
    output.replaceChildren();
    setBusy(true);
    status.textContent = 'Preparing plan…';
    try {
      const result = await read('skills/repair/plan', { body, signal });
      signal.throwIfAborted();
      const apply = () => write('apply', operationBody(result, body), offerRollback);
      output.append(...preview(result, apply));
      status.textContent = result.target ? 'Review the proposed changes before applying.' : '';
    } catch (error) {
      if (!signal.aborted) status.textContent = error.message;
    } finally {
      setBusy(false);
      if (!signal.aborted) submit.focus({ preventScroll: true });
    }
  }

  form.addEventListener('submit', plan);
  input.addEventListener('input', () => {
    output.replaceChildren();
    status.textContent = '';
  });
  return [form, status, output];
}
