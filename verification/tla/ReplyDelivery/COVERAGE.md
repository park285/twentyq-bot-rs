# Iris 응답과 분할 전송

동기화 커밋: 3873ba778df133b05535d0c1aa27f93ffce9ada0

`src/runtime/runner.rs`의 발송 작업자는 `Publisher::has_due`로 후보가 있을 때만 Iris 준비 상태를 확인합니다.
실제 선점은 쓰기 트랜잭션에서 다시 후보를 고릅니다. 준비 실패 시 `Publisher::expire_due`는 같은 순서와 임대 조건으로 자동 발송 기한이나 시도 한도에 도달한 후보를 따로 조회합니다.
읽기 연결에서 첫 후보의 정렬 키와 ID만 고르고 먼저 정산합니다. 한 건도 정산하지 못한 채 조회나 쓰기 대기 중에 시간이 끝나면 미처 확인하지 못한 첫 후보 한 건만 메모리에 남깁니다. 취소되면 추가 조회 없이 후보를 버립니다. 같은 후보가 쓰기 대기 중에 다시 기한을 넘기면 이미 계산한 시각을 유지합니다. 후보를 처음 보관할 때만 읽기 연결에서 그보다 앞선 행 중 선행 답장을 기다리지 않는 행의 가장 이른 처리 가능 시각을 구합니다. 시도 한도와 최초 시도 시각 누락, 보존 기한, 자동 재시도 기한, 임대 만료를 반영합니다.
다음 주기 시작이나 쓰기 대기 후 이 시각에 이르면 대기열을 다시 조회합니다. 그 전에도 정렬 키와 처리 조건을 재확인하며, 후보가 무효이면 남은 시간에 새로 조회합니다. 발송 작업자가 정상 선점 경로로 돌아가면 보관한 후보를 버립니다.
첫 정산이 커밋되고 시간과 건수가 남았을 때만 대기열 처음부터 남은 한도까지 한 번 더 조회합니다.
두 번째 묶음이 기한을 넘기거나 정산에 실패해도 첫 정산은 유지됩니다. 각 정산은 기존 `Horizon` 전이에 해당합니다. 쓰기 트랜잭션에서 각 ID의 현재 상태·기한·임대와 앞선 답장 유무를 다시 확인합니다.
일부만 정산한 뒤 중단되면 새로 처리할 수 있게 된 답장의 순서를 지키기 위해 남은 후보를 버립니다. 정산 직후 시각을 다시 읽고 같은 메시지에서 처리할 수 있게 된 후속 답장을 이번 묶음에 순서대로 넣습니다. 마지막 조회 뒤 새로 기한에 도달한 다른 메시지는 다음 주기에 확인합니다.
후보 조회와 한 건 보관은 모델의 상태를 바꾸지 않습니다. 조회가 1밀리초를 넘긴 뒤의 재개, 실제 쓰기 대기 중 기한 종료, 보관한 후보의 정렬 키가 그대로여도 앞선 답장이 자동 재시도 기한에 도달한 경우의 재조회, 정렬 키 변경 시 재조회, 정산 중 만료된 후속 답장의 처리는 Rust 테스트로 확인합니다. SQLite 명령 실행 횟수로 첫 조회가 뒤쪽 대기열을 훑지 않는지 확인하고 두 번째 묶음의 기한 만료와 롤백을 검사합니다. `src/store/delivery/tests/expiry.rs`는 대기 답장 5만 건 뒤의 만료 처리와 유효한 임대·취소·처리 한도·후속 답장 순서를 검사합니다.
`src/store/tests/plans.rs`에서 앞선 행은 읽기 연결에서 정렬 색인의 범위 검색으로, 쓰기 중 대상 행은 기본 키로, 후속 답장은 같은 메시지의 색인으로 찾는지 확인합니다.
전송 가능한 답장은 그대로 둡니다. `Horizon`에 해당하는 종료·검토는 새 선점이나 시도 횟수 증가 없이 처리하며 커서와 대체 답장을 변경하지 않습니다.
`src/store/delivery/tests.rs`는 자동 재발송 기한 직전과 경계에서 결과 불명인 답장과 로그 대기열이 찬 상태의 연속 발송을 검사합니다.
발송을 확인하지 못하면 기존 규칙으로 정산하고 다음 선점은 별도 주기에서 진행합니다. 접수 성공 뒤에만 같은 트랜잭션에서 다음 답장을 미리 선점합니다.
`src/store/activity.rs`의 `iris_probe_failures`는 준비 확인 실패를 집계합니다. `src/runtime/tests.rs`에서 장애 중에도 새 발송 시도를 소진하지 않고 이 수치가 증가하는지 확인합니다.
준비 상태와 확인 주기는 모델 밖이며 `src/runtime/tests.rs`의 HTTP/3 중단·복구와 `src/store/delivery/tests.rs`의 다음 방 미선점 사례로 검사합니다.
`submission`과 `result`는 각각 전송과 정산의 관측값으로 전이 판정에 쓰이지 않습니다.

