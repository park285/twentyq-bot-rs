# Gemini Decisions 중단 복구

동기화 커밋: 3873ba778df133b05535d0c1aa27f93ffce9ada0

키 이관은 격리된 수신·대기 요청의 원문을 다시 해석하지 않고 유료 호출 표식과 종료 근거를 유지합니다. 게임 기록만 기존 만료 기준으로 정리하고, 소유자 확인이나 이미지 검증이 실패하면 정리까지 취소합니다. `src/store/tests/upgrade.rs`에서 실행 중인 소유자 정보가 손상된 경우와 이미 격리된 경우를 구분합니다. 유료 호출 전이는 바뀌지 않습니다.

15번 이관은 12·13·14번 DB에서 원문과 선점 토큰으로 메시지별 대상을 정하되, 그 근거로 게임 소유자를 선택하지 않습니다. 두 방이 같은 키를 쓸 수 있으면 별도로 확인한 방·스레드가 이전 키와 일치해야 합니다. `src/store/tests/upgrade.rs`는 한쪽 요청만 남거나 모두 정리된 경우, 잘못된 소유자, 겹치는 키와 임대, 롤백 및 재개를 검사합니다. 이관은 작업자 시작 전의 초기 상태 준비 단계입니다. 모델의 전이와 한도는 바뀌지 않습니다.

게임의 방·스레드 키와 수신 순서 키, 처리 중인 임대를 새 키로 한꺼번에 옮깁니다. 이관 전후의 선점·기한·순서 및 유료 호출 기록을 변경하지 않습니다. 이관 중에는 작업자가 시작되지 않으며, 입력 데이터와 키 변환 자체는 `src/store/tests/upgrade.rs`에서 검사합니다. 모델의 전이와 상태 한도는 동일합니다.

`gemini-decision-2` 요청은 응답 본문까지 15초 안에 받아야 합니다. `Reserve`와 `Invoke` 순서, 2차 심사와 정산 조건은 유지합니다. 헤더 대기와 본문 수신 중의 시간 초과는 `src/decisions/tests.rs`의 모의 서버로 확인합니다. `ReplayUnknown`은 중단 뒤 중복 호출을 검출합니다. 실제 경과 시간과 모델의 정확도는 상태 공간에 포함하지 않습니다.

두 단계의 속성 판정은 `src/game/property_scale.txt`의 사실·경향 구분을 공유합니다. 정답 시도에서는 명칭과 범위, 2차 심사에 `src/game/guess_relation.txt`의 세부 유형과 부분 관계를 적용합니다. 선택지 키, 판정 하한, 정답 정족수, `ReviewLease`의 보류 조건, `ReviewInvoke`의 단일 호출과 복구 전이는 같습니다. `src/decisions/tests.rs`와 `src/runtime/tests/review_e2e.rs`에서 각 기준을 올바른 문항과 심사 본문에 넣는지 확인합니다. 두 텍스트 모두 봉인 대상입니다. 언어별 명칭의 의미와 분류의 정확성은 이 모델로 검증하지 않습니다.

`iris-shared-sqlitedb` 0.3.3은 연결마다 준비된 SQL 문을 256개까지 보관합니다. 유료 호출 표식을 먼저 커밋하며, 커밋 결과를 알 수 없을 때 호출을 반복하지 않는 조건은 그대로입니다.

Tokio 1.55.1의 `Interval`은 임대를 갱신할 때 타이머를 재사용합니다. 갱신 주기와 늦은 갱신의 처리 방식, 작업 기한의 판정은 1.54.2와 같습니다. 모델의 전이와 한도는 바뀌지 않습니다.

질문 하나에 준비 시도를 세 번 허용합니다. 세 번째 임대까지 만료되면 다음 인수는 검토로 끝납니다. 정상 설정의 고유 상태는 363개입니다. `Reserve`는 `inbox_begin_model.sql` 또는 `pending_begin_model.sql`의 커밋이며 `Invoke`는 `src/bot/answer.rs`에서 한 번 보내는 Decisions 요청이다. 질문 하나의 여러 기준은 같은 요청에 담는다.

