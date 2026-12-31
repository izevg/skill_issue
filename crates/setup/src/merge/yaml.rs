//! A line editor for the block-mapping and block-list layout Hermes writes.

use super::{Edit, Edited};

const PLUGIN: &str = "skill-issue";

struct Block {
    plugins: Option<usize>,
    plugins_body: std::ops::Range<usize>,
    enabled: Option<usize>,
    items: Vec<(usize, bool)>,
    child_indent: usize,
}

pub(super) fn edit(source: &str, edit: Edit<'_>) -> Edited {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let block = scan(&lines)?;
    match edit {
        Edit::Install(_) => {
            if block.plugins.is_some() {
                check_disabled(&lines, block.plugins_body.clone(), block.child_indent)?;
            }
            Ok(insert(source, &lines, &block))
        }
        Edit::Remove { original } => remove(&lines, &block, original),
    }
}

fn scan(lines: &[&str]) -> Result<Block, String> {
    validate_top_level(lines)?;
    validate_scalars(lines)?;
    let plugins = find_key(lines, 0..lines.len(), 0, "plugins")?;
    let mut block = Block {
        plugins,
        plugins_body: 0..0,
        enabled: None,
        items: Vec::new(),
        child_indent: 2,
    };
    let Some(start) = plugins else {
        return Ok(block);
    };
    require_block(lines[start], "plugins")?;
    let end = block_end(lines, start, lines.len(), 0);
    let range = start + 1..end;
    block.plugins_body = range.clone();
    block.child_indent = validate_plugin_mapping(&lines[range.clone()])?;
    block.enabled = find_key(lines, range.clone(), block.child_indent, "enabled")?;
    if let Some(enabled) = block.enabled {
        block.items = scan_list(lines, enabled, end, block.child_indent)?;
    }
    Ok(block)
}

fn validate_plugin_mapping(lines: &[&str]) -> Result<usize, String> {
    let mut content = lines.iter().copied().filter(|line| substantive(line));
    let Some(first) = content.next() else {
        return Ok(2);
    };
    let pad = indent(first);
    let (_, first_value) = mapping(first).ok_or("`plugins` must contain a block mapping")?;
    let mut allows_indentless = uncomment(first_value).is_empty();
    for line in content {
        match indent(line).cmp(&pad) {
            std::cmp::Ordering::Greater => allows_indentless = false,
            std::cmp::Ordering::Equal => {
                if let Some((_, value)) = mapping(line) {
                    allows_indentless = uncomment(value).is_empty();
                } else if !can_be_indentless_item(allows_indentless, line) {
                    return Err("`plugins` must contain a block mapping".into());
                }
            }
            std::cmp::Ordering::Less => {
                return Err("inconsistent indentation under `plugins`".into());
            }
        }
    }
    Ok(pad)
}

fn can_be_indentless_item(allows_indentless: bool, line: &str) -> bool {
    allows_indentless && line.trim_start().starts_with("- ")
}

fn check_disabled(
    lines: &[&str],
    plugins: std::ops::Range<usize>,
    pad: usize,
) -> Result<(), String> {
    let end = plugins.end;
    if let Some(disabled) = find_key(lines, plugins, pad, "disabled")?
        && scan_list(lines, disabled, end, pad)?
            .iter()
            .any(|(_, owned)| *owned)
    {
        return Err("skill-issue is listed in plugins.disabled".into());
    }
    Ok(())
}

fn validate_top_level(lines: &[&str]) -> Result<(), String> {
    for line in lines
        .iter()
        .copied()
        .filter(|line| substantive(line) && indent(line) == 0)
    {
        mapping(line).ok_or("unsupported Hermes YAML document; expected a block mapping")?;
    }
    Ok(())
}

fn validate_scalars(lines: &[&str]) -> Result<(), String> {
    for line in lines.iter().copied().filter(|line| substantive(line)) {
        if line.trim_start_matches(' ').starts_with('\t') {
            return Err("tab indentation is unsupported in Hermes YAML".into());
        }
        let scalar = line.trim_start().strip_prefix("- ").unwrap_or(line);
        let value = mapping(scalar).map_or(scalar, |(_, value)| value).trim();
        if !supported_scalar(value) {
            return Err("unsupported or unterminated scalar in Hermes YAML".into());
        }
    }
    Ok(())
}

fn supported_scalar(value: &str) -> bool {
    match value.chars().next() {
        Some('[') => uncomment(value).ends_with(']'),
        Some('{') => uncomment(value).ends_with('}'),
        Some('"') => {
            let mut stream = serde_json::Deserializer::from_str(value).into_iter::<String>();
            matches!(stream.next(), Some(Ok(_))) && comment_or_end(&value[stream.byte_offset()..])
        }
        Some('\'') => single_quoted(value),
        _ => true,
    }
}

fn single_quoted(value: &str) -> bool {
    let mut rest = &value[1..];
    while let Some((_, tail)) = rest.split_once('\'') {
        if let Some(escaped) = tail.strip_prefix('\'') {
            rest = escaped;
        } else {
            return comment_or_end(tail);
        }
    }
    false
}

fn comment_or_end(value: &str) -> bool {
    let value = value.trim_start();
    value.is_empty() || value.starts_with('#')
}