이미지 답장은 본문 해시와 원본 BLOB을 한 트랜잭션에 등록합니다.
선점 시 원본을 읽고 전송 전에 내용 해시를 확인합니다.
본문을 비우는 정산만 BLOB을 함께 제거하며, 불확실한 결과에는 원본을 남깁니다.
손상된 원본의 전송 거절은 `src/store/delivery/tests.rs`에서 검사합니다.
모델의 전이와 상태 한도는 동일합니다.

`iris-shared-sqlitedb` 0.3.3은 연결마다 준비된 SQL 문을 256개까지 보관합니다.
발송 커서와 영수증의 커밋 경계, 기한 만료와 커밋 결과 불명 처리는 동일합니다.
`iris-client-rs` 0.3.5에서 전송 직전 기한이 만료되면 `is_not_sent()`가 참이므로 `src/store/delivery/outcome.rs`의 `classify`는 같은 ID로 재시도하는 `ResultKind::Retry`를 선택합니다.
이 경로는 ID를 재발급하거나 대체 문구를 발송하지 않습니다.
하위 전송으로 넘긴 뒤의 시간 초과는 미발신의 근거가 되지 않습니다.

두 조각짜리 본답과 한 조각 또는 두 조각짜리 대기 안내를 검사합니다. 조각당 최대 다섯 번의 점유와 원본 ID, 재발급 두 세대를 모델링합니다. 정상 설정은 고유 상태 37,684개를 깊이 23까지 탐색했고 반례 23개가 각각 지정한 속성을 위반했습니다.

`ReviewBeforeClaim`은 발송 후보를 고른 트랜잭션 안에서 이력을 읽을 수 없거나 최초 시도 시각·요청 ID가 맞지 않아 `reply_begin.sql`을 실행하지 않고 `reply_review.sql`로 격리하는 경우입니다.
`reviewedAt`에는 격리 직전의 시도 횟수를 기록합니다.
`src/store/delivery/tests.rs`에서 시도 횟수와 최초 시각 보존, 미발송과 격리 사유를 검사합니다.
구 이미지 필드가 남은 DB는 `src/store/queries/unconverted.sql`로 기동 전에 거절하며 `src/store/tests.rs`와 `src/store/tests/plans.rs`에서 확인합니다.

- `StableRetryId`와 `NoUnprovenReissue`는 결과를 모르는 요청을 같은 ID로 재시도하도록 제한한다.
  `NewIdOnTimeout`과 `ChangeIdOnRecovery`가 이 조건을 위반한다.
  `FailedBeforeHandoff`는 Iris가 전송 전 실패를 명시한 경우다.
- `NoFallbackOnUnknown`은 결과를 모르는 이미지 전송 뒤 HTTP 거절을 받아도 대체 텍스트를 보내지 않음을 확인한다. `FallbackOnUnknown`이 중복 답장을 만든다.
- `LiveCursor`와 `ContiguousCursor`는 유효한 점유와 승인된 앞 조각을 요구한다. `AdvanceExpired`는 만료 후 커서를 진행한다. `SkipFirstChunk`는 한 번의 승인에 두 조각을 건너뛴다.