`13fc8f9`의 243개 상태에 전체 시도 제한 만료와 정산 롤백을 추가했고, `2c3a709`에서 유보 제거와 필수 2차 심사 완결(`NoUnreviewedSettlement`)을 반영했다. `PreparationFailure`는 시간 초과와 확인된 저장소 경합을 나타냅니다. 호출 표식이 있는 작업은 검토 대상으로 남깁니다. 판정 중 처리 안내를 저장하다 생긴 경합은 준비를 끝내지 않으며 모델의 전이는 바뀌지 않습니다. `SettlementRollback` 뒤 `RetrySettlement`는 확정 취소된 저장만 같은 임대 안에서 다시 시도한다. 커밋 여부가 불분명한 경우는 재시도하지 않는다. 실제 시각, 대기 상한과 모델 응답의 확률 계산은 Rust에서 검사한다.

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

`src/store/tests/flow.rs`에서 1차 호출 중단 후 복구와 재시작을, `src/store/tests/flow/review.rs`에서 정책 차단과 2차 심사 중단 후 재호출 방지를 확인한다. `src/runtime/tests/review_e2e.rs`는 2차 LLM 완결을 실제 런타임 경로에서 검증한다. 통신 횟수는 앱의 전송 시도를 뜻한다. Google 내부 처리, 정확도, 실제 청구 여부, Gemini API와 Vertex AI의 주제 후보 재선정과 대기 안내는 모델 범위 밖이다.

여러 게임의 정산을 묶어도 `begin_model`은 호출 전에 별도로 커밋한다. `src/store/batch.rs`는 커밋 이후에만 성공을 반환한다. 저장점으로 취소한 게임은 호출 표식을 유지한다. `src/runtime/tests.rs`는 종료 중인 작업자가 다른 게임의 진행 중인 결과를 기다리는지 확인한다.

`src/store/commit.rs`에서 저장점 취소를 마친 게임의 실패는 묶음의 커밋 결과와 독립적이다. `src/store/batch.rs`는 이 게임을 경합 재시도에서 빼고, 묶음의 커밋 결과가 불명이어도 원래 실패를 반환한다. 나머지 게임에는 여전히 커밋 확인이 필요하다.

`src/store/tests/commit.rs`는 세 게임을 한 트랜잭션에서 정산한다. 첫 게임의 답장을 쓴 뒤 두 번째 게임이 플레이어를 저장할 때 임대를 만료시킨다. 세 번째 게임을 격리할 때 두 번째 게임의 세션·플레이어·답장이 없고 수신함과 처리 범위의 임대 및 유료 호출 표식이 복원됐을 때만 지연 외래 키 위반을 일으킨다.
첫 게임의 세션 삽입은 이 묶음의 첫 쓰기다. 전체 롤백으로도 감소하지 않는 같은 연결의 `total_changes()` 값으로 첫 쓰기를 다시 시도한 경우를 걸러낸다. 그래야 두 번째 게임을 뺀 재시도가 저장점 취소 실패를 가리지 않는다.
두 번째 게임만 `Fenced`, 나머지는 `CommitUnknown`이어야 한다. 여러 게임의 결과 분배는 모델 밖이며 유료 호출과 정산의 전이는 바뀌지 않는다.

SQLite가 정산 도중 읽기를 중단하면 개별 게임의 실패로 확정하지 않고 쓰기 담당자에게 중단 원인을 넘긴다. 쓰기 기한이 지나 취소된 경우에만 기존 기한 안에서 준비된 정산을 다시 시도할 수 있다. `interrupted_settlement_reads_preserve_the_deadline_and_model_reservation`은 실제 읽기 중단과 임대 만료 후에도 유료 호출을 다시 예약할 수 없음을 검사한다.

속성 질문의 두 문항과 정답 확인의 네 문항은 각각 한 번의 `Invoke`로 처리한다. `src/decisions/questions.rs`가 공유 입력과 문항을 만들고 `src/decisions/response.rs`가 신뢰도·동률·4단계 인접 경향 합산과 2차 심사 라우팅을 확인한다. `src/decisions/tests.rs`에서 서버와 오프라인 채점이 동일한 정족수를 적용하고, 바뀐 문맥에 이전 응답을 사용하지 않는지 검사한다. 한국어 문장의 의미와 신뢰도 임계값은 이 모델의 검증 범위 밖이다.

