# Iris 응답과 분할 전송

동기화 커밋: 27e58c296a9b727730dcba524b5993b65be74bde (r0.1.3 병합 전 구현)

두 조각, 최대 다섯 번의 점유, 원본 ID와 재발급 두 세대 안에서 고유 상태 474개를 탐색한다. `make formal`은 정상 설정과 고의로 규칙을 바꾼 여덟 설정을 실행한다.

- `StableRetryId`와 `NoUnprovenReissue`는 결과를 모르는 요청을 같은 ID로 재시도하도록 제한한다. `NewIdOnTimeout`과 `ChangeIdOnRecovery`가 이 조건을 위반한다. `FailedBeforeHandoff`는 Iris가 전송 전 실패를 명시한 경우다.
- `NoFallbackOnUnknown`은 결과를 모르는 이미지 전송 뒤 HTTP 거절을 받아도 대체 텍스트를 보내지 않음을 확인한다. `FallbackOnUnknown`이 중복 답장을 만든다.
- `LiveCursor`와 `ContiguousCursor`는 유효한 점유와 승인된 앞 조각을 요구한다. `AdvanceExpired`는 만료 후 커서를 진행한다. `SkipFirstChunk`는 한 번의 승인에 두 조각을 건너뛴다.

`FailedAtLimit`은 마지막 세대까지 전송 전 실패가 확정되면 종료한다. `RetryFailedId`가 같은 실패 ID로 돌아가면 `NoUnprovenReissue`가 실패한다. `Mismatch`는 이전 결과가 불확실한 충돌을 검토 대상으로 남긴다. `FallbackOnMismatch`와 `RefreshExpired`는 각각 불확실한 충돌과 기한 만료에 대체 발송을 추가해 `NoFallbackOnUnknown`을 깨뜨린다. 재시도 시각과 안내의 선후 관계는 모델 밖이며 실제 SQLite와 시험 시계로 검증한다.

`src/store/delivery/outcome.rs`에서 SDK 응답을 분류하고 `src/store/delivery.rs`에서 커서·대체 메시지·원본 상태를 함께 커밋한다. `reply_settle.sql`이 소유자를 확인하지 못하면 전체 트랜잭션이 취소된다. `src/store/delivery/tests.rs`는 실제 SQLite에서 불확실한 결과, 대체 전송, 재발급, 기한, 재시도 지연과 이관된 커서를 대조한다.

모델의 `Horizon`은 자동 재시도 중단을 추상화한다. 실제 시간, 모든 HTTP 코드와 Iris 서버 내부의 중복 제거는 모델링하지 않는다. Iris 승인 상태는 큐 접수까지를 뜻한다.

본답 접수로 대체된 대기 안내는 이전 결과가 불확실해도 재발송하거나 성공으로 간주하지 않고 `dead`로 종료한다. 안내 간 순서는 모델 밖이다. `accepted_answer_supersedes_backed_off_waiting_notice`에서 429와 503을 대조한다. 기존 답장 바이트의 해시 검사는 `tests/sqlite_recovery.rs`에서 별도로 다룬다.

같은 답장의 다음 조각을 가져오는 트랜잭션은 `Accepted` 다음에 `Claim`을 실행한 경우에 대응한다. 다음 전송은 트랜잭션이 끝난 뒤 시작한다. `src/store/delivery/tests.rs`에서 다음 작업의 점유가 실패해도 직전 승인과 커서가 남는지 확인한다. 취소 중인 쓰기 대기, 지연 정보가 없는 429와 분할 전송 한도는 SQLite 테스트에서 별도로 다룬다.

`20d866a` 이후 변경분에서 네 모델과 25개 반례를 대조했다. `make formal`은 설정 파일 집합과 봉인 목록을 대조하고 반례마다 TLC 종료 코드 12와 지정한 불변식의 위반을 모두 요구한다. 동기화 커밋은 모델과 대조한 구현을 가리킨다.
