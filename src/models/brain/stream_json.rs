//! Incremental extraction of closed values from a streamed JSON argument
//! string.
//!
//! Tool arguments arrive as a growing prefix of a JSON object. A value inside
//! it is *closed* once its bracket/quote depth returns to the level it
//! started at; from then on the value cannot change. This module finds those
//! moments for the `steps` array of an `action_block` argument, so a closed
//! step can be reported early (for example to warm a grounding query).
//! Anything malformed, truncated or ambiguous yields nothing: a missing value
//! simply means "not closed yet".

/// One closed element of the top-level `steps` array.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::models) struct ClosedStep {
    /// Zero-based index inside `steps`.
    pub index: usize,
    /// The element's JSON text, exactly as it appeared in the stream.
    pub raw: String,
}

/// Byte offset just past the closing quote of a JSON string starting at
/// `start` (which must point at `"`), or `None` when the string is incomplete.
fn string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Byte offset just past the end of the value starting at `start` (which
/// must not be whitespace), or `None` when the value is not complete yet.
/// `start` is assumed to point at a value inside a container, so the scan
/// stops at the first depth drop to zero.
fn value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;
    if first == b'"' {
        return string_end(bytes, start);
    }
    if !matches!(first, b'{' | b'[' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n') {
        return None;
    }
    if !matches!(first, b'{' | b'[') {
        // A primitive ends at the first delimiter outside a string.
        let mut i = start;
        while i < bytes.len() {
            match bytes[i] {
                b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r' => return Some(i),
                _ => i += 1,
            }
        }
        // A primitive at the very end of the stream is not closed yet: more
        // digits could still arrive.
        return None;
    }
    let mut depth = 0i32;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = string_end(bytes, i)?;
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Skip JSON whitespace from `i`.
fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// Closed elements of the top-level `"steps"` array in `args`, in order.
/// Elements not complete yet are omitted. Anything that does not look like
/// `{"steps": [...]}` yields an empty list.
pub(in crate::models) fn closed_steps(args: &str) -> Vec<ClosedStep> {
    let bytes = args.as_bytes();
    let mut i = skip_space(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return Vec::new();
    }
    i += 1;
    let mut index = 0usize;
    let mut out = Vec::new();
    loop {
        i = skip_space(bytes, i);
        match bytes.get(i) {
            Some(b'}') | None => return out,
            Some(b',') => {
                i += 1;
                continue;
            }
            Some(b'"') => {}
            _ => return Vec::new(),
        }
        // A key.
        let Some(key_end) = string_end(bytes, i) else {
            return out;
        };
        let key = &args[i + 1..key_end - 1];
        i = skip_space(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return out;
        }
        i = skip_space(bytes, i + 1);
        if key != "steps" {
            // Skip a non-steps value wholesale (or stop if it is incomplete).
            match value_end(bytes, i) {
                Some(end) => i = end,
                None => return out,
            }
            continue;
        }
        if bytes.get(i) != Some(&b'[') {
            return out;
        }
        i += 1;
        loop {
            i = skip_space(bytes, i);
            match bytes.get(i) {
                Some(b']') => return out,
                Some(b',') => {
                    i += 1;
                    continue;
                }
                None => return out,
                _ => {}
            }
            let Some(end) = value_end(bytes, i) else {
                return out;
            };
            out.push(ClosedStep {
                index,
                raw: args[i..end].to_owned(),
            });
            index += 1;
            i = end;
        }
    }
}

/// Parse one closed step into a JSON value, or `None` when the text is not a
/// JSON object.
pub(in crate::models) fn step_value(step: &ClosedStep) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(&step.raw)
        .ok()
        .filter(serde_json::Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_steps_are_reported() {
        // Complete block: both steps.
        let both = closed_steps(
            r#"{"steps":[{"type_text":{"text":"hi"}},{"press_key":{"chord":["Enter"]}}]}"#,
        );
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].index, 0);
        assert_eq!(both[0].raw, r#"{"type_text":{"text":"hi"}}"#);
        assert_eq!(both[1].raw, r#"{"press_key":{"chord":["Enter"]}}"#);

        // Truncated in the middle of step 2: only step 1 is closed.
        let one =
            closed_steps(r#"{"steps":[{"type_text":{"text":"hi"}},{"press_key":{"chord":["Ent"#);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].raw, r#"{"type_text":{"text":"hi"}}"#);

        // Truncated before any step closes: nothing.
        assert!(closed_steps(r#"{"steps":[{"press_key":{"chord":["En"#).is_empty());
        // Not the steps array at all: nothing.
        assert!(closed_steps(r#"{"other":1}"#).is_empty());
        assert!(closed_steps("").is_empty());
        assert!(closed_steps("not json").is_empty());
        // A string inside a step containing braces and escaped quotes does
        // not confuse the scanner.
        let tricky = closed_steps(
            r#"{"steps":[{"type_text":{"text":"a } \" b {"}},{"press_key":{"chord":["Enter"]}}]}"#,
        );
        assert_eq!(tricky.len(), 2);
        assert_eq!(tricky[0].raw, r#"{"type_text":{"text":"a } \" b {"}}"#);
        // Whitespace between elements is tolerated.
        let spaced = closed_steps(
            "{ \"steps\" : [ {\"type_text\":{\"text\":\"x\"}} , {\"press_key\":{\"chord\":[\"Enter\"]}} ] }",
        );
        assert_eq!(spaced.len(), 2);
    }
}