초기 `20d866a`의 단일 요청 모델은 77개 상태였다. 로컬의 후보 일치 심사 모델 189개 상태와 독립 판정 모델 357개 상태를 거쳐, 게임 내 유보 응답(`decision_uncertain`)을 제거하고 1차 불확실 건(`Tentative`)을 항상 2차 LLM(`gemini-4-hydrogen`)으로 완결하도록 갱신했다. `possibleWin`과 `possibleOther`는 1차 후보가 있는 보류이고 `noCandidate`는 동률이나 미분류 표가 있어 후보를 만들지 못한 경우다. `blocked`에는 정책 차단(`blocked`)·외부 확인(`research`)이 최상위이거나 합산 0.5 이상 또는 `play`보다 큰 0.25 이상 위험을 보이는 입력과 신뢰도 하한을 통과한 형식 오류(`invalid`)를 포함한다. `blocked`·`research` 위험이 낮은 불확실한 `invalid`, `scope == other`, 속성 질문의 `answer == other`와 모든 불확실한 정답 시도는 반드시 2차 LLM 심사로 넘기며, 심사 없이 바로 정산할 수 없다(`NoUnreviewedSettlement`).

`ReviewLease`는 `check_review_lease`에서 `inbox_model_owned.sql` 또는 `pending_model_owned.sql`로 호출 표식·작업자·미만료 상태와 게임 임대를 확인한다. `ReviewInvoke`는 `src/vertex/review.rs`의 전송 시도다. 검사와 전송 사이에도 만료될 수 있다. `review`는 프로세스 중단 후 수동 검토를 의미한다.

`ReviewReturn`의 `unanimous`는 승인 세 표가 일치하고 기존의 신뢰할 수 있는 1차 거절·근접 표와 충돌하지 않은 결과로 승리로 정산한다. `other`는 정답 외의 정상 판정(4단계 속성 답변·근접·오답)이다. `conflict`(1차 신뢰 거절·근접 표와 충돌한 만장일치 승인)와 `split`(비만장일치 세 표)은 승리로 정산하지 않고 비승리 판정(`CLOSE`/`REJECT`)으로 완결한다. `notPlayable`은 2차 LLM이 `invalid`·`blocked`·`research`로 판정한 비득점 응답이고 `error`는 시간 초과·전송·형식 오류 응답이다. 임대가 끝났으면 마지막 정산이 불가능하다.

`src/game/judgment.rs`의 표별 판정과 정족수 계산은 Rust 테스트가 검증한다. `src/decisions/tests.rs`에서 Gemini 표 18가지 조합을 대조한다. `src/store/tests/flow.rs`는 inbox와 pending 각각에서 호출 표식이 없거나 임대가 끝나면 심사를 거절하는지 확인한다. `src/store/tests/flow/review.rs`와 `src/runtime/tests/review_e2e.rs`에서 후보 없는 연속 질문, 중단 후 인수, 잘못된 응답, 2차 LLM 완결과 정산을 확인한다. `src/vertex/tests.rs`에서 시간 초과와 할당량 오류를 확인한다. `src/store/tests/commit.rs`는 호출 표식이 있는 정산을 첫 쓰기 기한보다 오래 막았다가 풀어 결과가 한 번만 남는지 확인한다. 새 정산 시도는 정산 제한 시간의 두 배 안에서만 시작한다. `src/store/batch.rs`는 쓰기 담당자가 이미 인수한 작업이라면 기한 뒤에도 결과를 기다린다. 정산 시 임대가 만료됐으면 저장할 수 없다. 선두 처리의 변경은 `PendingHead`에서 따로 다룬다.

## 강제 종료와 정산 도중 충돌

`ForceEnd`는 대기 작업의 임대가 만료된 뒤 관리자가 먼저 범위를 점유한 경우입니다. `src/store/queue.rs`의 `cancel_pending`은 `review_interrupted.sql`로 호출 표식이 남은 행을 검토 대상으로 옮긴 뒤 `clear_pending.sql`로 일반 대기 행을 지웁니다. 이 작업은 포기 정산과 한 트랜잭션에 속합니다. `EraseUncertainCall`은 표식이 있는 행도 삭제해 `PreserveUncertainCall`을 위반합니다. 명시적 전체삭제와 보존 기간 만료 후 정리는 이 속성에서 제외합니다.

