//! `KernelConfig` — kernel actor 의 조정 가능한 deadline 모음 + batch plan default.
//!
//! 08-deferred 항목 6 결정: 최소 3 필드 + `#[non_exhaustive]`. Buffer size 는
//! `KernelHandle::builder()` 인자로 분리 (런타임 불변). `tool_deadline` 은 C4
//! Tool-Stage 의 execute 상한 (defensive-design 추가 9). `default_tool_execution`
//! 은 B5 tool_batch 의 batch plan 기본값 (ζ-5b — per-tool override 는 η-1 책임).

use std::time::Duration;

use fug_types::ThinkingLevel;

/// `KernelConfig::new` 의 `llm_deadline` 디폴트 — LLM 한 turn 의 평균
/// 응답 + extended thinking 여유.
pub const DEFAULT_LLM_DEADLINE: Duration = Duration::from_secs(60);

/// `KernelConfig::new` 의 `hook_deadline` 디폴트 — hook 은 동기 결정점이라
/// *짧게* 잡아 hang 시 default 결정으로 빠르게 진행.
pub const DEFAULT_HOOK_DEADLINE: Duration = Duration::from_secs(5);

/// `KernelConfig::new` 의 `permission_deadline` 디폴트 — 자동으로 결정하는 권한
/// 확인 기준. 사람에게 묻는 쪽은 `None` 으로 바꿔 답을 기다린다.
pub const DEFAULT_PERMISSION_DEADLINE: Duration = Duration::from_secs(5);

/// `KernelConfig::new` 의 `cancel_grace_period` 디폴트 — abort 후 도구가
/// cleanup 마치는 데 허용하는 grace.
pub const DEFAULT_CANCEL_GRACE_PERIOD: Duration = Duration::from_secs(5);

/// `KernelConfig::new` 의 `tool_deadline` 디폴트 — tool execute 한 호출의
/// 최대 대기 시간. IO 도구 본질상 hook 보다 길어야 하지만 LLM 보다 짧음.
pub const DEFAULT_TOOL_DEADLINE: Duration = Duration::from_secs(30);

/// `KernelConfig::new` 의 `default_tool_execution` 디폴트 — Sequential.
/// 가장 안전한 의미 (한 도구 결과 후 다음 도구) 이며, 도구 간 의존성 가정 시
/// 회귀 안전. driver 가 `ConfigPatch::tool_execution = Some(Parallel)` 로 override.
pub const DEFAULT_TOOL_EXECUTION: ToolExecutionMode = ToolExecutionMode::Sequential;

/// 한 batch 의 *기본* 실행 모드 — Sequential | Parallel.
///
/// driver 가 `KernelConfig.default_tool_execution` 으로 *전체 정책* 결정. per-tool
/// override (η-1 책임) 는 별 메커니즘 (registry 메타데이터 등) 도입 시점에 박힘.
///
/// `#[non_exhaustive]` *부착 안 함* — Sequential | Parallel 2 종 외 도입 (`Mixed`,
/// `Pipelined` 등) 은 *큰 디자인 변경*. 새 종류 추가 시 호출측이 *변경됨을 컴파일러가
/// 강제* 하는 게 더 안전. `ShutdownKind` 정합.
///
/// # 예시
///
/// ```
/// use fug_kernel::ToolExecutionMode;
///
/// assert_ne!(ToolExecutionMode::Sequential, ToolExecutionMode::Parallel);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionMode {
    /// 한 toolCall 끝나야 다음 시작. I4 sequential ordering.
    Sequential,
    /// 모든 toolCall 동시 spawn. I4 parallel: start 는 source 순서, end 는 completion.
    Parallel,
}

