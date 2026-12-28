# 대기열 선두와 연속 질문

동기화 커밋: 3873ba778df133b05535d0c1aa27f93ffce9ada0

`legacy_pending_scopes.sql`과 `legacy_scope_messages.sql`은 활성 행만 선택합니다.
격리된 요청이 같은 키와 메시지 ID를 사용해도 임대의 소유자를 바꾸지 않습니다.
만료된 게임 상태 정리는 대기열·임대·호출 표식을 건드리지 않습니다.
`src/store/tests/upgrade.rs`에서 재기동 후 임대 만료 전후의 선두를 검사합니다.
작업자 실행 중의 선점과 순서 규칙은 바뀌지 않습니다.

15번 이관은 12·13·14번 DB에서 원문과 선점 토큰으로 메시지별 대상을 정하되, 그 근거로 게임 소유자를 선택하지 않습니다.
두 방이 같은 키를 쓸 수 있으면 별도로 확인한 방·스레드가 이전 키와 일치해야 합니다.
`src/store/tests/upgrade.rs`는 한쪽 요청만 남거나 모두 정리된 경우, 잘못된 소유자, 겹치는 키와 임대, 롤백 및 재개를 검사합니다.
이관은 작업자 시작 전의 초기 상태 준비 단계입니다.
모델의 전이와 한도는 바뀌지 않습니다.

게임의 방·스레드 키와 수신 순서 키, 처리 중인 임대를 새 키로 한꺼번에 옮깁니다.
이관 전후의 선점·기한·순서 및 유료 호출 기록을 변경하지 않습니다.
이관 중에는 작업자가 시작되지 않으며, 입력 데이터와 키 변환 자체는 `src/store/tests/upgrade.rs`에서 검사합니다.
모델의 전이와 상태 한도는 동일합니다.

`iris-shared-sqlitedb` 0.3.3은 연결마다 준비된 SQL 문을 256개까지 보관합니다. 선두 요청 선택과 범위 점유는 여전히 한 트랜잭션이며, 후속 작업에는 유효한 선점 토큰이 필요합니다.

Tokio 1.55.1의 `Interval`은 임대를 갱신할 때 타이머를 재사용합니다. 갱신 주기와 늦은 갱신의 처리 방식, 작업 기한의 판정은 1.54.2와 같습니다. 모델의 전이와 한도는 바뀌지 않습니다.

같은 게임의 선두 한 행, 후속 한 행, 두 질문과 최대 다섯 번의 토큰 발급을 모델링한다.
SQLite만 지원하므로 게임 임대 없이 행 토큰만 쓰는 구 서버 경로를 제외했다.
수신 작업자의 선점과 방 식별자를 읽지 못하는 경우까지 고유 상태 842개를 검사합니다.
`scope_acquire.sql`의 토큰과 미만료 시각을 확인하고 마지막 정산과 같은 트랜잭션에서 `scope_release.sql`을 실행한다.

| 불변식 | 구현과 반례 |
|---|---|
| `StrictFIFO` | `pending_due.sql`과 `pending_claim.sql`은 활성 선두를 건너뛰지 않는다. `SkipHead`는 선두가 실행 중일 때 후속 행을 점유한다. |
| `TokenFencedWrites` | `src/store/queue.rs`에서 행 토큰과 게임 임대를 함께 검사한다. `StaleToken`은 이전 작업자가 행을 종료하고 `ExpiredRelease`는 임대가 끝난 작업자가 재시도 시각을 바꾼다. |
| `LiveCommandSettlement` | `pending_complete.sql`과 `pending_continue.sql`은 최종 쓰기 시점에도 임대를 확인한다. `ExpiredCommit`은 만료 후 정산한다. |
| `QuestionAttemptBudget` | `CarryAttempts`는 새 질문이 앞 질문의 재시도 횟수를 물려받게 만든다. |
| `ContinuationReady` | `MissingMarker`는 같은 행에 새 질문을 쓰면서 토큰 표식을 잃는다. |

