# 한 자리만 남은 대기열

동기화 커밋: 55b40a47d4eb078fc0da0cfa9decdb11dd4a9944

게임의 방·스레드 키와 수신 순서 키, 처리 중인 임대를 새 키로 한꺼번에 옮깁니다. 이관 전후의 선점·기한·순서 및 유료 호출 기록을 변경하지 않습니다. 이관 중에는 작업자가 시작되지 않으며, 입력 데이터와 키 변환 자체는 `src/store/tests/upgrade.rs`에서 검사합니다. 모델의 전이와 상태 한도는 동일합니다.

`iris-shared-sqlitedb` 0.3.2는 읽기 풀의 유휴 연결 정리를 변경했습니다. 쓰기 트랜잭션을 시작하는 시점, 기한 만료와 커밋 결과 불명 처리는 동일합니다.

두 요청이 같은 게임에 동시에 도착할 때 마지막 한 자리를 둘 다 차지할 수 있는지 검사한다. 정상 설정에서 고유 상태 80개를 탐색한다.

`LockPendingQueueGuard`는 `iris-shared-sqlitedb` 쓰기 트랜잭션이 획득한 SQLite 쓰기 권한을 나타낸다. `src/store/queue/admission.rs`의 `enqueue`는 그 안에서 만료분을 지우고 `pending_capacity.sql`로 대기 중인 사용자와 총수를 확인한 뒤 `pending_insert.sql`을 실행한다. `0001_delivery.sql`의 부분 고유 인덱스는 queued 사용자 중복도 차단한다. `pending_refresh.sql`은 큐 전체 TTL 모드에만 사용한다.

`AdmissionCapacity`는 커밋된 요청이 하나 이하임을 확인한다. `mutations/BypassGuard.cfg`로 직렬화를 빼면 서로 다른 사용자의 두 요청이 모두 빈자리를 읽고 함께 커밋한다. 같은 사용자의 후속 행, TTL 경계, 실제 SQL의 롤백은 `src/store/tests/queue.rs`에서 검사한다. 모델은 한 방과 두 사용자로 제한하고 DB 파일 손상이나 대기 시간은 다루지 않는다.

`make formal`로 모델과 반례를 실행한다. `seal.sha256`은 이 디렉터리의 모델·설정과 관련 소스, SQL, SQLite 크레이트 버전을 연결한다. 입력이 바뀌면 관계와 반례를 대조하고 `bash scripts/ci/verify-tools.sh formal --update-seal` 후 `make formal`을 다시 실행한다.

게임별 `SAVEPOINT game_turn` 안에서 빈자리 확인과 대기열 추가를 순서대로 처리한다. 트랜잭션이 살아 있으면 해당 게임의 제약 오류만 되돌려 격리한다. SQLite가 전체를 자동 취소하면 첫 오류를 보존하고 묶음 전체에 성공을 알리지 않는다. `src/store/tests/commit.rs`에서 한쪽의 답장 저장 실패와 전체 자동 취소를 구분한다. 파일 시스템 오류와 세부 오류 코드는 모델 밖이다.

## 입력 준비와 쓰기 경계

`src/turn.rs`의 `FollowUp`은 종료, 새 묶음 등록, 같은 행의 다음 문항 진행 중 하나를 나타냅니다. `src/store/commit.rs`에서 새 묶음의 본문을 직렬화한 뒤 작업을 제출합니다. 만료분 제거·중복 검사·잔여 용량 확인·삽입은 이전과 같은 쓰기 트랜잭션에 있습니다. 기존 입장 모델과 `BypassGuard` 반례의 조건을 유지했으며 정상 설정에서 고유 상태 80개를 확인했습니다.

연속 질문의 닉네임에는 `chain_received_at.sql`로 조회한 원본 수신 시각을 씁니다. 원본이 없는 경우와 같은 스레드인지 확인하는 조건은 `src/store/tests/queue.rs`에서 검사합니다. 이 시각은 모델이 다루는 입장 조건이나 대기 순서에 관여하지 않습니다.

## 문항 분리와 저장 호환성

`0011_retire_if.sql`은 이관 당시 수신함에서 대기하거나 처리 중이던 행에만 `legacy_if`를 설정합니다. `admit.sql`은 새 행에 기본값 0을 사용하고 중복 수신 시 첫 행을 보존합니다. `inbox_claim.sql`에서 읽은 값으로 `src/store/message.rs`에서 기존 문항을 복구할지 결정합니다. 일반 명령 해석기는 묶음을 만들지 않습니다.

새 `if` 입력은 안내 한 건으로 끝납니다. 기존 수신함과 대기열에 남은 요청만 후속 문항 등록을 시도할 수 있습니다. 모델의 동시 입장과 용량 검사는 이 등록 경로에 적용합니다. 문법, 이관 시점, 재시작과 중복 수신은 `src/command/tests.rs`, `src/turn/legacy.rs`와 `src/store/tests/flow.rs`에서 검사합니다.

기준 커밋 `03114cf`의 정상 설정 4개와 반례 26개를 먼저 실행했습니다. 게임 코드 `560d62e`와 검증 모델을 함께 반영한 위 커밋에서 정상 설정 4개와 반례 45개를 대조했습니다. `make formal`은 각 반례의 종료 코드 12와 지정한 불변식 위반을 확인하고 `seal.sha256`의 검증 대상과 해시를 검사합니다.

`src/turn/legacy.rs`의 `resume_stored_questions`는 이미 접수된 첫 문항의 조건이 맞을 때만 후속 묶음을 등록합니다. 조건을 충족하지 못하면 생략 안내를 현황에 포함하고 입장 검사를 요청하지 않습니다. `src/store/tests/flow.rs`에서 첫 문항과 후속 문항의 중단을 모두 확인합니다.

기존 묶음의 등록 안내도 요청이 선택한 문구로 만듭니다. 렌더링에 실패한 계획은 대기열 입장 트랜잭션에 전달되지 않습니다. 방별 선택과 기동 시 게시본 고정은 `src/store/tests/flow/templates.rs`에서 확인합니다.

힌트가 정답을 모르는 다음 질문과 그 판정으로 바뀌면서 `src/bot.rs`와 `src/bot/answer.rs`가 달라졌습니다. 힌트 명령은 기존처럼 한 건으로 처리되며 대기열 입장, 용량 검사와 중복 수신 처리는 같습니다.
