import { useSyncExternalStore } from 'react';

const listeners = new Set();
let revision = 0;
let requests = new Map();
const subscribe = listener => { listeners.add(listener); return () => listeners.delete(listener); };

export const atom = value => ({ value });
export const read = cell => cell.value;
export function set(cell, value) {
  cell.value = value;
  revision += 1;
  listeners.forEach(listener => listener());
}

export const plugin = {
  request: async (id, payload) => requests.get(id)(payload),
  on: () => ({ dispose() {} }),
};

export function mountRequests(handlers) { requests = new Map(Object.entries(handlers)); }
export function Host({ Panel }) {
  useSyncExternalStore(subscribe, () => revision);
  return <Panel />;
}

export const Stack = ({ children }) => <div>{children}</div>;
export const Row = Stack;
export const Text = ({ children }) => <p>{children}</p>;
export const Badge = ({ children }) => <span>{children}</span>;
export const Callout = ({ title, children }) => <section role="alert">{title} {children}</section>;
export const Button = ({ children, onPress, disabled }) =>
  <button type="button" onClick={onPress} disabled={disabled}>{children}</button>;
export const Input = ({ label, value, onChange }) =>
  <label>{label}<input value={value} onChange={event => onChange(event.target.value)} /></label>;
export const Select = ({ label, options, value, onChange }) =>
  <label>{label}<select value={value} onChange={event => onChange(event.target.value)}>
    {options.map(option => <option key={option.value} value={option.value}>{option.label}</option>)}
  </select></label>;
