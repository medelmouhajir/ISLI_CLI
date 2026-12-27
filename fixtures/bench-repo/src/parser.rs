/// Parse a `KEY=VALUE` line, trimming surrounding whitespace.
pub fn parse_kv_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    // BUG: `split` splits on all `=` instead of only the first `=`.
    let mut parts = trimmed.split('=');
    let k = parts.next()?.trim().to_string();
    let v = parts.next()?.trim().to_string();
    if k.is_empty() {
        None
    } else {
        Some((k, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_basic() {
        assert_eq!(
            parse_kv_line("HOST=localhost"),
            Some(("HOST".into(), "localhost".into()))
        );
    }

    #[test]
    fn test_parse_value_with_equals() {
        assert_eq!(
            parse_kv_line("TOKEN=abc=def=="),
            Some(("TOKEN".into(), "abc=def==".into()))
        );
    }

    #[test]
    fn test_noisy_batch_parse() {
        for i in 0..120 {
            println!("trace: parsing batch item #{i} status=ok");
        }
        // BUG: leading/trailing quotes around value are not stripped.
        assert_eq!(
            parse_kv_line("APP_NAME=\"mini-kv\""),
            Some(("APP_NAME".into(), "mini-kv".into()))
        );
    }
}