`src/store/tests/queue.rs`에서 실제 트랜잭션, 재점유와 절대 만료를 검사한다. `src/store/tests/flow.rs`에서 기존 SQLite 대기열 재개, 권한 재검사, 손상 행 격리와 정답 대기 중 체인 종료를 검증한다.

`EndOnCooldown`은 정답 시도까지 기다리지 않고 안내와 함께 선두를 종료한다.
`ChargeCooldown`은 행을 다시 처리할 수 있게 남겨 `CooldownEndsChain`을 깨뜨린다.
`CarryAttempts`는 다음 질문으로 넘어갈 때 시도 횟수를 초기화하는지 별도로 검사한다.
관리자 명령의 입장 순서와 실제 시간은 모델 범위 밖이다.

`make formal`은 정상 설정과 각 반례의 종료 코드 12, `seal.sha256`을 확인한다. 이 모델은 임대 만료 순서를 다루며 타이머 정확도, 무한 재시도, 서비스 처리량은 검증하지 않는다.

## 수신과 대기 작업의 동시 점유 방지

`src/store/queue/claim.rs`는 `inbox_heads.sql`로 범위별 선두 ID를 한 번 선택하고 `inbox_claim.sql`로 각 ID를 갱신합니다.
같은 쓰기 트랜잭션에서 행마다 새 토큰으로 범위 임대를 확보합니다.
`src/store/tests/queue.rs`와 `src/store/tests/plans.rs`는 같은 스레드의 순서, 취소, 가용 시각과 인덱스를 검사합니다.

`InboxLease`는 수신 작업자가 같은 범위를 점유하거나 해제하는 전이입니다.
`src/store/due.rs`는 한 읽기 트랜잭션에서 활성 임대와 대기열 선두를 읽습니다.
대기열 깊이와 처리 대상 조회에 같은 조건을 적용합니다.
`OfferBusyScope`는 점유 중인 방을 노출해 `ReadyExcludesOwnedScope`를 위반합니다.
조회 후 임대가 달라져도 실제 점유는 `pending_claim.sql`과 `scope_acquire.sql`에서 다시 확인합니다.
`IgnoreScopeOwner`는 이 검사를 생략해 `ExclusiveScopeOwner`를 위반합니다.

정상 설정과 반례 11개를 대조합니다. 범위 하나에 대한 점유를 검사하며 페이지 경계, 해시 계산, 방 간 처리 지연은 실제 SQLite 시험에서 확인합니다.

임대 갱신을 두 번 시도해도 경합이 계속되면 기존 만료 시각을 유지하고 경합 횟수를 기록합니다.
모델에서 이 경우는 임대를 연장하지 않은 상태에 해당합니다.
실제 타이머와 경합 지표는 `src/store/tests/flow/recovery.rs`의 `renewal_contention_is_counted_without_reissuing_a_paid_question`에서 검사합니다.

## 방 식별자 읽기 실패

`CorruptScope`는 방 식별자를 디코딩하지 못한 경우입니다.
`ScopeReadable`은 손상된 선두를 작업자에게 넘기는 `OfferInvalid`를 검출합니다.
`IsolateScope`는 처리 가능한 선두를 검토로 분리합니다.
유효한 임대 중에 처리하는 `QuarantineLive`는 `TokenFencedWrites`를 위반합니다.

`src/store/due.rs`의 조회와 상태 집계는 이 행을 건너뜁니다.
작업자는 `pending_invalid_scope.sql`에서 원래 식별자 바이트, 행 번호, 선두 순서와 임대를 다시 확인합니다.
실제 UTF-8 오류, 인접 방의 처리, 격리 기한과 호출 표식 보존은 `src/store/tests/queue.rs`의 SQLite 시험에서 확인합니다.