`TerminalFailure`는 마지막 세대까지 전송 전 실패가 확정되거나 어느 세대에서든 방 미참여가 확인되면 종료한다.
`RetryFailedId`가 같은 실패 ID로 돌아가면 `NoUnprovenReissue`가 실패한다.
`Mismatch`는 이전 결과가 불확실한 충돌을 검토 대상으로 남긴다.
`FallbackOnMismatch`와 `RefreshExpired`는 각각 불확실한 충돌과 기한 만료에 대체 발송을 추가해 `NoFallbackOnUnknown`을 깨뜨린다.
재시도 시각과 안내의 선후 관계는 모델 밖이며 실제 SQLite와 시험 시계로 검증한다.

`src/store/delivery/attempt.rs`가 정한 발송 정책과 시도 기록을 바탕으로 `src/store/delivery/outcome.rs`에서 SDK 응답을 분류하고 `src/store/delivery.rs`에서 커서·대체 메시지·원본 상태를 함께 커밋한다.
전송 후 `reply_settle.sql`이 토큰과 유효한 임대를 확인하지 못하면 전체 트랜잭션이 취소된다. 토큰 없이 정산할 때는 처리 시각이 됐고 유효한 임대가 없는 행의 종료·검토만 허용한다.
`src/store/delivery/tests.rs`는 실제 SQLite에서 불확실한 결과, 대체 전송, 재발급, 기한, 재시도 지연과 이관된 커서를 대조한다.

모델의 `Horizon`은 자동 재시도 중단을 추상화한다. 실제 시간, 모든 HTTP 코드와 Iris 서버 내부의 중복 제거는 모델링하지 않는다. Iris 승인 상태는 큐 접수까지를 뜻한다.

본답 접수로 대체된 대기 안내는 이전 결과가 불확실해도 재발송하거나 성공으로 간주하지 않고 `dead`로 종료한다.
안내 간 순서는 모델 밖이다.
`accepted_answer_supersedes_backed_off_waiting_notice`에서 429와 503을 대조한다.
기존 답장 바이트의 해시 검사는 `tests/sqlite_recovery.rs`에서 별도로 다룬다.

같은 답장의 다음 조각을 가져오는 트랜잭션은 `Accepted` 다음에 `Claim`을 실행한 경우에 대응한다.
다음 전송은 트랜잭션이 끝난 뒤 시작한다.
`src/store/delivery/tests.rs`에서 다음 작업의 점유가 실패해도 직전 승인과 커서가 남는지 확인한다.
취소 중인 쓰기 대기, 지연 정보가 없는 429와 분할 전송 한도는 SQLite 테스트에서 별도로 다룬다.

## 재발급된 대기 안내 복구

`notice`는 본답(`reply`)과 한 조각(`short`) 또는 두 조각(`long`)짜리 대기 안내를 구분합니다.
마지막 조각이 접수되면 `reply_settle.sql`은 실제 전송한 ID를 유지합니다.
`Readmit`은 ID가 재발급되었거나 커서가 전진한 안내의 재등록을 검사합니다.
접수 완료 시에는 마지막으로 전송한 조각, 나머지 상태에서는 현재 조각을 대조합니다.
`published`는 최초 등록 근거가 일치하고 게시본만 바뀐 경우를, `changed`는 저장된 본문이 등록 근거와 다른 경우를 나타냅니다.
`src/store/outbox.rs`와 `src/store/delivery/outcome.rs`가 같은 SDK 세대 계산을 사용하고, `src/store/fingerprint.rs`가 이전 Go 형식의 해시도 비교합니다.

`TrustForeignId`, `IgnoreNoticeHash`, `RejectReissue`는 각각 다른 ID 허용, 해시 불일치 허용, 정상 재발급 거부로 `NoticeIdentity`를 위반합니다.
`ResetReissuedId`는 재등록 때 세대를 초기화해 `NoticeGeneration`을 위반합니다.
`ReadmitFromZero`는 뒤 조각을 첫 조각으로 오인하고 `AdvanceAcceptedId`는 마지막 접수 뒤 존재하지 않는 다음 ID를 요구합니다.
`RejectPublished`는 게시본이 달라졌다는 이유로 정상 복구를 거부합니다.
세 경우 모두 `NoticeIdentity`를 위반합니다.
재등록은 상태·커서·전송 횟수를 바꾸지 않습니다.

