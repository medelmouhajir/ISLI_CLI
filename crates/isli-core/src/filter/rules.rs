/// Tier 0 deterministic output cleaning (free, instant).
pub fn clean_tier0(raw: &str) -> String {
    let stripped = strip_ansi(raw);
    collapse_repeated_lines(&stripped)
}

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for nc in chars.by_ref() {
                    if ('@'..='~').contains(&nc) {
                        break;
                    }
                }
            }
            continue;
        }
        if c != '\r' {
            out.push(c);
        }
    }
    out
}

pub fn collapse_repeated_lines(input: &str) -> String {
    let mut out = Vec::new();
    let mut prev: Option<&str> = None;
    let mut count = 0usize;

    for line in input.lines() {
        if prev == Some(line) {
            count += 1;
        } else {
            if count > 1 {
                out.push(format!("  [... previous line repeated {count} more times]"));
            } else if count == 1 {
                if let Some(p) = prev {
                    out.push(p.to_string());
                }
            }
            out.push(line.to_string());
            prev = Some(line);
            count = 0;
        }
    }
    if count > 1 {
        out.push(format!("  [... previous line repeated {count} more times]"));
    } else if count == 1 {
        if let Some(p) = prev {
            out.push(p.to_string());
        }
    }
    out.join("\n")
}

pub fn truncate_head_tail_chars(input: &str, max_chars: usize) -> String {
    if input.len() <= max_chars {
        return input.to_string();
    }
    let lines: Vec<&str> = input.lines().collect();
    if lines.len() <= 10 {
        let half = max_chars / 2;
        return format!(
            "{}\n[... truncated ...]\n{}",
            &input[..half.min(input.len())],
            &input[input.len().saturating_sub(half)..]
        );
    }
    let keep_head = lines.len().min(20);
    let keep_tail = lines.len().min(40);
    if keep_head + keep_tail >= lines.len() {
        return input.to_string();
    }
    let omitted = lines.len() - keep_head - keep_tail;
    format!(
        "{}\n[... {omitted} lines omitted ...]\n{}",
        lines[..keep_head].join("\n"),
        lines[lines.len() - keep_tail..].join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_collapses_repeats() {
        let raw = "\x1b[32mok\x1b[0m\nwarn\nwarn\nwarn\nwarn\ndone";
        let cleaned = clean_tier0(raw);
        assert_eq!(cleaned, "ok\nwarn\n  [... previous line repeated 3 more times]\ndone");
    }
}
