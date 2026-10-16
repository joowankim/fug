//! 입력 history 영구화 (FUG-150).
//!
//! `InputArea` (↑↓ 재호출) 의 history 를 디스크에 저장해 세션 간 재사용. 한 줄에
//! 한 엔트리 plain text — multi-line 입력은 `\` → `\\`, newline → `\n` literal
//! escape 로 1줄 평탄화(backslash 도 escape 해 원본 충돌 0, 가역). 최근
//! [`History::MAX_LINES`] 줄만 FIFO 유지, 연속 중복은 제거.
//!
//! 저장 경로는 `XDG_STATE_HOME/fug/input-history` 우선, 없으면
//! `~/.local/state/fug/input-history` (XDG state spec). 쓰기는 *같은 디렉토리*
//! temp 파일 → atomic `rename` 으로 부분 쓰기 손상·동시 instance race 차단
//! (last-writer-wins). load/flush 실패는 silent best-effort (in-memory only degrade).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// flush 별 temp 파일 유니크 suffix — 동시 flush(submit 비동기 + shutdown 동기)가
/// 같은 temp 를 clobber 하지 않게 (같은 PID 안 race 차단).
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 영구화되는 입력 history — 최근 [`Self::MAX_LINES`] 줄, 연속 중복 제거.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    lines: Vec<String>,
}

impl History {
    /// FIFO 보존 상한 — 초과분은 가장 오래된 것부터 제거.
    pub const MAX_LINES: usize = 1000;

    /// 과거 submit line 들 (오래된 → 최신 순). render / navigate 가 사용.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// 보존 중인 항목 수.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// 항목 0개 여부.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// 새 line 추가 — 직전 항목과 동일하면 skip(연속 중복 제거). 추가 시
    /// [`Self::MAX_LINES`] 초과분을 앞에서 drain(FIFO). 실제 추가 여부 반환.
    pub fn append(&mut self, line: &str) -> bool {
        if self.lines.last().is_some_and(|last| last == line) {
            return false;
        }
        self.lines.push(line.to_string());
        self.truncate_front();
        true
    }

    /// 디스크 시리얼라이즈 문자열 → History. 각 줄 decode 후 마지막
    /// [`Self::MAX_LINES`] 줄만 보존 (긴 파일 방어).
    pub fn from_serialized(text: &str) -> Self {
        let mut history = Self {
            lines: text.lines().map(decode_line).collect(),
        };
        history.truncate_front();
        history
    }

    /// 각 줄 encode + trailing `\n` 종단 (마지막 줄 포함). [`from_serialized`] 와 가역.
    pub fn to_serialized(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(&encode_line(line));
            out.push('\n');
        }
        out
    }

    /// [`Self::MAX_LINES`] 초과 시 앞(오래된)에서 제거.
    fn truncate_front(&mut self) {
        if self.lines.len() > Self::MAX_LINES {
            let overflow = self.lines.len() - Self::MAX_LINES;
            self.lines.drain(..overflow);
        }
    }
}

/// 한 line 을 1줄 평탄화 — `\` → `\\`, newline → `\n` (literal backslash-n).
fn encode_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

/// [`encode_line`] 역변환 — escape state machine. 미지 escape / trailing `\` 는
/// 원형 보존 (손실 0).
fn decode_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 디스크에서 history 로드 — 파일 부재/읽기 에러 시 빈 History (silent best-effort).
pub fn load(path: &Path) -> History {
    match std::fs::read_to_string(path) {
        Ok(text) => History::from_serialized(&text),
        Err(_) => History::default(),
    }
}

/// history 를 디스크에 atomic 쓰기 — parent 디렉토리 보장 후 *같은 디렉토리* temp
/// 파일에 write, `rename` 으로 교체. 부분 쓰기 손상·동시 instance race 차단.
///
/// # Errors
///
/// parent `create_dir_all` / temp write / `rename` 실패 시 `io::Error`. 호출측은
/// best-effort 라 에러를 silent drop (in-memory only degrade).
pub fn flush(path: &Path, history: &History) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_path(path);
    std::fs::write(&tmp, history.to_serialized())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 대상과 *같은 디렉토리* 의 temp 경로 — cross-filesystem `rename` 실패 방지.