`ReplyConflict`는 최종 답장의 ID가 충돌할 때 해당 게임의 저장점을 되돌리고 검토 상태만 기록합니다. `KeepConflictingWin`은 승리를 남겨 `NoEffectOnReview`를 위반합니다. `src/store/tests/commit.rs`는 같은 묶음에서 정상 게임이 완료되는지 확인합니다. `src/store/tests/flow/recovery.rs`는 강제 종료와 복구 양쪽 순서, 손상된 기록의 격리와 독립 명령을 검사합니다.

정상 설정과 반례 15개를 대조합니다. 모델은 실제 힌트 지연, 사용량 집계, 이진 부동소수점 반올림을 추상화합니다. `src/vertex/tests.rs`와 `src/decisions/tests.rs`에서 별도로 검증합니다.

현황과 정답 안내의 오답 목록은 판정 입력에 포함되지 않습니다. `load_wrong.sql`로 각 오답의 마지막 시각을 읽고 `src/store/snapshot.rs`에서 전체 개수를 세면서 최근 10개만 유지합니다. 전적용 `wrong_counts.sql`은 사용자별로 집계합니다. 표시와 전적의 차이는 모델 밖이며 `src/store/tests/flow/reports.rs`와 `src/runtime/tests/api.rs`에서 확인합니다.

## 준비 실패와 임대 만료

`src/bot.rs`의 `Budget::retry_or_exhaust`가 다음 대기 시간을 정합니다. `src/store/queue.rs`의 `Store::fail`은 쓰기 트랜잭션 안에서 처리 권한과 호출 표식을 다시 확인합니다. `OnlyUnreservedRetries`는 표식이 생긴 질문을 대기 상태로 되돌리는 `ReleaseReserved`를 검출합니다. `BoundedRetries`는 마지막 시도에서 다시 대기시키는 `ExceedBudget`과 만료 뒤 한 번 더 판정하는 `ReuseBudget`을 검출합니다.

`BackoffElapsed`는 대기 시간 경과를 한 단계로 나타냅니다. 실제 설정의 횟수와 지연 계산은 `src/store/tests/flow/recovery.rs`에서 읽기 연결을 점유하고 확인합니다. 수신함과 대기열 모두에 대해 호출 직후 표식이 생긴 경우는 `src/store/tests/queue.rs`에서 대조합니다.

기준 커밋 `03114cf`의 정상 설정 4개와 반례 26개를 먼저 실행했습니다. 게임 코드 `560d62e`와 검증 모델을 함께 반영한 `fc6b82bb`에서 정상 설정 4개와 반례 45개를 대조했습니다. `make formal`은 각 반례의 종료 코드 12와 지정한 불변식 위반을 확인하고 `seal.sha256`의 검증 대상과 해시를 검사합니다.

## 완료 문답 수집

기준 커밋 `f3d705c`의 정상 설정 4개와 반례 45개를 대조했습니다. `TWENTYQ_REPLAY_CAPTURE`를 켜면 `src/bot/answer.rs`가 기존의 1차 선택 결과와 2차 심사 여부를 확정 문답에 붙입니다. `Reserve`, `Invoke`, `ReviewLease`, `ReviewInvoke`의 순서와 호출 횟수는 같습니다. `src/store/statistics.rs`에서 최초 완료 세션과 영수증을 모두 기록할 때만 `src/store/replay.rs`가 문답을 같은 저장점에 추가합니다. `Settle`과 `SettlementRollback`이 전적과 문답에 함께 적용되며 새로운 복구 전이는 없습니다.

`src/store/tests/commit.rs`에서 영수증을 다시 읽어도 문답이 중복되거나 삭제 후 복원되지 않는지, 발송함 저장 실패 시 문답까지 취소되는지 확인합니다. `src/runtime/tests/replay/capture.rs`는 모의 심사와 저장·내보내기·재생을 대조합니다. 문답의 의미 정확도, 파일 출력, 보관 기한과 식별자 제외 여부는 TLA+ 검증 범위 밖입니다.

