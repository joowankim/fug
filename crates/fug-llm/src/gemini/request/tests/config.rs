//! generation_config / thinking_config 매핑 회귀.

use fug_types::{LlmRequest, ThinkingLevel};
use rstest::rstest;

use crate::gemini::wire::ThinkingConfig;

use super::build_ok;

// ─── generationConfig ───────────────────────────────────────────

#[rstest]
fn generation_config_none_when_all_fields_default_and_thinking_standard() {
    // arrange — `Standard` 는 *Gemini default (dynamic thinking) 위임* 으로
    // wire 필드 부재. 다른 generation field 도 default 면 `generation_config:
    // None`. (FUG-82 D7-4 — `Off` default 의 *thinking_config: Some(budget=0)*
    // 진입은 별 test 가 cover.)
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Standard;

    // act
    let built = build_ok(req);

    // assert
    assert!(built.body.generation_config.is_none());
}

#[rstest]
fn generation_config_some_when_max_tokens_set() {
    // arrange — `Standard` 로 thinking_config None 진입 + max_tokens Some
    // 으로 generation_config Some 진입 → *순수 max_tokens path* 명제.
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Standard;
    req.max_tokens = Some(2048);

    // act
    let built = build_ok(req);

    // assert
    let gc = built.body.generation_config.expect("present");
    assert_eq!(Some(2048), gc.max_output_tokens);
    assert_eq!(None, gc.temperature);
    assert!(gc.stop_sequences.is_empty());
    assert_eq!(None, gc.thinking_config);
}

#[rstest]
fn generation_config_includes_temperature_and_stop_sequences() {
    // arrange — `Standard` 로 thinking_config None 진입 + temperature +
    // stop_sequences Some 으로 generation_config Some 진입 → *순수 temperature
    // / stop_sequences path* 명제.
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Standard;
    req.temperature = Some(0.5);
    req.stop_sequences.push("END".into());

    // act
    let built = build_ok(req);

    // assert
    let gc = built.body.generation_config.expect("present");
    assert_eq!(Some(0.5), gc.temperature);
    assert_eq!(vec!["END".to_string()], gc.stop_sequences);
    assert_eq!(None, gc.thinking_config);
}

// ─── thinking 매핑 (FUG-82 D7-4) ────────────────────────────────

#[rstest]
fn thinking_level_extended_maps_to_thinking_budget() {
    // arrange — FUG-79 D8 (*thinking 필드 자체 → 무시*) 을 D7-5 가 *일부
    // 뒤집음*. `Extended { budget_tokens }` 가 wire `thinkingBudget` 으로
    // 반영되는 명제 (구 *무시 명제* 를 뒤집음).
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Extended {
        budget_tokens: 4096,
    };

    // act
    let built = build_ok(req);

    // assert
    let gc = built.body.generation_config.expect("present");
    assert_eq!(
        Some(ThinkingConfig {
            thinking_budget: Some(4096),
        }),
        gc.thinking_config,
    );
}

#[rstest]
fn thinking_level_off_omits_thinking_config_for_gemini_default() {
    // FUG-82 D8 — `Off` 매핑 갱신: budget=0 으로 보내면 Gemini 2.5 Flash 가
    // thinking 을 강제로 끄면서 응답 자체도 매우 짧게 마치는 동작이 진단으로
    // 확인됨 (수동 e2e 에서 응답 1~4 token 으로 self-truncate). 의도는 fug
    // 의 `Off` (thinking 비활성) 였지만 Gemini 에서는 *thinking 을 제어하지
    // 않고 server 의 default (dynamic) 에 위임* 으로 해석한다. 결과: wire
    // 에서 `thinking_config` 자체를 보내지 않는다.
    let req = LlmRequest::new("m");

    // act
    let built = build_ok(req);

    // assert — generation_config 자체 None (모든 다른 필드 default + Off →
    // 부재 매핑).
    assert!(built.body.generation_config.is_none());
}

#[rstest]
fn thinking_level_standard_omits_thinking_config() {
    // FUG-82 D7-7 신규 2: `Standard` 도 Gemini default (dynamic thinking)
    // 위임으로 *필드 부재*. `Off` 와 동일한 wire 결과 — 둘의 fug 차원
    // 의미 차이는 provider 별로 흡수.
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Standard;

    // act
    let built = build_ok(req);

    // assert
    assert!(built.body.generation_config.is_none());
}

#[rstest]
fn thinking_level_extended_alone_promotes_generation_config_to_some() {
    // FUG-82 D8 — D7-7 신규 3 갱신: `max_tokens / temperature / stop_sequences`
    // 모두 default 일 때, `Extended { budget_tokens: N }` 명시 시에만 wire
    // 의 `generation_config` 이 Some 으로 진입한다 (thinking_config alone
    // promote). `Off` 와 `Standard` 는 wire 부재라 promote 안 함.
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Extended {
        budget_tokens: 2048,
    };

    // act
    let built = build_ok(req);

    // assert
    let gc = built.body.generation_config.expect("present");
    assert!(gc.max_output_tokens.is_none());
    assert!(gc.temperature.is_none());
    assert!(gc.stop_sequences.is_empty());
    assert_eq!(
        Some(ThinkingConfig {
            thinking_budget: Some(2048),
        }),
        gc.thinking_config,
    );
}
