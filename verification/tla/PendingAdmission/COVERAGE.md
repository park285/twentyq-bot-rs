# 한 자리만 남은 대기열

동기화 커밋: 27e58c296a9b727730dcba524b5993b65be74bde (r0.1.3 병합 전 구현)

두 요청이 같은 게임에 동시에 도착할 때 마지막 한 자리를 둘 다 차지할 수 있는지 검사한다. 정상 설정에서 고유 상태 80개를 탐색한다.

`LockPendingQueueGuard`는 `iris-shared-sqlitedb` 쓰기 트랜잭션이 획득한 SQLite 쓰기 권한을 나타낸다. `src/store/queue.rs`의 `enqueue`는 그 안에서 만료분을 지우고 `pending_capacity.sql`로 대기 중인 사용자와 총수를 확인한 뒤 `pending_insert.sql`을 실행한다. `0001_delivery.sql`의 부분 고유 인덱스는 queued 사용자 중복도 차단한다. `pending_refresh.sql`은 큐 전체 TTL 모드에만 사용한다.

`AdmissionCapacity`는 커밋된 요청이 하나 이하임을 확인한다. `mutations/BypassGuard.cfg`로 직렬화를 빼면 서로 다른 사용자의 두 요청이 모두 빈자리를 읽고 함께 커밋한다. 같은 사용자의 후속 행, TTL 경계, 실제 SQL의 롤백은 `src/store/tests/queue.rs`에서 검사한다. 모델은 한 방과 두 사용자로 제한하고 DB 파일 손상이나 대기 시간은 다루지 않는다.

`make formal`로 모델과 반례를 실행한다. `seal.sha256`은 이 디렉터리의 모델·설정과 관련 소스, SQL, SQLite 크레이트 버전을 연결한다. 입력이 바뀌면 관계와 반례를 대조하고 `bash scripts/ci/verify-tools.sh formal --update-seal` 후 `make formal`을 다시 실행한다.

게임별 `SAVEPOINT game_turn` 안에서 빈자리 확인과 대기열 추가를 순서대로 처리한다. 트랜잭션이 살아 있으면 해당 게임의 제약 오류만 되돌려 격리한다. SQLite가 전체를 자동 취소하면 첫 오류를 보존하고 묶음 전체에 성공을 알리지 않는다. `src/store/tests/commit.rs`에서 한쪽의 답장 저장 실패와 전체 자동 취소를 구분한다. 파일 시스템 오류와 세부 오류 코드는 모델 밖이다.

`20d866a` 이후 변경분에서 네 모델과 25개 반례를 대조했다. `make formal`은 설정 파일 집합과 봉인 목록을 대조하고 반례마다 TLC 종료 코드 12와 지정한 불변식의 위반을 모두 요구한다. 동기화 커밋은 모델과 대조한 구현을 가리킨다.