## 주제 선택과 분류 단서

`src/bot.rs`의 게임 시작은 최근 기록을 읽은 뒤 로컬 문제를 고릅니다. 세부 분류를 지정했는데 후보가 없으면 외부 호출 전에 끝냅니다. 일반 게임의 후보 생성은 기존처럼 `begin_model` 이후에만 실행합니다. `src/model.rs`는 화면에 표시한 세부 분류를 판정 입력에 포함하고 `src/vertex.rs`는 같은 이름을 힌트 질문 생성 입력에 넣습니다. 호출 표식과 임대 확인, 호출 횟수, 정산 순서는 유지합니다.

분류별 후보 수와 추첨, 표시 문구는 상태 모델의 범위 밖입니다. `src/topics/tests.rs`에서 후보 소진과 단서 범위를, `src/store/tests/flow.rs`에서 새 게임과 재개의 단서 일치를 확인합니다.

`src/store/snapshot.rs`는 게임을 읽을 때 동음이의어와 다른 정답에 연결된 DB 동의어를 걸러 냅니다. 정답과 별칭의 대응은 상태 모델의 범위 밖입니다. `src/store/tests/synonyms.rs`는 기존 DB를 다시 연 뒤에도 충돌하는 이름만 걸러 내고 삭제할 수 있는지 확인합니다. 이 조회는 호출 표식을 쓰거나 정산을 시작하지 않으며 `Invoke`, `ReviewInvoke`, `Settle`의 조건과 순서를 유지합니다.

`src/game/round.rs`의 정답 대조와 `src/store/snapshot.rs`의 동의어 조회는 `src/topics.rs`의 `answer_names`와 `aliases`로 정답과 별칭을 읽습니다. 읽는 값과 순서는 각 파일에서 따로 읽던 때와 같습니다. `src/topics.rs`도 봉인 대상입니다.

기준 커밋 `1a808fb`에 주제 변경만 적용한 작업본에서도 정상 설정 4개와 반례 45개를 검증했습니다. 현재 검증 대상과 해시는 [검증 목록](seal.sha256)에 있습니다.

## 장소 질문과 실패 기록

기준 커밋 `f3d705c77b29bb5f6fd984d54543c123db1506e1` 위의 변경에서 장소 질문은 분류와 장소 범위, 이전 문답을 1차와 2차에 전달합니다. 지명에 대한 사실과 과거 답변을 구분하는 지침은 두 모델이 공유합니다. `src/decisions/tests.rs`는 같은 질문에 답변 이력만 달라지는 두 요청이 구별되는지 확인합니다. 장소 의미 해석과 정답률은 Rust 테스트와 별도 채점의 대상입니다.

`Reserve` 다음에만 1차 요청을 보내며, 보류된 경우에는 `ReviewLease` 확인 후 한 번만 `ReviewInvoke`로 진행합니다. 시간 초과나 오류가 오류 안내로 확정되면 `src/decisions/failure.rs`가 실패 단계를 구분합니다. 수집을 켠 경우 `src/store/commit.rs`는 `Change::None`에서 실패 기록과 오류 안내를 기존 `Settle`의 같은 저장점에 기록합니다. 판정 실패는 질문 수, 승리, 대기열 후속 질문을 추가하지 않습니다. 소유권이 없거나 정산 여부가 불명확하면 기록을 만들기 위해 별도 쓰기나 호출을 시도하지 않습니다.

`src/store/tests/flow/failed_properties.rs`는 답장 저장 실패 시 `SettlementRollback`이 실패 기록도 취소하는지, 임대 만료 후 미확정 호출이 재전송 없이 검토로 넘어가는지 확인합니다. `src/store/tests/flow/failed_properties/playback.rs`와 `src/runtime/tests/replay/capture.rs`에서 모의 오류 재현, 문항별 하한과 심사 경로를 검사합니다. TLA+ 모델은 파일 형식, 오류 코드, 문답 원문과 확률을 상태로 저장하지 않습니다.

