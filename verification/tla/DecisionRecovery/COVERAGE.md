# Gemini Decisions 중단 복구

동기화 커밋: 2c3a709a04b8950802ebb0b538f7dc79d2eaeda4 (r0.1.4 병합 전 구현)

한 질문을 최대 세 작업자가 차례로 인수한다. `make formal`에서 고유 상태 295개를 검사한다. `Reserve`는 `inbox_begin_model.sql` 또는 `pending_begin_model.sql`의 커밋이며 `Invoke`는 `src/bot/answer.rs`에서 한 번 보내는 Decisions 요청이다. 질문 하나의 여러 기준은 같은 요청에 담는다.

`13fc8f9`의 243개 상태에 전체 시도 제한 만료와 정산 롤백을 추가했고, `2c3a709`에서 유보 제거와 필수 2차 심사 완결(`NoUnreviewedSettlement`)을 반영했다. `AttemptTimeout`은 모델 호출 표식이 있는 작업을 검토 대상으로 남긴다. `SettlementRollback` 뒤 `RetrySettlement`는 확정 취소된 저장만 같은 임대 안에서 다시 시도한다. 커밋 여부가 불분명한 경우는 재시도하지 않는다. 실제 시각, 대기 상한과 모델 응답의 확률 계산은 Rust에서 검사한다.

| 불변식 | 깨뜨리는 설정과 결과 |
|---|---|
| `DecisionReserved` | `ForgetReservation`은 호출 전에 영속 표식을 남기지 않는다. |
| `AtMostOneDecision` | `ReplayUnknown`은 호출 후 프로세스가 죽으면 다음 작업자가 같은 질문을 다시 보낸다. |
| `OnlyVerifiedWin` | `RewardAbstention`은 차단·시간 초과·오류 등 비승리 응답에 승리를 기록한다. |
| `LiveSettlement` | `StaleCommit`은 결과 도착 후 임대가 끝나도 저장한다. |
| `ReviewOnlyEligible` | `ReviewBlocked`는 차단된 입력도 Gemini에 보낸다. |
| `AtMostOneReview` | `RepeatReview`는 응답을 기다리며 심사 요청을 한 번 더 보낸다. |
| `OnlyAgreedReview` | `IgnoreDisagreement`는 신뢰도 하한을 통과한 1차 거절·근접 표와 충돌한 만장일치 승인을 정답으로 확정한다. |
| `OnlyUnanimousReviewWin` | `RewardSplit`은 Gemini의 세 기준이 갈려도 승리로 정산한다. |
| `NoUnreviewedSettlement` | `SkipReview`는 1차 보류 응답을 2차 LLM 심사 없이 바로 정산한다. |
| `NoEffectOnReview` | `ReplyOnReview`는 검토 행에 답장을 추가한다. 이전 호출이 불확실하면 게임 점수와 최종 답장을 추가하지 않는다. |

`src/bot.rs`의 `ineligible`, `src/store/queue.rs`의 `begin_model` 및 `src/store/commit.rs`의 정산을 대조한다. `pending_continue.sql`에서 다음 질문을 기록할 때만 표식을 초기화한다. 표식 직후 호출 전에 중단돼도 중복 비용 방지를 위해 검토 상태로 둔다.

`src/store/tests/flow.rs`와 `src/runtime/tests/review_e2e.rs`의 중단 복구·정책 제한·2차 LLM 완결·재시작 테스트가 실행 증거다. 통신 횟수는 앱의 전송 시도를 뜻한다. Google 내부 처리, 정확도, 실제 청구 여부, Gemini API와 Vertex AI의 주제 후보 재선정과 대기 안내는 모델 범위 밖이다.

여러 게임의 정산을 묶어도 `begin_model`은 호출 전에 별도로 커밋한다. `src/store/batch.rs`는 커밋 이후에만 성공을 반환한다. 저장점으로 취소한 게임은 호출 표식을 유지한다. `src/runtime/tests.rs`는 종료 중인 작업자가 다른 게임의 진행 중인 결과를 기다리는지 확인한다.