/// kernel actor 의 deadline 묶음.
///
/// `#[non_exhaustive]` — 후속 필드 (예: per-hook 분리) 추가가 외부 crate 비파괴.
/// 외부 crate 는 struct literal 작성 불가 — `KernelConfig::new()` 또는
/// `KernelConfig::default()` 로 시작 후 필드 mutate.
///
/// # 필드 의미
///
/// - `llm_deadline`: LLM stream 한 turn 의 최대 대기 시간 (defensive-design 추가 9).
/// - `hook_deadline`: `before_tool` 을 뺀 hook 한 호출의 최대 대기 시간 — hang 시
///   default 결정으로 진행 (defensive-design 추가 8).
/// - `permission_deadline`: `before_tool` 한 호출의 최대 대기 시간 — 초과 시 도구를
///   *막는다*. `None` 이면 답이 오거나 cancel 될 때까지 기다린다.
/// - `cancel_grace_period`: abort 후 도구가 cleanup 할 수 있는 grace period
///   (defensive-design 추가 9).
/// - `tool_deadline`: tool execute 한 호출의 최대 대기 시간 — 초과 시 future
///   drop + `ToolError::Timeout` 데이터화 (defensive-design 추가 9, ζ-5a).
/// - `default_tool_execution`: B5 tool_batch 의 batch plan 기본값 — Sequential
///   (default) 또는 Parallel. driver 가 ConfigPatch 로 override (ζ-5b).
///
/// # 예시
///
/// ```
/// use std::time::Duration;
/// use fug_kernel::KernelConfig;
///
/// let mut cfg = KernelConfig::new();
/// cfg.llm_deadline = Duration::from_secs(120);
/// assert_eq!(Duration::from_secs(120), cfg.llm_deadline);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KernelConfig {
    /// LLM stream 한 turn 의 최대 대기 시간.
    pub llm_deadline: Duration,
    /// `before_tool` 을 뺀 hook 한 호출의 최대 대기 시간 — hang 시 default 결정으로 진행.
    pub hook_deadline: Duration,
    /// `before_tool` (권한 확인) 한 호출의 최대 대기 시간. 초과 시
    /// `BlockReason::PermissionTimeout` 으로 막는다. `None` 이면 시간 제한 없이
    /// 기다리고, cancel 로만 멈춘다.
    pub permission_deadline: Option<Duration>,
    /// abort 후 도구의 cleanup grace period.
    pub cancel_grace_period: Duration,
    /// tool execute 한 호출의 최대 대기 시간 — C4 Tool-Stage 가 enforce.
    pub tool_deadline: Duration,
    /// B5 tool_batch 의 batch plan 기본값 (Sequential | Parallel).
    pub default_tool_execution: ToolExecutionMode,
    /// LLM provider 가 받을 model 이름. `None` 시 빈 string (legacy 동작) —
    /// driver / Application 이 *명시* 책임.
    ///
    /// kernel B2 (`prepare_llm_context`) 가 `LlmRequest::new` 호출 시 본 값을
    /// `.unwrap_or_default()` 로 채움. 외부 사용자가 *명시 안 함* 시 provider
    /// 가 *빈 model* 거부 또는 default — *driver 책임* 자리 (ground-truth § 1
    /// "kernel 은 driver 가 명시한 model 을 받기만").
    pub model: Option<String>,
    /// LLM provider 가 받을 `max_tokens` cap. `None` 시 wire 부재 (provider
    /// 측 default 또는 required 거부).
    ///
    /// kernel B2 가 `LlmRequest.max_tokens` 자리에 본 값 채움. Anthropic Messages
    /// API 의 `max_tokens` *required* — driver / Application 이 *명시* 책임
    /// (`model` 자리와 동일 패턴).
    pub max_tokens: Option<u32>,
    /// `LlmRequest.thinking` 자리에 그대로 전달 (FUG-83).
    ///
    /// `Off` (default) 시 provider 측 wire 부재 매핑 (Anthropic / Gemini 양쪽
    /// 정합 — FUG-82 의 Gemini `Off → wire 부재` 결정과 동일). `Standard` /
    /// `Extended { budget_tokens }` 시 provider adapter (`convert_to_llm`) 가
    /// wire 합성. driver / Application 이 *명시* 책임 — `model` / `max_tokens`
    /// 자리와 동일 패턴 (FUG-46).
    pub thinking: ThinkingLevel,
}

impl KernelConfig {
    /// 모듈 상수 (`DEFAULT_LLM_DEADLINE` / `DEFAULT_HOOK_DEADLINE` /
    /// `DEFAULT_PERMISSION_DEADLINE` /
    /// `DEFAULT_CANCEL_GRACE_PERIOD` / `DEFAULT_TOOL_DEADLINE` /
    /// `DEFAULT_TOOL_EXECUTION`) 로 생성. `model` / `max_tokens` 는 `None`
    /// default — *driver 명시 책임* 자리.
    ///
    /// `#[non_exhaustive]` 우회 진입점 — 외부 crate 는 struct literal 못 쓰므로
    /// 이 생성자 또는 `default()` 가 유일 시작점. 디폴트 값 튜닝은 *모듈 상수
    /// 한 자리* 에서.
    pub fn new() -> Self {
        Self {
            llm_deadline: DEFAULT_LLM_DEADLINE,
            hook_deadline: DEFAULT_HOOK_DEADLINE,
            permission_deadline: Some(DEFAULT_PERMISSION_DEADLINE),
            cancel_grace_period: DEFAULT_CANCEL_GRACE_PERIOD,
            tool_deadline: DEFAULT_TOOL_DEADLINE,
            default_tool_execution: DEFAULT_TOOL_EXECUTION,
            model: None,
            max_tokens: None,
            thinking: ThinkingLevel::Off,
        }
    }
}