수집 종료 시각을 지정한 경우 `src/store/commit.rs`의 정산 시계로 문답과 실패 기록의 저장 여부를 결정합니다. 종료 후에도 `Settle`의 게임 상태와 답장, 호출 횟수는 유지합니다. `src/store/tests/flow/failed_properties.rs`는 요청 중 종료 시각에 도달하는 경우와 재기동 후의 기록 여부를 검사합니다. 절대 시각은 상태 공간에 추가하지 않습니다.

## 기본 생성·2차 심사 모델 전환

기준 커밋 `1a808fbdc143f82d370dcef19927a101947876e1`의 정상 설정 4개와 반례를 먼저 확인한 뒤 `src/vertex.rs`의 기본 모델 상수(`DEFAULT_MODEL`)를 `gemini-4-hydrogen`에서 `gemini-helium`으로 바꿨습니다. `Reserve`, `Invoke`, `ReviewLease`, `ReviewInvoke`, `Settle`의 순서, 임대 검사, 단일 호출 보장과 정산 조건은 그대로이므로 TLA+ 모델과 불변식은 변경하지 않고 `seal.sha256`의 `src/vertex.rs` 해시만 갱신했습니다. 모델별 정확도와 응답 지연은 TLA+ 검증 범위 밖입니다.

`src/bot/answer.rs`는 일반 문항과 복구된 문항을 하나씩 판정합니다. 저장된 문항이 있으면 `src/turn/legacy.rs`에서 남은 문항의 진행 여부를 정하고 건너뛴 문항은 현황에 표시합니다. 이 순서 변경은 `Invoke`와 `ReviewInvoke`의 호출 조건, 호출 표식과 `Settle`의 쓰기 경계에 영향을 주지 않습니다. 표시 문구와 분할은 Rust 시험에서 검사합니다.

이관 뒤 새로 들어온 `if` 명령은 `Reserve`에 도달하기 전에 안내로 끝납니다. `retired_if_only_replies_with_guidance`에서 모델 호출이 없는지 확인합니다. `commas_in_questions_and_guesses_survive_judgment_and_storage`에서 쉼표가 들어간 질문·정답의 판정 입력과 저장 결과를 확인합니다. `0011_retire_if.sql`은 기존 행의 호출 표식과 시도 횟수를 유지합니다.

게임 문구는 기동 때 별도 SQLite 게시본을 읽고 요청의 방을 한 번 선택합니다. 판정이 끝나도 답장 본문을 렌더링할 수 없으면 게임 변경과 답장을 저장하지 않고 기존 `quarantine_conflict`로 격리합니다. 최종 답장 충돌과 같은 `ReplyConflict` 전이에 해당합니다. `src/store/tests/flow/templates.rs`에서 출력 한도를 넘긴 판정이 재호출이나 보상 없이 검토로 끝나는지 확인합니다.

이전 대기 안내 복구와 수신 작업은 `src/store/message.rs`의 명령 해석을 공유합니다. 안내를 검증할 때는 모델 호출을 예약하지 않습니다. 게임을 불러올 때 `src/store/snapshot.rs`가 판정에 사용할 동의어를 거르는 기준도 `Reserve`와 `Invoke`의 순서를 바꾸지 않습니다. 명칭 선택은 모델 밖이며 `src/store/tests/synonyms.rs`의 `newly_reserved_names_stay_out_of_legacy_aliases_after_reopening`에서 재기동 전후를 확인합니다.

통계 보존이 밀려도 런타임 정리 주기는 독립적으로 유지됩니다. 두 작업은 `Reserve`, `Invoke`와 정산 경로에 참여하지 않습니다. 재시도 간격은 `src/runtime/tests.rs`에서 확인합니다.

## 힌트 질문 예측

