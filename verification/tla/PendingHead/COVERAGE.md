# 대기열 선두와 연속 질문

동기화 커밋: 652985b8cfa8b340fb46c8c80d9fc8f947a8c47f

같은 게임의 선두 한 행, 후속 한 행, 두 질문과 최대 다섯 번의 토큰 발급을 모델링한다. 보관된 PostgreSQL 규칙과 SQLite의 추가 게임 임대를 함께 탐색하며 정상 상태는 722개다. SQLite는 `scope_acquire.sql`의 토큰과 미만료 시각을 확인하고 마지막 정산과 같은 트랜잭션에서 `scope_release.sql`을 실행한다.

| 불변식 | 구현과 반례 |
|---|---|
| `StrictFIFO` | `pending_due.sql`과 `pending_claim.sql`은 활성 선두를 건너뛰지 않는다. `SkipHead`는 선두가 실행 중일 때 후속 행을 점유한다. |
| `TokenFencedWrites` | `src/store/queue.rs`에서 행 토큰과 게임 임대를 함께 검사한다. `StaleToken`은 이전 작업자가 행을 종료하고 `ExpiredRelease`는 임대가 끝난 작업자가 재시도 시각을 바꾼다. |
| `LiveCommandSettlement` | `pending_complete.sql`과 `pending_continue.sql`은 최종 쓰기 시점에도 임대를 확인한다. `ExpiredCommit`은 만료 후 정산한다. |
| `QuestionAttemptBudget` | `CarryAttempts`는 새 질문이 앞 질문의 재시도 횟수를 물려받게 만든다. |
| `ContinuationReady` | `MissingMarker`는 같은 행에 새 질문을 쓰면서 토큰 표식을 잃는다. |

`src/store/tests/queue.rs`에서 실제 트랜잭션, 재점유와 만료를 검사한다. `src/store/tests/flow.rs`에서 권한 재검사와 정답 대기 시간 중 체인 보존을 검증한다. `scripts/sqlite/export.sql`은 밀리초 변환으로 FIFO가 바뀌거나 처리 중인 행이 남아 있으면 중단한다.

`WaitForCooldown`은 SQLite 선두의 다음 정답 시각이 아직 오지 않았을 때 사용한다. `pending_cooldown.sql`이 실행 중인 토큰을 대기 표식으로 바꾸고 게임 임대를 해제한다. 일반 대기 명령은 이 전이를 사용하지 않는다. `ChargeCooldown`은 대기 표식을 생략해 시도 횟수 불변식을 깨뜨린다. 이전부터 있던 `CarryAttempts`는 새 질문으로 넘어가는 경계를 검사한다.

`make formal`은 정상 설정과 각 반례의 종료 코드 12, `seal.sha256`을 확인한다. 이 모델은 임대 만료 순서를 다루며 타이머 정확도, 무한 재시도, 서비스 처리량은 검증하지 않는다.

수신 작업을 여러 건 가져올 때도 `inbox_claim.sql`은 앞선 요청과 범위별 임대를 다시 확인한다. `src/store/tests/queue.rs`에서 같은 스레드의 다음 요청이 첫 번째 요청보다 앞서지 않는지 검사한다. 묶음 저장에서 한 게임을 취소하면 그 게임의 대기열 변경도 함께 되돌린다.

`7cfd361` 이후 변경분에서 네 모델과 21개 반례를 대조했다. `make formal`은 설정 파일 집합과 봉인 목록을 대조하고 반례마다 TLC 종료 코드 12와 지정한 불변식의 위반을 모두 요구한다. 위 동기화 커밋은 마지막으로 기록된 기준점이다.
