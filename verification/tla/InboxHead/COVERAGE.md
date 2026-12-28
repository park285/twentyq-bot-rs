# 수신함 선두와 처리 권한

동기화 커밋: 3873ba778df133b05535d0c1aa27f93ffce9ada0

같은 게임(방 또는 스레드)에 차례로 접수된 수신 요청 두 건을 다룹니다.
작업자는 먼저 접수된 요청을 끝내야 다음 요청을 처리할 수 있고, 유효한 임대를 가진 작업자만 결과를 저장할 수 있습니다.
토큰을 최대 다섯 번 발급하며 정상 설정의 고유 상태는 242개, 깊이는 14입니다.

## 모델과 구현

| 전이 | 구현 |
|---|---|
| `Claim` | `src/store/queue/claim.rs`가 한 쓰기 트랜잭션에서 `inbox_heads.sql`로 선두를 고르고 `inbox_claim.sql`로 새 토큰과 시도 횟수를 기록한 뒤 `scope_acquire.sql`로 범위 임대를 얻습니다. |
| `LeaseExpires` | 갱신이 늦거나 작업자가 중단되어 임대 기한이 지난 경우입니다. 정산 트랜잭션 도중에도 일어날 수 있습니다. |
| `Release` | `Store::fail`이 `inbox_release.sql`로 요청을 되돌리고 다음 처리 시각을 늦춥니다. `BackoffElapsed` 전에는 다시 점유하지 않습니다. |
| `Quarantine` | `inbox_review.sql`로 요청을 수동 검토에 남깁니다. 본문을 읽을 수 없는 요청도 점유한 뒤 이 경로로 격리합니다. |
| `BeginSettlement`, `Settle` | `src/store/commit.rs`가 임대를 확인하고 게임을 저장한 뒤 `inbox_complete.sql` 또는 `inbox_review.sql`과 `scope_release.sql`에서 다시 확인합니다. |
| `RollbackSettlement` | `game_rollback.sql`로 게임별 저장점을 취소한 경우입니다. |

행 임대와 범위 임대는 같은 트랜잭션에서 같은 토큰과 기한으로 기록하고 함께 해제합니다.
`live`는 기한이 지나지 않은 토큰의 집합입니다.
`due`는 재시도 대기만 나타냅니다. 구현에서는 점유 중에도 `available_at`이 임대 기한까지 늦춰집니다.

| 불변식 | 반례 |
|---|---|
| `StrictFIFO` | `SkipHead`는 앞선 요청이 재시도를 기다리는 동안 다음 요청을 점유합니다. |
| `TokenFencedWrites` | `StaleToken`은 이전 작업자가 새 작업자의 요청을 격리합니다. `ExpiredRelease`는 임대가 끝난 작업자가 재시도 시각을 바꿉니다. |
| `LiveCommandSettlement` | `ExpiredCommit`은 정산 도중 임대가 끝나도 저장합니다. |
| `AttemptBudget` | `ForgetAttempts`는 요청을 되돌리면서 시도 횟수를 지웁니다. |
| `ExclusiveScopeOwner` | `IgnoreScopeOwner`는 유효한 임대가 있는 요청을 다시 점유합니다. 두 임대의 기한이 같아 한쪽 조건만 빼면 위반이 드러나지 않으므로 행 임대와 범위 임대 확인을 함께 뺍니다. |
| `ReadyExcludesOwnedScope` | `OfferBusyScope`는 처리 중인 방의 요청을 대기열 깊이에 포함합니다. `backlog.sql`의 조건에 해당합니다. |

`src/store/tests/queue.rs`에서 실제 트랜잭션의 만료·재점유와 이전 토큰 거절, 깊이 집계를 검사합니다.
`src/store/tests/plans.rs`는 선두 조회의 색인을, `src/store/tests/flow/recovery.rs`는 재시도 간격과 갱신 경합, 시도 한도를 확인합니다.
타이머의 정확도, 무한 재시도, 처리량, 페이지 경계와 여러 방 사이의 지연은 모델 밖입니다.
같은 메시지의 중복 접수는 `admit.sql`의 고유 키로 막으며 `src/store/tests/flow.rs`의 `signed_start_question_duplicate_and_exact_win_need_only_one_decision_request`에서 검사합니다.

`iris-shared-sqlitedb` 0.3.3은 연결마다 준비된 SQL 문을 256개까지 보관합니다. 선두 선택과 범위 점유는 한 트랜잭션입니다.
Tokio 1.55.1의 `Interval`은 임대를 갱신할 때 타이머를 재사용합니다. 갱신을 두 번 시도해도 경합이 계속되면 기존 만료 시각을 유지하며, 모델에서는 임대를 연장하지 않은 상태에 해당합니다.

## 없어진 대기열의 검증 항목

이 모델은 `PendingHead`를 수신함 기준으로 다시 쓴 것입니다.
`game_pending_messages`에 새 행을 넣던 경로는 `0011_retire_if.sql` 이전에 접수된 `if` 요청뿐이었고, 그 요청과 대기열을 읽고 쓰는 코드를 모두 지웠습니다.
`src/store/queries/unconverted.sql`은 끝나지 않은 이전 요청이나 대기열 행이 있는 DB를 기동 전에 거절합니다.
`src/store/tests.rs`의 `unfinished_work_of_a_retired_format_is_refused_until_it_is_settled`에서 확인합니다.

| 이전 항목 | 처리 |
|---|---|
| `PendingAdmission`의 `AdmissionCapacity` | 대기열의 용량과 사용자별 중복을 검사했습니다. 대기열에 넣는 코드가 없어 모델을 삭제했습니다. |
| `ContinuationReady`, `CooldownEndsChain` | 한 행에서 다음 문항으로 이어 가던 동작을 검사했습니다. 요청 하나는 이제 한 번만 정산합니다. |
| `ScopeReadable` | 대기열에 저장된 방 식별자를 읽지 못한 경우를 검사했습니다. 수신함은 방 식별자의 해시만 순서 키로 씁니다. |
| `QuestionAttemptBudget` | 문항마다 횟수를 새로 세던 조건을 `AttemptBudget`으로 바꿨습니다. |

기준 커밋 `a744a5e` 위의 작업본에서 정상 설정 3개와 반례 44개를 대조했습니다.
`make formal`은 각 반례의 종료 코드 12와 지정한 불변식 위반을 확인하고 `seal.sha256`의 검증 대상과 해시를 검사합니다.