`src/bot.rs`의 힌트는 `Reserve` 뒤에 정답을 모르는 생성 요청 한 번으로 후보 질문(미수렴 상태 4개, 수렴 상태 3개)을 받고, 필터를 통과한 후보들을 단일 `Invoke`(`src/decisions.rs`의 `screen_hint`)에 묶어 판정합니다. 통과한 후보가 1개뿐이면 일반 속성 질문과 같은 단건 입력을 보내고, 2~4개이면 `candidates.q1..q4`와 후보별 `scope`·`answer` 문항을 한 요청에 담습니다. `Invoke` 직전에는 `check_review_lease`로 호출 표식과 임대를 확인합니다. 1차 판정에서 하나라도 확정되면 2차 심사를 보내지 않고 미수렴 판에서는 최상위 확정 문답과 반대 극성의 확정 문답을 묶은 최대 두 문답(`질문1 → 답1 · 질문2 → 답2`), 수렴 판에서는 최상위 확정 한 문답(`질문 → 답`)으로 정산합니다. 1차 확정 후보가 없고 보류(`Review`) 후보가 있을 때만 최상위 보류 후보 한 개를 단건 입력으로 재구성해 `ReviewLease` 확인 후 한 번만 `ReviewInvoke`로 넘깁니다. 1차에서 `blocked`·`research`·확정 `invalid`로 끝난 후보는 2차 심사로 보내지 않아 `ReviewOnlyEligible`을 유지합니다. `Invoke`, `ReviewInvoke`, `Settle`의 조건과 최대 횟수는 일반 질문과 같습니다.

생성 요청은 상태 공간에 넣지 않습니다. 생성 요청은 호출 표식을 커밋한 뒤에만 시작하므로, 중단 뒤 다시 점유하면 `Claim`이 검토로 보내고 생성과 판정을 모두 재전송하지 않습니다. 모든 후보가 `invalid`·`blocked`·`research`로 끝나거나 유일한 2차 심사가 비득점 응답으로 끝나면 힌트를 차감하지 않는 오류 답장으로 정산하며 점수는 바뀌지 않습니다. `src/workers.rs`의 시험은 생성 30초, 1차 판정 15초, 2차 심사 15초에 정산 제한 시간 두 번을 더해도 작업자 시도 예산을 넘지 않는지 확인합니다. `src/runtime/tests/review_e2e.rs`와 `src/decisions/tests.rs`는 생성 뒤 처리 토큰을 잃은 힌트가 Decisions를 호출하지 않는지, 차단된 후보를 건너뛰고 보류 후보만 단건 입력으로 재구성해 2차 심사를 거치는지 확인합니다.

`src/decisions/questions.rs`는 개념·표현의 속성 질문과 힌트 후보마다 관련성·표기·소재 등을 묻는지 구별해 `src/game/relation_rules.txt`를 적용합니다. 보류된 개념·표현의 심사는 전체 기준을 사용합니다. `src/vertex.rs`는 공개 분류를 되묻는 후보를 제외하고 질문 40개를 소진한 판에서만 여러 대상이 공유하는 긍정 단서를 찾도록 생성 목표를 조정합니다. 소진한 판에서 `src/decisions.rs`는 정답·별칭의 일부 등 직접적인 단서보다 간접적인 단서를, 그중 첫 ‘예’를 우선합니다. 확정된 후보를 버리거나 보류 후보로 바꾸지 않습니다. 후보가 모두 걸러지면 기존과 같이 판정 요청 없이 끝납니다. `Reserve`, `Invoke`, `ReviewLease`, `ReviewInvoke`, `Settle`의 순서와 횟수는 그대로입니다. 문항의 의미와 순위는 모델 밖입니다. `src/decisions/tests.rs`는 일곱 분류의 이름 단서, 39·40문항의 선택 차이와 직접적인 단서만 확정된 경우를 검사합니다. `src/runtime/tests/replay.rs`는 소진 시 한 후보만 확정하고 다른 후보는 보류해 주제 이름과 후보 문구가 겹쳐도 추가 심사 없이 정산하는지 대조합니다.

