//! head + tail + marker 자리 truncate helper.
//!
//! bash output (stdout/stderr) + read content 자리의 *공통* 자리. LLM context
//! 폭발 방지 (§ 3 얕은 책임 — 진짜 *적응 정책* 은 application scope, L9 후속).
//!
//! UTF-8 char boundary 정합 — `&str` 의 boundary 자리만 slice 자리.

pub(crate) fn truncate_head_tail(content: &str, head_bytes: usize, tail_bytes: usize) -> String {
    if content.len() <= head_bytes + tail_bytes {
        return content.to_string();
    }
    let head_end = floor_char_boundary(content, head_bytes);
    let tail_start = ceil_char_boundary(content, content.len() - tail_bytes);
    let omitted = tail_start - head_end;
    format!(
        "{}\n[... {omitted} bytes omitted ...]\n{}",
        &content[..head_end],
        &content[tail_start..]
    )
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let idx = idx.min(s.len());
    let mut i = idx;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let idx = idx.min(s.len());
    let mut i = idx;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_short_content_returns_unchanged() {
        // arrange
        let content = "hello";

        // act
        let result = truncate_head_tail(content, 50, 50);

        // assert
        assert_eq!("hello", result);
    }

    #[test]
    fn truncate_long_content_inserts_marker() {
        // arrange — 200B ASCII, head=50 + tail=50 = 100B keep.
        let content = "a".repeat(200);

        // act
        let result = truncate_head_tail(&content, 50, 50);

        // assert
        assert!(result.contains("bytes omitted"), "got: {result}");
        assert!(result.len() < content.len(), "result must shrink. got: {result}");
        assert!(result.starts_with(&"a".repeat(50)));
        assert!(result.ends_with(&"a".repeat(50)));
    }

    #[test]
    fn truncate_respects_utf8_char_boundary() {
        // arrange — 한 char = 3 bytes. 100 char × 3 = 300 bytes.
        // head=50 / tail=50 자리 가 multibyte char 중간 자리 — floor/ceil boundary
        // 가 인접 boundary 로 정정.
        let content = "한".repeat(100);

        // act — panic 자리 0 가 핵심 회귀.
        let result = truncate_head_tail(&content, 50, 50);

        // assert
        assert!(result.contains("bytes omitted"));
        // result 가 valid UTF-8 — String 자리에서 자연 보장.
    }
}