속성 질문의 두 문항과 정답 확인의 네 문항은 각각 한 번의 `Invoke`로 처리한다. `src/decisions/questions.rs`가 공유 입력과 문항을 만들고 `src/decisions/response.rs`가 신뢰도·동률·4단계 인접 경향 합산과 2차 심사 라우팅을 확인한다. `src/decisions/tests.rs`에서 서버와 오프라인 채점이 동일한 정족수를 적용하고, 바뀐 문맥에 이전 응답을 사용하지 않는지 검사한다. 한국어 문장의 의미와 신뢰도 임계값은 이 모델의 검증 범위 밖이다.

동기화 기준과 `20d866a`의 단일 요청 모델은 77개 상태였다. 로컬의 후보 일치 심사 모델 189개 상태와 독립 판정 모델 357개 상태를 거쳐, 게임 내 유보 응답(`decision_uncertain`)을 제거하고 1차 불확실 건(`Tentative`)을 항상 2차 LLM(`gemini-4-hydrogen`)으로 완결하도록 갱신했다. `possibleWin`과 `possibleOther`는 1차 후보가 있는 보류이고 `noCandidate`는 동률이나 미분류 표가 있어 후보를 만들지 못한 경우다. `blocked`에는 정책 차단(`blocked`)·외부 확인(`research`)이 최상위이거나 합산 0.5 이상 또는 `play`보다 큰 0.25 이상 위험을 보이는 입력과 신뢰도 하한을 통과한 형식 오류(`invalid`)를 포함한다. `blocked`·`research` 위험이 낮은 불확실한 `invalid`, `scope == other`, 속성 질문의 `answer == other`와 모든 불확실한 정답 시도는 반드시 2차 LLM 심사로 넘기며, 심사 없이 바로 정산할 수 없다(`NoUnreviewedSettlement`).

`ReviewLease`는 `check_review_lease`에서 `inbox_model_owned.sql` 또는 `pending_model_owned.sql`로 호출 표식·작업자·미만료 상태와 게임 임대를 확인한다. `ReviewInvoke`는 `src/vertex/review.rs`의 전송 시도다. 검사와 전송 사이에도 만료될 수 있다. `review`는 프로세스 중단 후 수동 검토를 의미한다.

`ReviewReturn`의 `unanimous`는 승인 세 표가 일치하고 기존의 신뢰할 수 있는 1차 거절·근접 표와 충돌하지 않은 결과로 승리로 정산한다. `other`는 정답 외의 정상 판정(4단계 속성 답변·근접·오답)이다. `conflict`(1차 신뢰 거절·근접 표와 충돌한 만장일치 승인)와 `split`(비만장일치 세 표)은 승리로 정산하지 않고 비승리 판정(`CLOSE`/`REJECT`)으로 완결한다. `notPlayable`은 2차 LLM이 `invalid`·`blocked`·`research`로 판정한 비득점 응답이고 `error`는 시간 초과·전송·형식 오류 응답이다. 임대가 끝났으면 마지막 정산이 불가능하다.

`src/decisions/review.rs`의 표별 판정과 정족수 계산은 Rust 테스트가 검증한다. `src/decisions/tests.rs`에서 Gemini 표 18가지 조합을 대조한다. `src/store/tests/flow.rs`와 `src/runtime/tests/review_e2e.rs`에서 후보 없는 연속 질문, 두 작업 임대, 중단 후 인수, 잘못된 응답, 2차 LLM 완결과 정산을 확인한다. `src/vertex/tests.rs`에서 시간 초과와 할당량 오류를 확인한다. `src/store/tests/commit.rs`는 호출 표식이 있는 정산을 첫 쓰기 기한보다 오래 막았다가 풀어 결과가 한 번만 남는지 확인한다. 전체 대기는 정산 제한 시간의 두 배 이내이며 임대 만료 후에는 저장할 수 없다. 선두 처리의 변경은 `PendingHead`에서 따로 다룬다.

네 모델과 26개 반례를 대조했다. `make formal`은 설정 파일 집합과 봉인 목록을 대조하고 반례마다 TLC 종료 코드 12와 지정한 불변식의 위반을 모두 요구한다. 동기화 커밋은 실제 검증된 커밋에만 갱신한다.