`src/vertex/tests.rs`는 생성 입력에 정답·별칭·상세 정보가 없는지, 생성 요청이 한 번뿐이고 30초 상한 안에서 끝나는지, 120자 초과·차단 문구·묶음 내 중복 후보가 판정 전에 제거되는지, `GEMINI_THINKING_LEVEL`이 두 제공자에 공통으로 적용되고 수렴한 판(오답 존재, 문답 22개 이상, 긍정 점수 8 이상, 또는 문답 7개 이상·긍정 점수 5 이상)의 힌트 생성만 최소 `MEDIUM`·후보 3개로 전환되는지 확인합니다. 생각 수준 선택과 프롬프트 문구, 후보 개수와 짝짓기 규칙은 상태 모델의 범위 밖이며 `Reserve`, 단일 생성 호출, `check_review_lease`, 단일 `Invoke`, 최대 1회 `ReviewInvoke`, `Settle`의 순서와 횟수는 바뀌지 않습니다. `src/runtime/tests.rs`는 생성 요청과 다문항 Decisions 배치 요청의 순서, 확정되지 않은 판정의 미차감, 미수렴 판 역극성 두 문답 응답을 웹훅 경로로 대조합니다. 기준 커밋 `957c183` 위의 작업본에서 정상 설정 4개와 반례 48개를 대조했습니다.

힌트가 이미 있으면 `src/bot.rs`가 생성 전에 끝내므로 `src/vertex.rs`에서 기존 힌트 질문과 비교하던 검사를 제거했습니다. `src/decisions.rs`와 `src/game/judgment.rs`에서는 운영 경로에서 쓰지 않는 판정 함수와 형식만 지웠습니다. 호출 표식, 임대 확인, 호출 횟수와 정산 순서는 같습니다. 기준 커밋 `6dcb599` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.

`src/game/property_scale.txt`, `src/game/relation_rules.txt`, `src/decisions/questions.rs`, `src/vertex/review.rs`의 속성 범위·표기·동일성·관련성 문구와 내장 주제 목록의 `answer_scope`를 보강하고, `src/model.rs`의 2차 심사 제한 시간(`REVIEW_TIMEOUT`)을 12초에서 15초로 올렸습니다. `src/workers.rs`가 `LLM_TIMEOUT_SECONDS`(최소 60초)와 `REVIEW_TIMEOUT`(15초), 정산 제한 시간 두 번의 합이 `webhook_inbox`·`pending_queue`의 1회 시도 예산(85초) 이하인지 기동 전에 계속 강제하며, 힌트 경로도 생성 30초 + 1차 판정 15초 + 2차 심사 15초 + 정산 두 번(10초) = 70초로 같은 예산 안에 들어갑니다. `Reserve`, `Invoke`, `ReviewLease`, `ReviewInvoke`, `Settle`의 전이 조건·호출 횟수·판정 임계값과 저장 기록 검증은 바뀌지 않습니다. 기준 커밋 `5573c3b` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.

`src/vertex.rs`의 힌트 진행 단계를 미수렴 일반·정체·수렴·소진의 네 단계로 나누고 `assets/generation.yml`의 미수렴 일반·정체 전용 역할 지침을 주입하며, `src/bot/hint.rs`에서 미수렴 상태의 확정 후보 조합 우선순위와 `twentyq_hint_*` 지표를 관리합니다. `src/decisions.rs`와 `src/vertex.rs`는 힌트 전용 생성·판정 호출 수와 토큰을 별도 지표로 함께 집계합니다. `src/game/round.rs`, `src/store/snapshot.rs`, `src/store/commit.rs`, `src/store/replay.rs`는 수집이 켜진 경우에만 비식별 힌트 단계·극성 메타데이터(`hintMetaV1` → `transcript_v1`의 `hint_stage`·`hint_scales`)를 기록하고, 완료 문답과 판정 실패 기록의 보관 기한(`RETENTION`)을 168시간(7일)에서 504시간(21일)으로 늘립니다. `Reserve`, 단일 생성 호출, `check_review_lease`, 단일 `Invoke`, 최대 1회 `ReviewInvoke`, `Settle`의 순서·횟수·임대 조건과 정산 경계는 바뀌지 않습니다. 힌트 단계·프롬프트·조합 우선순위·지표·리플레이 보관 기간과 비식별 메타데이터는 상태 모델 범위 밖이며 `src/bot/tests.rs`, `src/vertex/tests.rs`, `src/runtime/tests.rs`, `src/runtime/tests/review_e2e.rs`, `src/runtime/tests/replay/capture.rs`, `src/store/tests/flow/failed_properties.rs`에서 검증합니다. 기준 커밋 `84a5288` 위의 작업본에서 정상 설정 4개와 반례 49개를 대조했습니다.
