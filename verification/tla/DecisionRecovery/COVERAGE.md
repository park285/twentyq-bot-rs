# Gemini Decisions 중단 복구

동기화 커밋: 652985b8cfa8b340fb46c8c80d9fc8f947a8c47f

한 질문을 최대 세 작업자가 차례로 인수한다. `make formal`에서 고유 상태 77개를 검사한다. `Reserve`는 `inbox_begin_model.sql` 또는 `pending_begin_model.sql`의 커밋이며 `Invoke`는 `src/bot/answer.rs`에서 한 번 보내는 Decisions 요청이다. 질문 하나의 여러 기준은 같은 요청에 담는다.

| 불변식 | 깨뜨리는 설정과 결과 |
|---|---|
| `DecisionReserved` | `ForgetReservation`은 호출 전에 영속 표식을 남기지 않는다. |
| `AtMostOneDecision` | `ReplayUnknown`은 호출 후 프로세스가 죽으면 다음 작업자가 같은 질문을 다시 보낸다. |
| `OnlyVerifiedWin` | `RewardAbstention`은 판단을 유보한 질문에 승리를 기록한다. |
| `LiveSettlement` | `StaleCommit`은 결과 도착 후 임대가 끝나도 저장한다. |
| `NoEffectOnReview` | `ReplyOnReview`는 검토 행에 답장을 추가한다. 이전 호출이 불확실하면 게임 점수와 최종 답장을 추가하지 않는다. |

`src/bot.rs`의 `ineligible`, `src/store/queue.rs`의 `begin_model` 및 `src/store/commit.rs`의 정산을 대조한다. `pending_continue.sql`에서 다음 질문을 기록할 때만 표식을 초기화한다. 이전 서버의 중단 상태는 `import_settled.sql`에서 거부한다. 표식 직후 호출 전에 중단돼도 중복 비용 방지를 위해 검토 상태로 둔다.

`src/store/tests/flow.rs`의 중단 복구·정책 제한·판정 유보·재시작 테스트가 실행 증거다. 통신 횟수는 앱의 전송 시도를 뜻한다. Google 내부 처리, 정확도, 실제 청구 여부, Gemini API와 Vertex AI의 주제 후보 재선정과 대기 안내는 모델 범위 밖이다.

여러 게임의 정산을 묶어도 `begin_model`은 호출 전에 별도로 커밋한다. `src/store/batch.rs`는 커밋 이후에만 성공을 반환한다. 저장점으로 취소한 게임은 호출 표식을 유지한다. `src/runtime/tests.rs`는 종료 중인 작업자가 다른 게임의 진행 중인 결과를 기다리는지 확인한다.

`7cfd361` 이후 변경분에서 네 모델과 21개 반례를 대조했다. `make formal`은 설정 파일 집합과 봉인 목록을 대조하고 반례마다 TLC 종료 코드 12와 지정한 불변식의 위반을 모두 요구한다. 위 동기화 커밋은 마지막으로 기록된 기준점이다.