impl Default for KernelConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn kernel_config_new_uses_module_defaults() {
        // act
        let actual = KernelConfig::new();

        // assert
        assert_eq!(DEFAULT_LLM_DEADLINE, actual.llm_deadline);
        assert_eq!(DEFAULT_HOOK_DEADLINE, actual.hook_deadline);
        assert_eq!(
            Some(DEFAULT_PERMISSION_DEADLINE),
            actual.permission_deadline
        );
        assert_eq!(DEFAULT_CANCEL_GRACE_PERIOD, actual.cancel_grace_period);
        assert_eq!(DEFAULT_TOOL_DEADLINE, actual.tool_deadline);
    }

    #[rstest]
    fn kernel_config_new_initializes_default_tool_execution_to_sequential() {
        // ζ-5b: B5 tool_batch 의 batch plan 기본값. driver 가 ConfigPatch 로 override.
        // act
        let actual = KernelConfig::new();

        // assert
        assert_eq!(DEFAULT_TOOL_EXECUTION, actual.default_tool_execution);
        assert_eq!(ToolExecutionMode::Sequential, actual.default_tool_execution);
    }

    #[rstest]
    fn tool_execution_mode_variants_are_distinct() {
        // ζ-5b: Sequential vs Parallel 의미 분리 회귀. #[non_exhaustive] 부착 안 함 —
        // 2 종 외 도입은 큰 디자인 변경, exhaustive match 강제가 더 안전.
        // act + assert
        assert_ne!(ToolExecutionMode::Sequential, ToolExecutionMode::Parallel);
    }

    #[rstest]
    fn kernel_config_default_matches_new() {
        // act + assert
        assert_eq!(KernelConfig::new(), KernelConfig::default());
    }

    #[rstest]
    fn kernel_config_new_model_and_max_tokens_are_none() {
        // arrange — driver 명시 책임 자리 의 *None default* 회귀.
        //   model 은 LlmRequest.model 의 빈 string (legacy 동등),
        //   max_tokens 은 LlmRequest.max_tokens 의 wire 부재 (Anthropic 거부 가능).
        // act
        let actual = KernelConfig::new();

        // assert
        assert_eq!(None, actual.model);
        assert_eq!(None, actual.max_tokens);
    }

    #[rstest]
    fn kernel_config_new_thinking_defaults_to_off() {
        // FUG-83 — driver 명시 안 함 시 LlmRequest.thinking = Off 회귀. wire
        // 의 thinking 필드 부재 보장 (provider 별 Off → wire 부재 매핑 정합 —
        // FUG-82 의 Gemini `Off → wire 부재` 결정과 동등).
        // act
        let actual = KernelConfig::new();

        // assert
        assert_eq!(fug_types::ThinkingLevel::Off, actual.thinking);
    }

    #[rstest]
    fn kernel_config_pub_thinking_field_allows_direct_mutation() {
        // FUG-83 — driver 가 `cfg.thinking = ThinkingLevel::Extended { .. }` 로
        // 명시하는 자리 회귀. FUG-46 의 `model` / `max_tokens` mutation 패턴 정합.
        // arrange
        let mut actual = KernelConfig::new();

        // act
        actual.thinking = fug_types::ThinkingLevel::Extended {
            budget_tokens: 2048,
        };

        // assert
        assert_eq!(
            fug_types::ThinkingLevel::Extended {
                budget_tokens: 2048
            },
            actual.thinking
        );
    }

    #[rstest]
    fn kernel_config_pub_fields_allow_direct_mutation_of_model_and_max_tokens() {
        // arrange — 기존 pub field + 직접 mutation 패턴 정합 자리 회귀.
        let mut actual = KernelConfig::new();

        // act
        actual.model = Some("claude-opus-4-7".into());
        actual.max_tokens = Some(4096);

        // assert
        assert_eq!(Some("claude-opus-4-7".to_string()), actual.model);
        assert_eq!(Some(4096), actual.max_tokens);
    }

    #[rstest]
    fn kernel_config_clone_preserves_mutated_field() {
        // arrange
        let mut cfg = KernelConfig::new();
        cfg.llm_deadline = Duration::from_secs(120);
        let expected = cfg.clone();

        // act + assert
        assert_eq!(expected, cfg);
    }
}