/// `{pid}.{seq}` suffix 로 동시 instance(다른 PID) + 동시 flush(같은 PID, [`TEMP_SEQ`])
/// 양쪽의 temp 충돌 차단 — 부분 쓰기 temp 를 다른 flush 가 clobber 하는 손상 방지.
fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("input-history");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{name}.{}.{seq}.tmp", std::process::id());
    match path.parent() {
        Some(parent) => parent.join(tmp_name),
        None => PathBuf::from(tmp_name),
    }
}

/// 입력 history 파일 경로 — `XDG_STATE_HOME/fug/input-history` 우선, 없으면
/// `~/.local/state/fug/input-history`. 양쪽 부재 시 `None` (영구화 OFF).
pub fn input_history_path() -> Option<PathBuf> {
    input_history_path_with(std::env::var_os("XDG_STATE_HOME"), dirs::home_dir())
}

/// [`input_history_path`] 의 injectable 본체 — env 전역 의존 0 으로 unit 테스트.
/// `XDG_STATE_HOME` 이 Some 이고 *비어있지 않으면* 그 base, 아니면
/// `{home}/.local/state`. 양쪽 부재 시 `None`.
fn input_history_path_with(state_home: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = state_home
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|dir| dir.join(".local").join("state")))?;
    Some(base.join("fug").join("input-history"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── QA1: append 연속/비연속 dedup ───────────────────────────────────

    #[test]
    fn append_skips_consecutive_duplicate() {
        // arrange — 같은 입력을 연속 추가.
        let mut history = History::default();
        history.append("hello");

        // act — 직전과 동일.
        let appended = history.append("hello");

        // assert — skip, 항목 1개.
        assert!(!appended);
        assert_eq!(vec!["hello".to_string()], history.lines());
    }

    #[test]
    fn append_keeps_non_consecutive_duplicate() {
        // arrange — A, B 사이에 끼인 후 다시 A.
        let mut history = History::default();
        history.append("alpha");
        history.append("beta");

        // act — 비연속 중복(직전은 beta).
        let appended = history.append("alpha");

        // assert — 보존, 3개.
        assert!(appended);
        assert_eq!(
            vec![
                "alpha".to_string(),
                "beta".to_string(),
                "alpha".to_string()
            ],
            history.lines()
        );
    }

    // ─── QA2: MAX_LINES FIFO truncate ────────────────────────────────────

    #[test]
    fn append_truncates_oldest_beyond_max_lines() {
        // arrange — MAX_LINES + 5 개를 모두 distinct 로 추가.
        let mut history = History::default();
        let total = History::MAX_LINES + 5;
        for index in 0..total {
            history.append(&format!("line-{index}"));
        }

        // assert — 정확히 MAX_LINES 개, 가장 오래된 5개 제거 + 최신 유지.
        assert_eq!(History::MAX_LINES, history.len());
        assert_eq!("line-5", history.lines().first().expect("non-empty"));
        assert_eq!(
            &format!("line-{}", total - 1),
            history.lines().last().expect("non-empty")
        );
    }

    // ─── QA3: encode/decode round-trip ───────────────────────────────────

    #[test]
    fn encode_decode_round_trip_plain() {
        // arrange — escape 대상 없는 일반 텍스트.
        let original = "안녕하세요 hello 123";

        // act
        let restored = decode_line(&encode_line(original));

        // assert
        assert_eq!(original, restored);
    }

    #[test]
    fn encode_decode_round_trip_with_newline() {
        // arrange — multi-line 입력 (실제 newline).
        let original = "line one\nline two\nline three";

        // act — encode 는 1줄(개행 없음), decode 가 복원.
        let encoded = encode_line(original);
        let restored = decode_line(&encoded);

        // assert — encoded 에 실제 개행 없음 + round-trip 가역.
        assert!(!encoded.contains('\n'));
        assert_eq!(original, restored);
    }

    #[test]
    fn encode_decode_round_trip_with_literal_backslash_n() {
        // arrange — 원본에 backslash-n 리터럴 (escape 충돌 케이스, D2).
        let original = "path C:\\new and \\n literal";

        // act
        let restored = decode_line(&encode_line(original));

        // assert — backslash escape 로 충돌 없이 가역.
        assert_eq!(original, restored);
    }

    // ─── QA4/QA5: from_serialized / to_serialized ────────────────────────

    #[test]
    fn from_serialized_empty_yields_empty_history() {
        // arrange + act
        let history = History::from_serialized("");

        // assert
        assert!(history.is_empty());
    }

    #[test]
    fn from_serialized_decodes_multi_line_entries() {
        // arrange — 2 엔트리, 두 번째는 multi-line escape.
        let serialized = "first\nsecond\\nwith newline\n";

        // act
        let history = History::from_serialized(serialized);

        // assert — 정확히 2 엔트리, 두 번째 decode 됨.
        assert_eq!(2, history.len());
        assert_eq!("first", history.lines()[0]);
        assert_eq!("second\nwith newline", history.lines()[1]);
    }

    #[test]
    fn to_from_serialized_round_trip() {
        // arrange — 일반 + multi-line + backslash 혼합.
        let mut history = History::default();
        history.append("plain entry");
        history.append("multi\nline\nentry");
        history.append("back\\slash");

        // act — 직렬화 → 역직렬화.
        let restored = History::from_serialized(&history.to_serialized());

        // assert — 완전 동일.
        assert_eq!(history, restored);
    }

    #[test]
    fn from_serialized_caps_to_max_lines() {
        // arrange — MAX_LINES + 10 줄 직렬화 문자열.
        let total = History::MAX_LINES + 10;
        let serialized: String = (0..total)
            .map(|index| format!("entry-{index}\n"))
            .collect();

        // act
        let history = History::from_serialized(&serialized);

        // assert — 마지막 MAX_LINES 만 유지.
        assert_eq!(History::MAX_LINES, history.len());
        assert_eq!("entry-10", history.lines().first().expect("non-empty"));
    }

    // ─── QA6/QA7/QA8: 디스크 load/flush (tempdir) ────────────────────────

    #[test]
    fn load_missing_file_yields_empty_history() {
        // arrange — 존재하지 않는 경로.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("does-not-exist");

        // act
        let history = load(&path);

        // assert — panic 없이 빈 History.
        assert!(history.is_empty());
    }

    #[test]
    fn flush_then_load_round_trips_through_disk() {
        // arrange — multi-line escape 포함 history.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("input-history");
        let mut history = History::default();
        history.append("first prompt");
        history.append("second\nwith newline");

        // act — flush(부재 parent 자동 생성) 후 load.
        flush(&path, &history).expect("flush OK");
        let loaded = load(&path);

        // assert — 쓴 그대로 읽힘 + temp 잔재 없음(atomic rename).
        assert_eq!(history, loaded);
        let leftover_temp = std::fs::read_dir(path.parent().expect("parent"))
            .expect("read_dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".tmp"));
        assert!(!leftover_temp, "atomic rename 후 temp 파일 잔재 없어야 함");
    }

    // ─── QA9/QA10/QA11: 경로 해소 (injectable) ───────────────────────────

    #[test]
    fn path_prefers_xdg_state_home() {
        // arrange — XDG_STATE_HOME 설정 + home 도 설정(우선순위 검증).
        let state_home = Some(OsString::from("/custom/state"));
        let home = Some(PathBuf::from("/home/user"));

        // act
        let path = input_history_path_with(state_home, home);

        // assert — XDG 우선.
        assert_eq!(
            Some(PathBuf::from("/custom/state/fug/input-history")),
            path
        );
    }

    #[test]
    fn path_falls_back_to_home_local_state() {
        // arrange — XDG 부재(빈 문자열) + home 설정.
        let state_home = Some(OsString::from(""));
        let home = Some(PathBuf::from("/home/user"));

        // act
        let path = input_history_path_with(state_home, home);

        // assert — ~/.local/state fallback.
        assert_eq!(
            Some(PathBuf::from("/home/user/.local/state/fug/input-history")),
            path
        );
    }

    #[test]
    fn path_none_when_both_absent() {
        // arrange — XDG 부재 + home 부재.
        // act
        let path = input_history_path_with(None, None);

        // assert — None (영구화 OFF).
        assert_eq!(None, path);
    }
}
