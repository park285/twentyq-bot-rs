# 대기열 선두와 연속 질문

동기화 커밋: 2c3a709a04b8950802ebb0b538f7dc79d2eaeda4 (r0.1.4 병합 전 구현)

같은 게임의 선두 한 행, 후속 한 행, 두 질문과 최대 다섯 번의 토큰 발급을 모델링한다. SQLite만 지원하므로 게임 임대 없이 행 토큰만 쓰는 구 서버 경로를 제외했다. 같은 상한에서 고유 상태는 403개에서 240개로 줄었다. `scope_acquire.sql`의 토큰과 미만료 시각을 확인하고 마지막 정산과 같은 트랜잭션에서 `scope_release.sql`을 실행한다.

| 불변식 | 구현과 반례 |
|---|---|
| `StrictFIFO` | `pending_due.sql`과 `pending_claim.sql`은 활성 선두를 건너뛰지 않는다. `SkipHead`는 선두가 실행 중일 때 후속 행을 점유한다. |
| `TokenFencedWrites` | `src/store/queue.rs`에서 행 토큰과 게임 임대를 함께 검사한다. `StaleToken`은 이전 작업자가 행을 종료하고 `ExpiredRelease`는 임대가 끝난 작업자가 재시도 시각을 바꾼다. |
| `LiveCommandSettlement` | `pending_complete.sql`과 `pending_continue.sql`은 최종 쓰기 시점에도 임대를 확인한다. `ExpiredCommit`은 만료 후 정산한다. |
| `QuestionAttemptBudget` | `CarryAttempts`는 새 질문이 앞 질문의 재시도 횟수를 물려받게 만든다. |
| `ContinuationReady` | `MissingMarker`는 같은 행에 새 질문을 쓰면서 토큰 표식을 잃는다. |

`src/store/tests/queue.rs`에서 실제 트랜잭션, 재점유와 절대 만료를 검사한다. `src/store/tests/flow.rs`에서 기존 SQLite 대기열 재개, 권한 재검사, 손상 행 격리와 정답 대기 중 체인 종료를 검증한다.

`EndOnCooldown`은 정답 시도까지 기다리지 않고 안내와 함께 선두를 종료한다. `ChargeCooldown`은 행을 다시 처리할 수 있게 남겨 `CooldownEndsChain`을 깨뜨린다. `CarryAttempts`는 다음 질문으로 넘어갈 때 시도 횟수를 초기화하는지 별도로 검사한다. 관리자 명령의 입장 순서와 실제 시간은 모델 범위 밖이다.

`make formal`은 정상 설정과 각 반례의 종료 코드 12, `seal.sha256`을 확인한다. 이 모델은 임대 만료 순서를 다루며 타이머 정확도, 무한 재시도, 서비스 처리량은 검증하지 않는다.

수신 작업을 여러 건 가져올 때도 `inbox_claim.sql`은 앞선 요청과 범위별 임대를 다시 확인한다. `src/store/tests/queue.rs`에서 같은 스레드의 다음 요청이 첫 번째 요청보다 앞서지 않는지 검사한다. 묶음 저장에서 한 게임을 취소하면 그 게임의 대기열 변경도 함께 되돌린다.

`20d866a` 이후 변경분에서 네 모델과 26개 반례를 대조했다. `make formal`은 설정 파일 집합과 봉인 목록을 대조하고 반례마다 TLC 종료 코드 12와 지정한 불변식의 위반을 모두 요구한다. 동기화 커밋은 모델과 대조한 구현을 가리킨다.
