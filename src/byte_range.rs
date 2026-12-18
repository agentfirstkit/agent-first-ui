/// Parse one HTTP byte range into an exclusive-end interval.
pub(crate) fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    let (first, last) = header.strip_prefix("bytes=")?.split_once('-')?;
    let number = |part: &str| {
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse::<u64>().ok())
            .flatten()
    };
    let (start, end) = if first.is_empty() {
        (len.saturating_sub(number(last)?), len)
    } else {
        let end = if last.is_empty() {
            len
        } else {
            number(last)?.saturating_add(1).min(len)
        };
        (number(first)?, end)
    };
    (start < end).then_some((start, end))
}