`0012_waiting_admission.sql`과 `record_waiting.sql`은 최초 안내의 요청 ID, 방, 스레드, 본문 해시와 조각 수를 묶은 검증값을 답장과 같은 트랜잭션에 저장합니다.
`find_reply.sql`과 `waiting_admission.sql`은 각각 재등록과 발송에서 이 값을 읽습니다.
실제 해시 바이트, ID 길이, 누락된 근거와 원본 ID의 본문 불일치 표시는 모델 밖입니다.
`src/store/tests/flow/templates.rs`에서 500자와 501자 경계, 부분·최종 접수, 재발급과 롤백을 검사합니다.
`src/store/delivery/payload.rs`는 등록 근거가 없는 대기 안내를 보내지 않고 검토로 넘깁니다.
`a_waiting_notice_without_its_admission_record_is_held_for_review`에서 원래 ID와 재발급 ID를 모두 확인합니다.
`src/store/tests/flow/recovery.rs`에서 전송 전 실패가 확정된 뒤의 재발급과 접수, 이전 형식의 해시와 잘못된 ID를 검사합니다.
`src/store/delivery/tests.rs`에서 SDK가 재발급 ID를 만들 수 없는 길이의 요청과 최대 세대를 확인합니다.

## 이력 검사와 발송 순서

`Restore`는 전송 전 실패가 확인된 이력과 결과가 미확정인 이력을 각각 복원합니다.
재발급 1세대의 미확정 이력은 최소 두 번의 시도가 있어야 합니다.
`src/store/outbox.rs`의 `History`는 시도 횟수와 최초 시도 시각을 검사합니다.
발송과 점검 경로 모두 `src/store/reply_payload.rs`의 `Payload::verified`로 미정산 본문을 확인합니다.

| 불변식 | 검출하는 변경 |
|---|---|
| `VerifiedHistory` | `SkipEvidence`는 증거가 부족한 재발급을 허용합니다. `RejectEvidence`는 유효한 복구도 전부 막습니다. |
| `ReviewPreservesAttempts` | `ChargeReview`는 발송 전에 답장을 격리하면서 발송 시도 횟수를 늘립니다. |
| `NoticeIdentity` | `ReuseReviewedNotice`는 검토 중인 안내를 정상 재등록으로 처리합니다. |
| `ChunkBudget` | `CarryChunkAttempts`는 앞 조각의 시도 횟수를 다음 조각에 넘깁니다. |
| `NoOvertaking` | `OvertakeFirst`는 첫 답장이 발송 대기 중이거나 미확정인데 후속 답장을 보냅니다. |
| `FallbackIsolation` | `AbortFallback`은 대체 문구가 기존 기록과 충돌해도 원본을 검토로 전환하지 않습니다. |

복구 거부를 모델링할 때 결과 미확정 여부를 계산하는 논리식을 괄호로 묶어 거부 상태도 도달 가능하게 했습니다.
이 조건이 빠지면 `RejectEvidence`를 검출하지 못합니다.
`src/store/tests/flow/recovery.rs`는 재발급된 실제 행의 필드를 하나씩 바꿔 수신과 발송 작업자의 처리 순서를 모두 검사합니다.
재발급 세대 상한, 밀리초 단위의 시각과 실제 해시 변환은 Rust 시험에서 확인합니다.

기준 커밋 `03114cf`의 정상 설정 4개와 반례 26개를 먼저 실행했습니다.
게임 코드 `560d62e`와 검증 모델을 함께 반영한 `fc6b82bb`에서 정상 설정 4개와 반례 45개를 대조했습니다.
분할 안내와 게시 변경 반례 3개, 발송 전 격리 반례 1개, 방 미참여 재발송 반례 1개를 더했습니다.
`make formal`은 각 반례의 종료 코드 12와 지정한 불변식 위반을 확인하고 `seal.sha256`의 검증 대상과 해시를 검사합니다.