fn find_key(
    lines: &[&str],
    range: std::ops::Range<usize>,
    pad: usize,
    name: &str,
) -> Result<Option<usize>, String> {
    let mut matches = range.filter(|index| {
        let line = lines[*index];
        indent(line) == pad && mapping(line).is_some_and(|(key, _)| key == name)
    });
    let first = matches.next();
    if matches.next().is_some() {
        return Err(format!("duplicate Hermes YAML key `{name}`"));
    }
    Ok(first)
}

fn mapping(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with(['#', '-', '?', '!', '\t', '{', '[']) {
        return None;
    }
    let (key, value) = line.split_once(':')?;
    if !value.is_empty() && !value.starts_with(char::is_whitespace) {
        return None;
    }
    Some((unquote(key.trim()), value))
}

fn require_block(line: &str, key: &str) -> Result<(), String> {
    if mapping(line).is_some_and(|(_, value)| uncomment(value).is_empty()) {
        return Ok(());
    }
    Err(format!("`{key}` must use block YAML in Hermes config"))
}

fn scan_list(
    lines: &[&str],
    start: usize,
    end: usize,
    pad: usize,
) -> Result<Vec<(usize, bool)>, String> {
    require_block(lines[start], "plugins list")?;
    let end = block_end(lines, start, end, pad);
    (start + 1..end)
        .filter(|at| substantive(lines[*at]))
        .map(|at| {
            let item = lines[at]
                .trim_start()
                .strip_prefix("- ")
                .ok_or("Hermes plugins list must contain only scalar names")?;
            let item = unquote(uncomment(item));
            if item.is_empty() || item.contains([' ', '\t', ':', '\'', '"', '{', '}', '[', ']']) {
                return Err("Hermes plugins list must contain only scalar names".into());
            }
            Ok((at, item == PLUGIN))
        })
        .collect()
}

fn block_end(lines: &[&str], start: usize, end: usize, pad: usize) -> usize {
    (start + 1..end)
        .find(|at: &usize| {
            let line = lines[*at];
            substantive(line)
                && (indent(line) < pad
                    || indent(line) == pad && !line.trim_start().starts_with("- "))
        })
        .unwrap_or(end)
}

fn insert(source: &str, lines: &[&str], block: &Block) -> Option<String> {
    if block.items.iter().any(|(_, owned)| *owned) {
        return None;
    }
    let padding = " ".repeat(block.child_indent);
    let eol = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let (at, addition) = match (block.plugins, block.enabled) {
        (_, Some(enabled)) => {
            let (at, dash_pad) = block
                .items
                .last()
                .map_or((enabled, block.child_indent + 2), |(at, _)| {
                    (*at, indent(lines[*at]))
                });
            (at + 1, format!("{}- {PLUGIN}{eol}", " ".repeat(dash_pad)))
        }
        (Some(plugins), None) => (
            plugins + 1,
            format!("{padding}enabled:{eol}{padding}  - {PLUGIN}{eol}"),
        ),
        _ => (
            lines.len(),
            format!("plugins:{eol}  enabled:{eol}    - {PLUGIN}{eol}"),
        ),
    };
    let offset = lines[..at].iter().map(|line| line.len()).sum::<usize>();
    let (head, tail) = source.split_at(offset);
    let separator = if head.is_empty() || head.ends_with('\n') {
        ""
    } else {
        eol
    };
    Some(format!("{head}{separator}{addition}{tail}"))
}

fn remove(lines: &[&str], block: &Block, original: Option<&str>) -> Edited {
    let (Some(plugins), Some(enabled)) = (block.plugins, block.enabled) else {
        return Ok(None);
    };
    let mut drop: Vec<usize> = block
        .items
        .iter()
        .filter_map(|(at, owned)| owned.then_some(*at))
        .collect();
    if drop.is_empty() {
        return Ok(None);
    }
    let original = original
        .map(|text| scan(&text.split_inclusive('\n').collect::<Vec<_>>()))
        .transpose()?;
    if drop.len() == block.items.len() {
        prune_empty_keys(lines, plugins, enabled, original.as_ref(), &mut drop);
    }
    Ok(Some(
        lines
            .iter()
            .enumerate()
            .filter(|(at, _)| !drop.contains(at))
            .map(|(_, line)| *line)
            .collect(),
    ))
}

fn prune_empty_keys(
    lines: &[&str],
    plugins: usize,
    enabled: usize,
    original: Option<&Block>,
    drop: &mut Vec<usize>,
) {
    let bare = |at: usize| {
        lines[at]
            .split_once(':')
            .is_some_and(|(_, rest): (&str, &str)| rest.trim().is_empty())
    };
    if original.is_none_or(|base| base.enabled.is_none()) && bare(enabled) {
        drop.push(enabled);
        let end = block_end(lines, plugins, lines.len(), 0);
        let foreign =
            (plugins + 1..end).any(|at| !lines[at].trim().is_empty() && !drop.contains(&at));
        if !foreign && original.is_none_or(|base| base.plugins.is_none()) && bare(plugins) {
            drop.push(plugins);
        }
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn substantive(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with('#')
}

fn uncomment(value: &str) -> &str {
    let value = value.trim();
    if value.starts_with('#') {
        return "";
    }
    value
        .split_once(" #")
        .map_or(value, |(head, _)| head.trim_end())
}

fn unquote(value: &str) -> &str {
    ['\'', '"']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}