기준 커밋 `03114cf`의 정상 설정 4개와 반례 26개를 먼저 실행했습니다.
게임 코드 `560d62e`와 검증 모델을 함께 반영한 `fc6b82bb`에서 정상 설정 4개와 반례 45개를 대조했습니다.
`make formal`은 각 반례의 종료 코드 12와 지정한 불변식 위반을 확인하고 `seal.sha256`의 검증 대상과 해시를 검사합니다.

`src/turn/legacy.rs`에서 저장된 후속 문항의 조건이 맞으면 기존 행을 이어 갑니다.
조건이 맞지 않으면 `src/bot/answer.rs`에서 현황에 생략 안내를 넣고 행을 종료합니다.
`conditional_skip_fits_with_the_compact_answer_on_first_and_later_steps`가 중단 후 후속 작업이 남지 않는지 확인합니다.
임대와 시도 횟수 전이는 같습니다.

`0011_retire_if.sql`은 기존 대기열의 본문과 임대를 유지합니다.
이관 전에 수신한 요청과 이미 저장된 후속 문항만 연속 질문으로 처리합니다.
`only_if_requests_admitted_before_migration_survive_restarts_and_duplicates`에서 수신함의 대기·처리 중 요청을 각각 재개하고 새 요청과 구분합니다.
모델은 대기열에 도달한 행의 선두 순서와 소유권을 검증합니다.

문구 선택은 같은 처리 시도의 답장에만 적용합니다.
`src/turn/legacy.rs`의 다음 문항 결정, 점유 순서와 임대 조건은 유지합니다.
템플릿 오류는 현재 토큰으로 충돌을 격리하며 같은 요청을 다시 생성하지 않습니다.
`src/runtime/runner.rs`에서 런타임 정리와 통계 보존의 다음 실행 시각을 개별 계산하며 대기열 선두 선택, 범위 점유와 임대 만료 검사는 동일합니다.

`src/bot.rs`의 힌트는 질문 생성 뒤 Decisions 호출 전에 `check_review_lease`로 호출 표식과 임대를 다시 확인합니다.
이 확인은 읽기만 하며 선두 선택, 범위 점유, 임대 갱신과 시도 횟수 전이를 바꾸지 않습니다.
`src/bot/answer.rs`는 2차 심사 경로를 `resolve_property`로 옮겼을 뿐 순서가 같습니다.
`src/workers.rs`에는 힌트의 최대 소요 시간에 정산 제한 시간 두 번을 더해도 작업자 시도 예산 안에 드는지 확인하는 시험만 추가했습니다.

수신 선두는 `src/store/queue/claim.rs`의 `claim_heads`로만 점유합니다.
한 건만 점유하던 `claim_inbox`는 `src/store/tests.rs`에서 같은 함수를 부르는 시험 도구로 옮겼고, 임대 갱신은 `renew_until` 하나로 합쳤습니다.
처리 안내를 저장하다 생긴 경합은 선두의 토큰과 임대를 바꾸지 않습니다.
선두 선택, 범위 점유와 시도 횟수 전이는 같습니다.
기준 커밋 `6dcb599` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.

`src/model.rs`의 2차 심사 제한 시간(`REVIEW_TIMEOUT`)이 15초로 바뀌어 `src/workers.rs`의 시도 예산 경계 시험(`validate_llm`)만 60초 허용·61초 거부로 갱신했습니다.
대기열 선두 선택, 범위 점유, 임대 만료와 시도 횟수 전이는 바뀌지 않습니다.
기준 커밋 `5573c3b` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.

`src/bot.rs`의 힌트 경로가 네 단계 진행 분기, `src/bot/hint.rs` 조합 선택과 힌트 지표를 사용하도록 바뀌었으나 `begin_model`, `check_review_lease`와 정산 경계는 그대로이며 대기열 선두 선택, 범위 점유, 임대 만료와 시도 횟수 전이는 바뀌지 않습니다.
기준 커밋 `84a5288` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.
