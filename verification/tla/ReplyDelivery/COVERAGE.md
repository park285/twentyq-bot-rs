# Iris 응답과 분할 전송

동기화 커밋: 652985b8cfa8b340fb46c8c80d9fc8f947a8c47f

두 조각, 최대 다섯 번의 점유, 원본 ID와 재발급 두 세대 안에서 고유 상태 429개를 탐색한다. `make formal`은 정상 설정과 고의로 규칙을 바꾼 다섯 설정을 실행한다.

- `StableRetryId`와 `NoUnprovenReissue`는 결과를 모르는 요청을 같은 ID로 재시도하도록 제한한다. `NewIdOnTimeout`과 `ChangeIdOnRecovery`가 이 조건을 위반한다. `FailedBeforeHandoff`는 Iris가 전송 전 실패를 명시한 경우다.
- `NoFallbackOnUnknown`은 결과를 모르는 이미지 전송 뒤 HTTP 거절을 받아도 대체 텍스트를 보내지 않음을 확인한다. `FallbackOnUnknown`이 중복 답장을 만든다.
- `LiveCursor`와 `ContiguousCursor`는 유효한 점유와 승인된 앞 조각을 요구한다. `AdvanceExpired`는 만료 후 커서를 진행한다. `SkipFirstChunk`는 한 번의 승인에 두 조각을 건너뛴다.

`src/store/delivery/outcome.rs`에서 SDK 응답을 분류하고 `src/store/delivery.rs`에서 커서·대체 메시지·원본 상태를 함께 커밋한다. `reply_settle.sql`이 소유자를 확인하지 못하면 전체 트랜잭션이 취소된다. `src/store/delivery/tests.rs`는 실제 SQLite에서 불확실한 결과, 대체 전송, 재발급, 기한, 재시도 지연과 이관된 커서를 대조한다.

모델의 `Horizon`은 자동 재시도 중단을 추상화한다. 실제 시간, 모든 HTTP 코드와 Iris 서버 내부의 중복 제거는 모델링하지 않는다. Iris 승인 상태는 큐 접수까지를 뜻한다.