`src/messages/chunks.rs`의 `split`은 `src/store/delivery/payload.rs`에서 쓰던 500자 분할 규칙을 그대로 빌린 반복자로 유지합니다.
답변·현황·게임 재개에서 오답과 안내를 머리말에 모으고 최신 문답을 마지막 줄에 배치합니다.
최대 250자인 질문과 짧은 판정은 한 줄에 들어가므로 분할 시에도 마지막 조각에 함께 남습니다.
`food_status_keeps_wrong_guesses_above_history_and_question_27_at_the_bottom`에서 한 건과 두 건을 대조합니다.
빈 줄은 한 건에 들어갈 때만 넣고, 제목을 포함해 500자를 넘기면 제목 유무에 따른 발송 건수와 줄 경계를 저장 전에 비교합니다.
이미 저장한 본문에는 제목을 다시 붙이지 않습니다.
`src/store/delivery/tests.rs`에서 제목에 따른 발송 횟수와 이관된 조각의 발송 위치·요청 ID를 검사합니다.
모델의 승인과 커서 전이는 같습니다.

새 본문은 `templates.db`에서 검증한 스냅샷으로 완성한 뒤 발송 원장에 저장합니다.
이미 저장한 대기 안내와 답장 조각의 본문 및 요청 ID는 게시나 롤백 때 다시 만들지 않습니다.
렌더링 오류로 격리된 본답은 발송 대상에 추가하지 않습니다.
런타임 정리와 통계 보존의 대기 시각은 서로 독립적이며 발송 상태를 변경하지 않습니다.
`iris-client-rs` 0.5.0(`399cf4974c84525d0da5912206d6c1a6b65d64ff`)과 `iris-shared-h3` 0.4.1에서 전송 직전 기한 만료는 미발신입니다. `Accepted`는 SDK가 HTTP 202, 접수 성공, `queued`, 요청과 일치하는 방·종류, 유효한 요청 ID를 확인한 경우에만 적용합니다. 잘못된 영수증·미인식 사유·불완전한 오류 본문은 `LoseAck`입니다. 커서와 발송 ID를 보존하고 이미지 대체 문구를 보내지 않습니다.
`FailedBeforeHandoff`는 별도 사유 없는 직접 409 `CLIENT_REQUEST_ID_FAILED`만 나타냅니다. `TerminalFailure`는 세대를 모두 쓴 실패와 모든 세대의 방 미참여를 ID 변경이나 대체 발송 없이 종료합니다. `RetryAbsentRoom`은 방 미참여 후에도 `due`로 되돌려 `NoUnprovenReissue`를 위반합니다. `src/runtime/tests.rs`에서 실제 H3 응답의 방 미참여와 미인식 사유를 각각 SQLite의 `dead`, `outcome_unknown`으로 확인합니다.
SDK 내부의 인증 갱신이나 H3 재연결은 발송함에서 답장 ID를 재발급하는 전이가 아닙니다.

힌트 답장은 `질문 → 답` 한 줄로 바뀌었습니다. 답장 조각, 요청 ID와 발송 커서 전이는 같습니다.

`src/store/delivery.rs`에는 `Sweep` 한도를 받는 발송 경로만 남겼습니다.
`Attempt::permit`에서 지운 요청 ID 세대와 최초 시도 시각 검사는 `claim_next`가 `reply_begin.sql`을 실행하기 전에 수행하며, 맞지 않으면 `reply_review.sql`로 격리합니다.
`src/store/delivery/tests.rs`에서 격리 사유까지 확인합니다.
처리 안내의 등록이 경합으로 취소되면 답장 행이 생기지 않으므로 재등록과 발송 전이는 같습니다.
기준 커밋 `6dcb599` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.

`src/bot.rs`의 힌트 선택 로직을 `src/bot/hint.rs`로 분리하고 힌트 지표를 추가했습니다.
힌트 답장 형식, 답장 조각, 요청 ID와 발송 커서 전이는 바뀌지 않습니다.
기준 커밋 `84a5288` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.

옛 대기열의 안내를 원문에서 복원하던 코드와 구 이미지 변환을 지웠습니다.
이미 저장된 `queued_reply`와 `chain_reply` 단계의 답장은 기존 순서와 커서로 계속 보냅니다.
`FollowingReply`를 포함한 전이와 상태 한도는 바뀌지 않았으며 `ReviewBeforeClaim`은 이름만 바꿨습니다.
기준 커밋 `a744a5e` 위의 작업본에서 정상 설정 3개와 반례 44개를 대조했습니다.
