//! Markdown section matching on contained resource bytes.

pub(super) struct HeadingMatch<'a> {
    pub(super) exact: bool,
    pub(super) content: &'a str,
}

struct Heading {
    offset: usize,
    level: usize,
    text: String,
}

pub(super) fn normalize_heading(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let text = line.trim_start_matches(' ');
    let depth = text.bytes().take_while(|byte| *byte == b'#').count();
    (line.len() - text.len() < 4 && (1..=6).contains(&depth)).then_some(())?;
    let label = text[depth..].strip_prefix([' ', '\t'])?.trim();
    Some((depth, label.trim_end_matches('#').trim_end()))
}

fn setext_heading<'a>(line: &'a str, next: &str) -> Option<(usize, &'a str)> {
    let text = line.trim();
    let marker = next.trim();
    (!text.is_empty() && !marker.is_empty() && next.len() - next.trim_start().len() < 4)
        .then_some(())?;
    if marker.bytes().all(|byte| byte == b'=') {
        Some((1, text))
    } else if marker.bytes().all(|byte| byte == b'-') {
        Some((2, text))
    } else {
        None
    }
}

fn headings(resource: &str) -> Vec<Heading> {
    let mut offset = 0;
    let mut fence = None;
    let mut lines = resource.split_inclusive('\n').peekable();
    let mut result = Vec::new();
    while let Some(line) = lines.next() {
        let start = offset;
        offset += line.len();
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|ch| matches!(ch, '`' | '~'));
        let run = marker.map_or(0, |ch| trimmed.chars().take_while(|c| *c == ch).count());
        if let Some((opened, size)) = fence {
            if marker == Some(opened) && run >= size && trimmed[run..].trim().is_empty() {
                fence = None;
            }
        } else if let Some(ch) = marker.filter(|_| run >= 3) {
            fence = Some((ch, run));
        } else if let Some((level, text)) =
            atx_heading(line).or_else(|| lines.peek().and_then(|next| setext_heading(line, next)))
        {
            result.push(Heading {
                offset: start,
                level,
                text: normalize_heading(text),
            });
        }
    }
    result
}

pub(super) fn find_heading<'a>(resource: &'a str, requested: &str) -> Option<HeadingMatch<'a>> {
    let headings = headings(resource);
    let (i, heading) = headings
        .iter()
        .enumerate()
        .filter(|(_, heading)| heading.text.contains(requested))
        .min_by_key(|(_, heading)| heading.text != requested)?;
    let end = headings[i + 1..]
        .iter()
        .find(|next| next.level <= heading.level)
        .map_or(resource.len(), |next| next.offset);
    Some(HeadingMatch {
        exact: heading.text == requested,
        content: &resource[heading.offset..end],
    })
}

#[cfg(test)]
mod tests {
    use super::find_heading;

    macro_rules! section {
        ($name:ident, $document:literal, $label:literal, $result:expr) => {
            #[test]
            fn $name() {
                // Arrange
                let document = $document;

                // Act
                let hit =
                    find_heading(document, $label).map(|heading| (heading.exact, heading.content));

                // Assert
                assert_eq!(hit, $result);
            }
        };
    }

    section!(
        indented_atx_heading,
        "   ### Topic\nBody\n## Next\n",
        "topic",
        Some((true, "   ### Topic\nBody\n"))
    );
    section!(
        indented_code_is_not_atx_heading,
        "    # Topic\n",
        "topic",
        None
    );
    section!(
        excessive_atx_depth_is_not_heading,
        "####### Topic\n",
        "topic",
        None
    );
    section!(
        setext_heading_stops_at_peer,
        "Topic\n   ===\nBody\nNext\n===\n",
        "topic",
        Some((true, "Topic\n   ===\nBody\n"))
    );
    section!(
        setext_underline_in_code_is_not_heading,
        "Topic\n    ===\n",
        "topic",
        None
    );
    section!(
        setext_without_marker_is_not_heading,
        "Topic\n  \n",
        "topic",
        None
    );
    section!(
        empty_setext_label_does_not_end_section,
        "# Topic\n\n=\nBody\n",
        "topic",
        Some((true, "# Topic\n\n=\nBody\n"))
    );
    section!(
        double_marker_is_not_fence,
        "``\n# Topic\n",
        "topic",
        Some((true, "# Topic\n"))
    );
    section!(
        other_marker_does_not_close_fence,
        "```\n~~~\n# Topic\n```\n",
        "topic",
        None
    );
    section!(
        shorter_run_does_not_close_fence,
        "~~~~\n~~~\n# Topic\n~~~~\n",
        "topic",
        None
    );
    section!(
        text_after_run_does_not_close_fence,
        "~~~\n~~~lang\n# Topic\n~~~\n",
        "topic",
        None
    );
    section!(
        longer_run_closes_fence,
        "~~~rust\n# Hidden\n~~~~\n# Topic\n",
        "topic",
        Some((true, "# Topic\n"))
    );
    section!(
        exact_heading_takes_priority_over_partial,
        "# Topic Background\n# Topic\nDetails\n",
        "topic",
        Some((true, "# Topic\nDetails\n"))
    );
    section!(
        partial_heading_is_labeled_inexact,
        "# Background\n# Topic Background\n",
        "topic",
        Some((false, "# Topic Background\n"))
    );
}
