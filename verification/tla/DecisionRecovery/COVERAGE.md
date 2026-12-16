# Gemini Decisions 중단 복구

동기화 커밋: 8baf9fa8ef49b154241dde029bff46c91f4a9fbc

`gemini-decision-2` 요청은 응답 본문까지 15초 안에 받아야 합니다. `Reserve`와 `Invoke` 순서, 2차 심사와 정산 조건은 유지합니다. 헤더 대기와 본문 수신 중의 시간 초과는 `src/decisions/tests.rs`의 모의 서버로 확인합니다. `ReplayUnknown`은 중단 뒤 중복 호출을 검출합니다. 실제 경과 시간과 모델의 정확도는 상태 공간에 포함하지 않습니다.

두 단계의 속성 판정은 `src/game/property_scale.txt`의 사실·경향 구분을 공유합니다. 정답 시도에서는 명칭과 범위, 2차 심사에 `src/game/guess_relation.txt`의 세부 유형과 부분 관계를 적용합니다. 선택지 키, 판정 하한, 정답 정족수, `ReviewLease`의 보류 조건, `ReviewInvoke`의 단일 호출과 복구 전이는 같습니다. `src/decisions/tests.rs`와 `src/runtime/tests/review_e2e.rs`에서 각 기준을 올바른 문항과 심사 본문에 넣는지 확인합니다. 두 텍스트 모두 봉인 대상입니다. 언어별 명칭의 의미와 분류의 정확성은 이 모델로 검증하지 않습니다.

`iris-shared-sqlitedb` 0.3.2는 읽기 풀의 유휴 연결 정리를 변경했습니다. 쓰기 트랜잭션을 시작하는 시점, 기한 만료와 커밋 결과 불명 처리는 동일합니다.

질문 하나에 준비 시도를 세 번 허용합니다. 세 번째 임대까지 만료되면 다음 인수는 검토로 끝납니다. 정상 설정의 고유 상태는 363개입니다. `Reserve`는 `inbox_begin_model.sql` 또는 `pending_begin_model.sql`의 커밋이며 `Invoke`는 `src/bot/answer.rs`에서 한 번 보내는 Decisions 요청이다. 질문 하나의 여러 기준은 같은 요청에 담는다.

`13fc8f9`의 243개 상태에 전체 시도 제한 만료와 정산 롤백을 추가했고, `2c3a709`에서 유보 제거와 필수 2차 심사 완결(`NoUnreviewedSettlement`)을 반영했다. `PreparationFailure`는 시간 초과와 확인된 저장소 경합을 나타냅니다. 호출 표식이 있는 작업은 검토 대상으로 남깁니다. `SettlementRollback` 뒤 `RetrySettlement`는 확정 취소된 저장만 같은 임대 안에서 다시 시도한다. 커밋 여부가 불분명한 경우는 재시도하지 않는다. 실제 시각, 대기 상한과 모델 응답의 확률 계산은 Rust에서 검사한다.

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

초기 `20d866a`의 단일 요청 모델은 77개 상태였다. 로컬의 후보 일치 심사 모델 189개 상태와 독립 판정 모델 357개 상태를 거쳐, 게임 내 유보 응답(`decision_uncertain`)을 제거하고 1차 불확실 건(`Tentative`)을 항상 2차 LLM(`gemini-4-hydrogen`)으로 완결하도록 갱신했다. `possibleWin`과 `possibleOther`는 1차 후보가 있는 보류이고 `noCandidate`는 동률이나 미분류 표가 있어 후보를 만들지 못한 경우다. `blocked`에는 정책 차단(`blocked`)·외부 확인(`research`)이 최상위이거나 합산 0.5 이상 또는 `play`보다 큰 0.25 이상 위험을 보이는 입력과 신뢰도 하한을 통과한 형식 오류(`invalid`)를 포함한다. `blocked`·`research` 위험이 낮은 불확실한 `invalid`, `scope == other`, 속성 질문의 `answer == other`와 모든 불확실한 정답 시도는 반드시 2차 LLM 심사로 넘기며, 심사 없이 바로 정산할 수 없다(`NoUnreviewedSettlement`).

`ReviewLease`는 `check_review_lease`에서 `inbox_model_owned.sql` 또는 `pending_model_owned.sql`로 호출 표식·작업자·미만료 상태와 게임 임대를 확인한다. `ReviewInvoke`는 `src/vertex/review.rs`의 전송 시도다. 검사와 전송 사이에도 만료될 수 있다. `review`는 프로세스 중단 후 수동 검토를 의미한다.

