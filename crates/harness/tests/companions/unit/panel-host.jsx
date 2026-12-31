import { Children, useSyncExternalStore } from 'react';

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
export const Grid = Stack;
export const Box = ({ children }) => <div>{children}</div>;
export const Link = ({ children, onPress }) => <button type="button" onClick={onPress}>{children}</button>;
export const Table = ({ label, columns, rows }) => (
  <table aria-label={label}>
    <thead><tr>{columns.map(col => <th key={col.key}>{col.label}</th>)}</tr></thead>
    <tbody>
      {rows.map(row => <tr key={row.key}>{columns.map(col => <td key={col.key}>{row.cells[col.key]}</td>)}</tr>)}
    </tbody>
  </table>
);
export const Text = ({ children, tone }) => <p data-tone={tone}>{children}</p>;
export const Heading = ({ level, children }) => <div role="heading" aria-level={level}>{children}</div>;
export const Badge = ({ children, tone }) => <span data-tone={tone}>{children}</span>;
export const Callout = ({ title, children }) => <section role="alert">{title} {children}</section>;
export const Card = ({ title, children }) => <section aria-label={title}>{title && <h3>{title}</h3>}{children}</section>;
export const Toolbar = ({ label, children }) => <div role="toolbar" aria-label={label}>{children}</div>;
export const EmptyState = ({ title, description, children }) =>
  <section><h3>{title}</h3><p>{description}</p>{children}</section>;
export const Collapsible = ({ title, defaultOpen = false, children }) =>
  <details open={defaultOpen}><summary>{title}</summary>{children}</details>;
export const Spinner = ({ label }) => <span role="status">{label}</span>;
export const Progress = ({ label, value }) => <progress aria-label={label} value={value} max={100} />;
export const CodeView = ({ code, label, language }) => <pre aria-label={label} data-language={language}>{code}</pre>;
export const Code = ({ children }) => <code>{children}</code>;
export const Separator = () => <hr />;
export const RelativeTime = ({ at }) => <time dateTime={new Date(at).toISOString()}>just now</time>;
export const shell = { openExternal: async url => requests.get('shell.openExternal')(url) };
export const Tab = ({ label, children }) => <div role="tabpanel" aria-label={label}>{children}</div>;
export function Tabs({ label, value, onChange, children }) {
  const tabs = Children.toArray(children);
  return <>
    <div role="tablist" aria-label={label}>
      {tabs.map(tab => <button key={tab.props.value} type="button" role="tab"
        aria-selected={tab.props.value === value} onClick={() => onChange(tab.props.value)}>{tab.props.label}</button>)}
    </div>
    {tabs.find(tab => tab.props.value === value)}
  </>;
}
export const Button = ({ children, onPress, disabled, variant, tooltip }) =>
  <button type="button" data-variant={variant} title={tooltip} onClick={onPress} disabled={disabled}>{children}</button>;
export const List = ({ label, children }) => <ul aria-label={label}>{children}</ul>;
export const ListItem = ({ title, description, current, disabled, onPress }) =>
  <li><button type="button" aria-current={current ? 'true' : undefined} disabled={disabled} onClick={onPress}>
    <span>{title}</span>{description && <span>{description}</span>}
  </button></li>;
export const IconButton = ({ label, onPress, disabled }) =>
  <button type="button" aria-label={label} onClick={onPress} disabled={disabled} />;
export const Input = ({ label, value, onChange, disabled, placeholder, invalid }) =>
  <label>{label}<input value={value} placeholder={placeholder} aria-invalid={invalid ? 'true' : undefined}
    disabled={disabled} onChange={event => onChange(event.target.value)} /></label>;
export const Select = ({ label, options, value, onChange, disabled }) =>
  <label>{label}<select value={value} disabled={disabled} onChange={event => onChange(event.target.value)}>
    {options.map(option => <option key={option.value} value={option.value}>{option.label}</option>)}
  </select></label>;
