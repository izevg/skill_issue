use std::path::Path;

pub(super) fn unified(path: &Path, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let old_name = name(path, before);
    let new_name = name(path, after);
    let header = format!("--- {old_name}\n+++ {new_name}\n");
    let old = std::str::from_utf8(before.unwrap_or_default());
    let new = std::str::from_utf8(after.unwrap_or_default());
    match (old, new) {
        (Ok(old), Ok(new)) if !old.contains('\0') && !new.contains('\0') => text(header, old, new),
        _ => format!("{header}Binary files differ\n"),
    }
}

fn name(path: &Path, bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(|| "/dev/null".into(), |_| path.display().to_string())
}

fn text(mut diff: String, old: &str, new: &str) -> String {
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let start = old
        .iter()
        .zip(&new)
        .take_while(|(left, right)| left == right)
        .count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    let old = &old[start..old.len() - end];
    let new = &new[start..new.len() - end];
    let old_range = range(start, old.len());
    let new_range = range(start, new.len());
    diff.push_str(&format!("@@ -{old_range} +{new_range} @@\n"));
    append(&mut diff, '-', old);
    append(&mut diff, '+', new);
    diff
}

fn range(start: usize, count: usize) -> String {
    format!("{},{count}", start + usize::from(count > 0))
}

fn append(diff: &mut String, prefix: char, lines: &[&str]) {
    for line in lines {
        diff.push(prefix);
        diff.push_str(line);
        if !line.ends_with('\n') {
            diff.push_str("\n\\ No newline at end of file\n");
        }
    }
}

#[cfg(test)]
mod tests;
