//! Application-local slash command 표현 + parser.
//!
//! fug 표면 0 — `fug-loop/README.md` (η-2d) 의 *"slash 명령 dispatch =
//! Application 책임"* 명시 정합. string parsing / dispatch / UX 가 Application
//! 자기 결정. 본 모듈이 fug 의 *그 자리* — `SlashCommand` enum +
//! `parse_slash` 함수.

/// Application-local slash command. 5 표준 명령 + `/skill:<name>` (FUG-54) +
/// `Unknown` fallback.
///
/// `#[non_exhaustive]` — 향후 명령 추가 비파괴.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SlashCommand {
    /// `/quit` — `QuitHandle::request_quit()` 호출 → 다음 turn 종료 시 자연 종료.
    Quit,
    /// `/clear` — `IdleChat::shutdown()` + 새 builder chain (kernel actor
    /// re-spawn 패턴, η-2d README).
    Clear,
    /// `/compact [keep_last]` — η-2c `CompactingBehavior` 의 args. parse 실패
    /// 또는 args 부재 시 `keep_last: None` (호출측 default 결정).
    Compact {
        /// 첫 args 를 usize parse — None 이면 *default* (호출측 결정).
        keep_last: Option<usize>,
    },
    /// `/help` — Application 자체 표시 (mode-agnostic).
    Help,
    /// `/save` — auto-save 알림 (η-2c routing task 가 매 commit 마다 자동 save —
    /// 명시 진입점 부재, 사용자 피드백 only).
    Save,
    /// `/skill:<name> [args]` — agentskills.io colon 패턴 (FUG-54). `name` =
    /// 디렉토리 명 = frontmatter `name` (3중 일치, parse 시점 강제). `args` =
    /// single-line, 부재·whitespace-only 시 `None`. 호출측
    /// (`RunLoop::dispatch_skill`) 이 skill body + args 합성 후 user message
    /// 로 진입 (M1: instructions only — system_prompt 영향 0).
    Skill {
        /// `skill:` 뒤 token. 비어있으면 `Unknown("skill:")` 으로 fallback.
        name: String,
        /// `<name>` 뒤 whitespace 뒤 trim 결과. trim 후 empty 면 `None`.
        args: Option<String>,
    },
    /// `/<unknown>` — 위 명령 외 모든 입력. inner = cmd 이름 (leading `/` 제외).
    Unknown(String),
}

/// `line` 을 slash command 로 parse.
///
/// 규칙:
/// - leading whitespace 무시.
/// - `/` 로 시작 안 하면 `None` (plain text — 호출측이 user message 처리).
/// - `/quit` `/clear` `/help` `/save` 의 *추가 args* 는 *무시* (자가 설명 —
///   사용자가 `/quit extra` 입력 시 Quit 동작).
/// - `/compact [N]` 의 N 은 usize parse — 부재 / parse 실패 시 `keep_last:
///   None` (silent fallback, 호출측이 default 적용).
/// - `/skill:<name> [args]` — colon 패턴 (agentskills.io). `<name>` empty 시
///   `Unknown("skill:")` fallback. args 는 trim 후 empty 면 `None`.
/// - `/foo` (위 외) → `Unknown("foo")`.
/// - `/` 단독 또는 `/ <args>` → `Unknown("")` (사용자 실수 신호).
pub fn parse_slash(line: &str) -> Option<SlashCommand> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let args = parts.next().unwrap_or("").trim();
    if let Some(name) = cmd.strip_prefix("skill:") {
        let result = if name.is_empty() {
            SlashCommand::Unknown(cmd.to_string())
        } else {
            SlashCommand::Skill {
                name: name.to_string(),
                args: (!args.is_empty()).then(|| args.to_string()),
            }
        };
        return Some(result);
    }
    let result = match cmd {
        "quit" => SlashCommand::Quit,
        "clear" => SlashCommand::Clear,
        "compact" => SlashCommand::Compact {
            keep_last: args.split_whitespace().next().and_then(|s| s.parse().ok()),
        },
        "help" => SlashCommand::Help,
        "save" => SlashCommand::Save,
        other => SlashCommand::Unknown(other.to_string()),
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_returns_none() {
        // arrange + act + assert — `/` 부재 면 plain text.
        assert_eq!(parse_slash("hello world"), None);
    }

    #[test]
    fn empty_string_returns_none() {
        assert_eq!(parse_slash(""), None);
    }
}