`ReviewReturn`의 `unanimous`는 승인 세 표가 일치하고 기존의 신뢰할 수 있는 1차 거절·근접 표와 충돌하지 않은 결과로 승리로 정산한다. `other`는 정답 외의 정상 판정(4단계 속성 답변·근접·오답)이다. `conflict`(1차 신뢰 거절·근접 표와 충돌한 만장일치 승인)와 `split`(비만장일치 세 표)은 승리로 정산하지 않고 비승리 판정(`CLOSE`/`REJECT`)으로 완결한다. `notPlayable`은 2차 LLM이 `invalid`·`blocked`·`research`로 판정한 비득점 응답이고 `error`는 시간 초과·전송·형식 오류 응답이다. 임대가 끝났으면 마지막 정산이 불가능하다.

`src/game/judgment.rs`의 표별 판정과 정족수 계산은 Rust 테스트가 검증한다. `src/decisions/tests.rs`에서 Gemini 표 18가지 조합을 대조한다. `src/store/tests/flow.rs`와 `src/runtime/tests/review_e2e.rs`에서 후보 없는 연속 질문, 두 작업 임대, 중단 후 인수, 잘못된 응답, 2차 LLM 완결과 정산을 확인한다. `src/vertex/tests.rs`에서 시간 초과와 할당량 오류를 확인한다. `src/store/tests/commit.rs`는 호출 표식이 있는 정산을 첫 쓰기 기한보다 오래 막았다가 풀어 결과가 한 번만 남는지 확인한다. 전체 대기는 정산 제한 시간의 두 배 이내이며 임대 만료 후에는 저장할 수 없다. 선두 처리의 변경은 `PendingHead`에서 따로 다룬다.

## 강제 종료와 정산 도중 충돌

`ForceEnd`는 대기 작업의 임대가 만료된 뒤 관리자가 먼저 범위를 점유한 경우입니다. `src/store/queue.rs`의 `cancel_pending`은 `review_interrupted.sql`로 호출 표식이 남은 행을 검토 대상으로 옮긴 뒤 `clear_pending.sql`로 일반 대기 행을 지웁니다. 이 작업은 포기 정산과 한 트랜잭션에 속합니다. `EraseUncertainCall`은 표식이 있는 행도 삭제해 `PreserveUncertainCall`을 위반합니다. 명시적 전체삭제와 보존 기간 만료 후 정리는 이 속성에서 제외합니다.

`ReplyConflict`는 최종 답장의 ID가 충돌할 때 해당 게임의 저장점을 되돌리고 검토 상태만 기록합니다. `KeepConflictingWin`은 승리를 남겨 `NoEffectOnReview`를 위반합니다. `src/store/tests/commit.rs`는 같은 묶음에서 정상 게임이 완료되는지 확인합니다. `src/store/tests/flow/recovery.rs`는 강제 종료와 복구 양쪽 순서, 손상된 기록의 격리와 독립 명령을 검사합니다.

정상 설정과 반례 15개를 대조합니다. 모델은 실제 힌트 지연, 사용량 집계, 이진 부동소수점 반올림을 추상화합니다. `src/vertex/tests.rs`와 `src/decisions/tests.rs`에서 별도로 검증합니다.

현황과 정답 안내의 오답 목록은 판정 입력에 포함되지 않습니다. `load_wrong.sql`로 각 오답의 마지막 시각을 읽고 `src/store/snapshot.rs`에서 전체 개수를 세면서 최근 10개만 유지합니다. 전적용 `wrong_counts.sql`은 사용자별로 집계합니다. 표시와 전적의 차이는 모델 밖이며 `src/store/tests/flow/reports.rs`와 `src/runtime/tests/api.rs`에서 확인합니다.

## 준비 실패와 임대 만료

`src/bot.rs`의 `Budget::retry_or_exhaust`가 다음 대기 시간을 정합니다. `src/store/queue.rs`의 `Store::fail`은 쓰기 트랜잭션 안에서 처리 권한과 호출 표식을 다시 확인합니다. `OnlyUnreservedRetries`는 표식이 생긴 질문을 대기 상태로 되돌리는 `ReleaseReserved`를 검출합니다. `BoundedRetries`는 마지막 시도에서 다시 대기시키는 `ExceedBudget`과 만료 뒤 한 번 더 판정하는 `ReuseBudget`을 검출합니다.

`BackoffElapsed`는 대기 시간 경과를 한 단계로 나타냅니다. 실제 설정의 횟수와 지연 계산은 `src/store/tests/flow/recovery.rs`에서 읽기 연결을 점유하고 확인합니다. 수신함과 대기열 모두에 대해 호출 직후 표식이 생긴 경우는 `src/store/tests/queue.rs`에서 대조합니다.

기준 커밋 `03114cf`의 정상 설정 4개와 반례 26개를 먼저 실행했습니다. 게임 코드 `560d62e`와 검증 모델을 함께 반영한 위 커밋에서 정상 설정 4개와 반례 45개를 대조했습니다. `make formal`은 각 반례의 종료 코드 12와 지정한 불변식 위반을 확인하고 `seal.sha256`의 검증 대상과 해시를 검사합니다.
